//! Connects the path logic to the real world: one UDP socket for IPv4 and one for IPv6, one
//! relay connection, any number of peers.
//!
//! Everything that arrives on a socket is sorted like this:
//!
//! | Packet | Goes to |
//! |---|---|
//! | STUN cookie at bytes 4-7, from our STUN server | address discovery |
//! | starts with `MNP1` | the sender's path machine, which checks the tag |
//! | anything else, from an address a peer has proven | the application |
//! | anything else | dropped |
//!
//! It also tells every peer, over the relay, where this device can be reached, and notices
//! when the computer comes into another network or wakes up.

use std::{
    collections::HashMap,
    fmt,
    future::pending,
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    ops::RangeInclusive,
    sync::{
        Arc, Weak,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant, SystemTime},
};

use meshnet_tls::ClientTls;
use socket2::{Domain, Protocol, SockRef, Socket, Type};
use tokio::{
    net::UdpSocket,
    sync::{Notify, mpsc, oneshot, watch},
    task::spawn_blocking,
    time::{self, sleep, sleep_until},
};
use tokio_tungstenite::tungstenite::Bytes;

use crate::{
    addresses::{self, AddressRules, Known},
    identity::{Identity, PeerId},
    path::{PathConfig, PathMachine, PathStatus, Route, first_sequence},
    probe::{self, ProbeKey},
    relay_client::{self, Event, RelayProblem},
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
/// After asking in vain for this long, the last answer is no longer believed.
const STUN_PATIENCE: Duration = Duration::from_secs(60);
/// How often to look whether the computer is on another network. Costs microseconds.
const NETWORK_CHECK: Duration = Duration::from_secs(1);
/// How often to ask for the addresses of all cards, which takes longer.
const CARDS_CHECK: Duration = Duration::from_secs(30);
/// If the clock on the wall is this far ahead of ours, or we are this late, the computer slept.
const SLEPT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone)]
pub struct RelayConfig {
    /// `host:port`
    pub address: String,
    /// Must match the name the relay was started with.
    pub name: String,
    /// How to recognise the relay.
    pub tls: ClientTls,
}

#[derive(Debug, Clone)]
pub struct EndpointConfig {
    /// With "any address", `0.0.0.0` or `::`, both IPv4 and IPv6 are used, if the system has
    /// both, and if possible with the same port. Otherwise only this one address.
    pub bind: SocketAddr,
    pub identity: Identity,
    pub stun_server: Option<SocketAddr>,
    pub relay: Option<RelayConfig>,
    pub path: PathConfig,
    /// Addresses that must never be used to reach a peer: they are not offered,
    /// not accepted, and packets from them are dropped. List everything that is
    /// routed *into* the VPN, or the tunnel could end up inside itself. Both
    /// ends of a range must be IPv4, or both IPv6. [`Excluder`] changes it later.
    pub exclude: Vec<RangeInclusive<IpAddr>>,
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
    RemovePeer(PeerId, oneshot::Sender<()>),
    Exclude(Vec<RangeInclusive<IpAddr>>, oneshot::Sender<()>),
    SetForwarded(Option<SocketAddr>),
    Send(PeerId, Bytes),
}

/// Lives as long as the peer it belongs to. Payloads waiting in the queue hold a
/// weak link to it, so they die with the peer.
type Membership = Arc<()>;

/// Payloads lost inside the endpoint. Losses on the network are not known here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Dropped {
    /// Accepted by [`Endpoint::send`], but there was no path, or it was too slow.
    pub outgoing: u64,
    /// Arrived, but [`Endpoint::recv`] was not called often enough.
    pub incoming: u64,
}

#[derive(Default)]
struct DropCounters {
    outgoing: AtomicU64,
    incoming: AtomicU64,
}

