//! Two path machines talking over an imaginary network with an imaginary
//! clock. Loss, delay and outages are exact, and minutes pass in milliseconds.

use std::{
    net::SocketAddr,
    time::{Duration, Instant},
};

use meshnet_connectivity::{
    PathConfig, PeerId, ProbeKey, Reason, Route,
    path::PathMachine,
    probe::{Kind, Probe, Rejected},
};

const ALICE: PeerId = PeerId([1; 32]);
const BOB: PeerId = PeerId([2; 32]);
const DIRECT_DELAY: Duration = Duration::from_millis(10);
const RELAY_DELAY: Duration = Duration::from_millis(40);

fn key() -> ProbeKey {
    ProbeKey::from_bytes([42; 32])
}

fn address(side: usize) -> SocketAddr {
    [
        ([203, 0, 113, 1], 1000).into(),
        ([198, 51, 100, 1], 2000).into(),
    ][side]
}

fn ms(value: u64) -> Duration {
    Duration::from_millis(value)
}

/// `[0]` is Alice, `[1]` is Bob.
struct Network {
    start: Instant,
    now: Instant,
    machines: [PathMachine; 2],
    /// (arrival, receiver, route as the receiver sees it, packet)
    in_transit: Vec<(Instant, usize, Route, Vec<u8>)>,
    direct_works: Box<dyn Fn(Duration) -> bool>,
    loss_percent: u64,
    random: u64,
    /// (time, new route) on Alice's side.
    switches: Vec<(Duration, Route)>,
}

impl Network {
    fn new(direct_works: impl Fn(Duration) -> bool + 'static) -> Self {
        let start = Instant::now();
        let machine =
            |local, peer| PathMachine::new(PathConfig::default(), local, peer, key(), 1, start);
        let mut machines = [machine(ALICE, BOB), machine(BOB, ALICE)];
        for (side, machine) in machines.iter_mut().enumerate() {
            machine.set_relay_connected(true, start);
            machine.add_candidate(address(1 - side), start);
        }
        Self {
            start,
            now: start,
            machines,
            in_transit: Vec::new(),
            direct_works: Box::new(direct_works),
            loss_percent: 0,
            random: 0x9e37_79b9_7f4a_7c15,
            switches: Vec::new(),
        }
    }

    fn lost(&mut self) -> bool {
        self.random ^= self.random << 13;
        self.random ^= self.random >> 7;
        self.random ^= self.random << 17;
        self.random % 100 < self.loss_percent
    }

    fn run_until(&mut self, end: Duration) {
        let end = self.start + end;
        loop {
            for side in 0..2 {
                while let Some((route, packet)) = self.machines[side].poll_transmit() {
                    let up = (self.direct_works)(self.now - self.start);
                    let (delay, seen_as) = match route {
                        Route::Relay => (RELAY_DELAY, Route::Relay),
                        Route::Direct(_) if !up || self.lost() => continue,
                        Route::Direct(to) => {
                            assert_eq!(to, address(1 - side));
                            (DIRECT_DELAY, Route::Direct(address(side)))
                        }
                    };
                    self.in_transit
                        .push((self.now + delay, 1 - side, seen_as, packet));
                }
            }
            let arrival = self.in_transit.iter().map(|p| p.0).min();
            let timers = self.machines.iter().map(PathMachine::poll_timeout);
            let next = timers.chain(arrival).min().unwrap();
            if next > end {
                self.now = end;
                return;
            }
            self.now = self.now.max(next);

            let before = self.machines[0].route();
            let (due, later) = self.in_transit.drain(..).partition(|p| p.0 <= self.now);
            self.in_transit = later;
            let due: Vec<_> = due;
            for (_, side, route, packet) in due {
                let _ = self.machines[side].handle_probe(route, &packet, self.now);
            }
            for machine in &mut self.machines {
                machine.handle_timeout(self.now);
            }
            let after = self.machines[0].route();
            if after != before {
                self.switches.push((self.now - self.start, after));
            }
        }
    }

