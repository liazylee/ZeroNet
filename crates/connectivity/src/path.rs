//! Decides which way packets to one peer should go. No sockets, no clock: the
//! caller passes in packets and the time, and collects what to send. That makes
//! ten minutes of bad network testable in milliseconds.
//!
//! ```text
//!              several good probes in a row
//!   +-------+ -----------------------------> +--------+
//!   | relay |                                | direct |
//!   +-------+ <----------------------------- +--------+
//!     start      no answer for 1.5 seconds
//! ```
//!
//! While nothing comes through the relay, one good probe is enough to go up. From one direct
//! address it moves straight to another that is clearly better, or that still answers when
//! the first does not.
//!
//! How often it asks depends on whether anybody is talking ([`PathMachine::note_payload`]).
//! A question without an answer is repeated soon in any case, so a quiet path is asked
//! seldom and still judged fast.

use std::{
    cmp::{max, min},
    collections::VecDeque,
    fmt,
    net::{IpAddr, SocketAddr},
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
const LIST_REPLY_GAP: Duration = Duration::from_millis(250);
/// A peer that is heard again after this long may have become reachable.
const LONG_SILENCE: Duration = Duration::from_secs(30);
/// What makes a round trip "about the same", besides a quarter of it: Wi-Fi alone varies so.
const ABOUT_THE_SAME: Duration = Duration::from_millis(10);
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
    /// Time between probes of an address that has just answered, until it is used.
    pub confirm_interval: Duration,
    /// Time between probes while they matter: searching, or using direct.
    pub fast_interval: Duration,
    /// Time between probes of what did not work so far, while somebody is talking.
    pub slow_interval: Duration,
    /// Time between probes while nobody is talking. Must stay well under 30 seconds, or
    /// routers forget the mapping the probes keep open.
    pub idle_interval: Duration,
    /// Time between probes of everything else, the relay too, while a direct path works.
    pub spare_interval: Duration,
    /// Nobody is talking when there was no payload for this long.
    pub idle_after: Duration,
    /// How long to search fast before settling into the slow interval.
    pub fast_window: Duration,
    /// A pong later than this counts as lost.
    pub probe_timeout: Duration,
    /// Give up on direct this long after the first ping that got no answer.
    pub direct_timeout: Duration,
    /// Good probes in a row needed to switch from a working relay to direct. Doubles for an
    /// address after each short time of using it, up to eight times this value.
    pub promote_after: u32,
    /// Using an address for at least this long clears that doubling.
    pub stable_after: Duration,
    /// Repeat our address list this often while we search, in case one was lost.
    pub list_interval: Duration,
    /// While nobody is talking, or a direct path works, that grows up to this.
    pub quiet_list_interval: Duration,
}

