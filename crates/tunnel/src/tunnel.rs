use std::{collections::HashMap, net::IpAddr, sync::Arc, time::Duration};

use boringtun::{
    noise::{
        Packet, Tunn, TunnResult, errors::WireGuardError, handshake::parse_handshake_anon,
        rate_limiter::RateLimiter,
    },
    x25519,
};
use ipnet::IpNet;
use rand_core::{OsRng, RngCore};

use crate::{AddPeerError, PrivateKey, PublicKey, ReceiveError, SendError, packet};

/// How often to call [`Tunnel::tick`].
pub const TICK_INTERVAL: Duration = Duration::from_millis(250);

/// MTU to give the virtual network card: the smallest IPv6 allows, leaving ample room for
/// the 32 bytes added here plus outer headers on ordinary 1500-byte links.
pub const TUN_MTU: u16 = 1280;

/// Fits the largest possible IP packet (IPv6 header + 65535) plus tunnel overhead, so no
/// call into boringtun can hit its "destination buffer is too small" panic.
const BUFFER_LEN: usize = 40 + 65535 + 32;

/// Shared by all peers. Each handshake start is checked twice (once to learn who sent it,
/// once by that peer's session), so this allows about 100 a second.
const HANDSHAKE_CHECKS_PER_SECOND: u64 = 200;

/// The WireGuard spec retires a key before its message counter can wrap. boringtun does
/// not, and its replay window arithmetic overflows near the top.
const MAX_COUNTER: u64 = u64::MAX - (1 << 13);

const COOKIE_REPLY: u8 = 3;
const DATA: u8 = 4;

/// Encrypted bytes, and which peer they must reach.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Datagram {
    pub peer: PublicKey,
    pub bytes: Vec<u8>,
}

/// The outcome of a datagram that was accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Received {
    /// Who sent it, cryptographically verified. `None` only when an overloaded tunnel asks
    /// an unverified sender to prove its address first.
    pub peer: Option<PublicKey>,
    /// An IP packet for the operating system. Handshakes and keepalives carry none.
    pub packet: Option<Vec<u8>>,
    /// Datagrams to send, in order, back to wherever this one came from.
    pub replies: Vec<Vec<u8>>,
}

#[derive(Debug, Clone)]
pub struct PeerConfig {
    pub public_key: PublicKey,
    /// Inner addresses this peer owns: packets to them are encrypted for this peer, and
    /// packets from this peer are accepted only if they come from them.
    pub allowed_ips: Vec<IpNet>,
    /// Send something at least this often, in seconds, to keep a NAT mapping open.
    pub keepalive_secs: Option<u16>,
}

/// Inner IP packets and bytes, not counting handshakes, keepalives or overhead.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PeerStats {
    /// Accepted for sending, including any still waiting for the handshake.
    pub tx_packets: u64,
    pub tx_bytes: u64,
    /// Delivered after every check passed.
    pub rx_packets: u64,
    pub rx_bytes: u64,
    /// Age of the current session's handshake, or `None` if there is no usable session.
    pub handshake_age: Option<Duration>,
    /// The library stopped trying to reach this peer. The next packet sent to it,
    /// or [`Tunnel::connect`], tries again.
    pub gave_up: bool,
}

/// Dropped packets by reason. The first two are outgoing; the rest mirror [`ReceiveError`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Drops {
    pub invalid_outgoing: u64,
    pub no_route: u64,
    pub malformed: u64,
    pub unknown_peer: u64,
    pub no_session: u64,
    pub authentication: u64,
    pub replay: u64,
    pub under_load: u64,
    pub invalid_inner: u64,
    pub source_not_allowed: u64,
    pub internal: u64,
}

struct Peer {
    session: Tunn,
    /// Chosen by us, carried in every message sent to us after the handshake starts.
    index: u32,
    /// See [`Tunnel::has_waiting`]. boringtun does not tell.
    has_waiting: bool,
    stats: PeerStats,
}

/// One device's end of its encrypted tunnels to any number of peers.
pub struct Tunnel {
    private_key: PrivateKey,
    public_key: PublicKey,
    peers: HashMap<PublicKey, Peer>,
    by_index: HashMap<u32, PublicKey>,
    /// Longest prefix first, so the first match is the most specific.
    routes: Vec<(IpNet, PublicKey)>,
    limiter: Arc<RateLimiter>,
    buffer: Box<[u8]>,
    drops: Drops,
}

