//! Keeps one connection to the relay alive, reconnecting when it breaks.

use std::{
    fmt, io,
    mem::discriminant,
    net::{IpAddr, SocketAddr, ToSocketAddrs},
    sync::Arc,
    thread,
    time::Duration,
};

use futures_util::{SinkExt, StreamExt, stream::FuturesUnordered};
use meshnet_tls::{ClientTls, ConnectError, Connector, Stream};
use tokio::{
    net::TcpStream,
    sync::{Notify, mpsc, oneshot, watch},
    time::{Instant, interval, sleep, sleep_until, timeout},
};
use tokio_tungstenite::{
    WebSocketStream, client_async_with_config,
    tungstenite::{Bytes, Error, Message},
};

use crate::{
    addresses::local_ip_towards,
    endpoint::RelayConfig,
    identity::{Identity, PeerId},
    relay_protocol as protocol,
};

const FIRST_RETRY: Duration = Duration::from_millis(500);
const LAST_RETRY: Duration = Duration::from_secs(10);
/// A system may wait 5 seconds for each name server that is gone before it asks the next.
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(20);
/// The next address is tried after this long, while the ones before may still answer.
const NEXT_ADDRESS: Duration = Duration::from_millis(250);
/// A connection in doubt must show a sign of life within this time.
const DOUBT_TIMEOUT: Duration = Duration::from_secs(3);
/// A name with more addresses than this is a mistake, or worse. The rest are not tried.
const MAX_ADDRESSES: usize = 8;

pub(crate) enum Event {
    /// Logged in to the relay at this address.
    Connected(SocketAddr),
    Disconnected,
    Datagram(PeerId, Bytes),
}

/// Why there is no connection to the relay. Its text is for the person who wrote the
/// config.
#[derive(Debug, Clone)]
pub enum RelayProblem {
    Unreachable(String),
    Silent,
    /// TLS did not come about. Mostly: this is not our relay.
    Tls(ConnectError),
    /// Completes the sentence "it does not answer like a relay".
    NotARelay(String),
    /// Holds the name that the relay should have.
    LoginRefused(String),
}

impl RelayProblem {
    /// Whether both have the same cause. Details in the text may differ, and the one at
    /// the other end can choose some of them.
    pub fn same_kind(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Tls(one), Self::Tls(two)) => one.same_kind(two),
            _ => discriminant(self) == discriminant(other),
        }
    }
}

impl fmt::Display for RelayProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreachable(error) => write!(f, "cannot connect: {error}"),
            Self::Silent => f.write_str("it does not answer in time"),
            Self::Tls(error) => error.fmt(f),
            Self::NotARelay(why) => write!(f, "it does not answer like a relay{why}"),
            Self::LoginRefused(name) => write!(
                f,
                "it refuses the login. Is its name {name:?}, and does it allow this device?"
            ),
        }
    }
}

/// Runs until the endpoint goes away. `outgoing` holds ready-made frames, `problem` why
/// the last attempt failed. `doubts` says that the computer has slept or is on another
/// network, so the connection may be dead, and an attempt that failed may now succeed.
pub(crate) async fn run(
    config: RelayConfig,
    identity: Identity,
    mut outgoing: mpsc::Receiver<Bytes>,
    events: mpsc::Sender<Event>,
    problem: watch::Sender<Option<RelayProblem>>,
    doubts: Arc<Notify>,
) {
    let connector = Connector::new(&config.tls);
    let mut retry = FIRST_RETRY;
    let mut failed = Vec::new();
    while !events.is_closed() {
        let login = tokio::select! {
            login = connect(&config, &connector, &identity, &mut failed) => login,
            // It may have begun in another network, and wait for an answer that cannot come.
            // But if there are many doubts, each would undo what has nearly succeeded.
            () = async { doubts.notified().await; sleep(DOUBT_TIMEOUT).await } => {
                retry = FIRST_RETRY;
                continue;
            }
            () = events.closed() => return,
        };
        match login {
            Ok((stream, address, own_ip)) => {
                problem.send_replace(None);
                retry = FIRST_RETRY;
                // Packets queued before the break are stale by now.
                while outgoing.try_recv().is_ok() {}
                if events.send(Event::Connected(address)).await.is_err() {
                    return;
                }
                let ends = (own_ip, address);
                let end = exchange(stream, ends, &mut outgoing, &events, &doubts).await;
                if events.send(Event::Disconnected).await.is_err() {
                    return;
                }
                // The relay did not hang up, so it is not busy either.
                if matches!(end, Ok(End::OtherNetwork)) {
                    continue;
                }
            }
            Err(why) => {
                problem.send_replace(Some(why));
            }
        }
        // Random extra wait, so a restarted relay is not hit by everyone at once.
        let [jitter] = crate::random();
        let wait = retry.mul_f64(1.0 + f64::from(jitter) / 255.0);
        retry = (retry * 2).min(LAST_RETRY);
        tokio::select! {
            () = sleep(wait) => {}
            () = doubts.notified() => retry = FIRST_RETRY,
        }
    }
}

