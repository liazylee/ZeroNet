//! Keeps one connection to the relay alive, reconnecting when it breaks.

use std::{
    fmt, io,
    mem::discriminant,
    net::{SocketAddr, ToSocketAddrs},
    thread,
    time::Duration,
};

use futures_util::{SinkExt, StreamExt, stream::FuturesUnordered};
use meshnet_tls::{ClientTls, ConnectError, Connector, Stream};
use tokio::{
    net::TcpStream,
    sync::{mpsc, oneshot, watch},
    time::{interval, sleep, timeout},
};
use tokio_tungstenite::{
    WebSocketStream, client_async_with_config,
    tungstenite::{Bytes, Error, Message},
};

use crate::{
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
/// the last attempt failed.
pub(crate) async fn run(
    config: RelayConfig,
    identity: Identity,
    mut outgoing: mpsc::Receiver<Bytes>,
    events: mpsc::Sender<Event>,
    problem: watch::Sender<Option<RelayProblem>>,
) {
    let connector = Connector::new(&config.tls);
    let mut retry = FIRST_RETRY;
    while !events.is_closed() {
        let login = tokio::select! {
            login = connect(&config, &connector, &identity) => login,
            () = events.closed() => return,
        };
        match login {
            Ok((stream, address)) => {
                problem.send_replace(None);
                retry = FIRST_RETRY;
                // Packets queued before the break are stale by now.
                while outgoing.try_recv().is_ok() {}
                if events.send(Event::Connected(address)).await.is_err() {
                    return;
                }
                let _ = exchange(stream, &mut outgoing, &events).await;
                if events.send(Event::Disconnected).await.is_err() {
                    return;
                }
            }
            Err(why) => {
                problem.send_replace(Some(why));
            }
        }
        // Random extra wait, so a restarted relay is not hit by everyone at once.
        let [jitter] = crate::random();
        sleep(retry.mul_f64(1.0 + f64::from(jitter) / 255.0)).await;
        retry = (retry * 2).min(LAST_RETRY);
    }
}

/// Returns a logged-in connection, or says why there is none.
async fn connect(
    config: &RelayConfig,
    connector: &Connector,
    identity: &Identity,
) -> Result<(WebSocketStream<Stream>, SocketAddr), RelayProblem> {
    let unreachable = |error: io::Error| RelayProblem::Unreachable(error.to_string());
    let addresses = timeout(LOOKUP_TIMEOUT, look_up(config.address.clone())).await;
    let addresses = addresses.unwrap_or_else(|_| {
        let limit = LOOKUP_TIMEOUT.as_secs();
        let why = format!("the system did not find out its address within {limit} s");
        Err(io::Error::other(why))
    });
    let addresses = addresses.map_err(unreachable)?;
    let (tcp, address) = connect_to_any(&addresses)
        .await
        .map_err(RelayProblem::Unreachable)?;
    tcp.set_nodelay(true).map_err(unreachable)?;
    // One limit for everything up to the welcome, TLS included.
    let login = log_in(config, connector, identity, tcp);
    let login = timeout(protocol::HANDSHAKE_TIMEOUT, login).await;
    let stream = login.unwrap_or(Err(RelayProblem::Silent))?;
    Ok((stream, address))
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
/// costs a moment and not the relay. If none does, returns why.
async fn connect_to_any(addresses: &[SocketAddr]) -> Result<(TcpStream, SocketAddr), String> {
    let mut waiting = addresses.iter().copied();
    let mut attempts = FuturesUnordered::new();
    let mut failures = Vec::new();
    loop {
        attempts.extend(waiting.next().map(async |address| {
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
            () = sleep(NEXT_ADDRESS), if waiting.len() > 0 => {}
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

async fn exchange(
    stream: WebSocketStream<Stream>,
    outgoing: &mut mpsc::Receiver<Bytes>,
    events: &mpsc::Sender<Event>,
) -> Result<(), Error> {
    let (mut sink, mut stream) = stream.split();
    // Two independent loops: a stalled send must not stop us from reading.
    let write = async {
        let mut ping = interval(protocol::PING_INTERVAL);
        loop {
            let message = tokio::select! {
                frame = outgoing.recv() => match frame {
                    Some(frame) => Message::Binary(frame),
                    None => return Ok(()),
                },
                _ = ping.tick() => Message::Ping(Bytes::new()),
            };
            sink.send(message).await?;
        }
    };
    let read = async {
        while let Ok(Some(message)) = timeout(protocol::IDLE_TIMEOUT, stream.next()).await {
            let Message::Binary(frame) = message? else {
                continue;
            };
            if let Some((source, payload)) = protocol::decode_datagram(&frame)
                && events.send(Event::Datagram(source, payload)).await.is_err()
            {
                break;
            }
        }
        Ok(())
    };
    tokio::select! {
        result = write => result,
        result = read => result,
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use tokio::{
        net::{TcpListener, TcpSocket},
        time::Instant,
    };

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
        for (addresses, waits) in [
            (&[good, dead][..], 0),
            (&[dead, good], 1),
            (&[refusing, good], 0),
            (&[dead, refusing, good], 1),
            (&[dead, dead, dead, good], 3),
        ] {
            let begin = Instant::now();
            let (tcp, address) = connect_to_any(addresses).await.unwrap();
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
            let why = connect_to_any(addresses).await.unwrap_err();
            assert_eq!(why, expected);
        }
    }
}
