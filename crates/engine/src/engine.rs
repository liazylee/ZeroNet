use std::{
    collections::HashMap,
    fmt,
    hash::{BuildHasher, Hasher, RandomState},
    net::{IpAddr, SocketAddr},
    time::{Duration, Instant},
};

use meshnet_connectivity::{PeerId, ProbeKey};
use meshnet_policy::{Decision, DeviceId, Firewall, NetworkId, Packet, Peers, Rule, RuleId};
use meshnet_tunnel::{
    Datagram, IpNet, PeerConfig, PeerStats, PrivateKey, PublicKey, ReceiveError, Tunnel,
};

use crate::{
    Config, ConfigError, Counters, DropReason, Entry, Problem,
    config::{Peer, RuleEntry},
    keys::{PublicKeys, probe_key},
};

/// An engine serves one network, so the firewall's network number is always the same.
const NETWORK: NetworkId = NetworkId(1);

/// A conversation silent for this long must be started again by the side that may.
const FLOW_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const MAX_FLOWS: usize = 100_000;

/// Each peer gets its first handshake somewhere in this time after being added.
const FIRST_CONNECT_WITHIN: Duration = Duration::from_secs(2);
/// After that, a peer without a session is tried again after this long, plus a random part
/// of [`RECHECK_SPREAD`] so that devices do not all call at the same moment.
const RECHECK_AFTER: Duration = Duration::from_secs(30);
const RECHECK_SPREAD: Duration = Duration::from_secs(30);
/// Never start two handshakes with one peer faster than this. boringtun remembers only
/// its last two messages, and forgets one for each that arrives from the peer. If both
/// sides send two at the same moment, both forget everything, refuse each other's answers
/// and have no session, without noticing.
const HANDSHAKE_GAP: Duration = Duration::from_secs(1);
/// A peer whose handshakes we refuse as too old tries again about this often. More calls
/// back than that would only help somebody who plays us a recording.
const CALL_BACK_GAP: Duration = Duration::from_secs(5);
/// The first byte of a WireGuard message that starts a handshake.
const HANDSHAKE_START: u8 = 1;

/// Decides about every packet that enters or leaves this device.
///
/// Every method that needs the time takes it as `now`. The exception is the tunnel library
/// inside, which reads the system clock itself.
pub struct Engine {
    config: Config,
    path_id: PeerId,
    tunnel: Tunnel,
    firewall: Firewall,
    peers: HashMap<PublicKey, PeerState>,
    rules: Vec<(RuleId, RuleEntry)>,
    next_rule: u64,
    counters: Counters,
}

struct PeerState {
    peer: Peer,
    /// When to make sure that we have a session with this peer.
    next_check: Instant,
    /// When a handshake was last started, by whatever cause.
    last_handshake: Option<Instant>,
}

/// What to do after a datagram arrived. Send `to_network` even if the datagram was dropped.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[must_use]
pub struct Output {
    /// A packet for the virtual card.
    pub to_tun: Option<Vec<u8>>,
    /// Datagrams to send, in order.
    pub to_network: Vec<(PeerId, Vec<u8>)>,
    /// Why there is nothing for the card. `None` too if the datagram was only for the
    /// tunnel itself, such as a handshake.
    pub dropped: Option<DropReason>,
}

/// What the path finder must change: first remove, then add. A peer in both lists changed.
#[derive(Debug, Clone, Default)]
#[must_use]
pub struct PeerChanges {
    pub removed: Vec<PeerId>,
    pub added: Vec<AddedPeer>,
}

#[derive(Debug, Clone)]
pub struct AddedPeer {
    pub name: String,
    pub path_id: PeerId,
    pub probe_key: ProbeKey,
    pub static_addresses: Vec<SocketAddr>,
}

