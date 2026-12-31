//! The loop that joins the virtual card, the engine and the path finder.
//!
//! ```text
//!  card --> reader task --> queue --+
//!                                   v
//!  config file --> watcher ---> one loop, which --> card
//!  clock ---------------------> owns the engine --> path finder --> network
//!                                   ^
//!  network --> path finder ---------+
//! ```
//!
//! In a network that an admin runs, new configs come from the control server instead.
//!
//! Only this loop touches the engine, so nothing can happen between "is it
//! allowed?" and "encrypt it". It never waits for a peer or for the card: if
//! something has no room, the packet is dropped and counted.

use std::{
    collections::HashMap,
    fmt,
    future::Future,
    io,
    pin::pin,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use meshnet_connectivity::{Endpoint, PathStatus, Received, Route, SendError};
use meshnet_engine::{Config, DeviceId, Engine, PeerChanges, PeerId, TICK_INTERVAL};
use tokio::{
    sync::{mpsc, watch},
    time::{MissedTickBehavior, interval},
};

use crate::{
    card::Card,
    config_file::Reload,
    relay_log::RelayLog,
    report::{Losses, Totals},
    status::{Publisher, Seen},
};

/// Packets from the card waiting for the loop.
const CARD_QUEUE: usize = 256;
/// Larger than any packet: another program could raise the card's packet size.
const LARGEST_PACKET: usize = 65_536;
/// Counters are printed when packets were dropped, at most this often. If it goes on,
/// each wait is twice as long as the one before, up to the second value.
const REPORT_EVERY: Duration = Duration::from_secs(10);
const REPORT_SELDOM: Duration = Duration::from_secs(10 * 60);
/// A path that comes and goes may not cause a handshake each time.
const RESTORE_GAP: Duration = Duration::from_secs(5);

/// Everything the loop works with. Dropping these undoes them.
pub struct Parts<C> {
    pub card: Arc<C>,
    pub engine: Engine,
    /// What [`Engine::new`] asked for: the first peers.
    pub first_peers: PeerChanges,
    pub endpoint: Endpoint,
    pub reloads: mpsc::Receiver<Reload>,
    pub if_refused: IfRefused,
    /// Hears each new config, once it is in force. Must not wait for anything.
    pub config_changed: Box<dyn Fn(&Config) + Send>,
    pub status: Publisher,
}

/// What happens to the config in force if a new one is no good.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IfRefused {
    /// It stays. A file that somebody is writing may be wrong for a while.
    KeepOld,
    /// The agent stops. The new one may take a right away, so the old one is no longer true.
    Stop,
}

/// Why the agent stopped without being asked to.
#[derive(Debug)]
pub enum Failure {
    Card(io::Error),
    Endpoint,
    Expired,
    /// See [`IfRefused::Stop`].
    Config(String),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Card(error) => write!(f, "the virtual card stopped working: {error}"),
            Self::Endpoint => f.write_str("the path finder stopped unexpectedly"),
            Self::Expired => f.write_str("the control server lease ended"),
            Self::Config(why) => write!(f, "the running engine cannot take the new config: {why}"),
        }
    }
}

impl std::error::Error for Failure {}

/// Runs until `stop` completes or something breaks. When this returns, it has let
/// go of the card and the network connection. `say` gets short lines for people.
pub async fn run<C: Card>(
    parts: Parts<C>,
    say: impl Fn(String),
    stop: impl Future<Output = ()>,
) -> (Totals, Result<(), Failure>) {
    run_while(parts, say, stop, || true).await
}