/// Returns a logged-in connection with the relay's address and ours, or says why there is none.
/// `failed` is only for
/// [`log_in_to_any`].
async fn connect(
    config: &RelayConfig,
    connector: &Connector,
    identity: &Identity,
    failed: &mut Vec<SocketAddr>,
) -> Result<(WebSocketStream<Stream>, SocketAddr, IpAddr), RelayProblem> {
    let unreachable = |error: io::Error| RelayProblem::Unreachable(error.to_string());
    let addresses = timeout(LOOKUP_TIMEOUT, look_up(config.address.clone())).await;
    let addresses = addresses.unwrap_or_else(|_| {
        let limit = LOOKUP_TIMEOUT.as_secs();
        let why = format!("the system did not find out its address within {limit} s");
        Err(io::Error::other(why))
    });
    let addresses = addresses.map_err(unreachable)?;
    log_in_to_any(config, connector, identity, addresses, failed).await
}

/// `failed` remembers from one call to the next where the login failed, the latest at the
/// end. Another program may answer at such an address, for ever and faster than the relay.
async fn log_in_to_any(
    config: &RelayConfig,
    connector: &Connector,
    identity: &Identity,
    mut addresses: Vec<SocketAddr>,
    failed: &mut Vec<SocketAddr>,
) -> Result<(WebSocketStream<Stream>, SocketAddr, IpAddr), RelayProblem> {
    failed.retain(|address| addresses.contains(address));
    addresses.sort_by_key(|address| failed.iter().position(|other| other == address));
    let (tcp, address) = connect_to_any(&addresses, failed)
        .await
        .map_err(RelayProblem::Unreachable)?;
    let own_address = tcp.set_nodelay(true).and_then(|()| tcp.local_addr());
    let own_address = own_address.map_err(|error| RelayProblem::Unreachable(error.to_string()))?;
    failed.retain(|other| *other != address);
    // One limit for everything up to the welcome, TLS included.
    let login = log_in(config, connector, identity, tcp);
    let login = timeout(protocol::HANDSHAKE_TIMEOUT, login).await;
    let login = login.unwrap_or(Err(RelayProblem::Silent));
    let stream = login.inspect_err(|_| failed.push(address))?;
    Ok((stream, address, own_address.ip()))
}

/// A lookup cannot be interrupted. Tokio would do it in a thread that the program has to wait
/// for when it ends, so it gets one that nobody waits for.
async fn look_up(address: String) -> io::Result<Vec<SocketAddr>> {
    let (answer, answered) = oneshot::channel();
    let look_up = move || {
        let found = address.to_socket_addrs();
        let _ = answer.send(found.map(|found| found.take(MAX_ADDRESSES).collect()));
    };
    thread::Builder::new()
        .name("relay-lookup".into())
        .spawn(look_up)?;
    answered.await.map_err(io::Error::other)?
}