impl Tunnel {
    pub fn new(private_key: PrivateKey) -> Self {
        let public_key = private_key.public_key();
        Self {
            limiter: Arc::new(RateLimiter::new(
                &public_key.0.into(),
                HANDSHAKE_CHECKS_PER_SECOND,
            )),
            private_key,
            public_key,
            peers: HashMap::new(),
            by_index: HashMap::new(),
            routes: Vec::new(),
            buffer: vec![0; BUFFER_LEN].into(),
            drops: Drops::default(),
        }
    }

    pub fn public_key(&self) -> PublicKey {
        self.public_key
    }

    /// A secret shared with `peer` for a purpose other than the tunnel itself, named by
    /// `info`. Both sides must pass the same `info`. `None` if `peer` is not a usable key.
    pub fn derive_shared_key(&self, peer: &PublicKey, info: &[u8]) -> Option<[u8; 32]> {
        self.private_key.derive_shared_key(peer, info)
    }

    /// Two peers may own overlapping prefixes (the more specific one wins) but not the
    /// same prefix. On error nothing changes.
    pub fn add_peer(&mut self, config: PeerConfig) -> Result<(), AddPeerError> {
        let key = config.public_key;
        if self.peers.contains_key(&key) {
            return Err(AddPeerError::DuplicatePeer(key));
        }
        self.give_prefixes(key, &config.allowed_ips)?;

        // boringtun keeps the low 8 bits of the 32-bit index for itself.
        let index = loop {
            let candidate = OsRng.next_u32() >> 8;
            if !self.by_index.contains_key(&candidate) {
                break candidate;
            }
        };
        let session = Tunn::new(
            self.private_key.0.clone(),
            key.0.into(),
            None,
            config.keepalive_secs,
            index,
            Some(self.limiter.clone()),
        );
        self.by_index.insert(index, key);
        self.peers.insert(
            key,
            Peer {
                session,
                index,
                has_waiting: false,
                stats: PeerStats::default(),
            },
        );
        Ok(())
    }

    /// Replaces the inner addresses a peer owns. Its session goes on. On error nothing
    /// changes.
    pub fn set_allowed_ips(
        &mut self,
        key: &PublicKey,
        allowed_ips: &[IpNet],
    ) -> Result<(), AddPeerError> {
        if !self.peers.contains_key(key) {
            return Err(AddPeerError::UnknownPeer(*key));
        }
        self.give_prefixes(*key, allowed_ips)
    }

    /// From now on `key` owns exactly these.
    fn give_prefixes(&mut self, key: PublicKey, prefixes: &[IpNet]) -> Result<(), AddPeerError> {
        let prefixes: Vec<IpNet> = prefixes.iter().map(IpNet::trunc).collect();
        let taken = |(prefix, owner): &&(IpNet, _)| *owner != key && prefixes.contains(prefix);
        if let Some(&(prefix, owner)) = self.routes.iter().find(taken) {
            return Err(AddPeerError::PrefixInUse { prefix, owner });
        }
        self.routes.retain(|(_, owner)| *owner != key);
        self.routes.extend(prefixes.into_iter().map(|p| (p, key)));
        self.routes
            .sort_by_key(|(p, _)| std::cmp::Reverse(p.prefix_len()));
        Ok(())
    }

    /// The peer that packets to `address` are encrypted for, and the only one that packets
    /// from it are accepted from.
    pub fn owner_of(&self, address: IpAddr) -> Option<PublicKey> {
        owner_of(&self.routes, address)
    }

    /// Forgets a peer and its keys at once. Returns whether it was configured.
    pub fn remove_peer(&mut self, key: &PublicKey) -> bool {
        let Some(peer) = self.peers.remove(key) else {
            return false;
        };
        self.by_index.remove(&peer.index);
        self.routes.retain(|(_, owner)| owner != key);
        true
    }

    /// Starts a handshake without waiting for a packet to send, also with a peer that
    /// was given up on. If one is already under way, its first message is sent again.
    ///
    /// Returns `None` if there is nothing to do: a session exists, or no such peer.
    pub fn connect(&mut self, key: &PublicKey) -> Option<Datagram> {
        let session = &self.peers.get(key)?.session;
        if session.time_since_last_handshake().is_some() {
            return None;
        }
        self.call_back(key)
    }

    /// Starts a handshake although there may be a session, because the peer seems to have
    /// lost its half: see [`ReceiveError::OldHandshake`]. A peer that is really there
    /// answers, and a recording cannot. The old session stays until then.
    pub fn call_back(&mut self, key: &PublicKey) -> Option<Datagram> {
        let session = &mut self.peers.get_mut(key)?.session;
        match session.format_handshake_initiation(&mut self.buffer, true) {
            TunnResult::WriteToNetwork(bytes) => Some(Datagram {
                peer: *key,
                bytes: bytes.to_vec(),
            }),
            _ => None,
        }
    }