/// Check the lease after waking, before handling data. A timer alone may still be
/// asleep after the computer wakes up, or another ready event may win the race.
pub async fn run_while<C: Card>(
    parts: Parts<C>,
    say: impl Fn(String),
    stop: impl Future<Output = ()>,
    valid: impl Fn() -> bool,
) -> (Totals, Result<(), Failure>) {
    let Parts {
        card,
        engine,
        first_peers,
        endpoint,
        mut reloads,
        if_refused,
        config_changed,
        status,
    } = parts;
    let (queue, mut from_card) = mpsc::channel(CARD_QUEUE);
    let queue_full = Arc::new(AtomicU64::new(0));
    let mut reader = tokio::spawn(read_card(Arc::clone(&card), queue, Arc::clone(&queue_full)));
    let mut agent = Agent {
        card,
        engine,
        endpoint,
        peers: HashMap::new(),
        relay: RelayLog::new(Instant::now()),
        losses: Losses::default(),
        queue_full,
        reported: Totals::default(),
        next_report: Instant::now() + REPORT_EVERY,
        report_wait: REPORT_EVERY,
        if_refused,
        config_changed,
        status,
        say,
    };

    let mut stop = pin!(stop);
    let mut clock = interval(TICK_INTERVAL);
    clock.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut result = agent.change_peers(first_peers).await;
    while result.is_ok() {
        tokio::select! {
            () = &mut stop => break,
            Some(packet) = from_card.recv() => {
                if valid() { agent.outgoing(&packet) } else { result = Err(Failure::Expired) }
            },
            // Reading ends only with an error. Not `from_card` closing: that
            // would not say why.
            ended = &mut reader => {
                let error = ended.unwrap_or_else(io::Error::other);
                result = Err(Failure::Card(error));
            }
            received = agent.endpoint.recv() => match received {
                Some(received) if valid() => agent.incoming(&received),
                Some(_) => result = Err(Failure::Expired),
                None => result = Err(Failure::Endpoint),
            },
            _ = clock.tick() => {
                if valid() { agent.tick() } else { result = Err(Failure::Expired) }
            },
            Some(reload) = reloads.recv() => result = agent.reload(reload).await,
        }
    }

    // The reader holds the card too. Wait until it has let go.
    if !reader.is_finished() {
        reader.abort();
        let _ = reader.await;
    }
    (agent.totals(), result)
}

/// Reads the card for as long as it works. This is a task of its own because a
/// read must not be cancelled halfway, which `select!` in the loop would do.
async fn read_card<C: Card>(
    card: Arc<C>,
    queue: mpsc::Sender<Vec<u8>>,
    queue_full: Arc<AtomicU64>,
) -> io::Error {
    let mut buffer = vec![0; LARGEST_PACKET];
    loop {
        match card.recv(&mut buffer).await {
            Ok(length) => {
                if queue.try_send(buffer[..length].to_vec()).is_err() {
                    queue_full.fetch_add(1, Relaxed);
                }
            }
            Err(error) => return error,
        }
    }
}

struct Agent<C, S> {
    card: Arc<C>,
    engine: Engine,
    endpoint: Endpoint,
    peers: HashMap<PeerId, PeerView>,
    relay: RelayLog,
    losses: Losses,
    /// Counted by the reader task.
    queue_full: Arc<AtomicU64>,
    /// What was counted at the last look.
    reported: Totals,
    next_report: Instant,
    report_wait: Duration,
    if_refused: IfRefused,
    config_changed: Box<dyn Fn(&Config) + Send>,
    status: Publisher,
    say: S,
}

/// What we last knew about the way to one peer.
struct PeerView {
    name: String,
    status: watch::Receiver<PathStatus>,
    usable: Option<Route>,
    /// A usable path appeared and the engine has not been told yet.
    restored: bool,
    tell_engine_after: Instant,
    had_session: bool,
}

impl<C: Card, S: Fn(String)> Agent<C, S> {
    /// A program on this computer sent a packet into the virtual network.
    fn outgoing(&mut self, packet: &[u8]) {
        // Refusals are counted by the engine.
        if let Ok(Some((to, datagram))) = self.engine.from_tun(Instant::now(), packet) {
            self.send(to, datagram);
        }
    }

    /// A datagram arrived, from whoever.
    fn incoming(&mut self, received: &Received) {
        let output = self
            .engine
            .from_network(Instant::now(), received.peer, &received.payload);
        for (to, datagram) in output.to_network {
            self.send(to, datagram);
        }
        if let Some(packet) = output.to_tun
            && let Err(error) = self.card.try_send(&packet)
        {
            // If the card is gone for good, the reader notices too.
            *match error.kind() {
                io::ErrorKind::WouldBlock => &mut self.losses.card_full,
                _ => &mut self.losses.card_refused,
            } += 1;
        }
    }

    fn send(&mut self, to: PeerId, datagram: Vec<u8>) {
        match self.endpoint.send(to, datagram) {
            // If it has stopped, the loop finds out when it asks for the next datagram.
            Ok(()) | Err(SendError::Closed) => {}
            Err(SendError::Busy | SendError::TooLarge | SendError::LooksLikeProbe) => {
                self.losses.path_queue_full += 1;
            }
        }
    }

