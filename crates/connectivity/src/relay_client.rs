//! Keeps one connection to the relay alive, reconnecting when it breaks.

use std::{io, net::SocketAddr, time::Duration};

use futures_util::{SinkExt, StreamExt};
use meshnet_tls::{ClientTls, Connector, Stream};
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

/// Runs until the endpoint goes away. `outgoing` holds ready-made frames, `problem` why
/// the last attempt failed.
pub(crate) async fn run(
    config: RelayConfig,
    identity: Identity,
    mut outgoing: mpsc::Receiver<Bytes>,
    events: mpsc::Sender<Event>,
    problem: watch::Sender<Option<String>>,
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
        .unwrap_or_else(|_| Err("it does not answer in time".into()));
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
) -> Result<(WebSocketStream<Stream>, SocketAddr), String> {
    let unreachable = |error: io::Error| format!("cannot connect: {error}");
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
        .map_err(|error| error.to_string())?;

    // From here on we know who listens, unless the config asks for no TLS.
    let url = format!("ws://{}/", config.address);
    let (mut stream, _) = client_async_with_config(url, stream, Some(protocol::websocket_config()))
        .await
        .map_err(|error| match config.tls {
            ClientTls::None => {
                format!("it does not answer like a relay without TLS, as `tls` says: {error}")
            }
            _ => format!("it does not answer like a relay: {error}"),
        })?;

    let refused = || {
        format!(
            "it refuses the login. Is its name {:?}, and does it allow this device?",
            config.name
        )
    };
    let challenge = match stream.next().await {
        Some(Ok(message)) => message.into_data(),
        _ => return Err("it hung up before the login".into()),
    };
    let challenge = challenge
        .as_ref()
        .try_into()
        .map_err(|_| "it does not speak our login")?;
    let login = protocol::encode_login(identity, &config.name, &challenge);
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