/// Handle to the background task that owns the socket. Dropping it stops
/// everything.
pub struct Endpoint {
    local_address: SocketAddr,
    ipv4_port: Option<u16>,
    commands: mpsc::Sender<Command>,
    received: mpsc::Receiver<(Weak<()>, Received)>,
    public_address: watch::Receiver<Option<SocketAddr>>,
    offered_addresses: watch::Receiver<Vec<SocketAddr>>,
    relay_problem: watch::Receiver<Option<RelayProblem>>,
    drops: Arc<DropCounters>,
}

/// Changes [`EndpointConfig::exclude`] while the endpoint runs. It does not keep the
/// endpoint alive.
#[derive(Debug, Clone)]
pub struct Excluder(mpsc::WeakSender<Command>);

impl Excluder {
    /// Replaces the whole list. Once this returns, nothing is sent to an address on it, so
    /// a route into the VPN may be installed. Paths that led there use the relay.
    ///
    /// Waits, so call it from an ordinary thread, not from async code.
    pub fn set(&self, exclude: Vec<RangeInclusive<IpAddr>>) -> Result<(), SendError> {
        let commands = self.0.upgrade().ok_or(SendError::Closed)?;
        let (done, excluded) = oneshot::channel();
        commands
            .blocking_send(Command::Exclude(exclude, done))
            .map_err(|_| SendError::Closed)?;
        drop(commands);
        excluded.blocking_recv().map_err(|_| SendError::Closed)
    }
}

/// For whoever asks the router to pass on a port to us. It does not keep the endpoint alive.
#[derive(Debug, Clone)]
pub struct Forwarded {
    commands: mpsc::WeakSender<Command>,
    port: u16,
}

impl Forwarded {
    /// The one of this computer that packets have to arrive at.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// From now on peers are told to try `address` too, or not any more. Like all addresses,
    /// it is only tried.
    pub async fn set(&self, address: Option<SocketAddr>) -> Result<(), SendError> {
        let commands = self.commands.upgrade().ok_or(SendError::Closed)?;
        let sent = commands.send(Command::SetForwarded(address)).await;
        sent.map_err(|_| SendError::Closed)
    }
}

impl Endpoint {
    /// Must be called inside a Tokio runtime.
    pub async fn bind(config: EndpointConfig) -> io::Result<Self> {
        let sockets = Sockets::open(config.bind)?;
        let bound = sockets.addresses()?;
        let same_family = |address: &&SocketAddr| address.is_ipv4() == config.bind.is_ipv4();
        let local_address = *bound.iter().find(same_family).expect("it has been opened");
        let ipv4_port = bound.iter().find(|a| a.is_ipv4()).map(SocketAddr::port);
        let (commands, command_queue) = mpsc::channel(QUEUE);
        let (deliver, received) = mpsc::channel(QUEUE);
        let (public_sender, public_address) = watch::channel(None);
        let (offered_sender, offered_addresses) = watch::channel(Vec::new());
        let (relay_queue, relay_outgoing) = mpsc::channel(QUEUE);
        let (relay_sender, relay_events) = mpsc::channel(QUEUE);
        let (problem_sender, relay_problem) = watch::channel(None);
        let drops = Arc::<DropCounters>::default();
        let relay_doubts = Arc::<Notify>::default();
        let (card_sender, card_news) = mpsc::channel(1);
        if let Some(relay) = config.relay {
            tokio::spawn(relay_client::run(
                relay,
                config.identity.clone(),
                relay_outgoing,
                relay_sender.clone(),
                problem_sender,
                Arc::clone(&relay_doubts),
            ));
        }
        let driver = Driver {
            sockets,
            local: config.identity.id(),
            path_config: config.path,
            peers: HashMap::new(),
            stun: config.stun_server.map(|server| StunClient {
                server: stun::plain(server),
                transaction: crate::random(),
                next: now(),
                unanswered_since: None,
            }),
            public_address: public_sender,
            forwarded: None,
            rules: AddressRules {
                bound,
                exclude: config.exclude,
            },
            offered_addresses: offered_sender,
            outward: None,
            cards: Vec::new(),
            card_sender,
            next_network_check: now(),
            next_cards_check: now(),
            last_check: (now(), SystemTime::now()),
            deliver,
            relay_queue,
            relay_doubts,
            relay_connected: false,
            relay_address: None,
            _relay_sender: relay_sender,
            drops: Arc::clone(&drops),
        };
        tokio::spawn(driver.run(command_queue, relay_events, card_news));
        Ok(Self {
            local_address,
            ipv4_port,
            commands,
            received,
            public_address,
            offered_addresses,
            relay_problem,
            drops,
        })
    }

