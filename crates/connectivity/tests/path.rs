//! Two path machines talking over an imaginary network with an imaginary
//! clock. Loss, delay and outages are exact, and minutes pass in milliseconds.

use std::{
    collections::HashSet,
    net::SocketAddr,
    time::{Duration, Instant},
};

use meshnet_connectivity::{
    PathConfig, PeerId, ProbeKey, Reason, Route,
    addresses::{AddressList, looks_like_address_list},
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
    /// Where each side can really be reached.
    addresses: [SocketAddr; 2],
    /// Behind routers: a side only hears from addresses it has sent to.
    behind_routers: bool,
    sent_to: HashSet<(usize, SocketAddr)>,
    direct_works: Box<dyn Fn(Duration) -> bool>,
    relay_works: Box<dyn Fn(Duration) -> bool>,
    loss_percent: u64,
    random: u64,
    /// (time, new route) on Alice's side.
    switches: Vec<(Duration, Route)>,
    /// Alice was replaced, so Bob may take her first lists for old ones.
    restarted: bool,
    /// Whether payload goes back and forth.
    talking: Box<dyn Fn(Duration) -> bool>,
    /// What the machines have sent: (when, by whom, where to, bytes).
    sent: Vec<(Duration, usize, Route, usize)>,
}

impl Network {
    /// Both sides know each other's address from the start.
    fn new(direct_works: impl Fn(Duration) -> bool + 'static) -> Self {
        let mut network = Self::strangers();
        network.direct_works = Box::new(direct_works);
        for (side, machine) in network.machines.iter_mut().enumerate() {
            machine.add_candidate(address(1 - side), network.start);
        }
        network
    }

    /// Both sides know only their own address, and are behind a router.
    fn introduced_by_relay(relay_works: impl Fn(Duration) -> bool + 'static) -> Self {
        let mut network = Self::strangers();
        network.relay_works = Box::new(relay_works);
        network.behind_routers = true;
        for (side, machine) in network.machines.iter_mut().enumerate() {
            machine.set_own_addresses(&[address(side)], network.start);
        }
        network
    }