    fn alice(&self) -> Route {
        self.machines[0].route()
    }
}

#[test]
fn starts_on_relay_and_moves_to_direct_after_five_good_probes() {
    let mut network = Network::new(|_| true);
    network.run_until(ms(1900));
    assert_eq!(
        network.alice(),
        Route::Relay,
        "four good probes are not enough"
    );
    assert_eq!(network.machines[0].status().rtt, Some(ms(80)));

    network.run_until(ms(2100));
    let status = network.machines[0].status();
    assert_eq!(status.route, Route::Direct(address(1)));
    assert_eq!(status.reason, Reason::DirectProven { probes: 5 });
    assert_eq!(status.rtt, Some(ms(20)));
}

#[test]
fn stays_on_relay_when_direct_never_works() {
    let mut network = Network::new(|_| false);
    network.run_until(Duration::from_secs(600));
    assert_eq!(network.switches, []);
}

#[test]
fn falls_back_within_two_and_a_half_seconds_then_returns() {
    let outage = 10_000..18_000;
    let mut network = Network::new(move |t| !outage.contains(&(t.as_millis() as u64)));
    network.run_until(Duration::from_secs(40));

    let [first, fallback, recovery] = network.switches[..] else {
        panic!("expected exactly three switches: {:?}", network.switches)
    };
    assert_eq!(first.1, Route::Direct(address(1)));
    assert_eq!(fallback.1, Route::Relay);
    assert!(
        fallback.0 > ms(11_000) && fallback.0 < ms(12_500),
        "{fallback:?}"
    );
    // Ten good probes this time, because the first direct period was short.
    assert_eq!(recovery.1, Route::Direct(address(1)));
    assert!(
        recovery.0 > ms(22_000) && recovery.0 < ms(24_000),
        "{recovery:?}"
    );
}

#[test]
fn recovers_after_a_long_outage_too() {
    let mut network = Network::new(|t| t < ms(10_000) || t > ms(300_000));
    network.run_until(ms(299_000));
    assert_eq!(network.alice(), Route::Relay);
    network.run_until(ms(311_000));
    assert_eq!(network.alice(), Route::Direct(address(1)));
}

#[test]
fn a_direct_path_that_keeps_coming_and_going_does_not_cause_flapping() {
    // Four seconds up, four seconds down, for ten minutes: 75 cycles.
    let mut network = Network::new(|t| t.as_secs() % 8 < 4);
    network.run_until(Duration::from_secs(600));
    println!("switches in 75 cycles: {:?}", network.switches);
    assert!(network.switches.len() <= 2, "{:?}", network.switches);
    assert_eq!(network.alice(), Route::Relay);
}

#[test]
fn ordinary_packet_loss_does_not_cause_flapping() {
    let mut network = Network::new(|_| true);
    network.loss_percent = 5;
    network.run_until(Duration::from_secs(600));
    println!(
        "switches in 10 minutes at 5% loss each way: {:?}",
        network.switches
    );
    assert!(network.switches.len() <= 3, "{:?}", network.switches);
    assert_eq!(network.alice(), Route::Direct(address(1)));
}

/// Alice alone, with the test playing Bob and the attacker.
struct Bench {
    now: Instant,
    alice: PathMachine,
}

impl Bench {
    fn new() -> Self {
        let now = Instant::now();
        let mut alice = PathMachine::new(PathConfig::default(), ALICE, BOB, key(), 1, now);
        alice.add_candidate(address(1), now);
        Self { now, alice }
    }

    /// Advances to the next moment when Alice pings Bob directly.
    fn next_direct_ping(&mut self) -> Probe {
        loop {
            while let Some((route, packet)) = self.alice.poll_transmit() {
                let probe = Probe::open(&packet, &key(), &BOB, &ALICE).unwrap();
                if route == Route::Direct(address(1)) && probe.kind == Kind::Ping {
                    return probe;
                }
            }
            self.now = self.now.max(self.alice.poll_timeout());
            self.alice.handle_timeout(self.now);
        }
    }

