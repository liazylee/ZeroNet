//! Forwards encrypted datagrams between devices that cannot reach each other
//! directly. It sees who talks to whom and how much, never what is said.
//!
//! The messages are described in [`meshnet_connectivity::relay_protocol`].

use std::{
    collections::HashMap,
    io,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::Duration,
};

use futures_util::{SinkExt, StreamExt};
use meshnet_connectivity::{PeerId, relay_protocol as protocol};
use meshnet_tls::{Acceptor, Stream};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::{Semaphore, mpsc, oneshot},
    time::timeout,
};
use tokio_tungstenite::{
    WebSocketStream, accept_async_with_config,
    tungstenite::{Bytes, Error, Message},
};

#[derive(Debug, Clone)]
pub struct Config {
    /// Part of what clients sign, so a login works on this relay only.
    pub name: String,
    /// Pairs that may talk to each other, in both directions.
    pub allowed_pairs: Vec<(PeerId, PeerId)>,
    /// Includes connections that have not logged in yet.
    pub max_connections: usize,
    /// Frames waiting for one client. When full, new ones are dropped.
    pub queue_frames: usize,
}

impl Config {
    pub fn new(name: impl Into<String>, allowed_pairs: Vec<(PeerId, PeerId)>) -> Self {
        Self {
            name: name.into(),
            allowed_pairs,
            max_connections: 1000,
            queue_frames: 128,
        }
    }
}

/// One direction of one pair. Payload bytes only, counted once when forwarded.
#[derive(Debug, Default)]
struct Counters {
    frames: AtomicU64,
    bytes: AtomicU64,
    dropped: AtomicU64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Traffic {
    /// Handed to the receiver's queue.
    pub frames: u64,
    pub bytes: u64,
    /// Lost because the receiver was offline or too slow.
    pub dropped: u64,
}

struct Client {
    connection: u64,
    queue: mpsc::Sender<Bytes>,
    /// Dropped together with this entry, which ends the connection. The queue alone would not:
    /// a connection that is stuck in sending does not look at it.
    _in_use: oneshot::Sender<()>,
}

struct Shared {
    config: Config,
    /// Both the permission list and the place where traffic is counted: a
    /// direction without an entry cannot be used. Never changes after start.
    links: HashMap<(PeerId, PeerId), Counters>,
    clients: Mutex<HashMap<PeerId, Client>>,
    refused_frames: AtomicU64,
    refused_logins: AtomicU64,
}

impl Shared {
    fn clients(&self) -> std::sync::MutexGuard<'_, HashMap<PeerId, Client>> {
        // Every update is a single map operation, so the map is always intact.
        self.clients.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Never waits: a slow receiver costs itself packets and nobody else.
    fn forward(&self, source: PeerId, destination: PeerId, payload: &[u8]) {
        let Some(link) = self.links.get(&(source, destination)) else {
            self.refused_frames.fetch_add(1, Relaxed);
            return;
        };
        let frame = protocol::encode_datagram(&source, payload);
        let queued = self
            .clients()
            .get(&destination)
            .is_some_and(|client| client.queue.try_send(frame).is_ok());
        if queued {
            link.frames.fetch_add(1, Relaxed);
            link.bytes.fetch_add(payload.len() as u64, Relaxed);
        } else {
            link.dropped.fetch_add(1, Relaxed);
        }
    }
}

/// Cheap to clone; all clones show the same relay.
#[derive(Clone)]
pub struct Relay(Arc<Shared>);

impl Relay {
    pub fn new(config: Config) -> Self {
        let links = config
            .allowed_pairs
            .iter()
            .flat_map(|&(a, b)| [(a, b), (b, a)])
            .map(|link| (link, Counters::default()))
            .collect();
        Self(Arc::new(Shared {
            config,
            links,
            clients: Mutex::default(),
            refused_frames: AtomicU64::new(0),
            refused_logins: AtomicU64::new(0),
        }))
    }