    fn tick(&mut self) {
        let now = Instant::now();
        for (to, datagram) in self.engine.tick(now) {
            self.send(to, datagram);
        }
        self.look_at_relay(now);
        self.look_at_paths(now);
        self.report(now);
        self.publish(now);
    }

    /// Prints what changed, and tells the engine about peers that can be reached
    /// again, so that they need not wait for its next routine attempt.
    fn look_at_paths(&mut self, now: Instant) {
        let mut handshakes = Vec::new();
        for (&id, peer) in &mut self.peers {
            let status = *peer.status.borrow_and_update();
            let usable = usable_route(&status);
            if usable != peer.usable {
                (self.say)(describe(&peer.name, &status, usable));
                peer.restored |= usable.is_some();
                peer.usable = usable;
            }
            if peer.restored && usable.is_some() && now >= peer.tell_engine_after {
                peer.restored = false;
                peer.tell_engine_after = now + RESTORE_GAP;
                handshakes.extend(self.engine.path_restored(now, id));
            }
            if !peer.had_session
                && let Some(stats) = self.engine.peer_stats(id)
                && stats.handshake_age.is_some()
            {
                peer.had_session = true;
                (self.say)(format!("{}: encrypted session ready", peer.name));
            }
        }
        for (to, datagram) in handshakes {
            self.send(to, datagram);
        }
    }

    fn look_at_relay(&mut self, now: Instant) {
        let Some(peer) = self.peers.values().next() else {
            return; // The path finder only tells us about the relay through a peer.
        };
        let Some(relay) = &self.engine.config().connection().relay else {
            return;
        };
        let connected = peer.status.borrow().relay_connected;
        let problem = self.endpoint.relay_problem();
        if let Some(line) = self.relay.look(now, &relay.address, connected, problem) {
            (self.say)(format!("relay: {line}"));
        }
    }

    fn report(&mut self, now: Instant) {
        if now < self.next_report {
            return;
        }
        let totals = self.totals();
        if totals.problems() == self.reported.problems() {
            self.report_wait = REPORT_EVERY;
        } else {
            (self.say)(totals.to_string());
            self.report_wait = (self.report_wait * 2).min(REPORT_SELDOM);
        }
        self.reported = totals;
        self.next_report = now + self.report_wait;
    }

    /// For programs that ask how things are. Costs the same whether nobody or a crowd does.
    fn publish(&mut self, now: Instant) {
        if !self.status.is_due(now) {
            return;
        }
        let config = self.engine.config();
        let peers = config.peers().iter().filter_map(|peer| {
            let path = *self.peers.get(&peer.path_id)?.status.borrow();
            Some((peer, path, self.engine.peer_stats(peer.path_id)?))
        });
        let seen = Seen {
            config,
            relay_connected: (!self.peers.is_empty()).then_some(self.relay.connected()),
            relay_since: self.relay.since(),
            relay_problem: self.endpoint.relay_problem(),
            totals: self.totals(),
            peers: peers.collect(),
        };
        self.status.publish(now, seen);
    }

    fn totals(&self) -> Totals {
        Totals {
            engine: self.engine.counters(),
            path: self.endpoint.dropped(),
            agent: Losses {
                card_queue_full: self.queue_full.load(Relaxed),
                ..self.losses.clone()
            },
        }
    }

    /// Switches to the new config, or says why not and does what [`IfRefused`] says.
    async fn reload(&mut self, reload: Reload) -> Result<(), Failure> {
        let old = self.engine.config().clone();
        let applied = reload.and_then(|new| {
            self.engine
                .apply(Instant::now(), new)
                .map_err(|error| error.to_string())
        });
        self.status.config_refused = applied.is_err();
        match applied {
            Ok(changes) => {
                // From here on, the new rules are in force.
                (self.say)(difference(&old, self.engine.config()));
                (self.config_changed)(self.engine.config());
                self.change_peers(changes).await
            }
            Err(why) if self.if_refused == IfRefused::Stop => Err(Failure::Config(why)),
            Err(why) => {
                (self.say)(format!(
                    "config not used, the old one stays in force: {why}"
                ));
                Ok(())
            }
        }
    }

