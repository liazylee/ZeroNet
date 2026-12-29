//! Keeps one connection to the relay alive, reconnecting when it breaks.

use std::{io, net::SocketAddr, time::Duration};

use futures_util::{SinkExt, StreamExt};
use tokio::{
    net::TcpStream,
    sync::mpsc,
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

/// Runs until the endpoint goes away. `outgoing` holds ready-made frames.
pub(crate) async fn run(
    config: RelayConfig,
    identity: Identity,
    mut outgoing: mpsc::Receiver<Bytes>,
    events: mpsc::Sender<Event>,
) {
    let mut retry = FIRST_RETRY;
    while !events.is_closed() {
        let login = timeout(protocol::HANDSHAKE_TIMEOUT, connect(&config, &identity)).await;
        if let Ok(Ok((stream, address))) = login {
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
        // Random extra wait, so a restarted relay is not hit by everyone at once.
        let [jitter] = crate::random();
        sleep(retry.mul_f64(1.0 + f64::from(jitter) / 255.0)).await;
        retry = (retry * 2).min(LAST_RETRY);
    }
}

async fn connect(
    config: &RelayConfig,
    identity: &Identity,
) -> Result<(WebSocketStream<TcpStream>, SocketAddr), Error> {
    let refused = || Error::Io(io::Error::from(io::ErrorKind::PermissionDenied));
    let tcp = TcpStream::connect(&config.address).await?;
    tcp.set_nodelay(true)?;
    let address = tcp.peer_addr()?;
    let url = format!("ws://{}/", config.address);
    let (mut stream, _) =
        client_async_with_config(url, tcp, Some(protocol::websocket_config())).await?;

    let challenge = stream.next().await.ok_or_else(refused)??.into_data();
    let challenge = challenge.as_ref().try_into().map_err(|_| refused())?;
    let login = protocol::encode_login(identity, &config.name, &challenge);
    stream.send(Message::binary(login)).await?;
    match stream.next().await {
        Some(Ok(Message::Binary(reply))) if reply == protocol::WELCOME => Ok((stream, address)),
        Some(Err(error)) => Err(error),
        _ => Err(refused()),
    }
}

async fn exchange(
    stream: WebSocketStream<TcpStream>,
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