    /// Of the socket for the family of [`EndpointConfig::bind`].
    pub fn local_address(&self) -> SocketAddr {
        self.local_address
    }

    /// `None` without IPv4. Routers pass on only its ports.
    pub fn forwarded(&self) -> Option<Forwarded> {
        let commands = self.commands.downgrade();
        self.ipv4_port.map(|port| Forwarded { commands, port })
    }

    pub fn excluder(&self) -> Excluder {
        Excluder(self.commands.downgrade())
    }

    /// Our address as the STUN server sees it. `None` until it answers, and again when it
    /// has not answered for a minute.
    pub fn public_address(&self) -> watch::Receiver<Option<SocketAddr>> {
        self.public_address.clone()
    }

    /// Where we tell our peers to try us: the public address, if known, and our
    /// own on the local network. Peers are told automatically.
    pub fn offered_addresses(&self) -> watch::Receiver<Vec<SocketAddr>> {
        self.offered_addresses.clone()
    }

    /// Why the last attempt to log in to the relay failed. `None` before the first
    /// failure and after every success.
    pub fn relay_problem(&self) -> Option<RelayProblem> {
        self.relay_problem.borrow().clone()
    }

    /// Starts looking for a path to `peer`. The returned watch always holds the
    /// latest route, reason and round trip. Adding a peer again starts it over,
    /// as if it had been removed first.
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
            last_answer: None,
        };
        let (sender, status) = watch::channel(initial);
        self.command(Command::AddPeer(peer, key, sender)).await?;
        Ok(status)
    }

    /// Forgets `peer`: no more probes to it, and its proven addresses mean
    /// nothing any more. The status watch closes.
    ///
    /// Once this returns, [`Self::recv`] never yields a payload from it, not even
    /// one that was already waiting. Payloads passed to [`Self::send`] before this
    /// call may still leave; later ones are discarded. Removing an unknown peer
    /// does nothing.
    pub async fn remove_peer(&self, peer: PeerId) -> Result<(), SendError> {
        let (done, removed) = oneshot::channel();
        self.command(Command::RemovePeer(peer, done)).await?;
        removed.await.map_err(|_| SendError::Closed)
    }

    /// Suggests a fixed address where `peer` might be reachable. Not needed for
    /// addresses the peer can discover itself; it sends those. Not used while the
    /// address is in [`EndpointConfig::exclude`].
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
        loop {
            let (membership, received) = self.received.recv().await?;
            if membership.strong_count() > 0 {
                return Some(received);
            }
        }
    }

    pub fn dropped(&self) -> Dropped {
        Dropped {
            outgoing: self.drops.outgoing.load(Relaxed),
            incoming: self.drops.incoming.load(Relaxed),
        }
    }

    async fn command(&self, command: Command) -> Result<(), SendError> {
        self.commands
            .send(command)
            .await
            .map_err(|_| SendError::Closed)
    }
}

/// One socket for each family, or only one. An IPv6 socket could carry IPv4 as well, but each
/// system does that in another way, and some not at all.
struct Sockets {
    ipv4: Option<UdpSocket>,
    ipv6: Option<UdpSocket>,
}