/// Takes the first address that answers. One that leads nowhere, often the IPv6 one, thus
/// costs a moment and not the relay. Those in `failed`, which are at the end, get their turn
/// only when all others have failed. If none answers, returns why.
async fn connect_to_any(
    addresses: &[SocketAddr],
    failed: &[SocketAddr],
) -> Result<(TcpStream, SocketAddr), String> {
    let mut waiting = addresses.iter().copied().peekable();
    let mut attempts = FuturesUnordered::new();
    let mut failures = Vec::new();
    loop {
        let next = waiting.next_if(|next| attempts.is_empty() || !failed.contains(next));
        attempts.extend(next.map(async |address| {
            let limit = protocol::HANDSHAKE_TIMEOUT;
            let result = match timeout(limit, TcpStream::connect(address)).await {
                Ok(result) => result.map_err(|error| error.to_string()),
                Err(_) => Err(format!("no answer within {} s", limit.as_secs())),
            };
            (address, result)
        }));
        tokio::select! {
            attempt = attempts.next() => match attempt {
                Some((address, Ok(tcp))) => return Ok((tcp, address)),
                Some((address, Err(why))) => failures.push((address, why)),
                None => break,
            },
            () = sleep(NEXT_ADDRESS), if waiting.peek().is_some_and(|next| !failed.contains(next)) => {}
        }
    }
    Err(match &failures[..] {
        [] => "it has no address".into(),
        [(_, why)] => why.clone(),
        all => {
            let all = all.iter().map(|(address, why)| format!("{address}: {why}"));
            all.collect::<Vec<_>>().join("; ")
        }
    })
}

async fn log_in(
    config: &RelayConfig,
    connector: &Connector,
    identity: &Identity,
    tcp: TcpStream,
) -> Result<WebSocketStream<Stream>, RelayProblem> {
    let (host, _) = config.address.rsplit_once(':').unwrap_or_default();
    let host = host.trim_matches(['[', ']']); // as in [2001:db8::1]:8080
    let stream = connector
        .connect(host, tcp)
        .await
        .map_err(RelayProblem::Tls)?;

    // From here on we know who listens, unless the config asks for no TLS.
    let url = format!("ws://{}/", config.address);
    let (mut stream, _) = client_async_with_config(url, stream, Some(protocol::websocket_config()))
        .await
        .map_err(|error| {
            RelayProblem::NotARelay(match config.tls {
                ClientTls::None => format!(" without TLS, as `tls` says: {error}"),
                _ => format!(": {error}"),
            })
        })?;

    let other_login = || RelayProblem::NotARelay(": it does not begin the login".into());
    let Some(Ok(challenge)) = stream.next().await else {
        return Err(other_login());
    };
    let challenge = challenge.into_data();
    let challenge = challenge.as_ref().try_into().map_err(|_| other_login())?;
    let login = protocol::encode_login(identity, &config.name, &challenge);
    let refused = || RelayProblem::LoginRefused(config.name.clone());
    stream
        .send(Message::binary(login))
        .await
        .map_err(|_| refused())?;
    match stream.next().await {
        Some(Ok(Message::Binary(reply))) if reply == protocol::WELCOME => Ok(stream),
        _ => Err(refused()),
    }
}

/// Why a connection is over, if it did not fail.
enum End {
    Ordinary,
    /// It belongs to a network in which this computer is no more.
    OtherNetwork,
}

