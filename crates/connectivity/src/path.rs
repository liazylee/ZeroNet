//! Decides which way packets to one peer should go. No sockets, no clock: the
//! caller passes in packets and the time, and collects what to send. That makes
//! ten minutes of bad network testable in milliseconds.
//!
//! ```text
//!              several good probes in a row
//!   +-------+ -----------------------------> +--------+
//!   | relay |                                | direct |
//!   +-------+ <----------------------------- +--------+
//!     start        no answer for 2 seconds
//! ```
//!
//! While nothing comes through the relay, one good probe is enough to go up.

use std::{
    cmp::min,
    collections::VecDeque,
    fmt,
    net::SocketAddr,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use crate::{
    addresses::AddressList,
    identity::PeerId,
    probe::{Kind, Probe, ProbeKey, Rejected, ReplayWindow, TransactionId},
};

/// Upper bound on addresses tried per peer, not counting those that are only on
/// the peer's list. The list is bounded by itself.
const MAX_CANDIDATES: usize = 16;
/// Limits how much probing a peer can aim at others by listing ever new
/// addresses: this many at once, then one more per interval.
const NEW_ADDRESS_BURST: u32 = 16;
const NEW_ADDRESS_INTERVAL: Duration = Duration::from_secs(5);
/// However often the peer's list changes, ours is not repeated faster.
const LIST_REPLY_GAP: Duration = Duration::from_secs(1);
/// An address that only a ping or an answer taught us is dropped when neither has come from
/// there for this long. The one that answered last stays: without the relay, nothing may bring
/// it back. A false sending address never answers.
const LEARNED_LIFETIME: Duration = Duration::from_secs(180);
/// Pings that look recorded are answered at most this often, for each address.
const DOUBTFUL_PONG_GAP: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Route {
    Relay,
    Direct(SocketAddr),
}

impl fmt::Display for Route {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Relay => f.write_str("relay"),
            Self::Direct(address) => write!(f, "direct {address}"),
        }
    }
}

/// Why the current route was chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// The relay is where every path begins.
    Start,
    /// This many direct probes in a row were answered.
    DirectProven { probes: u32 },
    /// The direct path stopped answering.
    DirectSilent { for_: Duration },
    /// The direct address may not be used any more.
    DirectExcluded,
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Start => f.write_str("starting point"),
            Self::DirectProven { probes: 1 } => f.write_str("a direct probe was answered"),
            Self::DirectProven { probes } => write!(f, "{probes} direct probes in a row answered"),
            Self::DirectSilent { for_ } => {
                write!(f, "direct path silent for {} ms", for_.as_millis())
            }
            Self::DirectExcluded => {
                f.write_str("the direct address now lies behind the tunnel itself")
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PathStatus {
    pub route: Route,
    pub reason: Reason,
    /// Round trip on the current route, averaged over recent probes.
    pub rtt: Option<Duration>,
    /// Whether our own connection to the relay is up.
    pub relay_connected: bool,
    /// When the peer last answered a probe, on any route. The route alone does not say
    /// that the peer is still there.
    pub last_answer: Option<Instant>,
}

#[derive(Debug, Clone, Copy)]
pub struct PathConfig {
    /// Time between probes while they matter: searching, or using direct.
    pub fast_interval: Duration,
    /// Time between probes otherwise. Must stay well under 30 seconds, or
    /// routers forget the mapping the probes keep open.
    pub slow_interval: Duration,
    /// How long to search fast before settling into the slow interval.
    pub fast_window: Duration,
    /// A pong later than this counts as lost.
    pub probe_timeout: Duration,
    /// Give up on direct after this long without a good pong.
    pub direct_timeout: Duration,
    /// Good probes in a row needed to switch from a working relay to direct. Doubles after
    /// each short-lived direct period, up to eight times this value.
    pub promote_after: u32,
    /// A direct period at least this long clears that doubling.
    pub stable_after: Duration,
    /// Repeat our address list this often, in case one was lost.
    pub list_interval: Duration,
}

impl Default for PathConfig {
    fn default() -> Self {
        Self {
            fast_interval: Duration::from_millis(500),
            slow_interval: Duration::from_secs(5),
            fast_window: Duration::from_secs(10),
            probe_timeout: Duration::from_secs(1),
            direct_timeout: Duration::from_secs(2),
            promote_after: 5,
            stable_after: Duration::from_secs(60),
            list_interval: Duration::from_secs(10),
        }
    }
}

/// How we know an address. What is further down stays longer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Source {
    /// Only from the peer's list. Dropped when it leaves the list.
    Listed,
    /// The peer's probes came from there. See [`LEARNED_LIFETIME`].
    Learned,
    /// The program gave it to us. Stays.
    Given,
}