    fn strangers() -> Self {
        let start = Instant::now();
        let machine =
            |local, peer| PathMachine::new(PathConfig::default(), local, peer, key(), 1, start);
        let mut machines = [machine(ALICE, BOB), machine(BOB, ALICE)];
        for machine in &mut machines {
            machine.set_relay_connected(true, start);
        }
        Self {
            start,
            now: start,
            machines,
            in_transit: Vec::new(),
            addresses: [address(0), address(1)],
            behind_routers: false,
            sent_to: HashSet::new(),
            direct_works: Box::new(|_| true),
            relay_works: Box::new(|_| true),
            loss_percent: 0,
            random: 0x9e37_79b9_7f4a_7c15,
            switches: Vec::new(),
            restarted: false,
            talking: Box::new(|_| true),
            sent: Vec::new(),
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
                    let time = self.now - self.start;
                    self.sent.push((time, side, route, packet.len()));
                    if let Route::Direct(to) = route {
                        self.sent_to.insert((side, to));
                    }
                    let invited = !self.behind_routers
                        || self.sent_to.contains(&(1 - side, self.addresses[side]));
                    let up = (self.direct_works)(time);
                    let (delay, seen_as) = match route {
                        Route::Relay if !(self.relay_works)(time) => continue,
                        Route::Relay => (RELAY_DELAY, Route::Relay),
                        Route::Direct(_) if !up || !invited || self.lost() => continue,
                        Route::Direct(to) if to != self.addresses[1 - side] => continue,
                        Route::Direct(_) => (DIRECT_DELAY, Route::Direct(self.addresses[side])),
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
                let machine = &mut self.machines[side];
                if looks_like_address_list(&packet) {
                    let result = machine.handle_addresses(route, &packet, |_| true, self.now);
                    let expected =
                        result == Ok(()) || self.restarted && result == Err(Rejected::Replayed);
                    assert!(expected, "{result:?}");
                } else {
                    let _ = machine.handle_probe(route, &packet, self.now);
                }
            }
            for machine in &mut self.machines {
                if (self.talking)(self.now - self.start) {
                    machine.note_payload(self.now);
                }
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
    network.run_until(ms(400));
    assert_eq!(
        network.alice(),
        Route::Relay,
        "four good probes are not enough"
    );
    assert_eq!(network.machines[0].status().rtt, Some(ms(80)));

    network.run_until(ms(450));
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

/// The route stays "relay" when the peer disappears, so the age of its last answer is the
/// only sign.
#[test]
fn the_last_answer_tells_whether_the_peer_is_still_there() {
    let gone_at = Duration::from_secs(60);
    let mut network = Network::new(|_| false);
    network.relay_works = Box::new(move |t| t < gone_at);
    let age = |network: &Network| {
        let answer = network.machines[0].status().last_answer;
        answer.map(|answer| network.now - answer)
    };
    assert_eq!(age(&network), None);
    for second in 1..=60 {
        network.run_until(Duration::from_secs(second));
        assert!(age(&network).unwrap() <= Duration::from_secs(5));
    }
    network.run_until(gone_at + Duration::from_secs(30));
    let status = network.machines[0].status();
    assert_eq!((status.route, status.rtt), (Route::Relay, Some(ms(80))));
    assert!(age(&network).unwrap() >= Duration::from_secs(30));
}

/// Then nothing that goes to the relay arrives, so there is no reason to be careful. It makes
/// no difference which of the two has lost it: only one of them can see that at once.
#[test]
fn without_a_relay_a_direct_path_is_used_as_soon_as_it_works_again() {
    // For how long a path that works again is not used, if it is down for the last `down`
    // seconds of every `period`.
    let unused = |relay: [bool; 2], period: u64, down: u64| {
        let works = move |t: Duration| t.as_secs() % period < period - down;
        let mut network = Network::new(works);
        network.relay_works = Box::new(move |_| relay == [true, true]);
        for (machine, connected) in network.machines.iter_mut().zip(relay) {
            machine.set_relay_connected(connected, network.start);
        }
        let (mut unused, mut longest, mut now) = (ms(0), ms(0), ms(0));
        for _ in 0..6_000 {
            now += ms(100);
            network.run_until(now);
            match network.alice() {
                Route::Relay if works(now) => unused += ms(100),
                _ => unused = ms(0),
            }
            // At first she cannot know that Bob is not there.
            if now > ms(15_000) {
                longest = longest.max(unused);
            }
        }
        longest
    };
    for relay in [[false, false], [true, false], [false, true]] {
        let longest = unused(relay, 30, 3);
        assert!(longest <= ms(1_000), "{relay:?}: unused for {longest:?}");
        // After some time we look for it less often.
        let longest = unused(relay, 120, 60);
        assert!(longest <= ms(5_500), "{relay:?}: unused for {longest:?}");
    }
    // With a relay, all is as before: a path that comes and goes must prove itself.
    let longest = unused([true, true], 30, 3);
    assert!(longest >= ms(19_000), "unused for {longest:?}");
}

/// When it has just connected, nobody can have been heard through it yet.
#[test]
fn a_relay_counts_as_working_until_the_peer_was_silent_on_it_for_long() {
    let mut bench = Bench::new();
    bench.alice.set_relay_connected(false, bench.now);
    bench.now += Duration::from_secs(60);
    bench.alice.set_relay_connected(true, bench.now);
    for (later, route) in [
        (0, Route::Relay),
        (10_000, Route::Relay),
        (1_000, Route::Direct(address(1))),
    ] {
        bench.now += ms(later);
        bench.answer(address(1));
        assert_eq!(bench.alice.route(), route);
    }
}

/// Both have moved, so what they were told about each other at the start is wrong. Without the
/// relay nobody can tell them again.
#[test]
fn two_devices_without_a_relay_find_each_other_again_after_any_break() {
    let moved = |side: u8| SocketAddr::from(([192, 0, 2, side], 4000));
    for (alice_has_a_relay, seconds) in [(false, 60), (false, 3_600), (true, 3_600)] {
        let begin = ms(80_000);
        let end = begin + Duration::from_secs(seconds);
        let mut network = Network::introduced_by_relay(|t| t < ms(10_000));
        network.direct_works = Box::new(move |t| !(begin..end).contains(&t));
        network.run_until(ms(10_000));
        for (side, connected) in [alice_has_a_relay, false].into_iter().enumerate() {
            network.machines[side].set_relay_connected(connected, network.now);
        }
        // One after the other, so that each learns the new address from the other's pings.
        for side in 0..2 {
            network.behind_routers = false;
            network.addresses[side] = moved(side as u8);
            network.machines[side].set_own_addresses(&[moved(side as u8)], network.now);
            network.run_until(ms(40_000 + 30_000 * side as u64));
        }
        network.run_until(begin);
        let found = |network: &Network| [0, 1].map(|side| network.machines[side].route());
        let expected = [1, 0].map(|side| Route::Direct(moved(side)));
        assert_eq!(found(&network), expected, "before the break");
        network.run_until(end);
        assert_eq!(network.alice(), Route::Relay);
        network.run_until(end + ms(11_000));
        assert_eq!(found(&network), expected, "after {seconds} s");
    }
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

/// Sequence numbers start from the system clock. After a restart with an earlier clock they
/// are lower than those the peer remembers.
#[test]
fn a_device_that_restarts_with_an_earlier_clock_finds_its_path_again() {
    const NOON: u64 = 12 * 3_600_000_000;
    const ONE_SECOND: u64 = 1_000_000;
    let start = |mut network: Network, clock| {
        let mut alice =
            PathMachine::new(PathConfig::default(), ALICE, BOB, key(), clock, network.now);
        alice.set_relay_connected(true, network.now);
        if network.behind_routers {
            alice.set_own_addresses(&[address(0)], network.now);
        } else {
            alice.add_candidate(address(1), network.now);
        }
        network.machines[0] = alice;
        network.restarted = true;
        let end = network.now - network.start + ms(20_000);
        network.run_until(end);
        network
    };
    for network in [
        Network::new(|_| true),
        // Here the address lists must get through as well.
        Network::introduced_by_relay(|_| true),
    ] {
        let network = start(network, NOON);
        assert_eq!(network.alice(), Route::Direct(address(1)));
        // Set back by a second, by hours, and then right again.
        let network = start(network, NOON - ONE_SECOND);
        assert_eq!(network.alice(), Route::Direct(address(1)));
        let mut network = start(network, 1);
        assert_eq!(network.alice(), Route::Direct(address(1)));

        // She has moved as well. Bob learns that only from a list with a low number.
        if network.behind_routers {
            let moved = SocketAddr::from(([192, 0, 2, 7], 3000));
            network.addresses[0] = moved;
            network.machines[0].set_own_addresses(&[moved], network.now);
            let end = network.now - network.start + ms(20_000);
            network.run_until(end);
            assert_eq!(network.machines[1].route(), Route::Direct(moved));
        }
        let network = start(network, NOON + ONE_SECOND);
        assert_eq!(network.alice(), Route::Direct(address(1)));
    }
}

#[test]
fn addresses_learned_over_the_relay_lead_to_a_direct_path() {
    let mut network = Network::introduced_by_relay(|_| true);
    network.run_until(ms(3500));
    assert_eq!(network.alice(), Route::Direct(address(1)));
}

#[test]
fn a_lost_address_list_is_made_good_by_the_next_one() {
    let mut network = Network::introduced_by_relay(|t| t > ms(25_000));
    network.run_until(ms(25_000));
    assert_eq!(network.switches, [], "nobody knows where to aim yet");
    // An answer over the relay says that the peer is there now.
    network.run_until(ms(32_000));
    assert_eq!(network.alice(), Route::Direct(address(1)));
}

#[test]
fn a_changed_address_is_passed_on_and_replaces_the_old_one() {
    let mut network = Network::introduced_by_relay(|_| true);
    network.run_until(ms(10_000));
    assert_eq!(network.alice(), Route::Direct(address(1)));

    // Bob moves to another network. Alice's router lets nobody in uninvited,
    // so she must learn the new address over the relay.
    let moved = SocketAddr::from(([192, 0, 2, 7], 3000));
    network.addresses[1] = moved;
    network.machines[1].set_own_addresses(&[moved], network.now);
    network.run_until(ms(12_500));
    // The new one answers already when the old one has been silent for long enough.
    assert_eq!(network.switches.len(), 2, "{:?}", network.switches);
    assert_eq!(network.alice(), Route::Direct(moved));
}

/// A route into the tunnel appears that covers Bob's address, and goes away again.
#[test]
fn an_address_that_may_not_be_used_any_more_is_left_at_once() {
    let mut network = Network::introduced_by_relay(|_| true);
    network.run_until(ms(10_000));
    assert_eq!(network.alice(), Route::Direct(address(1)));

    let now = network.now;
    let alice = &mut network.machines[0];
    alice.handle_timeout(now + ms(500)); // A probe is waiting to be sent.
    alice.retain_addresses(|other| other != address(1), now + ms(500));
    assert_eq!(alice.status().route, Route::Relay);
    assert_eq!(alice.status().reason, Reason::DirectExcluded);
    let now = now + ms(6_000);
    alice.handle_timeout(now);
    while let Some((route, _)) = alice.poll_transmit() {
        assert_eq!(route, Route::Relay);
    }

    // The simulation does not exclude anything, so Bob's next list brings it back.
    network.now = now;
    network.run_until(ms(35_000));
    assert_eq!(network.alice(), Route::Direct(address(1)));
}

/// What one device sends in an hour to a peer it reaches directly. Both of them cost the same.
fn cost_of_an_hour(talking: bool) -> (usize, usize, usize) {
    let mut network = Network::introduced_by_relay(|_| true);
    network.run_until(ms(60_000));
    assert_eq!(network.alice(), Route::Direct(address(1)));
    network.talking = Box::new(move |_| talking);
    network.run_until(ms(120_000));
    network.sent.clear();
    network.run_until(ms(120_000) + Duration::from_secs(3600));
    assert_eq!(network.switches.len(), 1, "{:?}", network.switches);
    let mine = network.sent.iter().filter(|(_, side, ..)| *side == 0);
    let (relay, direct): (Vec<_>, Vec<_>) = mine.partition(|(_, _, to, _)| *to == Route::Relay);
    let bytes = |sent: &[&(Duration, usize, Route, usize)]| sent.iter().map(|one| one.3).sum();
    (relay.len(), bytes(&relay), direct.len())
}

#[test]
fn a_direct_path_costs_little_while_nobody_talks_and_the_relay_hardly_anything() {
    let [quiet, busy] = [false, true].map(cost_of_an_hour);
    println!("in an hour (to the relay, its bytes, direct): quiet {quiet:?}, busy {busy:?}");
    // A question and an answer: each 30 seconds over the relay, each 15 seconds directly. And
    // the list of addresses once a minute.
    assert!(quiet.0 <= 2 * 120 + 62 && quiet.2 <= 2 * 242, "{quiet:?}");
    // Talking changes nothing for the relay, and asks the direct path twice a second.
    assert!(busy.0 <= 2 * 120 + 62, "{busy:?}");
    assert!((14_000..15_000).contains(&busy.2), "{busy:?}");
}

/// The status says that a peer is gone after 20 seconds without an answer.
#[test]
fn a_quiet_peer_is_still_asked_often_enough_to_count_as_there() {
    for direct_works in [true, false] {
        let mut network = Network::introduced_by_relay(|_| true);
        network.direct_works = Box::new(move |_| direct_works);
        network.talking = Box::new(|_| false);
        network.run_until(ms(20_000));
        for step in 0..6_000 {
            network.run_until(ms(20_000 + step * 100));
            let answer = network.machines[0].status().last_answer.unwrap();
            assert!(network.now - answer < ms(17_000), "{direct_works} {step}");
        }
    }
}

/// Nobody noticed, because nobody was talking. Whoever begins to talk may not wait for long.
#[test]
fn a_path_that_broke_in_silence_is_left_soon_after_the_first_word() {
    for broken_at in (100_000..115_000).step_by(1_000).map(ms) {
        let word = broken_at + ms(400);
        let mut network = Network::new(move |t| t < broken_at);
        network.talking = Box::new(move |t| t < ms(1_000) || t >= word);
        network.run_until(broken_at);
        assert_eq!(network.alice(), Route::Direct(address(1)));
        network.run_until(word);
        network.machines[0].note_payload(network.now);
        network.run_until(word + ms(1_600));
        assert_eq!(network.alice(), Route::Relay, "broken at {broken_at:?}");
    }
}

/// Alice and several ways to Bob. He only answers.
struct Ways {
    start: Instant,
    now: Instant,
    alice: PathMachine,
    /// How long an answer takes by this way, if there is one at this time to a ping of so many
    /// bytes.
    round_trip: Box<dyn FnMut(Route, Duration, usize) -> Option<Duration>>,
    answers: Vec<(Instant, Route, Vec<u8>)>,
    switches: Vec<(Duration, Route)>,
    pings: Vec<(Duration, Route, usize)>,
}

impl Ways {
    fn new(
        addresses: &[SocketAddr],
        mut direct: impl FnMut(SocketAddr, Duration, usize) -> Option<Duration> + 'static,
    ) -> Self {
        let start = Instant::now();
        let mut alice = PathMachine::new(PathConfig::default(), ALICE, BOB, key(), 1, start);
        alice.set_relay_connected(true, start);
        for &address in addresses {
            alice.add_candidate(address, start);
        }
        Self {
            start,
            now: start,
            alice,
            round_trip: Box::new(move |route, time, len| match route {
                Route::Relay => Some(ms(80)),
                Route::Direct(address) => direct(address, time, len),
            }),
            answers: Vec::new(),
            switches: Vec::new(),
            pings: Vec::new(),
        }
    }

    fn run_until(&mut self, end: Duration) {
        let end = self.start + end;
        loop {
            let time = self.now - self.start;
            while let Some((route, packet)) = self.alice.poll_transmit() {
                let Ok(ping) = Probe::open(&packet, &key(), &BOB, &ALICE) else {
                    continue;
                };
                self.pings.push((time, route, packet.len()));
                if let Some(wait) = (self.round_trip)(route, time, packet.len()) {
                    let pong = pong_to(&ping).seal(&key(), &ALICE);
                    self.answers.push((self.now + wait, route, pong));
                }
            }
            let arrival = self.answers.iter().map(|answer| answer.0);
            let next = arrival.chain([self.alice.poll_timeout()]).min().unwrap();
            if next > end {
                self.now = end;
                return;
            }
            self.now = self.now.max(next);
            let before = self.alice.route();
            let now = self.now;
            self.alice.note_payload(now);
            for (_, route, pong) in self.answers.extract_if(.., |answer| answer.0 <= now) {
                let _ = self.alice.handle_probe(route, &pong, now);
            }
            self.alice.handle_timeout(now);
            let after = self.alice.route();
            if after != before {
                self.switches.push((now - self.start, after));
            }
        }
    }

    fn routes(&self) -> Vec<Route> {
        self.switches.iter().map(|switch| switch.1).collect()
    }
}

const PUBLIC: &str = "203.0.113.1:1000";
const ALSO_PUBLIC: &str = "198.51.100.1:2000";
const PRIVATE: &str = "192.168.1.5:3000";
const IPV6: &str = "[2001:db8::5]:4000";

fn all<const N: usize>(addresses: [&str; N]) -> [SocketAddr; N] {
    addresses.map(|address| address.parse().unwrap())
}

#[test]
fn of_two_about_equal_ways_the_one_inside_the_building_is_used() {
    for (near, far, near_ms, far_ms, used) in [
        // Around the router and back takes hardly longer.
        (PRIVATE, PUBLIC, 4, 3, PRIVATE),
        (IPV6, PUBLIC, 22, 20, IPV6),
        (PRIVATE, IPV6, 3, 3, PRIVATE),
        // The private address belongs to another VPN, which goes around the world.
        (PRIVATE, PUBLIC, 90, 10, PUBLIC),
        (IPV6, PUBLIC, 200, 30, PUBLIC),
    ] {
        let [near, far, used] = all([near, far, used]);
        let mut ways = Ways::new(&[far, near], move |address, _, _| {
            Some(ms(if address == near { near_ms } else { far_ms }))
        });
        ways.run_until(ms(3_000));
        assert_eq!(ways.alice.route(), Route::Direct(used), "{near} {far}");
        ways.run_until(Duration::from_secs(600));
        assert_eq!(ways.alice.route(), Route::Direct(used), "{near} {far}");
        assert!(ways.switches.len() <= 2, "{:?}", ways.switches);
    }
}

#[test]
fn a_much_faster_way_is_taken_but_not_in_a_hurry() {
    let [slow, fast] = all([PUBLIC, ALSO_PUBLIC]);
    let mut ways = Ways::new(&[slow, fast], move |address, time, _| {
        let there = address == slow || time > ms(5_000);
        there.then(|| ms(if address == slow { 100 } else { 20 }))
    });
    ways.run_until(ms(59_000));
    assert_eq!(ways.routes(), [Route::Direct(slow)]);
    ways.run_until(ms(130_000));
    assert_eq!(ways.routes(), [slow, fast].map(Route::Direct));
}

#[test]
fn ways_that_are_about_equal_do_not_take_turns() {
    for (one, other) in [(PUBLIC, ALSO_PUBLIC), (PUBLIC, PRIVATE), (IPV6, PRIVATE)] {
        let mut random: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut ways = Ways::new(&all([one, other]), move |_, _, _| {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            Some(ms(5 + random % 30))
        });
        ways.run_until(Duration::from_secs(3600));
        println!(
            "switches in an hour, {one} and {other}: {:?}",
            ways.switches
        );
        assert!(ways.switches.len() <= 4, "{:?}", ways.switches);
    }
}

#[test]
fn another_address_that_answers_takes_over_without_the_relay() {
    let [first, second] = all([PRIVATE, PUBLIC]);
    for broken in (100_000..130_000).step_by(1_700).map(ms) {
        let mut ways = Ways::new(&[first, second], move |address, time, _| {
            (address == second || time < broken).then_some(ms(10))
        });
        ways.run_until(broken + ms(2_100));
        let all = [first, second].map(Route::Direct);
        assert_eq!(ways.routes(), all, "broken at {broken:?}");
    }
}

/// The second one was asked only now and then until it was needed. From then on it is watched as
/// closely as the first one was.
#[test]
fn if_the_other_address_dies_too_the_relay_takes_over_just_as_fast() {
    let [first, second] = all([PRIVATE, PUBLIC]);
    for later in (2_000..32_000).step_by(1_900) {
        let (broken, also_broken) = (ms(100_000), ms(100_000 + later));
        let mut ways = Ways::new(&[first, second], move |address, time, _| {
            let end = if address == first {
                broken
            } else {
                also_broken
            };
            (time < end).then_some(ms(10))
        });
        ways.run_until(also_broken + ms(2_100));
        let expected = [Route::Direct(first), Route::Direct(second), Route::Relay];
        assert_eq!(ways.routes(), expected, "{later} ms later");
        // And the peer does not seem to be gone meanwhile.
        for step in 1..300 {
            ways.run_until(also_broken + ms(2_100 + step * 100));
            let answer = ways.alice.status().last_answer.unwrap();
            assert!(ways.now - answer < ms(6_000));
        }
    }
}

/// Small packets get through everywhere. A full one may be lost without a word.
#[test]
fn an_ipv6_address_must_carry_full_packets_before_it_is_used() {
    let [narrow, silent] = all([IPV6, "[2001:db8::6]:4000"]);
    let limit = |limit: usize| {
        move |address: SocketAddr, _, len: usize| {
            (address != silent && len <= limit).then_some(ms(10))
        }
    };
    let mut ways = Ways::new(&[narrow, silent], limit(1_280));
    ways.run_until(Duration::from_secs(600));
    assert_eq!(ways.routes(), []);
    let bytes: usize = ways.pings.iter().map(|ping| ping.2).sum();
    println!("a narrow way costs {} bytes per second", bytes / 600);
    assert!(bytes / 600 < 1_000);
    // Who has never answered gets no large ones: it may be somebody else.
    let to_silent = |ping: &&(Duration, Route, usize)| ping.1 == Route::Direct(silent);
    assert!(ways.pings.iter().filter(to_silent).all(|ping| ping.2 < 100));

    let mut ways = Ways::new(&[narrow, silent], limit(1_312));
    ways.run_until(ms(1_000));
    assert_eq!(ways.routes(), [Route::Direct(narrow)]);
}

/// Not even for want of anything better, or nobody would notice that only small packets arrive.
#[test]
fn a_narrow_ipv6_address_is_no_way_out_either() {
    let [wide, narrow] = all([PUBLIC, IPV6]);
    let away = ms(100_000)..ms(103_000);
    for has_relay in [true, false] {
        let away = away.clone();
        let mut ways = Ways::new(&[wide, narrow], move |address, time, len| {
            let arrives = match address == wide {
                true => time > ms(3_000) && !away.contains(&time),
                false => len <= 1_280,
            };
            arrives.then_some(ms(10))
        });
        ways.alice.set_relay_connected(has_relay, ways.now);
        ways.run_until(ms(400_000));
        let (relay, wide) = (Route::Relay, Route::Direct(wide));
        assert_eq!(ways.routes(), [wide, relay, wide], "relay: {has_relay}");
    }
}

/// Another router on the way may let less through than the one before.
#[test]
fn an_ipv6_address_that_becomes_narrow_is_left() {
    let [ipv6] = all([IPV6]);
    let narrow_from = ms(100_000);
    let mut ways = Ways::new(&[ipv6], move |_, time, len| {
        (time < narrow_from || len <= 1_280).then_some(ms(10))
    });
    ways.run_until(narrow_from);
    assert_eq!(ways.routes(), [Route::Direct(ipv6)]);
    ways.run_until(narrow_from + ms(32_000));
    assert_eq!(ways.alice.route(), Route::Relay);
    ways.run_until(narrow_from + ms(600_000));
    assert_eq!(ways.switches.len(), 2, "{:?}", ways.switches);
}

/// The computer came into another network: what did not work may work now, and the other way
/// round. Nobody waits for the next routine question.
#[test]
fn after_a_change_of_network_every_way_is_tried_at_once() {
    let [old, new] = all([PRIVATE, PUBLIC]);
    let changes = ms(300_000);
    let mut ways = Ways::new(&[old, new], move |address, time, _| {
        (time < changes || address == new).then_some(ms(10))
    });
    ways.run_until(changes);
    assert_eq!(ways.routes(), [Route::Direct(old)]);
    ways.pings.clear();
    ways.alice.network_changed(ways.now);
    ways.run_until(changes + ms(1));
    let asked: HashSet<_> = ways.pings.iter().map(|ping| ping.1).collect();
    let everywhere = [Route::Relay, Route::Direct(old), Route::Direct(new)];
    assert_eq!(asked, everywhere.into());
    ways.run_until(changes + ms(1_600));
    assert_eq!(ways.alice.route(), Route::Direct(new));
}

/// How long a path is not used that works again after four seconds.
fn caution_after_a_break(used_for: Duration, in_a_new_network: bool) -> Duration {
    let [address] = all([PUBLIC]);
    let (broken, works) = (used_for + ms(400), used_for + ms(4_400));
    let mut ways = Ways::new(&[address], move |_, time, _| {
        (time < broken || time >= works).then_some(ms(10))
    });
    ways.run_until(used_for);
    if in_a_new_network {
        ways.alice.network_changed(ways.now);
    }
    ways.run_until(works + ms(30_000));
    let [_, (_, Route::Relay), (back, Route::Direct(_))] = ways.switches[..] else {
        panic!("{:?}", ways.switches)
    };
    back - works
}

#[test]
fn only_a_path_that_did_not_last_has_to_prove_itself_for_long() {
    let [short, long] = [20_000, 90_000].map(|time| caution_after_a_break(ms(time), false));
    assert!(short > ms(4_000), "{short:?}");
    assert!(long < ms(1_500), "{long:?}");
    // What breaks because the computer has moved is not to blame.
    let moved = caution_after_a_break(ms(20_000), true);
    assert!(moved < ms(1_500), "{moved:?}");
}

/// Alice alone, connected to the relay, with the test playing Bob and the attacker.
struct Bench {
    now: Instant,
    alice: PathMachine,
}

impl Bench {
    fn new() -> Self {
        let now = Instant::now();
        let mut alice = PathMachine::new(PathConfig::default(), ALICE, BOB, key(), 1, now);
        alice.set_relay_connected(true, now);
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

    fn receive_list(&mut self, packet: &[u8]) -> Result<(), Rejected> {
        let usable = |address: SocketAddr| address.port() != 0;
        self.alice
            .handle_addresses(Route::Relay, packet, usable, self.now)
    }

    /// Where Alice sends pings when every candidate is due.
    fn pinged(&mut self) -> Vec<SocketAddr> {
        while self.alice.poll_transmit().is_some() {}
        // While somebody talks, nobody waits longer than this.
        self.alice.note_payload(self.now);
        self.now += PathConfig::default().slow_interval;
        self.alice.handle_timeout(self.now);
        let mut pinged: Vec<_> = std::iter::from_fn(|| self.alice.poll_transmit())
            .filter_map(|(route, _)| match route {
                Route::Direct(address) => Some(address),
                Route::Relay => None,
            })
            .collect();
        pinged.sort();
        pinged
    }

    /// Bob answers the ping that Alice now sends to this address.
    fn answer(&mut self, from: SocketAddr) {
        self.alice.handle_timeout(self.now);
        let ping = std::iter::from_fn(|| self.alice.poll_transmit())
            .filter(|(route, _)| *route == Route::Direct(from))
            .map(|(_, packet)| Probe::open(&packet, &key(), &BOB, &ALICE).unwrap())
            .find(|probe| probe.kind == Kind::Ping)
            .expect("a ping");
        let pong = pong_to(&ping).seal(&key(), &ALICE);
        assert_eq!(self.receive(from, &pong), Ok(Kind::Pong));
    }

    fn receive(&mut self, from: SocketAddr, packet: &[u8]) -> Result<Kind, Rejected> {
        self.alice
            .handle_probe(Route::Direct(from), packet, self.now)
    }
}

fn bobs_ping(sequence: u64) -> Vec<u8> {
    let ping = Probe {
        kind: Kind::Ping,
        sender: BOB,
        transaction: [7; 12],
        sequence,
    };
    ping.seal(&key(), &ALICE)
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

/// Without a relay a single answer is enough, so it has to be a genuine and new one.
#[test]
fn without_a_relay_only_a_new_answer_moves_the_path() {
    let mut bench = Bench::new();
    let pong = pong_to(&bench.next_direct_ping()).seal(&key(), &ALICE);
    assert_eq!(bench.receive(address(1), &pong), Ok(Kind::Pong));
    assert_eq!(bench.alice.route(), Route::Relay);

    bench.alice.set_relay_connected(false, bench.now);
    let ping = bench.next_direct_ping();
    let forged = pong_to(&ping).seal(&ProbeKey::from_bytes([0; 32]), &ALICE);
    let elsewhere = SocketAddr::from(([192, 0, 2, 66], 666));
    let answer = pong_to(&ping).seal(&key(), &ALICE);
    for (from, packet) in [
        (address(1), &pong),
        (address(1), &forged),
        (elsewhere, &answer),
    ] {
        assert!(bench.receive(from, packet).is_err());
        assert_eq!(bench.alice.route(), Route::Relay);
    }
    assert_eq!(bench.receive(address(1), &answer), Ok(Kind::Pong));
    let status = bench.alice.status();
    assert_eq!(status.route, Route::Direct(address(1)));
    assert_eq!(status.reason, Reason::DirectProven { probes: 2 });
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
fn only_an_answer_to_our_own_question_makes_us_forget_old_numbers() {
    let mut bench = Bench::new();
    let ping = |sequence| {
        let ping = Probe {
            kind: Kind::Ping,
            sender: BOB,
            transaction: [7; 12],
            sequence,
        };
        ping.seal(&key(), &ALICE)
    };
    let answer = |bench: &mut Bench, next| {
        let pong = Probe {
            sequence: next,
            ..pong_to(&bench.next_direct_ping())
        };
        pong.seal(&key(), &ALICE)
    };
    let old_answer = answer(&mut bench, 1);
    assert_eq!(bench.receive(address(1), &old_answer), Ok(Kind::Pong));
    assert_eq!(bench.receive(address(1), &ping(1_000)), Ok(Kind::Ping));

    // A recorded answer, and a genuine one that was overtaken by a few pings.
    assert_eq!(
        bench.receive(address(1), &old_answer),
        Err(Rejected::UnknownTransaction)
    );
    let overtaken = answer(&mut bench, 1_000 - 62);
    assert_eq!(bench.receive(address(1), &overtaken), Ok(Kind::Pong));
    for used in [5, 1_000] {
        let result = bench.receive(address(1), &ping(used));
        assert_eq!(result, Err(Rejected::Replayed), "{used}");
    }

    // Bob really counts from 5 now. What came before that is still old.
    let restarted = answer(&mut bench, 5);
    assert_eq!(bench.receive(address(1), &restarted), Ok(Kind::Pong));
    for (sequence, result) in [
        (4, Err(Rejected::Replayed)),
        (5, Ok(Kind::Ping)),
        (5, Err(Rejected::Replayed)),
        (6, Ok(Kind::Ping)),
    ] {
        let received = bench.receive(address(1), &ping(sequence));
        assert_eq!(received, result, "{sequence}");
    }
}

#[test]
fn recorded_pings_are_hardly_answered_and_cannot_move_the_path() {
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
    let pongs: Vec<_> = std::iter::from_fn(|| bench.alice.poll_transmit())
        .filter(|(_, packet)| Probe::open(packet, &key(), &BOB, &ALICE).unwrap().kind == Kind::Pong)
        .map(|(route, _)| route)
        .collect();
    // One for each new ping. Of the repetitions, all in the same moment, only one from
    // Bob's own address is answered, because he might have restarted; the attacker never.
    assert_eq!(pongs, [Route::Direct(address(1)); 51]);
    assert_eq!(bench.alice.route(), Route::Relay);
}

/// Only an answer to our own question is a sign of life. Anybody can send us recordings.
#[test]
fn pings_do_not_count_as_a_sign_of_life() {
    let mut bench = Bench::new();
    let ping = Probe {
        kind: Kind::Ping,
        sender: BOB,
        transaction: [7; 12],
        sequence: 5,
    }
    .seal(&key(), &ALICE);
    assert_eq!(bench.receive(address(1), &ping), Ok(Kind::Ping));
    assert_eq!(bench.receive(address(1), &ping), Err(Rejected::Replayed));
    assert_eq!(bench.alice.status().last_answer, None);

    let answered = pong_to(&bench.next_direct_ping()).seal(&key(), &ALICE);
    bench.receive(address(1), &answered).unwrap();
    let heard = bench.alice.status().last_answer;
    assert_eq!(heard, Some(bench.now));
    bench.now += ms(5000);
    assert!(bench.receive(address(1), &answered).is_err());
    assert_eq!(bench.receive(address(1), &ping), Err(Rejected::Replayed));
    assert_eq!(bench.alice.status().last_answer, heard);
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

/// Whoever has the key and can fake a sending address could otherwise make us bother its owner
/// for ever, with a single packet.
#[test]
fn an_address_learned_from_a_ping_is_dropped_when_nothing_comes_from_it() {
    let mut bench = Bench::new();
    let [fixed, listed, once, faithful] =
        [1, 2, 3, 4].map(|port| SocketAddr::from(([192, 0, 2, 66], port)));
    let mut sequence = 0;
    let mut ping = || {
        sequence += 1;
        let ping = Probe {
            kind: Kind::Ping,
            sender: BOB,
            transaction: [7; 12],
            sequence,
        };
        ping.seal(&key(), &ALICE)
    };
    // All four send a ping. Two of them are known in another way too, before it or after it.
    let on_list = list(1, &[listed]).seal(&key(), &ALICE);
    assert_eq!(bench.receive_list(&on_list), Ok(()));
    for from in [fixed, listed, once, faithful] {
        assert_eq!(bench.receive(from, &ping()), Ok(Kind::Ping));
    }
    bench.alice.add_candidate(fixed, bench.now);

    let start = bench.now;
    let mut last_ping_to_once = start;
    let mut pings_to_once = 0;
    let mut pinged_at_the_end = HashSet::new();
    let end = start + Duration::from_secs(3600);
    while bench.now < end {
        bench.now = bench.now.max(bench.alice.poll_timeout());
        bench.alice.handle_timeout(bench.now);
        while let Some((route, packet)) = bench.alice.poll_transmit() {
            let Route::Direct(to) = route else { continue };
            if Probe::open(&packet, &key(), &BOB, &ALICE).unwrap().kind != Kind::Ping {
                continue;
            }
            if to == once {
                pings_to_once += 1;
                last_ping_to_once = bench.now;
            }
            if to == faithful {
                // It does not hear us, but we hear it.
                let answer = bench.receive(faithful, &ping());
                assert_eq!(answer, Ok(Kind::Ping));
            }
            if bench.now > end - Duration::from_secs(10) {
                pinged_at_the_end.insert(to);
            }
        }
    }
    println!(
        "one ping made us send {pings_to_once}, the last after {:?}",
        last_ping_to_once - start
    );
    assert!(last_ping_to_once - start <= Duration::from_secs(180));
    let expected = HashSet::from([address(1), fixed, listed, faithful]);
    assert_eq!(pinged_at_the_end, expected);

    // On the list it was, and with the list it goes.
    let empty = list(2, &[]).seal(&key(), &ALICE);
    assert_eq!(bench.receive_list(&empty), Ok(()));
    assert!(!bench.pinged().contains(&listed));
}

/// Without the relay nothing may bring back the one that answered last. A computer that slept
/// for an hour also finds all its deadlines passed at once.
#[test]
fn of_the_learned_addresses_only_the_one_that_answered_last_stays() {
    let mut bench = Bench::new();
    bench.alice.set_relay_connected(false, bench.now);
    let [in_use, last] = [1, 2].map(|port| SocketAddr::from(([192, 0, 2, 7], port)));
    for (number, learned) in [(1, in_use), (2, last)] {
        bench.receive(learned, &bobs_ping(number)).unwrap();
        bench.answer(learned);
        assert_eq!(bench.alice.route(), Route::Direct(in_use));
        bench.now += ms(100);
    }

    bench.now += Duration::from_secs(3600);
    bench.alice.handle_timeout(bench.now);
    assert_eq!(bench.alice.route(), Route::Relay);
    assert_eq!(bench.pinged(), [last, address(1)]);

    // Nor can pings from false addresses push it out, however many there are.
    for number in 1..=100 {
        let from = SocketAddr::from(([192, 0, 2, 66], number));
        let result = bench.receive(from, &bobs_ping(10 + u64::from(number)));
        assert_eq!(result, Ok(Kind::Ping));
        bench.now += ms(1);
    }
    let pinged = bench.pinged();
    assert_eq!(pinged.len(), 16);
    assert!(pinged.contains(&last) && pinged.contains(&address(1)));
}

/// Fixed addresses must not make room for those that anybody can add with a ping.
#[test]
fn many_learned_addresses_do_not_push_out_a_fixed_one() {
    let mut bench = Bench::new();
    for number in 1..=100 {
        let ping = Probe {
            kind: Kind::Ping,
            sender: BOB,
            transaction: [7; 12],
            sequence: number,
        };
        let from = SocketAddr::from(([192, 0, 2, 66], number as u16));
        let result = bench.receive(from, &ping.seal(&key(), &ALICE));
        assert_eq!(result, Ok(Kind::Ping));
        bench.now += ms(1);
    }
    let pinged = bench.pinged();
    assert_eq!(pinged.len(), 16);
    assert!(pinged.contains(&address(1)));
}

fn list(sequence: u64, addresses: &[SocketAddr]) -> AddressList {
    AddressList {
        sender: BOB,
        sequence,
        addresses: addresses.to_vec(),
    }
}

/// `count` different addresses belonging to other people.
fn third_parties(start: u16, count: u16) -> Vec<SocketAddr> {
    (start..start + count)
        .map(|port| ([192, 0, 2, 1], port).into())
        .collect()
}

#[test]
fn rejected_address_lists_change_nothing() {
    let mut bench = Bench::new();
    let [good, bad] = [address(0), ([192, 0, 2, 66], 666).into()];
    let first = list(10, &[good]).seal(&key(), &ALICE);
    assert_eq!(bench.receive_list(&first), Ok(()));
    let mut expected = vec![good, address(1)];
    expected.sort();

    let newer = list(11, &[bad]);
    let sealed = newer.seal(&key(), &ALICE);
    let from_alice = AddressList {
        sender: ALICE,
        ..newer.clone()
    };
    for (packet, reason) in [
        (first, Rejected::Replayed),
        (list(9, &[bad]).seal(&key(), &ALICE), Rejected::Replayed),
        (
            newer.seal(&ProbeKey::from_bytes([0; 32]), &ALICE),
            Rejected::BadTag,
        ),
        (newer.seal(&key(), &PeerId([5; 32])), Rejected::BadTag),
        (from_alice.seal(&key(), &BOB), Rejected::WrongPeer),
        ([&sealed[..], &[0; 1400]].concat(), Rejected::BadTag),
        (sealed[..60].to_vec(), Rejected::Malformed),
    ] {
        assert_eq!(bench.receive_list(&packet), Err(reason));
    }
    // Genuine, but it did not come over the relay.
    let direct = Route::Direct(address(1));
    assert_eq!(
        bench
            .alice
            .handle_addresses(direct, &sealed, |_| true, bench.now),
        Err(Rejected::WrongRoute)
    );
    assert_eq!(bench.pinged(), expected);

    // None of that used up number 11 either.
    assert_eq!(bench.receive_list(&sealed), Ok(()));
    assert_eq!(bench.pinged(), [bad, address(1)], "good is off the list");
}

#[test]
fn an_address_list_alone_never_moves_the_path() {
    let mut bench = Bench::new();
    let claimed = address(0);
    for sequence in 1..=50 {
        let packet = list(sequence, &[claimed]).seal(&key(), &ALICE);
        assert_eq!(bench.receive_list(&packet), Ok(()));
        bench.pinged();
        assert_eq!(bench.alice.route(), Route::Relay);
        assert!(!bench.alice.has_proven(claimed));
    }
}

#[test]
fn unusable_listed_addresses_are_skipped_without_losing_the_others() {
    let mut bench = Bench::new();
    let no_port = SocketAddr::from(([192, 0, 2, 1], 0));
    let packet = list(1, &[no_port, address(0)]).seal(&key(), &ALICE);
    assert_eq!(bench.receive_list(&packet), Ok(()));
    let mut expected = vec![address(0), address(1)];
    expected.sort();
    assert_eq!(bench.pinged(), expected);
}

#[test]
fn a_peer_cannot_make_us_probe_many_third_parties() {
    let mut bench = Bench::new();
    let end = bench.now + Duration::from_secs(600);
    let mut seen = HashSet::new();
    let mut pings = 0;
    // Eight new addresses every five seconds, for ten minutes.
    for round in 0.. {
        if bench.now >= end {
            break;
        }
        let packet = list(round + 1, &third_parties(1000 + round as u16 * 8, 8));
        let result = bench.receive_list(&packet.seal(&key(), &ALICE));
        assert_eq!(result, Ok(()));
        let next = bench.now + Duration::from_secs(5);
        while bench.alice.poll_timeout() < next {
            bench.now = bench.now.max(bench.alice.poll_timeout());
            bench.alice.handle_timeout(bench.now);
            while let Some((route, _)) = bench.alice.poll_transmit() {
                if let Route::Direct(to) = route
                    && to != address(1)
                {
                    seen.insert(to);
                    pings += 1;
                }
            }
        }
        bench.now = next;
    }
    println!("{} of 960 addresses probed, {pings} pings", seen.len());
    assert!(seen.len() <= 16 + 120, "{}", seen.len());

    // A static address survives all of that, and so does the newest list's room.
    assert!(bench.pinged().contains(&address(1)));
}

#[test]
fn a_changed_list_is_answered_with_our_own_but_not_too_often() {
    let mut bench = Bench::new();
    bench.alice.set_relay_connected(true, bench.now);
    bench.alice.set_own_addresses(&[address(0)], bench.now);
    let start = bench.now;
    let mut sent = Vec::new();
    // Bob's list changes every 100 ms for three seconds, then stays the same.
    for step in 0..100u64 {
        bench.now = start + ms(step * 100);
        bench.alice.handle_timeout(bench.now);
        while let Some((route, packet)) = bench.alice.poll_transmit() {
            if looks_like_address_list(&packet) {
                assert_eq!(route, Route::Relay);
                let list = AddressList::open(&packet, &key(), &BOB, &ALICE).unwrap();
                assert_eq!(list.addresses, [address(0)]);
                sent.push(step * 100);
            }
        }
        let port = 1 + step.min(30) as u16;
        let packet = list(step + 1, &third_parties(port, 1)).seal(&key(), &ALICE);
        assert_eq!(bench.receive_list(&packet), Ok(()));
    }
    println!("sent after {sent:?} ms");
    assert!(sent.windows(2).all(|two| two[1] - two[0] >= 250));
    let last_change = 3_000;
    let answer = sent.iter().find(|&&time| time > last_change);
    assert!(answer.is_some_and(|time| *time <= last_change + 400));
    assert!(sent.len() <= 14, "{sent:?}");
}