    fn receive(&mut self, from: SocketAddr, packet: &[u8]) -> Result<Kind, Rejected> {
        self.alice
            .handle_probe(Route::Direct(from), packet, self.now)
    }
}

fn pong_to(ping: &Probe) -> Probe {
    Probe {
        kind: Kind::Pong,
        sender: BOB,
        ..ping.clone()
    }
}

#[test]
fn forged_pongs_never_move_the_path() {
    let mut bench = Bench::new();
    let wrong_key = ProbeKey::from_bytes([0; 32]);
    for _ in 0..50 {
        // The attacker even knows the secret transaction id, but not the key.
        let forged = pong_to(&bench.next_direct_ping()).seal(&wrong_key, &ALICE);
        assert_eq!(bench.receive(address(1), &forged), Err(Rejected::BadTag));
        assert_eq!(
            bench.receive(address(1), b"any old UDP packet"),
            Err(Rejected::Malformed)
        );
        assert_eq!(bench.alice.route(), Route::Relay);
        assert!(!bench.alice.has_proven(address(1)));
    }
}

#[test]
fn replayed_pongs_count_once() {
    let mut bench = Bench::new();
    let pong = pong_to(&bench.next_direct_ping()).seal(&key(), &ALICE);
    assert_eq!(bench.receive(address(1), &pong), Ok(Kind::Pong));
    for _ in 0..50 {
        assert_eq!(
            bench.receive(address(1), &pong),
            Err(Rejected::UnknownTransaction)
        );
    }
    assert_eq!(bench.alice.route(), Route::Relay);
}

#[test]
fn stale_pongs_and_pongs_from_elsewhere_do_not_count() {
    let mut bench = Bench::new();
    for _ in 0..20 {
        let pong = pong_to(&bench.next_direct_ping()).seal(&key(), &ALICE);
        let elsewhere = SocketAddr::from(([192, 0, 2, 66], 666));
        assert_eq!(
            bench.receive(elsewhere, &pong),
            Err(Rejected::UnknownTransaction)
        );
        assert_eq!(
            bench.alice.handle_probe(Route::Relay, &pong, bench.now),
            Err(Rejected::UnknownTransaction)
        );
        let too_late = bench.now + PathConfig::default().probe_timeout;
        assert_eq!(
            bench
                .alice
                .handle_probe(Route::Direct(address(1)), &pong, too_late),
            Err(Rejected::UnknownTransaction)
        );
    }
    assert_eq!(bench.alice.route(), Route::Relay);
}

#[test]
fn pings_are_answered_once_and_cannot_move_the_path() {
    let mut bench = Bench::new();
    for sequence in 1..=50 {
        let ping = Probe {
            kind: Kind::Ping,
            sender: BOB,
            transaction: [7; 12],
            sequence,
        };
        let packet = ping.seal(&key(), &ALICE);
        assert_eq!(bench.receive(address(1), &packet), Ok(Kind::Ping));
        assert_eq!(bench.receive(address(1), &packet), Err(Rejected::Replayed));
        // Captured and sent again from the attacker's own address.
        let attacker = SocketAddr::from(([192, 0, 2, 66], 666));
        assert_eq!(bench.receive(attacker, &packet), Err(Rejected::Replayed));
        assert!(!bench.alice.has_proven(attacker));
    }
    let pongs = std::iter::from_fn(|| bench.alice.poll_transmit())
        .filter(|(_, packet)| Probe::open(packet, &key(), &BOB, &ALICE).unwrap().kind == Kind::Pong)
        .count();
    assert_eq!(pongs, 50);
    assert_eq!(bench.alice.route(), Route::Relay);
}

#[test]
fn learned_addresses_are_bounded() {
    let mut bench = Bench::new();
    for port in 1..=1000 {
        bench
            .alice
            .add_candidate(([192, 0, 2, 1], port).into(), bench.now);
    }
    bench.alice.handle_timeout(bench.now);
    let pings = std::iter::from_fn(|| bench.alice.poll_transmit()).count();
    assert_eq!(pings, 17, "sixteen addresses and the relay");
}