impl Engine {
    /// `path_id` is the public half of this device's path key. The secret half is not
    /// needed here.
    pub fn new(
        config: Config,
        tunnel_key: PrivateKey,
        path_id: PeerId,
        now: Instant,
    ) -> Result<(Self, PeerChanges), ConfigError> {
        let mut firewall = Firewall::new(FLOW_TIMEOUT, MAX_FLOWS);
        firewall
            .add_member(NETWORK, config.device.id, config.device.address)
            .expect("the first member cannot clash");
        let mut engine = Self {
            // Start as a device that knows nobody; applying the rest adds the peers.
            config: Config {
                peers: Vec::new(),
                rules: Vec::new(),
                ..config.clone()
            },
            path_id,
            tunnel: Tunnel::new(tunnel_key),
            firewall,
            peers: HashMap::new(),
            rules: Vec::new(),
            next_rule: 1,
            counters: Counters::default(),
        };
        let changes = engine.apply(now, config)?;
        Ok((engine, changes))
    }

    /// Handles one packet read from the virtual card.
    ///
    /// `Ok(None)` means that the packet waits inside the tunnel for a handshake that is
    /// already under way.
    pub fn from_tun(
        &mut self,
        now: Instant,
        packet: &[u8],
    ) -> Result<Option<(PeerId, Vec<u8>)>, DropReason> {
        let judged = self.judge_outgoing(now, packet);
        self.counters.outgoing.count(&judged);
        judged?;
        let datagram = self.tunnel.send(packet).map_err(DropReason::Encrypt)?;
        Ok(datagram.and_then(|datagram| self.address(now, datagram)))
    }

    fn judge_outgoing(&mut self, now: Instant, bytes: &[u8]) -> Result<(), DropReason> {
        let packet = parse(bytes)?;
        // The tunnel's own answer, so the device we judge is the one it will encrypt for.
        let to = self
            .tunnel
            .owner_of(packet.destination.into())
            .and_then(|key| self.peers.get(&key))
            .ok_or(DropReason::WrongDestination(packet.destination))?
            .peer
            .id;
        self.check(now, self.config.device.id, to, &packet)
    }

    /// Handles one datagram from the network.
    ///
    /// `arrived_from` is the path identity it came in under. It says where to answer a
    /// sender who has not proved anything yet, and nothing else: who sent the datagram is
    /// decided by the tunnel key alone.
    pub fn from_network(&mut self, now: Instant, arrived_from: PeerId, datagram: &[u8]) -> Output {
        let received = match self
            .tunnel
            .receive(datagram, Some(cookie_address(arrived_from)))
        {
            Ok(received) => received,
            Err(error) => {
                let call = match &error {
                    ReceiveError::OldHandshake(key) => self.call_back(now, *key),
                    _ => None,
                };
                return Output {
                    to_network: call.into_iter().collect(),
                    dropped: Some(DropReason::Decrypt(error)),
                    ..Output::default()
                };
            }
        };
        let addressed_to = |id: PeerId| received.replies.into_iter().map(move |bytes| (id, bytes));

        let Some(key) = received.peer else {
            return Output {
                to_network: addressed_to(arrived_from).collect(),
                ..Output::default()
            };
        };
        let Some(PeerState { peer, .. }) = self.peers.get(&key) else {
            // The tunnel only knows peers that we added, so this does not happen.
            return Output {
                dropped: Some(DropReason::Decrypt(ReceiveError::UnknownPeer(key))),
                ..Output::default()
            };
        };
        let (from, path_id) = (peer.id, peer.path_id);
        if path_id != arrived_from {
            self.counters.arrived_under_other_peer += 1;
        }
        let mut output = Output {
            to_network: addressed_to(path_id).collect(),
            ..Output::default()
        };
        if let Some(packet) = received.packet {
            let judged = self.judge_incoming(now, from, &packet);
            self.counters.incoming.count(&judged);
            match judged {
                Ok(()) => output.to_tun = Some(packet),
                Err(reason) => output.dropped = Some(reason),
            }
        }
        output
    }

    /// `from` must be the sender that the tunnel proved.
    fn judge_incoming(
        &mut self,
        now: Instant,
        from: DeviceId,
        bytes: &[u8],
    ) -> Result<(), DropReason> {
        let packet = parse(bytes)?;
        let device = &self.config.device;
        let is_published = || {
            let mut own = device.publishes.iter();
            own.any(|prefix| prefix.contains(packet.destination))
        };
        if packet.destination != device.address && !is_published() {
            return Err(DropReason::WrongDestination(packet.destination));
        }
        self.check(now, from, self.config.device.id, &packet)
    }