impl Sockets {
    fn open(bind: SocketAddr) -> io::Result<Self> {
        let asked_for = open_socket(bind)?;
        let port = asked_for.local_addr()?.port();
        let any: IpAddr = match bind {
            SocketAddr::V4(_) => Ipv6Addr::UNSPECIFIED.into(),
            SocketAddr::V6(_) => Ipv4Addr::UNSPECIFIED.into(),
        };
        // The system may have only one family, or another program may have the port there.
        let other = bind.ip().is_unspecified().then(|| {
            let same_port = open_socket((any, port).into());
            same_port.or_else(|_| open_socket((any, 0).into())).ok()
        });
        let other = other.flatten();
        Ok(match bind {
            SocketAddr::V4(_) => Self {
                ipv4: Some(asked_for),
                ipv6: other,
            },
            SocketAddr::V6(_) => Self {
                ipv4: other,
                ipv6: Some(asked_for),
            },
        })
    }

    fn addresses(&self) -> io::Result<Vec<SocketAddr>> {
        let all = [&self.ipv4, &self.ipv6].into_iter().flatten();
        all.map(UdpSocket::local_addr).collect()
    }

    fn send(&self, packet: &[u8], to: SocketAddr) -> io::Result<usize> {
        let socket = match to {
            SocketAddr::V4(_) => &self.ipv4,
            SocketAddr::V6(_) => &self.ipv6,
        };
        let socket = socket.as_ref().ok_or(io::ErrorKind::AddrNotAvailable)?;
        send_udp(socket, packet, to)
    }
}

/// Waits for ever without a socket.
async fn receive(socket: &Option<UdpSocket>, buffer: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
    match socket {
        Some(socket) => socket.recv_from(buffer).await,
        None => pending().await,
    }
}

fn open_socket(address: SocketAddr) -> io::Result<UdpSocket> {
    let domain = Domain::for_address(address);
    let socket = Socket::new(domain, Type::DGRAM, Some(Protocol::UDP))?;
    if address.is_ipv6() {
        socket.set_only_v6(true)?;
    }
    // Linux marks every packet "do not split", and counts on being told when one was too
    // large. Many firewalls drop that message. Then the small probes prove a path on which
    // every full packet is lost. Other systems, and WireGuard in Linux, let routers split.
    // Packets of IPv6 are never split on the way; there, larger probes must arrive.
    #[cfg(target_os = "linux")]
    if address.is_ipv4() {
        use rustix::net::sockopt::{Ipv4PathMtuDiscovery, set_ip_mtu_discover};
        set_ip_mtu_discover(&socket, Ipv4PathMtuDiscovery::DONT)?;
    }
    socket.set_nonblocking(true)?;
    socket.bind(&address.into())?;
    UdpSocket::from_std(socket.into())
}

/// By the runtime's clock, which a test can turn forward.
fn now() -> Instant {
    time::Instant::now().into_std()
}

struct StunClient {
    server: SocketAddr,
    transaction: stun::TransactionId,
    next: Instant,
    /// The first question since the last answer.
    unanswered_since: Option<Instant>,
}

struct Peer {
    machine: PathMachine,
    /// From [`Endpoint::add_candidate`], kept because they may be excluded only for now.
    fixed: Vec<SocketAddr>,
    status: watch::Sender<PathStatus>,
    membership: Membership,
}

struct Driver {
    sockets: Sockets,
    local: PeerId,
    path_config: PathConfig,
    peers: HashMap<PeerId, Peer>,
    stun: Option<StunClient>,
    public_address: watch::Sender<Option<SocketAddr>>,
    /// See [`Forwarded`].
    forwarded: Option<SocketAddr>,
    rules: AddressRules,
    offered_addresses: watch::Sender<Vec<SocketAddr>>,
    /// Our addresses on the cards that lead to the internet. `None` before the first look.
    outward: Option<Vec<IpAddr>>,
    /// Those on all cards.
    cards: Vec<IpAddr>,
    card_sender: mpsc::Sender<Vec<IpAddr>>,
    next_network_check: Instant,
    next_cards_check: Instant,
    /// The last check by our clock and by the one on the wall.
    last_check: (Instant, SystemTime),
    deliver: mpsc::Sender<(Weak<()>, Received)>,
    relay_queue: mpsc::Sender<Bytes>,
    /// Tells the relay client to look whether its connection still works.
    relay_doubts: Arc<Notify>,
    relay_connected: bool,
    /// Known after the first login.
    relay_address: Option<SocketAddr>,
    /// Keeps the event channel open when no relay is configured.
    _relay_sender: mpsc::Sender<Event>,
    drops: Arc<DropCounters>,
}

