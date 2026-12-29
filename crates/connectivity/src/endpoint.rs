//! Connects the path logic to the real world: one UDP socket, one relay
//! connection, any number of peers.
//!
//! Everything that arrives on the socket is sorted like this:
//!
//! | Packet | Goes to |
//! |---|---|
//! | STUN cookie at bytes 4-7, from our STUN server | address discovery |
//! | starts with `MNP1` | the sender's path machine, which checks the tag |
//! | anything else, from an address a peer has proven | the application |
//! | anything else | dropped |

use std::{
    collections::HashMap,
    fmt, io,
    net::SocketAddr,
    time::{Duration, Instant},
};

use tokio::{
    net::UdpSocket,
    sync::{mpsc, watch},
    time::{sleep, sleep_until},
};
use tokio_tungstenite::tungstenite::Bytes;

use crate::{
    identity::{Identity, PeerId},
    path::{PathConfig, PathMachine, PathStatus, Route, first_sequence},
    probe::{self, ProbeKey},
    relay_client::{self, Event},
    relay_protocol::{MAX_PAYLOAD, encode_datagram},
    stun,
};

/// Packets waiting in any one queue. When full, new ones are dropped, as any
/// router would do.
const QUEUE: usize = 256;
const STUN_RETRY: Duration = Duration::from_millis(500);
/// Repeating the question keeps the router's mapping open (they last about 30
/// seconds) and notices when it changes.
const STUN_REFRESH: Duration = Duration::from_secs(20);

#[derive(Debug, Clone)]
pub struct RelayConfig {
    /// `host:port`. Plain `ws://` for now; there is no TLS.
    pub address: String,
    /// Must match the name the relay was started with.
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct EndpointConfig {
    pub bind: SocketAddr,
    pub identity: Identity,
    pub stun_server: Option<SocketAddr>,
    pub relay: Option<RelayConfig>,
    pub path: PathConfig,
}

/// One payload from a peer. "From" is a routing hint, not proof: the tunnel
/// must authenticate the bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Received {
    pub peer: PeerId,
    pub payload: Bytes,
    pub via: Route,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendError {
    TooLarge,
    /// Begins with the four bytes that mark our own probes. WireGuard packets
    /// never do.
    LooksLikeProbe,
    /// The queue is full; this packet is dropped.
    Busy,
    Closed,
}

impl fmt::Display for SendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::TooLarge => "payload is larger than MAX_PAYLOAD",
            Self::LooksLikeProbe => "payload begins with the probe marker",
            Self::Busy => "send queue is full",
            Self::Closed => "endpoint has stopped",
        })
    }
}

impl std::error::Error for SendError {}

enum Command {
    AddPeer(PeerId, ProbeKey, watch::Sender<PathStatus>),
    AddCandidate(PeerId, SocketAddr),
    Send(PeerId, Bytes),
}

/// Handle to the background task that owns the socket. Dropping it stops
/// everything.
pub struct Endpoint {
    local_address: SocketAddr,
    commands: mpsc::Sender<Command>,
    received: mpsc::Receiver<Received>,
    public_address: watch::Receiver<Option<SocketAddr>>,
}

impl Endpoint {
    /// Must be called inside a Tokio runtime.
    pub async fn bind(config: EndpointConfig) -> io::Result<Self> {
        let socket = UdpSocket::bind(config.bind).await?;
        let local_address = socket.local_addr()?;
        let (commands, command_queue) = mpsc::channel(QUEUE);
        let (deliver, received) = mpsc::channel(QUEUE);
        let (public_sender, public_address) = watch::channel(None);
        let (relay_queue, relay_outgoing) = mpsc::channel(QUEUE);
        let (relay_sender, relay_events) = mpsc::channel(QUEUE);
        if let Some(relay) = config.relay {
            tokio::spawn(relay_client::run(
                relay,
                config.identity.clone(),
                relay_outgoing,
                relay_sender.clone(),
            ));
        }
        let driver = Driver {
            socket,
            local: config.identity.id(),
            path_config: config.path,
            peers: HashMap::new(),
            stun: config.stun_server.map(|server| StunClient {
                server,
                transaction: crate::random(),
                next: Instant::now(),
            }),
            public_address: public_sender,
            deliver,
            relay_queue,
            relay_connected: false,
            _relay_sender: relay_sender,
        };
        tokio::spawn(driver.run(command_queue, relay_events));
        Ok(Self {
            local_address,
            commands,
            received,
            public_address,
        })
    }