/// One way that might work, with its probe history.
#[derive(Debug)]
struct Candidate {
    route: Route,
    in_flight: Vec<(TransactionId, Instant)>,
    /// Good probes since the last lost one.
    streak: u32,
    last_pong: Option<Instant>,
    rtt: Option<Duration>,
    next_ping: Instant,
    fast_until: Instant,
    /// The peer proved, by a valid probe, that it uses this address.
    proven: bool,
    source: Source,
    /// When the peer was last heard here. For the relay also when we connected to it: the
    /// peer had no chance to be heard before.
    last_useful: Instant,
    /// Until then, pings from here that look recorded get no answer.
    next_doubtful_pong: Instant,
}

impl Candidate {
    fn new(route: Route, source: Source, now: Instant, config: &PathConfig) -> Self {
        Self {
            route,
            in_flight: Vec::new(),
            streak: 0,
            last_pong: None,
            rtt: None,
            next_ping: now,
            fast_until: now + config.fast_window,
            proven: false,
            source,
            last_useful: now,
            next_doubtful_pong: now,
        }
    }

    fn interval(&self, current: Route, now: Instant, config: &PathConfig) -> Duration {
        let searching = now < self.fast_until;
        let fast = match (self.route, current) {
            (Route::Relay, _) => searching && self.rtt.is_none(),
            (candidate, Route::Direct(_)) => candidate == current,
            (_, Route::Relay) => searching || self.streak > 0,
        };
        if fast {
            config.fast_interval
        } else {
            config.slow_interval
        }
    }
}

/// The path to one peer.
#[derive(Debug)]
pub struct PathMachine {
    config: PathConfig,
    local: PeerId,
    peer: PeerId,
    key: ProbeKey,
    /// `[0]` is always the relay; the rest are direct.
    candidates: Vec<Candidate>,
    current: Route,
    reason: Reason,
    direct_since: Instant,
    /// Doublings of `promote_after` earned by unstable direct paths.
    penalty: u32,
    relay_connected: bool,
    last_answer: Option<Instant>,
    next_sequence: u64,
    replay: ReplayWindow,
    /// Where the peer can try us; `None` until the driver says.
    own_addresses: Option<Vec<SocketAddr>>,
    next_list: Instant,
    last_list_sent: Option<Instant>,
    /// The newest list from the peer, and its sequence number.
    peer_addresses: Vec<SocketAddr>,
    peer_list_sequence: u64,
    /// The new-address allowance is used up to this moment.
    new_addresses_paid_until: Instant,
    outgoing: VecDeque<(Route, Vec<u8>)>,
}