impl Driver {
    async fn run(
        mut self,
        mut commands: mpsc::Receiver<Command>,
        mut relay_events: mpsc::Receiver<Event>,
        mut card_news: mpsc::Receiver<Vec<IpAddr>>,
    ) {
        let [mut ipv4, mut ipv6] = [0, 1].map(|_| vec![0; 65_536]);
        loop {
            let deadline = self.do_timed_work();
            tokio::select! {
                command = commands.recv() => match command {
                    Some(command) => self.handle_command(command),
                    None => return,
                },
                Some(event) = relay_events.recv() => self.handle_relay(event),
                Some(cards) = card_news.recv() => {
                    self.cards = cards;
                    self.update_offer();
                }
                result = receive(&self.sockets.ipv4, &mut ipv4) => {
                    self.received(result, &ipv4).await;
                }
                result = receive(&self.sockets.ipv6, &mut ipv6) => {
                    self.received(result, &ipv6).await;
                }
                _ = sleep_until(deadline.into()) => {}
            }
        }
    }

    async fn received(&mut self, result: io::Result<(usize, SocketAddr)>, buffer: &[u8]) {
        match result {
            Ok((len, from)) => self.handle_udp(from, &buffer[..len]),
            // Windows reports "connection reset" here when an earlier
            // send reached a closed port. It says nothing about the
            // socket. The pause stops a lasting error from spinning.
            Err(error) if error.kind() == io::ErrorKind::ConnectionReset => {}
            Err(_) => sleep(Duration::from_millis(10)).await,
        }
    }

    /// Runs every due timer, sends what the machines want sent, publishes
    /// changes, and returns when it must run again.
    fn do_timed_work(&mut self) -> Instant {
        let now = now();
        if now >= self.next_network_check {
            self.next_network_check = now + NETWORK_CHECK;
            self.look_at_network(now);
        }
        let mut deadline = self.next_network_check;
        let mut forgotten = false;
        if let Some(client) = &mut self.stun {
            if now >= client.next {
                client.next = now + STUN_RETRY;
                let request = stun::Message::BindingRequest {
                    transaction: client.transaction,
                };
                let _ = self.sockets.send(&request.encode(), client.server);
                let since = *client.unanswered_since.get_or_insert(now);
                forgotten = now >= since + STUN_PATIENCE
                    && self
                        .public_address
                        .send_if_modified(|old| old.take().is_some());
            }
            deadline = deadline.min(client.next);
        }
        if forgotten {
            self.update_offer();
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
            self.transmit(&id, route, &packet);
        }
        deadline
    }