    /// Encrypts an IP packet for whichever peer owns its destination.
    ///
    /// Without a session yet, the packet is queued (up to 256 per peer) and the result is
    /// the handshake to send, or `None` if one is already under way. Queued packets come
    /// out of [`receive`](Self::receive) once the peer answers.
    pub fn send(&mut self, packet: &[u8]) -> Result<Option<Datagram>, SendError> {
        self.encrypt(packet).inspect_err(|error| {
            *match error {
                SendError::InvalidPacket => &mut self.drops.invalid_outgoing,
                SendError::NoRoute { .. } => &mut self.drops.no_route,
                SendError::Internal => &mut self.drops.internal,
            } += 1;
        })
    }

    fn encrypt(&mut self, packet: &[u8]) -> Result<Option<Datagram>, SendError> {
        let packet = packet::parse(packet).ok_or(SendError::InvalidPacket)?;
        let destination = packet.destination;
        let (key, peer) = owner_of(&self.routes, destination)
            .and_then(|key| Some((key, self.peers.get_mut(&key)?)))
            .ok_or(SendError::NoRoute { destination })?;

        let result = peer.session.encapsulate(packet.bytes, &mut self.buffer);
        // Whatever else boringtun returns, it has put the packet into its queue. A packet
        // that goes out at once says nothing about others that wait there.
        let went_out = matches!(&result, TunnResult::WriteToNetwork(b) if b[0] == DATA);
        peer.has_waiting |= !went_out;
        let bytes = match result {
            TunnResult::WriteToNetwork(bytes) => Some(bytes.to_vec()),
            TunnResult::Done => None,
            _ => return Err(SendError::Internal),
        };
        peer.stats.tx_packets += 1;
        peer.stats.tx_bytes += packet.bytes.len() as u64;
        Ok(bytes.map(|bytes| Datagram { peer: key, bytes }))
    }

    /// Authenticates and decrypts one datagram from the network.
    ///
    /// `from` is never used to decide who the sender is. It only lets an overloaded tunnel
    /// ask that address to prove itself; pass `None` if there is no address, such as
    /// behind a relay, and handshakes are simply dropped during overload.
    pub fn receive(
        &mut self,
        datagram: &[u8],
        from: Option<IpAddr>,
    ) -> Result<Received, ReceiveError> {
        self.decrypt(datagram, from).inspect_err(|error| {
            *match error {
                ReceiveError::Malformed => &mut self.drops.malformed,
                ReceiveError::UnknownPeer(_) => &mut self.drops.unknown_peer,
                ReceiveError::NoSession => &mut self.drops.no_session,
                ReceiveError::Authentication => &mut self.drops.authentication,
                ReceiveError::Replay | ReceiveError::OldHandshake(_) => &mut self.drops.replay,
                ReceiveError::UnderLoad => &mut self.drops.under_load,
                ReceiveError::InvalidInner(_) => &mut self.drops.invalid_inner,
                ReceiveError::SourceNotAllowed { .. } => &mut self.drops.source_not_allowed,
                ReceiveError::Internal => &mut self.drops.internal,
            } += 1;
        })
    }