impl PathMachine {
    /// `first_sequence` should be higher than any this device used with this peer before,
    /// including before a restart. Otherwise the peer listens only after its next own ping
    /// was answered. See [`first_sequence`].
    pub fn new(
        config: PathConfig,
        local: PeerId,
        peer: PeerId,
        key: ProbeKey,
        first_sequence: u64,
        now: Instant,
    ) -> Self {
        Self {
            candidates: vec![Candidate::new(Route::Relay, Source::Given, now, &config)],
            config,
            local,
            peer,
            key,
            current: Route::Relay,
            reason: Reason::Start,
            direct_since: now,
            penalty: 0,
            relay_connected: false,
            last_answer: None,
            next_sequence: first_sequence,
            replay: ReplayWindow::default(),
            own_addresses: None,
            next_list: now,
            last_list_sent: None,
            peer_addresses: Vec::new(),
            peer_list_sequence: 0,
            new_addresses_paid_until: now,
            outgoing: VecDeque::new(),
        }
    }

    /// Adds an address worth trying. It stays, unless too many are added.
    pub fn add_candidate(&mut self, address: SocketAddr, now: Instant) {
        self.add(address, Source::Given, now);
    }

    /// When full, the least recently useful one goes, and given ones go last.
    fn add(&mut self, address: SocketAddr, source: Source, now: Instant) {
        let route = Route::Direct(address);
        let known = self.candidates.iter().position(|c| c.route == route);
        if known.is_some_and(|i| self.candidates[i].source >= source) {
            return;
        }
        let known = known.map(|i| self.candidates.remove(i));
        let bounded = |candidate: &Candidate| candidate.source != Source::Listed;
        if self.candidates.iter().filter(|c| bounded(c)).count() > MAX_CANDIDATES {
            let stays = [Some(self.current), self.answered_last()];
            let evict = (1..self.candidates.len())
                .filter(|&i| bounded(&self.candidates[i]))
                .filter(|&i| !stays.contains(&Some(self.candidates[i].route)))
                .min_by_key(|&i| (self.candidates[i].source, self.candidates[i].last_useful))
                .expect("at most two of many candidates stay");
            self.candidates.swap_remove(evict);
        }
        let mut candidate =
            known.unwrap_or_else(|| Candidate::new(route, source, now, &self.config));
        candidate.source = source;
        self.candidates.push(candidate);
    }

    /// The direct route on which the peer last answered.
    fn answered_last(&self) -> Option<Route> {
        let direct = self.candidates[1..].iter();
        let last = direct.max_by_key(|candidate| candidate.last_pong)?;
        last.last_pong.map(|_| last.route)
    }

    /// Whether what we send to the relay is likely to arrive. Only the peer's probes tell
    /// whether it is connected as well. It sends one in every slow interval, and one may be
    /// lost.
    fn relay_works(&self, now: Instant) -> bool {
        let patience = self.config.slow_interval * 2 + self.config.probe_timeout;
        self.relay_connected && now < self.candidates[0].last_useful + patience
    }

    /// Drops learned addresses that have been useless for long. The peer may still name one
    /// on its list, and then it is as good as any other on it.
    fn forget_learned(&mut self, now: Instant) {
        let stays = self.answered_last();
        self.candidates.retain_mut(|candidate| {
            let Route::Direct(address) = candidate.route else {
                return true;
            };
            if candidate.source == Source::Learned
                && Some(candidate.route) != stays
                && now >= candidate.last_useful + LEARNED_LIFETIME
            {
                candidate.source = Source::Listed;
                return self.peer_addresses.contains(&address);
            }
            true
        });
    }

    /// Forgets every address that `usable` refuses. If the path led to one of them, it is
    /// the relay from now on. The peer's next list brings back what became usable again.
    pub fn retain_addresses(&mut self, usable: impl Fn(SocketAddr) -> bool) {
        let keep = |route: Route| match route {
            Route::Relay => true,
            Route::Direct(address) => usable(address),
        };
        self.candidates.retain(|candidate| keep(candidate.route));
        self.outgoing.retain(|(route, _)| keep(*route));
        if !keep(self.current) {
            self.current = Route::Relay;
            self.reason = Reason::DirectExcluded;
        }
    }