    /// First takes away, then adds. Waiting here is short: the path finder's task
    /// never waits for us.
    async fn change_peers(&mut self, changes: PeerChanges) -> Result<(), Failure> {
        let stopped = |_: SendError| Failure::Endpoint;
        for id in changes.removed {
            self.endpoint.remove_peer(id).await.map_err(stopped)?;
            self.peers.remove(&id);
        }
        for peer in changes.added {
            let id = peer.path_id;
            let status = self
                .endpoint
                .add_peer(id, peer.probe_key)
                .await
                .map_err(stopped)?;
            for address in peer.static_addresses {
                self.endpoint
                    .add_candidate(id, address)
                    .await
                    .map_err(stopped)?;
            }
            let view = PeerView {
                name: peer.name,
                status,
                usable: None,
                restored: false,
                tell_engine_after: Instant::now(),
                had_session: false,
            };
            self.peers.insert(id, view);
        }
        Ok(())
    }
}

/// The current route, if the peer has ever answered on it.
pub(crate) fn usable_route(status: &PathStatus) -> Option<Route> {
    match status.route {
        Route::Direct(_) => Some(status.route),
        Route::Relay => (status.relay_connected && status.rtt.is_some()).then_some(Route::Relay),
    }
}

fn describe(name: &str, status: &PathStatus, usable: Option<Route>) -> String {
    match usable {
        Some(route) => {
            let rtt = status.rtt.unwrap_or_default().as_secs_f64() * 1000.0;
            format!(
                "{name}: path is {route} ({}), round trip {rtt:.1} ms",
                status.reason
            )
        }
        None if status.relay_connected => {
            format!(
                "{name}: no path ({}, and no answer over the relay)",
                status.reason
            )
        }
        None => format!("{name}: no path (no direct one, and the relay is not connected)"),
    }
}

/// What a reload did, for the person who edited the file.
fn difference(old: &Config, new: &Config) -> String {
    let find = |config: &Config, id: DeviceId| config.peers().iter().find(|p| p.id == id).cloned();
    let mut parts = Vec::new();
    if old.device().publishes != new.device().publishes {
        parts.push("what this device publishes changed".into());
    }
    for peer in old.peers() {
        match find(new, peer.id) {
            None => parts.push(format!("peer {} removed", peer.name)),
            Some(now) if now != *peer => parts.push(format!("peer {} changed", now.name)),
            Some(_) => {}
        }
    }
    for peer in new.peers() {
        if find(old, peer.id).is_none() {
            parts.push(format!("peer {} added", peer.name));
        }
    }
    let missing_from = |from: &Config, other: &Config| {
        let missing = other.rules().iter().filter(|r| !from.rules().contains(r));
        missing.count()
    };
    for (count, what) in [
        (missing_from(new, old), "removed"),
        (missing_from(old, new), "added"),
    ] {
        match count {
            0 => {}
            1 => parts.push(format!("1 rule {what}")),
            _ => parts.push(format!("{count} rules {what}")),
        }
    }
    if parts.is_empty() {
        parts.push("nothing changed".into());
    }
    format!("config reloaded: {}", parts.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::Mutex;

    /// Hands out packets as fast as it is asked, then breaks.
    struct Flood(Mutex<u32>);

    impl Card for Flood {
        async fn recv(&self, buffer: &mut [u8]) -> io::Result<usize> {
            let mut left = self.0.lock().await;
            *left = left.checked_sub(1).ok_or(io::ErrorKind::BrokenPipe)?;
            buffer[0] = 0x45;
            Ok(1)
        }

        fn try_send(&self, _: &[u8]) -> io::Result<()> {
            unreachable!()
        }
    }

    /// Nobody takes packets out of the queue. If the reader waited for room, this
    /// would never end.
    #[tokio::test]
    async fn a_full_queue_drops_and_counts_instead_of_waiting() {
        let (queue, mut waiting) = mpsc::channel(3);
        let dropped = Arc::new(AtomicU64::new(0));
        let card = Arc::new(Flood(Mutex::new(10)));
        let reader = read_card(card, queue, Arc::clone(&dropped));
        let error = tokio::time::timeout(Duration::from_secs(5), reader)
            .await
            .expect("the reader waits for room");
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        assert_eq!(dropped.load(Relaxed), 7);
        let mut kept = 0;
        while waiting.recv().await.is_some() {
            kept += 1;
        }
        assert_eq!(kept, 3);
    }
}