    pub fn local_address(&self) -> SocketAddr {
        self.local_address
    }

    /// Our address as the STUN server sees it; `None` until it answers.
    pub fn public_address(&self) -> watch::Receiver<Option<SocketAddr>> {
        self.public_address.clone()
    }

    /// Starts looking for a path to `peer`. The returned watch always holds the
    /// latest route, reason and round trip. Adding a peer again starts it over.
    pub async fn add_peer(
        &self,
        peer: PeerId,
        key: ProbeKey,
    ) -> Result<watch::Receiver<PathStatus>, SendError> {
        let initial = PathStatus {
            route: Route::Relay,
            reason: crate::path::Reason::Start,
            rtt: None,
            relay_connected: false,
        };
        let (sender, status) = watch::channel(initial);
        self.command(Command::AddPeer(peer, key, sender)).await?;
        Ok(status)
    }

    /// Suggests an address where `peer` might be reachable.
    pub async fn add_candidate(&self, peer: PeerId, address: SocketAddr) -> Result<(), SendError> {
        self.command(Command::AddCandidate(peer, address)).await
    }

    /// Queues one payload on the current route. Like UDP, success does not mean
    /// that it will arrive.
    pub fn send(&self, peer: PeerId, payload: impl Into<Bytes>) -> Result<(), SendError> {
        let payload = payload.into();
        if payload.len() > MAX_PAYLOAD {
            return Err(SendError::TooLarge);
        }
        if probe::looks_like_probe(&payload) {
            return Err(SendError::LooksLikeProbe);
        }
        self.commands
            .try_send(Command::Send(peer, payload))
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => SendError::Busy,
                mpsc::error::TrySendError::Closed(_) => SendError::Closed,
            })
    }

    /// The next payload from any peer; `None` once the endpoint has stopped.
    pub async fn recv(&mut self) -> Option<Received> {
        self.received.recv().await
    }

    async fn command(&self, command: Command) -> Result<(), SendError> {
        self.commands
            .send(command)
            .await
            .map_err(|_| SendError::Closed)
    }
}

struct StunClient {
    server: SocketAddr,
    transaction: stun::TransactionId,
    next: Instant,
}

struct Peer {
    machine: PathMachine,
    status: watch::Sender<PathStatus>,
}

struct Driver {
    socket: UdpSocket,
    local: PeerId,
    path_config: PathConfig,
    peers: HashMap<PeerId, Peer>,
    stun: Option<StunClient>,
    public_address: watch::Sender<Option<SocketAddr>>,
    deliver: mpsc::Sender<Received>,
    relay_queue: mpsc::Sender<Bytes>,
    relay_connected: bool,
    /// Keeps the event channel open when no relay is configured.
    _relay_sender: mpsc::Sender<Event>,
}

impl Driver {
    async fn run(
        mut self,
        mut commands: mpsc::Receiver<Command>,
        mut relay_events: mpsc::Receiver<Event>,
    ) {
        let mut buffer = vec![0; 65_536];
        loop {
            let deadline = self.do_timed_work().await;
            tokio::select! {
                command = commands.recv() => match command {
                    Some(command) => self.handle_command(command).await,
                    None => return,
                },
                Some(event) = relay_events.recv() => self.handle_relay(event),
                result = self.socket.recv_from(&mut buffer) => match result {
                    Ok((len, from)) => self.handle_udp(from, &buffer[..len]),
                    // Windows reports "connection reset" here when an earlier
                    // send reached a closed port. It says nothing about the
                    // socket. The pause stops a lasting error from spinning.
                    Err(error) if error.kind() == io::ErrorKind::ConnectionReset => {}
                    Err(_) => sleep(Duration::from_millis(10)).await,
                },
                _ = sleep_until(deadline.into()) => {}
            }
        }
    }