    fn decrypt(&mut self, datagram: &[u8], from: Option<IpAddr>) -> Result<Received, ReceiveError> {
        if datagram.len() > BUFFER_LEN {
            return Err(ReceiveError::Malformed);
        }
        // Step 1: whose message is this? A handshake start names its sender by (encrypted)
        // public key; everything later carries the index we gave that peer.
        let message = Tunn::parse_incoming_packet(datagram)?;
        let may_release_queue = matches!(
            message,
            Packet::HandshakeResponse(_) | Packet::PacketData(_)
        );
        let key = match message {
            Packet::HandshakeInit(_) => {
                match self.limiter.verify_packet(from, datagram, &mut self.buffer) {
                    Ok(Packet::HandshakeInit(init)) => {
                        let public = x25519::PublicKey::from(self.public_key.0);
                        let hello = parse_handshake_anon(&self.private_key.0, &public, &init)?;
                        PublicKey(hello.peer_static_public)
                    }
                    Err(TunnResult::WriteToNetwork(cookie)) => return Ok(cookie_reply(cookie)),
                    Err(TunnResult::Err(error)) => return Err(error.into()),
                    _ => return Err(ReceiveError::Internal),
                }
            }
            Packet::HandshakeResponse(m) => self.peer_at(m.receiver_idx)?,
            Packet::PacketCookieReply(m) => self.peer_at(m.receiver_idx)?,
            Packet::PacketData(m) => {
                if data_counter(datagram) >= MAX_COUNTER {
                    return Err(ReceiveError::Replay);
                }
                self.peer_at(m.receiver_idx)?
            }
        };
        let peer = self
            .peers
            .get_mut(&key)
            .ok_or(ReceiveError::UnknownPeer(key))?;

        // Step 2: authenticate and decrypt.
        let mut received = Received {
            peer: Some(key),
            packet: None,
            replies: Vec::new(),
        };
        match peer.session.decapsulate(from, datagram, &mut self.buffer) {
            TunnResult::Done => {}
            TunnResult::WriteToNetwork(bytes) if bytes[0] == COOKIE_REPLY => {
                return Ok(cookie_reply(bytes));
            }
            TunnResult::WriteToNetwork(bytes) => received.replies.push(bytes.to_vec()),
            TunnResult::WriteToTunnelV4(bytes, _) | TunnResult::WriteToTunnelV6(bytes, _) => {
                // Step 3: the peer is genuine, but is it using an address it owns?
                let packet = packet::parse(bytes).ok_or(ReceiveError::InvalidInner(key))?;
                let source_ip = packet.source;
                if owner_of(&self.routes, source_ip) != Some(key) {
                    return Err(ReceiveError::SourceNotAllowed {
                        peer: key,
                        source_ip,
                    });
                }
                peer.stats.rx_packets += 1;
                peer.stats.rx_bytes += packet.bytes.len() as u64;
                received.packet = Some(packet.bytes.to_vec());
            }
            // The outer message parsed in step 1, so this is about the decrypted contents.
            TunnResult::Err(WireGuardError::InvalidPacket) => {
                return Err(ReceiveError::InvalidInner(key));
            }
            TunnResult::Err(WireGuardError::WrongTai64nTimestamp) => {
                return Err(ReceiveError::OldHandshake(key));
            }
            TunnResult::Err(error) => return Err(error.into()),
        }

        // Step 4: the session works, so release packets that were waiting for it. An empty
        // datagram is how boringtun is asked for the next one.
        if may_release_queue {
            while let TunnResult::WriteToNetwork(bytes) =
                peer.session.decapsulate(None, &[], &mut self.buffer)
            {
                received.replies.push(bytes.to_vec());
            }
            peer.has_waiting = false;
        }
        Ok(received)
    }

    fn peer_at(&self, receiver_index: u32) -> Result<PublicKey, ReceiveError> {
        self.by_index
            .get(&(receiver_index >> 8))
            .copied()
            .ok_or(ReceiveError::NoSession)
    }

    /// Runs timers and returns what they want sent: handshake retries, new keys before the
    /// old ones expire, keepalives.
    pub fn tick(&mut self) -> Vec<Datagram> {
        self.limiter.reset_count();
        let mut out = Vec::new();
        for (&peer, state) in &mut self.peers {
            match state.session.update_timers(&mut self.buffer) {
                TunnResult::WriteToNetwork(bytes) => out.push(Datagram {
                    peer,
                    bytes: bytes.to_vec(),
                }),
                // Gave up, which `PeerStats` reports, and emptied the queue.
                TunnResult::Err(WireGuardError::ConnectionExpired) => state.has_waiting = false,
                _ => {}
            }
        }
        out
    }

    /// Whether packets for this peer may still wait inside for a handshake. A session does
    /// not rule that out: one that the peer started may count from our answer on, but only the
    /// peer's next message releases what waits. To throw the packets away, remove the peer.
    pub fn has_waiting(&self, key: &PublicKey) -> bool {
        self.peers.get(key).is_some_and(|peer| peer.has_waiting)
    }

    pub fn peer_stats(&self, key: &PublicKey) -> Option<PeerStats> {
        self.peers.get(key).map(|peer| PeerStats {
            handshake_age: peer.session.time_since_last_handshake(),
            gave_up: peer.session.is_expired(),
            ..peer.stats.clone()
        })
    }

    pub fn drops(&self) -> &Drops {
        &self.drops
    }
}

/// Longest-prefix match. A linear scan is plenty for the few hundred routes of a small mesh.
fn owner_of(routes: &[(IpNet, PublicKey)], address: IpAddr) -> Option<PublicKey> {
    routes
        .iter()
        .find(|(prefix, _)| prefix.contains(&address))
        .map(|&(_, owner)| owner)
}

fn cookie_reply(bytes: &[u8]) -> Received {
    Received {
        peer: None,
        packet: None,
        replies: vec![bytes.to_vec()],
    }
}

/// Bytes 8..16 of a data message, whose length parsing has already checked.
fn data_counter(datagram: &[u8]) -> u64 {
    u64::from_le_bytes(std::array::from_fn(|i| datagram[8 + i]))
}