/// `own_ip` is ours on this connection, `relay` the address at the other end.
async fn exchange(
    stream: WebSocketStream<Stream>,
    (own_ip, relay): (IpAddr, SocketAddr),
    outgoing: &mut mpsc::Receiver<Bytes>,
    events: &mpsc::Sender<Event>,
    doubts: &Notify,
) -> Result<End, Error> {
    let (mut sink, mut stream) = stream.split();
    let ping_now = Notify::new();
    // Two independent loops: a stalled send must not stop us from reading.
    let write = async {
        let mut ping = interval(protocol::PING_INTERVAL);
        loop {
            let message = tokio::select! {
                frame = outgoing.recv() => match frame {
                    Some(frame) => Message::Binary(frame),
                    None => return Ok(End::Ordinary),
                },
                _ = ping.tick() => Message::Ping(Bytes::new()),
                () = ping_now.notified() => Message::Ping(Bytes::new()),
            };
            sink.send(message).await?;
        }
    };
    let read = async {
        let mut silent_until = Instant::now() + protocol::IDLE_TIMEOUT;
        let mut end = End::Ordinary;
        loop {
            let message = tokio::select! {
                message = stream.next() => message,
                () = sleep_until(silent_until) => return Ok(end),
                () = doubts.notified() => {
                    end = End::OtherNetwork;
                    // The system would take another way there now, so nothing that we send by
                    // the old one arrives. With several equal ways it throws dice each time.
                    let leads_there = |_| local_ip_towards(relay) == Some(own_ip);
                    if !(0..5).any(leads_there) {
                        return Ok(end);
                    }
                    ping_now.notify_one();
                    silent_until = silent_until.min(Instant::now() + DOUBT_TIMEOUT);
                    continue;
                }
            };
            let Some(message) = message else {
                return Ok(End::Ordinary);
            };
            silent_until = Instant::now() + protocol::IDLE_TIMEOUT;
            end = End::Ordinary;
            if let Message::Binary(frame) = message?
                && let Some((source, payload)) = protocol::decode_datagram(&frame)
                && events.send(Event::Datagram(source, payload)).await.is_err()
            {
                return Ok(End::Ordinary);
            }
        }
    };
    tokio::select! {
        result = write => result,
        result = read => result,
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::future::pending;

    use tokio::net::{TcpListener, TcpSocket};

    use super::*;

    /// An address at which nobody ever answers: on Linux, that is one whose waiting room is
    /// full. It stays so while the listener and its only guest are kept.
    async fn dead() -> (SocketAddr, (TcpListener, TcpStream)) {
        let socket = TcpSocket::new_v4().unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let listener = socket.listen(0).unwrap();
        let address = listener.local_addr().unwrap();
        let guest = TcpStream::connect(address).await.unwrap();
        (address, (listener, guest))
    }

    async fn refusing() -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap()
    }

    /// The clock is a pretend one, so how busy this computer is does not matter.
    #[tokio::test(start_paused = true)]
    async fn an_address_that_leads_nowhere_costs_a_moment_and_not_the_relay() {
        let (dead, _keep) = dead().await;
        let refusing = refusing().await;
        let relay = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let good = relay.local_addr().unwrap();
        for (addresses, failed, waits) in [
            (&[good, dead][..], &[][..], 0),
            (&[dead, good], &[], 1),
            (&[refusing, good], &[], 0),
            (&[dead, refusing, good], &[], 1),
            (&[dead, dead, dead, good], &[], 3),
            // Where the login failed before, only when nothing else is left: after 5 seconds.
            (&[dead, good], &[good], 20),
            (&[refusing, good], &[good], 0),
            (&[good], &[good], 0),
        ] {
            let begin = Instant::now();
            let (tcp, address) = connect_to_any(addresses, failed).await.unwrap();
            assert_eq!((address, tcp.peer_addr().unwrap()), (good, good));
            let waited = begin.elapsed().as_millis() / NEXT_ADDRESS.as_millis();
            assert_eq!(waited, waits, "{addresses:?}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn if_no_address_works_it_says_why_for_each() {
        let (dead, _keep) = dead().await;
        let refusing = refusing().await;
        let refused = "Connection refused (os error 111)";
        for (addresses, expected) in [
            (&[][..], "it has no address".into()),
            (&[dead], "no answer within 5 s".into()),
            (&[refusing], refused.into()),
            (
                &[dead, refusing],
                format!("{refusing}: {refused}; {dead}: no answer within 5 s"),
            ),
        ] {
            let why = connect_to_any(addresses, &[]).await.unwrap_err();
            assert_eq!(why, expected);
        }
    }

    /// As a relay does it, for one device after the other.
    async fn welcome(listener: TcpListener) {
        loop {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut client = tokio_tungstenite::accept_async(tcp).await.unwrap();
            let challenge = protocol::new_challenge().to_vec();
            client.send(Message::binary(challenge)).await.unwrap();
            client.next().await.unwrap().unwrap();
            client
                .send(Message::binary(protocol::WELCOME))
                .await
                .unwrap();
        }
    }

    /// Lets every device in. Afterwards it listens to each, or never again.
    async fn relay(listener: TcpListener, listens: bool) {
        loop {
            let (tcp, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                let mut client = tokio_tungstenite::accept_async(tcp).await.unwrap();
                let challenge = protocol::new_challenge().to_vec();
                client.send(Message::binary(challenge)).await.unwrap();
                client.next().await.unwrap().unwrap();
                let welcome = Message::binary(protocol::WELCOME);
                client.send(welcome).await.unwrap();
                while listens && client.next().await.is_some() {}
                pending::<()>().await;
            });
        }
    }

    /// After a change of network nobody says that the old connection is dead. With the real
    /// clock: a pretend one would run ahead while the system connects.
    #[tokio::test]
    async fn a_connection_in_doubt_must_show_a_sign_of_life() {
        for listens in [true, false] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let config = RelayConfig {
                address: listener.local_addr().unwrap().to_string(),
                name: "lab".into(),
                tls: ClientTls::None,
            };
            tokio::spawn(relay(listener, listens));
            let (_queue, outgoing) = mpsc::channel(1);
            let (tell, mut events) = mpsc::channel(1);
            let (problem, _) = watch::channel(None);
            let doubts = Arc::<Notify>::default();
            let identity = Identity::generate();
            let client = run(config, identity, outgoing, tell, problem, doubts.clone());
            tokio::spawn(client);
            assert!(matches!(events.recv().await, Some(Event::Connected(_))));
            doubts.notify_one();
            let begin = Instant::now();
            if listens {
                let news = timeout(DOUBT_TIMEOUT * 2, events.recv()).await;
                assert!(news.is_err(), "it was there all the time");
                continue;
            }
            assert!(matches!(events.recv().await, Some(Event::Disconnected)));
            assert!(matches!(events.recv().await, Some(Event::Connected(_))));
            assert!(begin.elapsed() <= DOUBT_TIMEOUT + Duration::from_secs(1));
        }
    }

    /// Without a network every attempt fails, and the waits between them grow.
    #[tokio::test]
    async fn with_a_network_again_nobody_waits_for_the_next_attempt() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let config = RelayConfig {
            address: address.to_string(),
            name: "lab".into(),
            tls: ClientTls::None,
        };
        let (_queue, outgoing) = mpsc::channel(1);
        let (tell, mut events) = mpsc::channel(1);
        let (problem, _) = watch::channel(None);
        let doubts = Arc::<Notify>::default();
        let identity = Identity::generate();
        let client = run(config, identity, outgoing, tell, problem, doubts.clone());
        tokio::spawn(client);
        // The next wait takes 4 to 8 seconds, or has just begun.
        sleep(Duration::from_secs(8)).await;
        let listener = TcpListener::bind(address).await.unwrap();
        tokio::spawn(relay(listener, true));
        doubts.notify_one();
        let begin = Instant::now();
        assert!(matches!(events.recv().await, Some(Event::Connected(_))));
        assert!(begin.elapsed() < Duration::from_secs(1));
    }

    #[tokio::test(start_paused = true)]
    async fn other_programs_at_some_addresses_do_not_hide_the_relay() {
        let bind = async || {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            (listener.local_addr().unwrap(), listener)
        };
        let (mute, _never_accepts) = bind().await;
        let (rude, hangs_up) = bind().await;
        let (good, relay) = bind().await;
        tokio::spawn(async move { while hangs_up.accept().await.is_ok() {} });
        tokio::spawn(welcome(relay));
        let config = RelayConfig {
            address: "relay.test:1".into(),
            name: "lab".into(),
            tls: ClientTls::None,
        };
        let (connector, identity) = (Connector::new(&config.tls), Identity::generate());

        let mut failed = Vec::new();
        let mut attempt = async |addresses: &[SocketAddr]| {
            let addresses = addresses.to_vec();
            let login = log_in_to_any(&config, &connector, &identity, addresses, &mut failed);
            login.await.map(|(_, address, _)| address)
        };
        let all = [mute, rude, good];
        assert!(matches!(attempt(&all).await, Err(RelayProblem::Silent)));
        assert!(matches!(
            attempt(&all).await,
            Err(RelayProblem::NotARelay(_))
        ));
        for _ in 0..3 {
            assert_eq!(attempt(&all).await.unwrap(), good);
        }
        // What failed is not given up: the relay may have been busy, or move there.
        for _ in 0..2 {
            let only = attempt(&[mute]).await;
            assert!(matches!(only, Err(RelayProblem::Silent)));
        }
    }
}