    /// Where the peer can try to reach us. Sent over the relay at once if it
    /// changed, again whenever the relay connects, and at intervals.
    pub fn set_own_addresses(&mut self, addresses: &[SocketAddr], now: Instant) {
        if self.own_addresses.as_deref() != Some(addresses) {
            self.own_addresses = Some(addresses.to_vec());
            self.next_list = now;
        }
    }

    pub fn set_relay_connected(&mut self, connected: bool, now: Instant) {
        self.relay_connected = connected;
        self.next_list = now;
        let relay = &mut self.candidates[0];
        relay.rtt = None;
        relay.in_flight.clear();
        relay.last_useful = now;
        relay.next_ping = now;
        relay.fast_until = now + self.config.fast_window;
    }

    /// Where payload should go right now.
    pub fn route(&self) -> Route {
        self.current
    }

    pub fn status(&self) -> PathStatus {
        let rtt = self
            .candidates
            .iter()
            .find(|c| c.route == self.current)
            .and_then(|c| c.rtt);
        PathStatus {
            route: self.current,
            reason: self.reason,
            rtt,
            relay_connected: self.relay_connected,
            last_answer: self.last_answer,
        }
    }

    /// Whether a valid probe from the peer has ever arrived from this address.
    /// Tells the driver whose payload it is holding; it does not prove that the
    /// payload is genuine, since a source address can be faked.
    pub fn has_proven(&self, address: SocketAddr) -> bool {
        self.candidates
            .iter()
            .any(|c| c.proven && c.route == Route::Direct(address))
    }

    /// Next packet to send, if any.
    pub fn poll_transmit(&mut self) -> Option<(Route, Vec<u8>)> {
        self.outgoing.pop_front()
    }

    /// When [`Self::handle_timeout`] must next be called.
    pub fn poll_timeout(&self) -> Instant {
        self.candidates
            .iter()
            .flat_map(|c| {
                let expiry = c
                    .in_flight
                    .first()
                    .map(|(_, sent)| *sent + self.config.probe_timeout);
                [Some(c.next_ping), expiry]
            })
            .flatten()
            .chain(self.direct_deadline())
            .chain(self.list_deadline())
            .min()
            .expect("the relay candidate always exists")
    }

    pub fn handle_timeout(&mut self, now: Instant) {
        for candidate in &mut self.candidates {
            let before = candidate.in_flight.len();
            candidate
                .in_flight
                .retain(|(_, sent)| now < *sent + self.config.probe_timeout);
            if candidate.in_flight.len() < before {
                candidate.streak = 0;
            }
        }
        if self
            .direct_deadline()
            .is_some_and(|deadline| now >= deadline)
        {
            self.fall_back(now);
        }
        // Only now: an address in use that has been silent for so long is no longer in use.
        self.forget_learned(now);
        for candidate in &mut self.candidates {
            if now < candidate.next_ping {
                continue;
            }
            candidate.next_ping = now + candidate.interval(self.current, now, &self.config);
            let ping = Probe {
                kind: Kind::Ping,
                sender: self.local,
                transaction: crate::random(),
                sequence: self.next_sequence,
            };
            self.next_sequence += 1;
            candidate.in_flight.push((ping.transaction, now));
            self.outgoing
                .push_back((candidate.route, ping.seal(&self.key, &self.peer)));
        }
        if self.list_deadline().is_some_and(|deadline| now >= deadline) {
            self.next_list = now + self.config.list_interval;
            self.last_list_sent = Some(now);
            let list = AddressList {
                sender: self.local,
                sequence: self.next_sequence,
                addresses: self.own_addresses.clone().unwrap_or_default(),
            };
            self.next_sequence += 1;
            self.outgoing
                .push_back((Route::Relay, list.seal(&self.key, &self.peer)));
        }
    }

    fn list_deadline(&self) -> Option<Instant> {
        (self.relay_connected && self.own_addresses.is_some()).then_some(self.next_list)
    }