    /// Notices another network, and that the computer has slept. In both cases connections are
    /// dead without anybody saying so, and waiting for that to show would take half a minute.
    fn look_at_network(&mut self, now: Instant) {
        let (by_our_clock, on_the_wall) = self.last_check;
        self.last_check = (now, SystemTime::now());
        let passed = now - by_our_clock;
        // Somebody may have set it back.
        let on_the_wall = on_the_wall.elapsed().unwrap_or_default();
        // Our clock stands still during sleep on some systems and goes on on others.
        let slept = on_the_wall > passed + SLEPT || passed > NETWORK_CHECK + SLEPT;

        let mut moved = false;
        if self.rules.is_open() {
            let servers = [self.stun.as_ref().map(|c| c.server), self.relay_address];
            let outward = servers.into_iter().flatten();
            let outward = outward.filter_map(addresses::local_ip_towards);
            let outward: Vec<_> = outward
                .chain(addresses::ipv6_towards_the_internet())
                .collect();
            let changed = self.outward.as_ref() != Some(&outward);
            // Another way in addition is good news, and no reason to doubt the others.
            moved = self.outward.as_ref().is_some_and(|old| {
                let is_gone = |ip| !outward.contains(ip);
                old.iter().any(is_gone) || (old.is_empty() && !outward.is_empty())
            });
            self.outward = Some(outward);
            if changed || now >= self.next_cards_check {
                self.next_cards_check = now + CARDS_CHECK;
                let tell = self.card_sender.clone();
                spawn_blocking(move || {
                    let _ = tell.try_send(addresses::ipv4_of_cards());
                });
            }
        }
        if moved {
            // That was our address in the other network.
            self.public_address
                .send_if_modified(|old| old.take().is_some());
        }
        let has_news = self.update_offer();
        if moved || slept {
            for peer in self.peers.values_mut() {
                peer.machine.network_changed(now);
            }
            self.relay_doubts.notify_one();
        }
        if moved || slept || has_news {
            self.ask_stun_now();
        }
    }

    /// Works out where peers can try us, and tells them if that changed.
    fn update_offer(&mut self) -> bool {
        let offer = self.rules.offer(Known {
            observed: *self.public_address.borrow(),
            forwarded: self.forwarded,
            outward: self.outward.as_deref().unwrap_or_default(),
            cards: &self.cards,
        });
        let changed = *self.offered_addresses.borrow() != offer;
        if changed {
            for peer in self.peers.values_mut() {
                peer.machine.set_own_addresses(&offer, now());
            }
            self.offered_addresses.send_replace(offer);
        }
        changed
    }

    fn ask_stun_now(&mut self) {
        if let Some(client) = &mut self.stun {
            client.next = now();
            // What is still on its way may tell of another network.
            client.transaction = crate::random();
        }
    }

    fn handle_command(&mut self, command: Command) {
        let now = now();
        match command {
            Command::AddPeer(id, key, status) => {
                let mut machine =
                    PathMachine::new(self.path_config, self.local, id, key, first_sequence(), now);
                machine.set_relay_connected(self.relay_connected, now);
                machine.set_own_addresses(&self.offered_addresses.borrow(), now);
                let peer = Peer {
                    machine,
                    fixed: Vec::new(),
                    status,
                    membership: Membership::default(),
                };
                self.peers.insert(id, peer);
            }
            Command::RemovePeer(id, done) => {
                self.peers.remove(&id);
                let _ = done.send(());
            }
            Command::AddCandidate(id, address) => {
                let address = stun::plain(address);
                if let Some(peer) = self.peers.get_mut(&id) {
                    peer.fixed.push(address);
                    if !self.rules.excludes(address.ip()) {
                        peer.machine.add_candidate(address, now);
                    }
                }
            }
            Command::Exclude(exclude, done) => {
                self.rules.exclude = exclude;
                let usable = |address: SocketAddr| !self.rules.excludes(address.ip());
                for peer in self.peers.values_mut() {
                    peer.machine.retain_addresses(usable, now);
                    for &address in peer.fixed.iter().filter(|&&address| usable(address)) {
                        peer.machine.add_candidate(address, now);
                    }
                }
                self.update_offer();
                let _ = done.send(());
            }
            Command::SetForwarded(address) => {
                self.forwarded = address;
                self.update_offer();
            }
            Command::Send(id, payload) => {
                let Some(peer) = self.peers.get_mut(&id) else {
                    return;
                };
                peer.machine.note_payload(now);
                let route = peer.machine.route();
                if !self.transmit(&id, route, &payload) {
                    self.drops.outgoing.fetch_add(1, Relaxed);
                }
            }
        }
    }