    fn check(
        &mut self,
        now: Instant,
        from: DeviceId,
        to: DeviceId,
        packet: &Packet,
    ) -> Result<(), DropReason> {
        let peers = Peers {
            network: NETWORK,
            from,
            to,
        };
        match self.firewall.check(now, peers, packet) {
            Decision::Allow(_) | Decision::AllowReply(_) => Ok(()),
            Decision::Deny(reason) => Err(DropReason::Denied(reason)),
        }
    }

    /// Runs the timers and returns the datagrams they want sent: handshake retries, new
    /// session keys, and fresh attempts to reach peers without a session.
    pub fn tick(&mut self, now: Instant) -> Vec<(PeerId, Vec<u8>)> {
        let retries = self.tunnel.tick();
        let mut to_network: Vec<_> = retries
            .into_iter()
            .filter_map(|datagram| self.address(now, datagram))
            .collect();
        let due = self.peers.iter().filter(|(_, s)| s.next_check <= now);
        for key in due.map(|(key, _)| *key).collect::<Vec<_>>() {
            to_network.extend(self.connect(now, key));
        }
        to_network
    }

    /// Call this when a peer becomes reachable (again), to skip the wait for the next
    /// attempt. Returns a handshake to send, unless a session exists already. If one was
    /// sent a moment ago, the next [`tick`](Self::tick) after a short pause sends another.
    pub fn path_restored(&mut self, now: Instant, path_id: PeerId) -> Option<(PeerId, Vec<u8>)> {
        let (&key, _) = self
            .peers
            .iter()
            .find(|(_, state)| state.peer.path_id == path_id)?;
        self.connect(now, key)
    }

    /// Makes sure that we have a session with a peer, or are getting one.
    fn connect(&mut self, now: Instant, key: PublicKey) -> Option<(PeerId, Vec<u8>)> {
        let state = self.peers.get_mut(&key)?;
        if let Some(last) = state.last_handshake
            && now < last + HANDSHAKE_GAP
        {
            state.next_check = last + HANDSHAKE_GAP;
            return None;
        }
        state.next_check = now + RECHECK_AFTER + random_part_of(RECHECK_SPREAD);
        let datagram = self.tunnel.connect(&key)?;
        self.address(now, datagram)
    }

    /// A device that restarted with an earlier clock cannot start a session with us, but we
    /// can start one with it.
    fn call_back(&mut self, now: Instant, key: PublicKey) -> Option<(PeerId, Vec<u8>)> {
        let last = self.peers.get(&key)?.last_handshake;
        if last.is_some_and(|last| now < last + CALL_BACK_GAP) {
            return None;
        }
        let datagram = self.tunnel.call_back(&key)?;
        self.address(now, datagram)
    }