    /// Takes the peer's address list. Listed addresses are only tried: the path
    /// moves to one when it answers our pings, like any other. Those refused by
    /// `usable` are skipped. A rejected list changes nothing.
    pub fn handle_addresses(
        &mut self,
        from: Route,
        packet: &[u8],
        usable: impl Fn(SocketAddr) -> bool,
        now: Instant,
    ) -> Result<(), Rejected> {
        if from != Route::Relay {
            return Err(Rejected::WrongRoute);
        }
        let list = AddressList::open(packet, &self.key, &self.local, &self.peer)?;
        // Unlike pings, only the newest list means anything.
        if list.sequence <= self.peer_list_sequence {
            return Err(Rejected::Replayed);
        }
        self.peer_list_sequence = list.sequence;
        if list.addresses != self.peer_addresses {
            // The peer started or moved, and may have missed our last list.
            if let Some(sent) = self.last_list_sent {
                self.next_list = min(self.next_list, sent + LIST_REPLY_GAP);
            }
            self.peer_addresses = list.addresses;
        }

        let addresses = &self.peer_addresses;
        self.candidates.retain(|c| match c.route {
            Route::Direct(address) if c.source == Source::Listed => addresses.contains(&address),
            _ => true,
        });
        for &address in addresses {
            let route = Route::Direct(address);
            if !usable(address) || self.candidates.iter().any(|c| c.route == route) {
                continue;
            }
            // Over the limit: a later repetition of the list tries again.
            let paid_until = self.new_addresses_paid_until.max(now) + NEW_ADDRESS_INTERVAL;
            if paid_until > now + NEW_ADDRESS_INTERVAL * NEW_ADDRESS_BURST {
                break;
            }
            self.new_addresses_paid_until = paid_until;
            let candidate = Candidate::new(route, Source::Listed, now, &self.config);
            self.candidates.push(candidate);
        }
        Ok(())
    }

    /// Takes a probe that arrived over `from`. Anything rejected leaves the
    /// machine exactly as it was, but a ping that looks recorded may get an answer.
    pub fn handle_probe(
        &mut self,
        from: Route,
        packet: &[u8],
        now: Instant,
    ) -> Result<Kind, Rejected> {
        let probe = Probe::open(packet, &self.key, &self.local, &self.peer)?;
        let kind = probe.kind;
        match kind {
            Kind::Ping => self.handle_ping(from, probe, now)?,
            Kind::Pong => self.handle_pong(from, probe, now)?,
        }
        Ok(kind)
    }

    /// A ping is answered, and tells us an address to try. It never switches
    /// the path: that takes answers to our own pings.
    fn handle_ping(&mut self, from: Route, ping: Probe, now: Instant) -> Result<(), Rejected> {
        if !self.replay.accept(ping.sequence) {
            // Perhaps the peer restarted with an earlier clock and does not listen to us
            // either: only a pong can tell it our number. If two devices refused each other
            // without a word, neither would ever hear a pong again.
            let known = self.candidates.iter_mut().find(|c| c.route == from);
            if let Some(candidate) = known.filter(|c| now >= c.next_doubtful_pong) {
                candidate.next_doubtful_pong = now + DOUBTFUL_PONG_GAP;
                self.answer(from, &ping);
            }
            return Err(Rejected::Replayed);
        }
        if let Route::Direct(address) = from {
            self.add(address, Source::Learned, now);
        }
        let on_relay = self.current == Route::Relay;
        if let Some(candidate) = self.candidates.iter_mut().find(|c| c.route == from) {
            candidate.proven = true;
            candidate.last_useful = now;
            if on_relay && from != Route::Relay {
                // It reached us, so our pings may get through now too.
                candidate.fast_until = now + self.config.fast_window;
                candidate.next_ping = min(candidate.next_ping, now + self.config.fast_interval);
            }
        }
        self.answer(from, &ping);
        Ok(())
    }