    /// Accepts connections until the task is cancelled.
    pub async fn serve(&self, listener: TcpListener, acceptor: Acceptor) -> ! {
        let slots = Arc::new(Semaphore::new(self.0.config.max_connections));
        let mut connection = 0;
        loop {
            connection += 1;
            let tcp = loop {
                match listener.accept().await {
                    Ok((tcp, _)) => break tcp,
                    // For example, out of file handles: wait for some to close.
                    Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
                }
            };
            // At the limit, hang up at once instead of making clients wait.
            let Ok(slot) = Arc::clone(&slots).try_acquire_owned() else {
                continue;
            };
            let shared = Arc::clone(&self.0);
            let acceptor = acceptor.clone();
            // The limit starts with the connection and includes the TLS handshake, so
            // somebody who says nothing cannot keep the slot.
            tokio::spawn(async move {
                let _slot = slot;
                let login = login(&shared, &acceptor, tcp);
                let login = timeout(protocol::HANDSHAKE_TIMEOUT, login).await;
                match login {
                    Ok(Ok((stream, id))) => serve_client(&shared, connection, id, stream).await,
                    _ => {
                        shared.refused_logins.fetch_add(1, Relaxed);
                    }
                }
            });
        }
    }

    pub fn traffic(&self, source: PeerId, destination: PeerId) -> Option<Traffic> {
        self.0
            .links
            .get(&(source, destination))
            .map(|link| Traffic {
                frames: link.frames.load(Relaxed),
                bytes: link.bytes.load(Relaxed),
                dropped: link.dropped.load(Relaxed),
            })
    }

    pub fn connected(&self) -> usize {
        self.0.clients().len()
    }

    /// Frames addressed to someone the sender may not talk to.
    pub fn refused_frames(&self) -> u64 {
        self.0.refused_frames.load(Relaxed)
    }

    /// Connections that never proved an identity we know.
    pub fn refused_logins(&self) -> u64 {
        self.0.refused_logins.load(Relaxed)
    }
}

async fn login(
    shared: &Shared,
    acceptor: &Acceptor,
    tcp: TcpStream,
) -> Result<(WebSocketStream<Stream>, PeerId), Error> {
    tcp.set_nodelay(true)?;
    let stream = acceptor.accept(tcp).await?;
    let mut stream = accept_async_with_config(stream, Some(protocol::websocket_config())).await?;
    let challenge = protocol::new_challenge();
    stream.send(Message::binary(challenge.to_vec())).await?;
    let reply = stream
        .next()
        .await
        .ok_or(Error::ConnectionClosed)??
        .into_data();
    let id = protocol::verify_login(&reply, &shared.config.name, &challenge)
        .filter(|id| shared.links.keys().any(|(source, _)| source == id))
        .ok_or_else(|| io::Error::from(io::ErrorKind::PermissionDenied))?;
    Ok((stream, id))
}

async fn serve_client(
    shared: &Shared,
    connection: u64,
    id: PeerId,
    stream: WebSocketStream<Stream>,
) {
    let (queue, mut waiting) = mpsc::channel(shared.config.queue_frames);
    let (_in_use, replaced) = oneshot::channel();
    let (mut sink, mut stream) = stream.split();
    // This ends an older connection of the same device. One that lost its network can
    // thus return at once, and none ever holds more than one place for long.
    let client = Client {
        connection,
        queue,
        _in_use,
    };
    shared.clients().insert(id, client);

    let write = async {
        sink.send(Message::binary(protocol::WELCOME)).await?;
        while let Some(frame) = waiting.recv().await {
            sink.send(Message::Binary(frame)).await?;
        }
        Ok::<_, Error>(())
    };
    let read = async {
        // Oversized messages and broken framing surface as errors here.
        while let Ok(Some(Ok(message))) = timeout(protocol::IDLE_TIMEOUT, stream.next()).await {
            if let Message::Binary(frame) = message
                && let Some((destination, payload)) = protocol::decode_datagram(&frame)
            {
                shared.forward(id, destination, &payload);
            }
        }
    };
    tokio::select! {
        _ = write => {}
        _ = read => {}
        _ = replaced => {}
    }

    let mut clients = shared.clients();
    if clients
        .get(&id)
        .is_some_and(|client| client.connection == connection)
    {
        clients.remove(&id);
    }
}