    /// Switches to a new configuration. If it is refused, nothing changes.
    ///
    /// A conversation goes on if both configurations allow it, and stops otherwise. A device
    /// that joins, or comes back with another key or address, starts from nothing.
    pub fn apply(&mut self, now: Instant, new: Config) -> Result<PeerChanges, ConfigError> {
        // Part 1: everything that can fail. Nothing is changed yet.
        self.config.check_same_device(&new)?;
        let mut changes = PeerChanges::default();
        let mut joining = Vec::new();
        for peer in &new.peers {
            let current = self.peers.get(&peer.tunnel_key).map(|state| &state.peer);
            let same_identity = current.is_some_and(|current| same_identity(current, peer));
            if !same_identity {
                joining.push(peer.clone());
            } else if current.is_some_and(|c| c.static_addresses == peer.static_addresses) {
                continue;
            } else {
                // Only the way there changed. That is the path finder's business.
                changes.removed.push(peer.path_id);
            }
            changes.added.push(AddedPeer {
                name: peer.name.clone(),
                path_id: peer.path_id,
                probe_key: self.check_keys(peer)?,
                static_addresses: peer.static_addresses.clone(),
            });
        }

        // Part 2: take away, but only after adding what may replace it.
        let leaving: Vec<Peer> = self
            .peers
            .values()
            .map(|state| &state.peer)
            .filter(|old| !new.peers.iter().any(|peer| same_identity(old, peer)))
            .cloned()
            .collect();
        // One rule list may serve every device; rules between others are not ours.
        let ours: Vec<RuleEntry> = new
            .rules
            .iter()
            .filter(|rule| involves(rule, new.device.id))
            .copied()
            .collect();
        let names_one_of =
            |rule: &RuleEntry, peers: &[Peer]| peers.iter().any(|peer| involves(rule, peer.id));
        let (kept, revoked): (Vec<_>, Vec<_>) = std::mem::take(&mut self.rules)
            .into_iter()
            .partition(|(_, rule)| ours.contains(rule) && !names_one_of(rule, &leaving));
        self.rules = kept;
        let added = ours
            .into_iter()
            .filter(|rule| !self.rules.iter().any(|(_, kept)| kept == rule));
        // The firewall closes each flow that no rule permits any more. So the new rules come
        // first, or a rule that only got wider would end the conversations under it. Those
        // about a device that joins come last: it must not find the flows of whoever had its
        // id until now.
        let (last, first): (Vec<_>, Vec<_>) = added.partition(|rule| names_one_of(rule, &joining));
        self.add_rules(first);
        let leaving_ids: Vec<DeviceId> = leaving.iter().map(|peer| peer.id).collect();
        let revoked_ids: Vec<RuleId> = revoked.iter().map(|(id, _)| *id).collect();
        self.firewall.remove(NETWORK, &leaving_ids, &revoked_ids);
        for peer in leaving {
            self.tunnel.remove_peer(&peer.tunnel_key);
            self.peers.remove(&peer.tunnel_key);
            changes.removed.push(peer.path_id);
        }
        // A network may move from one gateway to another, so first everybody lets go.
        for peer in &new.peers {
            if let Some(PeerState { peer: old, .. }) = self.peers.get_mut(&peer.tunnel_key)
                && old.publishes != peer.publishes
            {
                old.publishes.retain(|own| peer.publishes.contains(own));
                self.tunnel
                    .set_allowed_ips(&old.tunnel_key, &inner_addresses(old))
                    .expect("fewer than before");
            }
        }
        // Packets waiting for a handshake were judged by the old rules.
        for state in self.peers.values_mut() {
            let peer = &state.peer;
            if revoked.iter().any(|(_, rule)| involves(rule, peer.id))
                && self.tunnel.has_waiting(&peer.tunnel_key)
            {
                self.tunnel.remove_peer(&peer.tunnel_key);
                add_to_tunnel(&mut self.tunnel, peer);
                state.next_check = now;
                state.last_handshake = None;
            }
        }

        // Part 3: add.
        for peer in joining {
            self.firewall
                .add_member(NETWORK, peer.id, peer.address)
                .expect("a valid config has unique ids and addresses");
            add_to_tunnel(&mut self.tunnel, &peer);
            let next_check = now + random_part_of(FIRST_CONNECT_WITHIN);
            let state = PeerState {
                peer,
                next_check,
                last_handshake: None,
            };
            self.peers.insert(state.peer.tunnel_key, state);
        }
        self.add_rules(last);
        for peer in &new.peers {
            if let Some(state) = self.peers.get_mut(&peer.tunnel_key) {
                if state.peer.publishes != peer.publishes {
                    self.tunnel
                        .set_allowed_ips(&peer.tunnel_key, &inner_addresses(peer))
                        .expect("in a valid config no two devices publish the same");
                }
                // Also picks up what needs no action, such as a new name.
                state.peer = peer.clone();
            }
        }
        self.config = new;
        Ok(changes)
    }

    fn add_rules(&mut self, entries: Vec<RuleEntry>) {
        for entry in entries {
            let id = RuleId(self.next_rule);
            self.next_rule += 1;
            let rule = Rule::new(id, NETWORK, entry.source, entry.destination, entry.service)
                .expect("a valid config has no rule from a device to itself");
            self.firewall
                .add_rule(rule)
                .expect("a valid config has rules between members only");
            self.rules.push((id, entry));
        }
    }