    /// Returns whether the packet left. Nobody has to act on a failure: a lost
    /// packet is normal here, and lost probes are what moves the path.
    fn transmit(&self, peer: &PeerId, route: Route, packet: &[u8]) -> bool {
        match route {
            Route::Direct(address) => self.sockets.send(packet, address).is_ok(),
            Route::Relay => {
                self.relay_connected
                    && self
                        .relay_queue
                        .try_send(encode_datagram(peer, packet))
                        .is_ok()
            }
        }
    }

    fn handle_relay(&mut self, event: Event) {
        match event {
            Event::Datagram(source, packet) => self.handle_packet(source, Route::Relay, packet),
            Event::Connected(address) => {
                self.relay_address = Some(address);
                // Perhaps another card leads there.
                self.next_network_check = now();
                self.ask_stun_now();
                self.set_relay_connected(true);
            }
            Event::Disconnected => self.set_relay_connected(false),
        }
    }

    fn set_relay_connected(&mut self, connected: bool) {
        self.relay_connected = connected;
        for peer in self.peers.values_mut() {
            peer.machine.set_relay_connected(connected, now());
        }
    }

    fn handle_udp(&mut self, from: SocketAddr, packet: &[u8]) {
        if self.rules.excludes(from.ip()) {
            return;
        }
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
                client.next = now() + STUN_REFRESH;
                client.unanswered_since = None;
                let mapped = stun::plain(mapped);
                self.public_address
                    .send_if_modified(|old| old.replace(mapped) != Some(mapped));
                self.update_offer();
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
        let now = now();
        if addresses::looks_like_address_list(&packet) {
            let own = self.offered_addresses.borrow();
            let usable = |address| self.rules.allow(address) && !own.contains(&address);
            let _ = peer.machine.handle_addresses(via, &packet, usable, now);
        } else if probe::looks_like_probe(&packet) {
            let _ = peer.machine.handle_probe(via, &packet, now);
        } else {
            peer.machine.note_payload(now);
            let received = Received {
                peer: sender,
                payload: packet,
                via,
            };
            let membership = Arc::downgrade(&peer.membership);
            if self.deliver.try_send((membership, received)).is_err() {
                self.drops.incoming.fetch_add(1, Relaxed);
            }
        }
    }
}

/// Never put the relay, timers and control commands behind a UDP send. On macOS
/// we observed a socket with no more writable notifications. Even try_send_to
/// depends on that cached readiness. Try the nonblocking socket directly once
/// per packet so a later candidate still gets a chance.
fn send_udp(socket: &UdpSocket, packet: &[u8], address: SocketAddr) -> io::Result<usize> {
    SockRef::from(socket).send_to(packet, &address.into())
}

#[cfg(test)]
#[tokio::test]
async fn sending_needs_no_writable_notification() {
    let bind = "127.0.0.1:0".parse().unwrap();
    let receiver = open_socket(bind).unwrap();
    let sender = open_socket(bind).unwrap();
    // On this single-thread runtime no reactor turn has taken place since bind.
    send_udp(&sender, b"probe", receiver.local_addr().unwrap()).unwrap();
    let mut buffer = [0; 5];
    let (_, from) = time::timeout(Duration::from_secs(2), receiver.recv_from(&mut buffer))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(from, sender.local_addr().unwrap());
    assert_eq!(&buffer, b"probe");
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use rustix::net::sockopt::{Ipv4PathMtuDiscovery, ip_mtu_discover};

    use super::*;

    #[tokio::test]
    async fn packets_may_be_split_on_the_way() {
        for bind in ["127.0.0.1:0", "0.0.0.0:0", "[::]:0"] {
            let sockets = Sockets::open(bind.parse().unwrap()).unwrap();
            let setting = ip_mtu_discover(sockets.ipv4.as_ref().unwrap()).unwrap();
            assert_eq!(setting, Ipv4PathMtuDiscovery::DONT, "{bind}");
        }
    }
}
