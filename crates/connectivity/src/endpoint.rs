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
//!
//! It also tells every peer, over the relay, where this device can be reached.

use std::{
    collections::HashMap,
    fmt, io,
    net::{IpAddr, SocketAddr},
    ops::RangeInclusive,
    sync::{
        Arc, Weak,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use meshnet_tls::ClientTls;
use socket2::SockRef;
use tokio::{
    net::UdpSocket,
    sync::{mpsc, oneshot, watch},
    time::{self, sleep, sleep_until},
};
use tokio_tungstenite::tungstenite::Bytes;

use crate::{
    addresses::{self, AddressRules},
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
/// How often to look whether our own local address changed.
const LOCAL_ADDRESS_CHECK: Duration = Duration::from_secs(5);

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

impl Endpoint {
    /// Must be called inside a Tokio runtime.
    pub async fn bind(config: EndpointConfig) -> io::Result<Self> {
        let socket = open_socket(config.bind).await?;
        let local_address = socket.local_addr()?;
        let (commands, command_queue) = mpsc::channel(QUEUE);
        let (deliver, received) = mpsc::channel(QUEUE);
        let (public_sender, public_address) = watch::channel(None);
        let (offered_sender, offered_addresses) = watch::channel(Vec::new());
        let (relay_queue, relay_outgoing) = mpsc::channel(QUEUE);
        let (relay_sender, relay_events) = mpsc::channel(QUEUE);
        let (problem_sender, relay_problem) = watch::channel(None);
        let drops = Arc::<DropCounters>::default();
        if let Some(relay) = config.relay {
            tokio::spawn(relay_client::run(
                relay,
                config.identity.clone(),
                relay_outgoing,
                relay_sender.clone(),
                problem_sender,
            ));
        }
        let driver = Driver {
            socket,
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
            rules: AddressRules {
                bound: local_address,
                exclude: config.exclude,
            },
            offered_addresses: offered_sender,
            next_address_check: now(),
            deliver,
            relay_queue,
            relay_connected: false,
            relay_address: None,
            _relay_sender: relay_sender,
            drops: Arc::clone(&drops),
        };
        tokio::spawn(driver.run(command_queue, relay_events));
        Ok(Self {
            local_address,
            commands,
            received,
            public_address,
            offered_addresses,
            relay_problem,
            drops,
        })
    }

    pub fn local_address(&self) -> SocketAddr {
        self.local_address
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

async fn open_socket(address: SocketAddr) -> io::Result<UdpSocket> {
    let socket = UdpSocket::bind(address).await?;
    // Linux marks every packet "do not split", and counts on being told when one was too
    // large. Many firewalls drop that message. Then the small probes prove a path on which
    // every full packet is lost. Other systems, and WireGuard in Linux, let routers split.
    // An IPv6 socket may carry IPv4 too. Packets of IPv6 itself are never split on the way.
    #[cfg(target_os = "linux")]
    {
        use rustix::net::sockopt::{Ipv4PathMtuDiscovery, set_ip_mtu_discover};
        set_ip_mtu_discover(&socket, Ipv4PathMtuDiscovery::DONT)?;
    }
    Ok(socket)
}

/// The opposite of [`stun::plain`]: the form in which an IPv6 socket takes the address of an
/// IPv4 receiver. Linux takes the plain one too.
fn as_sent(to: SocketAddr, socket: SocketAddr) -> SocketAddr {
    match to.ip() {
        IpAddr::V4(ip) if socket.is_ipv6() && cfg!(not(target_os = "linux")) => {
            (ip.to_ipv6_mapped(), to.port()).into()
        }
        _ => to,
    }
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
    socket: UdpSocket,
    local: PeerId,
    path_config: PathConfig,
    peers: HashMap<PeerId, Peer>,
    stun: Option<StunClient>,
    public_address: watch::Sender<Option<SocketAddr>>,
    rules: AddressRules,
    offered_addresses: watch::Sender<Vec<SocketAddr>>,
    next_address_check: Instant,
    deliver: mpsc::Sender<(Weak<()>, Received)>,
    relay_queue: mpsc::Sender<Bytes>,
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
    ) {
        let mut buffer = vec![0; 65_536];
        loop {
            let deadline = self.do_timed_work();
            tokio::select! {
                command = commands.recv() => match command {
                    Some(command) => self.handle_command(command),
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
    fn do_timed_work(&mut self) -> Instant {
        let now = now();
        if now >= self.next_address_check {
            self.next_address_check = now + LOCAL_ADDRESS_CHECK;
            if self.update_offer() {
                // On another network, the public address differs too.
                self.ask_stun_now();
            }
        }
        let mut deadline = self.next_address_check;
        let mut forgotten = false;
        if let Some(client) = &mut self.stun {
            if now >= client.next {
                client.next = now + STUN_RETRY;
                let request = stun::Message::BindingRequest {
                    transaction: client.transaction,
                };
                let server = as_sent(client.server, self.rules.bound);
                let _ = send_udp(&self.socket, &request.encode(), server);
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

    /// Works out where peers can try us, and tells them if that changed.
    fn update_offer(&mut self) -> bool {
        let servers = [self.stun.as_ref().map(|c| c.server), self.relay_address];
        let observed = *self.public_address.borrow();
        let offer = self.rules.offer(observed, servers.into_iter().flatten());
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
                    peer.machine.retain_addresses(usable);
                    for &address in peer.fixed.iter().filter(|&&address| usable(address)) {
                        peer.machine.add_candidate(address, now);
                    }
                }
                self.update_offer();
                let _ = done.send(());
            }
            Command::Send(id, payload) => {
                if let Some(route) = self.peers.get(&id).map(|peer| peer.machine.route())
                    && !self.transmit(&id, route, &payload)
                {
                    self.drops.outgoing.fetch_add(1, Relaxed);
                }
            }
        }
    }

    /// Returns whether the packet left. Nobody has to act on a failure: a lost
    /// packet is normal here, and lost probes are what moves the path.
    fn transmit(&self, peer: &PeerId, route: Route, packet: &[u8]) -> bool {
        match route {
            Route::Direct(address) => {
                let address = as_sent(address, self.rules.bound);
                send_udp(&self.socket, packet, address).is_ok()
            }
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
                self.update_offer();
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
        let from = stun::plain(from);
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
    let receiver = open_socket(bind).await.unwrap();
    let sender = open_socket(bind).await.unwrap();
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
        for bind in ["127.0.0.1:0", "[::1]:0", "[::]:0"] {
            let socket = open_socket(bind.parse().unwrap()).await.unwrap();
            let setting = ip_mtu_discover(&socket).unwrap();
            assert_eq!(setting, Ipv4PathMtuDiscovery::DONT, "{bind}");
        }
    }
}