    /// The checks that need our own keys, which the config does not contain.
    fn check_keys(&self, peer: &Peer) -> Result<ProbeKey, ConfigError> {
        let error = |problem| Entry::Peer(peer.name.clone()).error(problem);
        let ours = |field| {
            error(Problem::Duplicate {
                field,
                other: Entry::ThisDevice,
            })
        };
        if peer.tunnel_key == self.tunnel.public_key() {
            return Err(ours("tunnel key"));
        }
        if peer.path_id == self.path_id {
            return Err(ours("path id"));
        }
        let keys = PublicKeys {
            tunnel: peer.tunnel_key,
            path: peer.path_id,
        };
        probe_key(&self.tunnel, self.path_id, keys).ok_or_else(|| error(Problem::WeakTunnelKey))
    }

    /// The configuration in force.
    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn counters(&self) -> Counters {
        Counters {
            tunnel: self.tunnel.drops().clone(),
            ..self.counters.clone()
        }
    }

    /// Traffic and session state of one peer.
    pub fn peer_stats(&self, path_id: PeerId) -> Option<PeerStats> {
        let peer = self
            .config
            .peers
            .iter()
            .find(|peer| peer.path_id == path_id)?;
        self.tunnel.peer_stats(&peer.tunnel_key)
    }

    /// Replaces the tunnel's name for a peer by the path finder's.
    fn address(&mut self, now: Instant, datagram: Datagram) -> Option<(PeerId, Vec<u8>)> {
        let state = self.peers.get_mut(&datagram.peer)?;
        if datagram.bytes.first() == Some(&HANDSHAKE_START) {
            state.last_handshake = Some(now);
        }
        Some((state.peer.path_id, datagram.bytes))
    }
}

impl fmt::Debug for Engine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Engine")
            .field("device", &self.config.device.name)
            .field("peers", &self.peers.len())
            .field("rules", &self.rules.len())
            .finish_non_exhaustive()
    }
}

fn parse(bytes: &[u8]) -> Result<Packet, DropReason> {
    if bytes.first().is_some_and(|first| first >> 4 == 6) {
        return Err(DropReason::Ipv6);
    }
    Packet::parse(bytes).map_err(DropReason::Unparseable)
}

/// Whether two records describe one device with unchanged keys and address.
fn same_identity(a: &Peer, b: &Peer) -> bool {
    (a.id, a.tunnel_key, a.path_id, a.address) == (b.id, b.tunnel_key, b.path_id, b.address)
}

fn involves(rule: &RuleEntry, device: DeviceId) -> bool {
    rule.source == device || rule.destination.device() == device
}

/// Everything that is behind this peer, itself included.
fn inner_addresses(peer: &Peer) -> Vec<IpNet> {
    let own = IpAddr::V4(peer.address).into();
    let published = peer.publishes.iter().map(|prefix| prefix.net().into());
    std::iter::once(own).chain(published).collect()
}

fn add_to_tunnel(tunnel: &mut Tunnel, peer: &Peer) {
    let config = PeerConfig {
        public_key: peer.tunnel_key,
        allowed_ips: inner_addresses(peer),
        // The path finder's probes already keep routers awake, and `tick` replaces
        // sessions that ran out.
        keepalive_secs: None,
    };
    tunnel
        .add_peer(config)
        .expect("a valid config has unique keys and addresses");
}

/// When flooded with handshakes, the tunnel asks senders to prove that they receive at the
/// address they send from. Behind a relay the "address" is the path identity, so give the
/// tunnel something that is different for each.
fn cookie_address(path_id: PeerId) -> IpAddr {
    let (start, _) = path_id.0.split_first_chunk::<16>().expect("32 bytes");
    IpAddr::from(*start)
}

/// Good enough to spread work out; not for secrets.
fn random_part_of(spread: Duration) -> Duration {
    let random = RandomState::new().build_hasher().finish();
    spread.mul_f64(random as f64 / u64::MAX as f64)
}
