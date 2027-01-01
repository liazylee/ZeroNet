//! Two devices in random worlds: several ways between them that come, go, lose packets or are too
//! narrow, people who talk and stop talking, restarts and changes of network. The relay works all
//! the time, so whoever talks may never wait for long. An independent tester found three mistakes
//! like this that no single case had shown.

use std::{
    net::SocketAddr,
    time::{Duration, Instant},
};

use meshnet_connectivity::{
    PathConfig, PeerId, ProbeKey, Route, addresses::looks_like_address_list, path::PathMachine,
};

const IDS: [PeerId; 2] = [PeerId([1; 32]), PeerId([2; 32])];
const TALK_EVERY: Duration = Duration::from_millis(50);
const FULL_PACKET: usize = 1312;
const WAYS: [[&str; 2]; 4] = [
    ["203.0.113.1:1", "198.51.100.1:1"],
    ["10.0.0.1:1", "10.0.0.2:1"],
    ["[2001:db8::1]:1", "[2001:db8::2]:1"],
    ["192.168.7.1:1", "192.168.7.2:1"],
];

fn ms(value: u64) -> Duration {
    Duration::from_millis(value)
}

struct Random(u64);

impl Random {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) % limit
    }
}

#[derive(Debug)]
struct Way {
    addresses: [SocketAddr; 2],
    /// From each side.
    works: [bool; 2],
    loss_percent: u64,
    delay: Duration,
    jitter_ms: u64,
    /// Larger packets disappear.
    widest: usize,
}

struct Side {
    machine: PathMachine,
    /// Since the other one was last heard, while somebody talks.
    heard: Option<Duration>,
    longest_wait: Duration,
    longest_silence: Duration,
    /// Bytes of probes, without the relay.
    probed: usize,
}

enum Packet {
    Probe(Vec<u8>),
    Payload,
}

struct World {
    start: Instant,
    now: Duration,
    sides: [Side; 2],
    ways: Vec<Way>,
    relay_delay: Duration,
    /// (arrival, receiver, route as the receiver sees it, packet)
    transit: Vec<(Duration, usize, Route, Packet)>,
    next_word: Option<Duration>,
    random: Random,
}

impl World {
    fn new(ways: Vec<Way>, relay_delay: Duration, random: Random) -> Self {
        let start = Instant::now();
        let sides = [0, 1].map(|side| Side {
            machine: machine(side, &ways, 1_000_000, start),
            heard: None,
            longest_wait: ms(0),
            longest_silence: ms(0),
            probed: 0,
        });
        Self {
            start,
            now: ms(0),
            sides,
            ways,
            relay_delay,
            transit: Vec::new(),
            next_word: None,
            random,
        }
    }

    fn talk(&mut self, talking: bool) {
        self.next_word = talking.then_some(self.now);
        for side in &mut self.sides {
            side.heard = talking.then_some(self.now);
        }
    }

    fn send(&mut self, from: usize, route: Route, packet: Packet) {
        let length = match &packet {
            Packet::Probe(bytes) => bytes.len(),
            Packet::Payload => FULL_PACKET,
        };
        let (arrival, seen_as) = match route {
            Route::Relay => (self.now + self.relay_delay, Route::Relay),
            Route::Direct(to) => {
                if matches!(packet, Packet::Probe(_)) {
                    self.sides[from].probed += length;
                }
                let Some(way) = self.ways.iter().find(|w| w.addresses[1 - from] == to) else {
                    return;
                };
                let is_lost = self.random.below(100) < way.loss_percent;
                if !way.works[from] || length > way.widest || is_lost {
                    return;
                }
                let delay = way.delay + ms(self.random.below(way.jitter_ms + 1));
                (self.now + delay, Route::Direct(way.addresses[from]))
            }
        };
        self.transit.push((arrival, 1 - from, seen_as, packet));
    }

    fn run_until(&mut self, end: Duration) {
        loop {
            for side in 0..2 {
                while let Some((route, packet)) = self.sides[side].machine.poll_transmit() {
                    self.send(side, route, Packet::Probe(packet));
                }
                let side = &mut self.sides[side];
                if let Some(answer) = side.machine.status().last_answer {
                    let silence = self.start + self.now - answer;
                    side.longest_silence = side.longest_silence.max(silence);
                }
                if let Some(heard) = side.heard {
                    side.longest_wait = side.longest_wait.max(self.now - heard);
                }
            }
            let timers = self.sides.iter().map(|side| side.machine.poll_timeout());
            let timers = timers.map(|at| at.saturating_duration_since(self.start));
            let arrivals = self.transit.iter().map(|packet| packet.0);
            let next = timers.chain(arrivals).chain(self.next_word).min().unwrap();
            if next > end {
                self.now = end;
                return;
            }
            self.now = self.now.max(next);
            let (time, now) = (self.now, self.start + self.now);

            let arrived: Vec<_> = self.transit.extract_if(.., |p| p.0 <= time).collect();
            for (_, side, route, packet) in arrived {
                let side = &mut self.sides[side];
                match packet {
                    Packet::Probe(packet) if looks_like_address_list(&packet) => {
                        let _ = side.machine.handle_addresses(route, &packet, |_| true, now);
                    }
                    Packet::Probe(packet) => {
                        let _ = side.machine.handle_probe(route, &packet, now);
                    }
                    Packet::Payload => {
                        side.machine.note_payload(now);
                        side.heard = side.heard.map(|_| time);
                    }
                }
            }
            if self.next_word.is_some_and(|word| word <= time) {
                self.next_word = Some(time + TALK_EVERY);
                for side in 0..2 {
                    self.sides[side].machine.note_payload(now);
                    let route = self.sides[side].machine.route();
                    self.send(side, route, Packet::Payload);
                }
            }
            for side in &mut self.sides {
                side.machine.handle_timeout(now);
            }
        }
    }