impl Default for PathConfig {
    fn default() -> Self {
        Self {
            confirm_interval: Duration::from_millis(100),
            fast_interval: Duration::from_millis(500),
            slow_interval: Duration::from_secs(5),
            idle_interval: Duration::from_secs(15),
            spare_interval: Duration::from_secs(30),
            idle_after: Duration::from_secs(10),
            fast_window: Duration::from_secs(10),
            probe_timeout: Duration::from_secs(1),
            direct_timeout: Duration::from_millis(1500),
            promote_after: 5,
            stable_after: Duration::from_secs(60),
            list_interval: Duration::from_secs(10),
            quiet_list_interval: Duration::from_secs(60),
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

#[derive(Debug)]
struct Question {
    transaction: TransactionId,
    sent: Instant,
    /// As large as a full packet.
    is_full: bool,
}

/// One way that might work, with its probe history.
#[derive(Debug)]
struct Candidate {
    route: Route,
    in_flight: Vec<Question>,
    /// Good probes since the last lost one.
    streak: u32,
    last_pong: Option<Instant>,
    /// The last one that showed that full packets get through. See [`Self::needs_full_pings`].
    last_proof: Option<Instant>,
    /// A full ping was lost, and none has been answered since.
    seems_narrow: bool,
    /// The first ping since the last pong.
    unanswered_since: Option<Instant>,
    rtt: Option<Duration>,
    last_ping: Option<Instant>,
    next_ping: Instant,
    /// Nothing that happens brings the next ping forward to before this.
    rests_until: Instant,
    fast_until: Instant,
    /// Doublings of `promote_after`, earned by not lasting.
    penalty: u32,
    /// The peer proved, by a valid probe, that it uses this address.
    proven: bool,
    source: Source,
    /// When the peer was last heard here.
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
            last_proof: None,
            seems_narrow: false,
            unanswered_since: None,
            rtt: None,
            last_ping: None,
            next_ping: now,
            rests_until: now,
            fast_until: now + config.fast_window,
            penalty: 0,
            proven: false,
            source,
            last_useful: now,
            next_doubtful_pong: now,
        }
    }

    /// Something has happened that may make this work, or not work any more.
    fn search_again(&mut self, now: Instant, config: &PathConfig) {
        self.streak = 0;
        self.in_flight.clear();
        self.next_ping = now;
        self.rests_until = now;
        self.fast_until = now + config.fast_window;
    }

    /// Asks at this time, if nothing else makes us ask sooner.
    fn hasten(&mut self, time: Instant) {
        self.next_ping = min(self.next_ping, max(time, self.rests_until));
    }

    /// Nobody splits IPv6 packets on the way, and the message that one was too large may get
    /// lost. Small pings would call a way good on which every full packet disappears.
    fn needs_full_pings(&self) -> bool {
        matches!(self.route, Route::Direct(address) if address.is_ipv6())
    }

    /// Whether the next ping has to be a full one. Who has not answered gets none, or we could be
    /// made to send large packets to others. The one in use is asked again from time to time
    /// while there is payload, as its way may have become another one.
    fn is_due_for_proof(&self, is_current: bool, is_idle: bool, config: &PathConfig) -> bool {
        let is_old = |proof| self.next_ping >= proof + config.spare_interval;
        self.needs_full_pings()
            && match is_current {
                true => !is_idle && self.last_proof.is_none_or(is_old),
                false => self.streak > 0,
            }
    }

    /// Good probes in a row that it needs.
    fn enough(&self, config: &PathConfig) -> u32 {
        config.promote_after << self.penalty
    }

    /// An address that did not last must work for some time, and not only often. Nor does one
    /// that answers now and then deserve a burst each time.
    fn confirm_interval(&self, now: Instant, config: &PathConfig) -> Duration {
        match self.penalty == 0 && !self.seems_narrow && now < self.fast_until {
            true => config.confirm_interval,
            false => config.fast_interval,
        }
    }

    /// Whether it was good enough for payload a moment ago.
    fn works(&self, now: Instant, config: &PathConfig) -> bool {
        let is_recent = |proof| now < proof + config.direct_timeout;
        self.streak > 0 && self.last_proof.is_some_and(is_recent)
    }

    /// Whether moving here from a working `other` is worth it. The two limits are apart, so
    /// that two about equal ones do not take turns.
    fn is_better_than(&self, other: &Self) -> bool {
        let (Route::Direct(to), Route::Direct(from)) = (self.route, other.route) else {
            return false;
        };
        let (Some(new), Some(old)) = (self.rtt, other.rtt) else {
            return false;
        };
        match kind_of_way(to) < kind_of_way(from) {
            true => new <= old + old / 4 + ABOUT_THE_SAME,
            false => new + ABOUT_THE_SAME < old - old / 4,
        }
    }
}

/// Less is better, if the round trip is about the same: in the same building nothing leaves
/// it, and with IPv6 no router has to remember a mapping.
fn kind_of_way(address: SocketAddr) -> u8 {
    match address.ip() {
        IpAddr::V4(ip) if ip.is_private() || ip.is_loopback() => 0,
        IpAddr::V6(ip) if ip.is_unique_local() || ip.is_loopback() => 0,
        IpAddr::V6(_) => 1,
        IpAddr::V4(_) => 2,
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
    current_since: Instant,
    /// Until then it is not the fault of a path when it breaks.
    no_blame_until: Instant,
    /// When payload last went to or came from the peer.
    last_payload: Instant,
    relay_connected: bool,
    last_answer: Option<Instant>,
    next_sequence: u64,
    replay: ReplayWindow,
    /// Where the peer can try us; `None` until the driver says.
    own_addresses: Option<Vec<SocketAddr>>,
    next_list: Instant,
    list_interval: Duration,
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
            list_interval: config.list_interval,
            config,
            local,
            peer,
            key,
            current: Route::Relay,
            reason: Reason::Start,
            current_since: now,
            no_blame_until: now,
            // A tunnel begins with a handshake.
            last_payload: now,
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

    /// Whether what we send to the relay is likely to arrive. Only the peer's answers tell
    /// whether it is connected as well. Two may be lost.
    fn relay_works(&self, now: Instant) -> bool {
        self.relay_connected && !self.relay_is_mute(now)
    }

    fn relay_is_mute(&self, now: Instant) -> bool {
        let patience = self.config.slow_interval * 2 + self.config.probe_timeout;
        let unanswered = self.candidates[0].unanswered_since;
        unanswered.is_some_and(|since| now >= since + patience)
    }

    fn is_idle(&self, now: Instant) -> bool {
        now >= self.last_payload + self.config.idle_after
    }

    /// Payload was sent to the peer, or came from it. While there is some, everything is
    /// watched more closely.
    pub fn note_payload(&mut self, now: Instant) {
        let was_idle = self.is_idle(now);
        self.last_payload = now;
        if was_idle {
            self.reschedule(now);
            if self.current == Route::Relay {
                self.hurry_list(now);
            }
        }
    }

    /// Who was asked seldom may now have to be asked often. To be called whenever something
    /// changes on which [`Self::interval`] depends.
    fn reschedule(&mut self, now: Instant) {
        for index in 0..self.candidates.len() {
            let wait = self.interval(&self.candidates[index], now);
            let candidate = &mut self.candidates[index];
            let due = candidate.last_ping.map_or(now, |last| last + wait);
            candidate.hasten(max(due, now));
        }
    }

    /// This device is on another network, or has slept: nothing that was known about the ways
    /// to the peer has to be true any more.
    pub fn network_changed(&mut self, now: Instant) {
        self.no_blame_until = now + self.config.fast_window;
        for candidate in &mut self.candidates {
            candidate.penalty = 0;
            candidate.seems_narrow = false;
            candidate.search_again(now, &self.config);
            if candidate.route != Route::Relay {
                candidate.rtt = None;
            }
        }
        self.send_list_now(now);
    }

    /// From one ping to the next.
    fn interval(&self, candidate: &Candidate, now: Instant) -> Duration {
        let config = &self.config;
        let is_idle = self.is_idle(now);
        let quiet = match is_idle {
            true => config.idle_interval,
            false => config.slow_interval,
        };
        let searching = now < candidate.fast_until;
        let waits = candidate.unanswered_since.is_some();
        let direct = self.current_candidate();
        match (candidate.route, direct) {
            (Route::Relay, _) if searching && candidate.rtt.is_none() => config.fast_interval,
            // However quiet it is: what does not answer is asked again soon. But not for ever, the
            // peer may be gone.
            (Route::Relay, _) if waits && !self.relay_is_mute(now) => config.probe_timeout,
            (Route::Relay, None) => quiet,
            (Route::Relay, Some(_)) => config.spare_interval,
            (route, Some(_)) if route == self.current => match is_idle && !waits {
                true => config.idle_interval,
                false => config.fast_interval,
            },
            (_, None) if candidate.streak > 0 => candidate.confirm_interval(now, config),
            (_, Some(direct))
                if (1..candidate.enough(config)).contains(&candidate.streak)
                    && candidate.is_better_than(direct) =>
            {
                candidate.confirm_interval(now, config)
            }
            _ if searching => config.fast_interval,
            (_, None) => quiet,
            (_, Some(_)) => config.spare_interval,
        }
    }

    /// The direct one in use, if any.
    fn current_candidate(&self) -> Option<&Candidate> {
        self.candidates[1..]
            .iter()
            .find(|c| c.route == self.current)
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
    pub fn retain_addresses(&mut self, usable: impl Fn(SocketAddr) -> bool, now: Instant) {
        let keep = |route: Route| match route {
            Route::Relay => true,
            Route::Direct(address) => usable(address),
        };
        self.candidates.retain(|candidate| keep(candidate.route));
        self.outgoing.retain(|(route, _)| keep(*route));
        if !keep(self.current) {
            self.move_to(Route::Relay, Reason::DirectExcluded, now);
        }
    }

    /// Where the peer can try to reach us. Sent over the relay at once if it
    /// changed, again whenever the relay connects, and at intervals.
    pub fn set_own_addresses(&mut self, addresses: &[SocketAddr], now: Instant) {
        if self.own_addresses.as_deref() != Some(addresses) {
            self.own_addresses = Some(addresses.to_vec());
            self.send_list_now(now);
        }
    }

    pub fn set_relay_connected(&mut self, connected: bool, now: Instant) {
        self.relay_connected = connected;
        self.send_list_now(now);
        let relay = &mut self.candidates[0];
        relay.rtt = None;
        relay.unanswered_since = None;
        relay.last_useful = now;
        relay.search_again(now, &self.config);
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
                    .map(|question| question.sent + self.config.probe_timeout);
                [Some(c.next_ping), expiry]
            })
            .flatten()
            .chain(self.direct_deadline())
            .chain(self.list_deadline())
            .min()
            .expect("the relay candidate always exists")
    }

    pub fn handle_timeout(&mut self, now: Instant) {
        let timeout = self.config.probe_timeout;
        for candidate in &mut self.candidates {
            let is_late = |question: &mut Question| now >= question.sent + timeout;
            let late = candidate.in_flight.extract_if(.., is_late);
            let (mut any, mut too_large) = (false, false);
            for question in late {
                any = true;
                too_large |= question.is_full;
            }
            if any {
                candidate.streak = 0;
            }
            candidate.seems_narrow |= too_large;
            if too_large && candidate.route != self.current && now >= candidate.fast_until {
                // That may stay so for days.
                candidate.rests_until = now + self.config.spare_interval;
                candidate.next_ping = max(candidate.next_ping, candidate.rests_until);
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
        for index in 0..self.candidates.len() {
            if now < self.candidates[index].next_ping {
                continue;
            }
            let ping = Probe {
                kind: Kind::Ping,
                sender: self.local,
                transaction: crate::random(),
                sequence: self.next_sequence,
            };
            self.next_sequence += 1;
            let is_idle = self.is_idle(now);
            let candidate = &self.candidates[index];
            let is_current = candidate.route == self.current;
            if is_current && candidate.unanswered_since.is_some() {
                self.look_around(now);
            }
            let candidate = &mut self.candidates[index];
            let is_full = candidate.is_due_for_proof(is_current, is_idle, &self.config);
            candidate.unanswered_since.get_or_insert(now);
            candidate.last_ping = Some(now);
            candidate.in_flight.push(Question {
                transaction: ping.transaction,
                sent: now,
                is_full,
            });
            let wait = self.interval(&self.candidates[index], now);
            let candidate = &mut self.candidates[index];
            candidate.next_ping = now + wait;
            let packet = match is_full {
                true => ping.seal_full_ping(&self.key, &self.peer),
                false => ping.seal(&self.key, &self.peer),
            };
            self.outgoing.push_back((candidate.route, packet));
        }
        if self.list_deadline().is_some_and(|deadline| now >= deadline) {
            self.next_list = now + self.list_interval;
            if self.current != Route::Relay || self.is_idle(now) {
                self.list_interval = min(self.list_interval * 2, self.config.quiet_list_interval);
            }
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

    /// Asks all others at once, so that it is known which of them work when the one in use
    /// turns out not to.
    fn look_around(&mut self, now: Instant) {
        let current = self.current;
        for other in self.candidates.iter_mut().filter(|c| c.route != current) {
            let soon = other.last_ping.map(|last| last + self.config.fast_interval);
            other.hasten(soon.map_or(now, |soon| max(soon, now)));
        }
    }

    fn send_list_now(&mut self, now: Instant) {
        self.next_list = now;
        self.list_interval = self.config.list_interval;
    }

    /// Repeats our list now, unless it was sent a moment ago.
    fn hurry_list(&mut self, now: Instant) {
        let soon = self.last_list_sent.map(|sent| sent + LIST_REPLY_GAP);
        self.next_list = min(self.next_list, soon.map_or(now, |soon| max(soon, now)));
        self.list_interval = self.config.list_interval;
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
            self.hurry_list(now);
            // If it has left the address in use, that one will not answer any more.
            if let Route::Direct(address) = self.current
                && self.peer_addresses.contains(&address)
                && !list.addresses.contains(&address)
                && let Some(current) = self.candidates.iter_mut().find(|c| c.route == self.current)
            {
                current.hasten(now);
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
        let is_new = !self.candidates.iter().any(|c| c.route == from);
        if let Route::Direct(address) = from {
            self.add(address, Source::Learned, now);
        }
        let on_relay = self.current == Route::Relay;
        for candidate in &mut self.candidates {
            if candidate.route == self.current && !on_relay && is_new {
                // Perhaps the peer has moved there, and is no longer where we send to.
                candidate.hasten(now);
            }
            if candidate.route != from {
                continue;
            }
            if on_relay && from != Route::Relay {
                // It reached us, so our pings may get through now too. The silence before it may
                // have been only the rest that both take from a narrow way.
                let was_away = now >= candidate.last_useful + LONG_SILENCE;
                if !candidate.proven || (was_away && !candidate.seems_narrow) {
                    candidate.fast_until = now + self.config.fast_window;
                }
                let gap = candidate.confirm_interval(now, &self.config);
                candidate.hasten(candidate.last_ping.map_or(now, |last| max(last + gap, now)));
            }
            candidate.proven = true;
            candidate.last_useful = now;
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
            .position(|question| {
                question.transaction == pong.transaction
                    && now < question.sent + self.config.probe_timeout
            })
            .ok_or(Rejected::UnknownTransaction)?;
        let Question { sent, is_full, .. } = candidate.in_flight.remove(index);
        catch_up(
            &mut self.replay,
            &mut self.peer_list_sequence,
            pong.sequence,
        );

        let sample = now - sent;
        // The first answers take longer: addresses are looked up, a radio wakes. And a long wait
        // behind our own traffic says little about the way.
        candidate.rtt = Some(match candidate.rtt {
            Some(rtt) if sample > rtt => (rtt * 7 + sample) / 8,
            Some(rtt) => (rtt + sample) / 2,
            None => sample,
        });
        candidate.streak += 1;
        candidate.last_pong = Some(now);
        if is_full || !candidate.needs_full_pings() {
            candidate.last_proof = Some(now);
            candidate.seems_narrow = false;
        }
        candidate.last_useful = now;
        candidate.proven = true;
        let waiting_since = candidate.unanswered_since.take();
        self.last_answer = Some(now);
        if from == Route::Relay && waiting_since.is_some_and(|since| since < sent) {
            // It did not hear our first question, so it may have missed our last list too.
            self.hurry_list(now);
        }
        if from != Route::Relay && from != self.current {
            self.consider(from, relay_works, now);
        }
        let index = self.candidates.iter().position(|c| c.route == from);
        let index = index.expect("it has just answered");
        let wait = self.interval(&self.candidates[index], now);
        let candidate = &mut self.candidates[index];
        candidate.next_ping = max(candidate.last_ping.map_or(now, |last| last + wait), now);
        if let Route::Direct(address) = from {
            // It answered, so keep it even if it leaves the peer's list.
            self.add(address, Source::Learned, now);
        }
        Ok(())
    }

    /// Moves to an address that has just answered, if that is enough and worth it.
    fn consider(&mut self, route: Route, relay_works: bool, now: Instant) {
        let Some(candidate) = self.candidates.iter().find(|c| c.route == route) else {
            return;
        };
        let streak = candidate.streak;
        let is_proven = streak >= candidate.enough(&self.config);
        let moves = match self.current_candidate() {
            // If nothing arrives over the relay, nothing is lost by moving.
            None => is_proven || (!relay_works && candidate.last_proof == Some(now)),
            // A shorter time alone can have many reasons, also our own traffic. So that is
            // worth a move only now and then.
            Some(current) => {
                let (Route::Direct(new), Route::Direct(old)) = (route, current.route) else {
                    return;
                };
                let settled = now >= self.current_since + self.config.stable_after;
                is_proven
                    && candidate.is_better_than(current)
                    && (settled || kind_of_way(new) < kind_of_way(old))
            }
        };
        if moves {
            self.move_to(route, Reason::DirectProven { probes: streak }, now);
        }
    }

    fn move_to(&mut self, route: Route, reason: Reason, now: Instant) {
        self.current = route;
        self.reason = reason;
        self.current_since = now;
        self.reschedule(now);
    }

    fn direct_deadline(&self) -> Option<Instant> {
        let unanswered = self.current_candidate()?.unanswered_since?;
        Some(unanswered + self.config.direct_timeout)
    }

    /// The one in use does not answer. Another address that does is better than the relay.
    fn fall_back(&mut self, now: Instant) {
        let config = self.config;
        let was_stable = now >= self.current_since + config.stable_after;
        let is_blameless = was_stable || now < self.no_blame_until;
        let silent = self.current;
        let mut silent_for = Duration::ZERO;
        for candidate in self.candidates.iter_mut().filter(|c| c.route == silent) {
            silent_for = candidate.last_pong.map_or(silent_for, |pong| now - pong);
            candidate.penalty = match is_blameless {
                true => 0,
                false => min(candidate.penalty + 1, 3),
            };
            candidate.search_again(now, &config);
            candidate.unanswered_since = None;
        }
        let others = self.candidates[1..].iter();
        let alive = others.filter(|c| c.route != silent && c.works(now, &config));
        if let Some(best) = alive.min_by_key(|c| c.rtt) {
            let probes = best.streak;
            self.move_to(best.route, Reason::DirectProven { probes }, now);
            return;
        }
        for candidate in &mut self.candidates[1..] {
            candidate.search_again(now, &config);
        }
        self.move_to(Route::Relay, Reason::DirectSilent { for_: silent_for }, now);
        self.hurry_list(now);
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