    fn answer(&mut self, from: Route, ping: &Probe) {
        let pong = Probe {
            kind: Kind::Pong,
            sender: self.local,
            transaction: ping.transaction,
            sequence: self.next_sequence,
        };
        self.outgoing
            .push_back((from, pong.seal(&self.key, &self.peer)));
    }

    fn handle_pong(&mut self, from: Route, pong: Probe, now: Instant) -> Result<(), Rejected> {
        let relay_works = self.relay_works(now);
        // The pong must come back from where the ping went, once, and in time.
        let candidate = self
            .candidates
            .iter_mut()
            .find(|c| c.route == from)
            .ok_or(Rejected::UnknownTransaction)?;
        let index = candidate
            .in_flight
            .iter()
            .position(|(id, sent)| {
                *id == pong.transaction && now < *sent + self.config.probe_timeout
            })
            .ok_or(Rejected::UnknownTransaction)?;
        let (_, sent) = candidate.in_flight.remove(index);
        catch_up(
            &mut self.replay,
            &mut self.peer_list_sequence,
            pong.sequence,
        );

        let sample = now - sent;
        candidate.rtt = Some(candidate.rtt.map_or(sample, |rtt| (rtt * 7 + sample) / 8));
        candidate.streak += 1;
        candidate.last_pong = Some(now);
        candidate.last_useful = now;
        candidate.proven = true;
        self.last_answer = Some(now);
        let streak = candidate.streak;

        if self.current == Route::Relay && from != Route::Relay {
            candidate.next_ping = min(candidate.next_ping, now + self.config.fast_interval);
            // If nothing arrives on this route, nothing is lost by moving.
            let enough = match relay_works {
                true => self.config.promote_after << self.penalty,
                false => 1,
            };
            if streak >= enough {
                self.current = from;
                self.reason = Reason::DirectProven { probes: streak };
                self.direct_since = now;
            }
        }
        if let Route::Direct(address) = from {
            // It answered, so keep it even if it leaves the peer's list.
            self.add(address, Source::Learned, now);
        }
        Ok(())
    }

    fn direct_deadline(&self) -> Option<Instant> {
        let current = self.candidates[1..]
            .iter()
            .find(|c| c.route == self.current)?;
        current.last_pong.map(|at| at + self.config.direct_timeout)
    }

    fn fall_back(&mut self, now: Instant) {
        let last_pong = self
            .direct_deadline()
            .map_or(now, |d| d - self.config.direct_timeout);
        let was_stable = now - self.direct_since >= self.config.stable_after;
        self.penalty = if was_stable {
            0
        } else {
            min(self.penalty + 1, 3)
        };
        self.current = Route::Relay;
        self.reason = Reason::DirectSilent {
            for_: now - last_pong,
        };
        for candidate in &mut self.candidates[1..] {
            candidate.streak = 0;
            candidate.in_flight.clear();
            candidate.next_ping = now;
            candidate.fast_until = now + self.config.fast_window;
        }
    }
}

/// A peer that restarted with an earlier clock counts from a lower number than before, so
/// everything it sends looks like a recording. A pong to our own random question cannot be
/// one. So if it says that the peer is far behind what we remember, we forget that. A
/// little behind is normal: pings can overtake a pong.
///
/// Numbers from before are then accepted once more. That is harmless and does not last: a
/// ping never moves the path, and the next pong puts the number right again.
fn catch_up(pings: &mut ReplayWindow, list: &mut u64, next: u64) {
    let far_behind = |highest: u64| highest.saturating_sub(next) >= ReplayWindow::WIDTH;
    if far_behind(pings.highest()) {
        *pings = ReplayWindow::starting_at(next);
    }
    if far_behind(*list) {
        *list = next.saturating_sub(1);
    }
}

/// A starting sequence that is higher after every restart, unless the system clock was set
/// back; see [`catch_up`] for that. Two devices' clocks are never compared.
pub fn first_sequence() -> u64 {
    let since_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    since_epoch.as_micros() as u64
}
