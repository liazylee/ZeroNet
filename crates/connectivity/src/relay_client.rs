//! Keeps one connection to the relay alive, reconnecting when it breaks.

use std::{fmt, io, mem::discriminant, net::SocketAddr, time::Duration};

use futures_util::{SinkExt, StreamExt};
use meshnet_tls::{ClientTls, ConnectError, Connector, Stream};
use tokio::{
    net::TcpStream,
    sync::{mpsc, watch},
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
        // One limit for everything up to the welcome, TLS included.
        let login = timeout(
            protocol::HANDSHAKE_TIMEOUT,
            connect(&config, &connector, &identity),
        )
        .await
        .unwrap_or(Err(RelayProblem::Silent));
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
    let tcp = TcpStream::connect(&config.address)
        .await
        .map_err(unreachable)?;
    tcp.set_nodelay(true).map_err(unreachable)?;
    let address = tcp.peer_addr().map_err(unreachable)?;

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
        Some(Ok(Message::Binary(reply))) if reply == protocol::WELCOME => Ok((stream, address)),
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