    /// Runs every due timer, sends what the machines want sent, publishes
    /// changes, and returns when it must run again.
    async fn do_timed_work(&mut self) -> Instant {
        let now = Instant::now();
        let mut deadline = now + Duration::from_secs(60);
        if let Some(client) = &mut self.stun {
            if now >= client.next {
                client.next = now + STUN_RETRY;
                let request = stun::Message::BindingRequest {
                    transaction: client.transaction,
                };
                let _ = self.socket.send_to(&request.encode(), client.server).await;
            }
            deadline = deadline.min(client.next);
        }

        let mut outgoing = Vec::new();
        for (id, peer) in &mut self.peers {
            if now >= peer.machine.poll_timeout() {
                peer.machine.handle_timeout(now);
            }
            while let Some((route, packet)) = peer.machine.poll_transmit() {
                outgoing.push((*id, route, packet));
            }
            let status = peer.machine.status();
            peer.status.send_if_modified(|old| {
                let changed = *old != status;
                *old = status;
                changed
            });
            deadline = deadline.min(peer.machine.poll_timeout());
        }
        for (id, route, packet) in outgoing {
            self.transmit(&id, route, &packet).await;
        }
        deadline
    }

    async fn handle_command(&mut self, command: Command) {
        let now = Instant::now();
        match command {
            Command::AddPeer(id, key, status) => {
                let mut machine =
                    PathMachine::new(self.path_config, self.local, id, key, first_sequence(), now);
                machine.set_relay_connected(self.relay_connected, now);
                self.peers.insert(id, Peer { machine, status });
            }
            Command::AddCandidate(id, address) => {
                if let Some(peer) = self.peers.get_mut(&id) {
                    peer.machine.add_candidate(address, now);
                }
            }
            Command::Send(id, payload) => {
                if let Some(route) = self.peers.get(&id).map(|peer| peer.machine.route()) {
                    self.transmit(&id, route, &payload).await;
                }
            }
        }
    }

    /// Failures are ignored on purpose: a lost packet is normal here, and lost
    /// probes are what moves the path.
    async fn transmit(&self, peer: &PeerId, route: Route, packet: &[u8]) {
        match route {
            Route::Direct(address) => {
                let _ = self.socket.send_to(packet, address).await;
            }
            Route::Relay if self.relay_connected => {
                let _ = self.relay_queue.try_send(encode_datagram(peer, packet));
            }
            Route::Relay => {}
        }
    }

    fn handle_relay(&mut self, event: Event) {
        match event {
            Event::Datagram(source, packet) => self.handle_packet(source, Route::Relay, packet),
            Event::Connected => self.set_relay_connected(true),
            Event::Disconnected => self.set_relay_connected(false),
        }
    }

    fn set_relay_connected(&mut self, connected: bool) {
        self.relay_connected = connected;
        for peer in self.peers.values_mut() {
            peer.machine.set_relay_connected(connected, Instant::now());
        }
    }

    fn handle_udp(&mut self, from: SocketAddr, packet: &[u8]) {
        // Also checking the source means that a tunnel packet which happens to
        // contain the cookie is still delivered.
        if let Some(client) = self.stun.as_mut().filter(|client| client.server == from)
            && stun::looks_like_stun(packet)
        {
            if let Ok(stun::Message::BindingSuccess {
                transaction,
                mapped,
            }) = stun::Message::parse(packet)
                && transaction == client.transaction
            {
                client.transaction = crate::random();
                client.next = Instant::now() + STUN_REFRESH;
                self.public_address
                    .send_if_modified(|old| old.replace(mapped) != Some(mapped));
            }
            return;
        }
        let sender = if probe::looks_like_probe(packet) {
            probe::claimed_sender(packet)
        } else {
            // A linear search is fine for tens of peers.
            self.peers
                .iter()
                .find(|(_, peer)| peer.machine.has_proven(from))
                .map(|(id, _)| *id)
        };
        if let Some(sender) = sender {
            self.handle_packet(sender, Route::Direct(from), Bytes::copy_from_slice(packet));
        }
    }

    fn handle_packet(&mut self, sender: PeerId, via: Route, packet: Bytes) {
        let Some(peer) = self.peers.get_mut(&sender) else {
            return;
        };
        if probe::looks_like_probe(&packet) {
            let _ = peer.machine.handle_probe(via, &packet, Instant::now());
        } else {
            let _ = self.deliver.try_send(Received {
                peer: sender,
                payload: packet,
                via,
            });
        }
    }
}
