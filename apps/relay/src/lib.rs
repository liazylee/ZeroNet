//! Forwards encrypted datagrams between devices that cannot reach each other
//! directly. It sees who talks to whom and how much, never what is said.
//!
//! The messages are described in [`meshnet_connectivity::relay_protocol`].

use std::{
    collections::HashMap,
    io, mem,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard,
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
    /// Pairs that may talk to each other, in both directions. [`Relay::allow`] replaces them.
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

/// By source, then by destination. Both the permission list and the place where traffic is
/// counted: a direction without an entry cannot be used, and a device without one cannot log in.
type Links = HashMap<PeerId, HashMap<PeerId, Arc<Counters>>>;

/// A pair that `old` has too keeps its counters.
fn links(pairs: &[(PeerId, PeerId)], old: &Links) -> Links {
    let mut links = Links::new();
    for (source, destination) in pairs.iter().flat_map(|&(a, b)| [(a, b), (b, a)]) {
        let counters = old.get(&source).and_then(|link| link.get(&destination));
        let counters = counters.cloned().unwrap_or_default();
        links
            .entry(source)
            .or_default()
            .insert(destination, counters);
    }
    links
}

struct Shared {
    config: Config,
    /// Whoever needs `clients` at the same time locks this first.
    links: RwLock<Links>,
    clients: Mutex<HashMap<PeerId, Client>>,
    refused_frames: AtomicU64,
    refused_logins: AtomicU64,
}

impl Shared {
    fn clients(&self) -> MutexGuard<'_, HashMap<PeerId, Client>> {
        // Every update is a single map operation, so the map is always intact.
        self.clients.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn links(&self) -> RwLockReadGuard<'_, Links> {
        // Only ever replaced as a whole, so it is always intact too.
        self.links.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn link(&self, source: PeerId, destination: PeerId) -> Option<Arc<Counters>> {
        self.links().get(&source)?.get(&destination).cloned()
    }

    /// Gives a client its place, unless it is in no pair.
    fn admit(&self, id: PeerId, client: Client) -> bool {
        // Locked until the client is in its place. If the list could change in between,
        // nobody would notice that this client is not on it any more.
        let links = self.links();
        let known = links.contains_key(&id);
        if known {
            self.clients().insert(id, client);
        }
        known
    }

    /// Never waits: a slow receiver costs itself packets and nobody else.
    fn forward(&self, source: PeerId, destination: PeerId, payload: &[u8]) {
        let Some(link) = self.link(source, destination) else {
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
        let links = links(&config.allowed_pairs, &Links::new());
        Self(Arc::new(Shared {
            config,
            links: RwLock::new(links),
            clients: Mutex::default(),
            refused_frames: AtomicU64::new(0),
            refused_logins: AtomicU64::new(0),
        }))
    }

    /// Replaces the list of pairs. One that stays goes on without interruption and with its
    /// counters. A device that is in no pair any more is disconnected.
    pub fn allow(&self, pairs: &[(PeerId, PeerId)]) {
        let shared = &self.0;
        // Forwarding goes on while the new list is made, and waits only for the exchange.
        let mut list = links(pairs, &shared.links());
        mem::swap(
            &mut *shared.links.write().unwrap_or_else(PoisonError::into_inner),
            &mut list,
        );

        let links = shared.links();
        shared.clients().retain(|id, _| links.contains_key(id));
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
        self.0.link(source, destination).map(|link| Traffic {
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
    let (_in_use, removed) = oneshot::channel();
    let client = Client {
        connection,
        queue,
        _in_use,
    };
    // This ends an older connection of the same device. One that lost its network can
    // thus return at once, and none ever holds more than one place for long.
    if !shared.admit(id, client) {
        shared.refused_logins.fetch_add(1, Relaxed);
        return;
    }

    let (mut sink, mut stream) = stream.split();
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
        _ = removed => {}
    }

    let mut clients = shared.clients();
    if clients
        .get(&id)
        .is_some_and(|client| client.connection == connection)
    {
        clients.remove(&id);
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::*;

    /// A login may be checked against the old list and take its place when the new one counts
    /// already. From outside that would hardly ever happen, so this has no network.
    #[test]
    fn nobody_slips_in_while_the_list_changes() {
        let [alice, bob] = [1, 2].map(|byte| PeerId([byte; PeerId::LEN]));
        let relay = Relay::new(Config::new("relay", Vec::new()));
        let log_in = || {
            let client = Client {
                connection: 0,
                queue: mpsc::channel(1).0,
                _in_use: oneshot::channel().0,
            };
            relay.0.admit(alice, client)
        };
        thread::scope(|scope| {
            // Several, so that they also wait for each other.
            let logins: Vec<_> = (0..4)
                .map(|_| scope.spawn(|| (0..50_000).filter(|_| log_in()).count()))
                .collect();
            while !logins.iter().any(|login| login.is_finished()) {
                relay.allow(&[(alice, bob)]);
                thread::yield_now();
                relay.allow(&[]);
                for _ in 0..100 {
                    assert_eq!(relay.connected(), 0, "in no pair, and still here");
                }
            }
            let let_in = logins.into_iter().map(|login| login.join().unwrap());
            assert!(let_in.sum::<usize>() > 0);
        });
    }
}