    fn routes(&self) -> [Route; 2] {
        [0, 1].map(|side| self.sides[side].machine.route())
    }
}

fn machine(side: usize, ways: &[Way], sequence: u64, now: Instant) -> PathMachine {
    let key = ProbeKey::from_bytes([9; 32]);
    let (own, peer) = (IDS[side], IDS[1 - side]);
    let mut machine = PathMachine::new(PathConfig::default(), own, peer, key, sequence, now);
    machine.set_relay_connected(true, now);
    let addresses: Vec<_> = ways.iter().map(|way| way.addresses[side]).collect();
    machine.set_own_addresses(&addresses, now);
    machine
}

fn way(kind: usize, delay: Duration) -> Way {
    Way {
        addresses: WAYS[kind].map(|address| address.parse().unwrap()),
        works: [true; 2],
        loss_percent: 0,
        delay,
        jitter_ms: 0,
        widest: 9000,
    }
}

/// Lets a random world live for about twenty minutes. Returns the longest wait for payload and
/// the longest time without an answer.
fn live(seed: u64) -> (Duration, Duration) {
    let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let (count, first) = (1 + random.below(4), random.below(4));
    let ways = (first..first + count).map(|kind| {
        let mut way = way(kind as usize % 4, ms(1 + random.below(120)));
        way.jitter_ms = random.below(20);
        way.loss_percent = [0, 0, 2, 5][random.below(4) as usize];
        way.works = [0, 1].map(|_| random.below(5) > 0);
        if way.addresses[0].is_ipv6() && random.below(2) == 0 {
            way.widest = 1280;
        }
        way
    });
    let ways: Vec<_> = ways.collect();
    let relay_delay = ms(10 + random.below(150));
    let mut world = World::new(ways, relay_delay, random);
    world.talk(true);
    for _ in 0..40 {
        let wait = 500 + world.random.below(1000) * world.random.below(60);
        world.run_until(world.now + ms(wait));
        let side = world.random.below(2) as usize;
        let way = world.random.below(count) as usize;
        let now = world.start + world.now;
        match world.random.below(10) {
            0..=5 => {
                let works = &mut world.ways[way].works;
                works[side] = !works[side];
                if world.random.below(3) > 0 {
                    works[1 - side] = works[side];
                }
            }
            6 | 7 => world.talk(world.next_word.is_none()),
            8 => world.sides[side].machine.network_changed(now),
            _ => {
                let clock = [1, 5_000_000][world.random.below(2) as usize];
                let clock = clock + world.random.below(1000);
                world.sides[side].machine = machine(side, &world.ways, clock, now);
            }
        }
    }
    let wait = world.sides.iter().map(|side| side.longest_wait).max();
    let silence = world.sides.iter().map(|side| side.longest_silence).max();

    // In peace, both use a way on which full packets arrive, if there is one.
    for way in &mut world.ways {
        way.works = [true; 2];
        way.loss_percent = 0;
    }
    world.talk(true);
    world.run_until(world.now + Duration::from_secs(90));
    let good = world.ways.iter().filter(|way| way.widest >= FULL_PACKET);
    let good: Vec<_> = good.map(|way| way.addresses).collect();
    for (side, route) in world.routes().into_iter().enumerate() {
        let is_good = match route {
            Route::Relay => good.is_empty(),
            Route::Direct(to) => good.iter().any(|addresses| addresses[1 - side] == to),
        };
        assert!(is_good, "world {seed}: {route} in {:?}", world.ways);
    }
    (wait.unwrap(), silence.unwrap())
}

#[test]
fn whoever_talks_never_waits_for_long_whatever_happens_to_the_ways() {
    const THREADS: u64 = 8;
    let worst = std::thread::scope(|scope| {
        let parts = [(); THREADS as usize];
        let mut first = 0;
        let parts = parts.map(|()| {
            first += 1;
            scope.spawn(move || {
                let seeds = (first..=400).step_by(THREADS as usize);
                seeds.map(live).fold((ms(0), ms(0)), |one, other| {
                    (one.0.max(other.0), one.1.max(other.1))
                })
            })
        });
        parts.map(|part| part.join().unwrap())
    });
    let wait = worst.iter().map(|worst| worst.0).max().unwrap();
    let silence = worst.iter().map(|worst| worst.1).max().unwrap();
    println!("longest wait {wait:?}, longest time without an answer {silence:?}");
    // Each side finds out by itself, one may need a second longer for a slow and lossy way.
    assert!(wait < ms(4_500), "{wait:?}");
    // From then on the status says that the peer is gone.
    assert!(silence < ms(20_000), "{silence:?}");
}

/// Both pull each other's next question forward. That may not undo the pause after a large one
/// was lost.
#[test]
fn a_narrow_way_costs_little_while_nobody_talks() {
    let narrow = Way {
        widest: 1280,
        ..way(2, ms(10))
    };
    let mut world = World::new(vec![narrow], ms(25), Random(1));
    world.run_until(Duration::from_secs(600));
    for side in &mut world.sides {
        side.probed = 0;
    }
    world.run_until(Duration::from_secs(4200));
    assert_eq!(world.routes(), [Route::Relay; 2]);
    let bytes = world.sides.iter().map(|side| side.probed).max().unwrap();
    println!("{bytes} bytes in an hour");
    assert!(bytes < 400_000, "{bytes}");
}
