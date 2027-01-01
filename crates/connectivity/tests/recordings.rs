//! Two devices that restart with any clock and move to other addresses, and somebody who
//! recorded everything and plays it to them from anywhere, also through the relay.

use std::{
    collections::HashSet,
    net::SocketAddr,
    time::{Duration, Instant},
};

use meshnet_connectivity::{
    PathConfig, PeerId, ProbeKey, Route,
    addresses::looks_like_address_list,
    path::PathMachine,
    probe::{Kind, Probe},
};

struct Random(u64);
impl Random {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % limit
    }
}

const IDS: [PeerId; 2] = [PeerId([1; 32]), PeerId([2; 32])];

/// Whether `packet` is a ping for `side`.
fn is_ping(side: usize, packet: &[u8]) -> bool {
    let key = ProbeKey::from_bytes([42; 32]);
    Probe::open(packet, &key, &IDS[side], &IDS[1 - side])
        .is_ok_and(|probe| probe.kind == Kind::Ping)
}

fn ms(value: u64) -> Duration {
    Duration::from_millis(value)
}

struct World {
    now: Instant,
    machines: [PathMachine; 2],
    addresses: [SocketAddr; 2],
    genuine: HashSet<SocketAddr>,
    transit: Vec<(Instant, usize, Route, Vec<u8>)>,
    /// (for whom, came over the relay, packet)
    recorded: Vec<(usize, bool, Vec<u8>)>,
    random: Random,
    loss: u64,
    /// Whether payload goes back and forth all the time.
    talking: bool,
}

fn machine(side: usize, clock: u64, address: SocketAddr, now: Instant) -> PathMachine {
    let key = ProbeKey::from_bytes([42; 32]);
    let mut machine = PathMachine::new(
        PathConfig::default(),
        IDS[side],
        IDS[1 - side],
        key,
        clock,
        now,
    );
    machine.set_relay_connected(true, now);
    machine.set_own_addresses(&[address], now);
    machine
}

impl World {
    fn new(seed: u64) -> Self {
        let now = Instant::now();
        let addresses = [
            ([203, 0, 113, 1], 1000).into(),
            ([198, 51, 100, 1], 2000).into(),
        ];
        Self {
            now,
            machines: [
                machine(0, 1_000_000_000, addresses[0], now),
                machine(1, 1_000_000_000, addresses[1], now),
            ],
            addresses,
            genuine: addresses.into(),
            transit: Vec::new(),
            recorded: Vec::new(),
            random: Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1),
            loss: 0,
            talking: true,
        }
    }

    fn restart(&mut self, side: usize, clock: u64) {
        self.machines[side] = machine(side, clock, self.addresses[side], self.now);
    }

    fn step(&mut self) {
        self.now += ms(10);
        for side in 0..2 {
            if self.talking {
                self.machines[side].note_payload(self.now);
            }
            self.machines[side].handle_timeout(self.now);
            while let Some((route, packet)) = self.machines[side].poll_transmit() {
                self.recorded
                    .push((1 - side, route == Route::Relay, packet.clone()));
                let (delay, seen_as) = match route {
                    Route::Relay => (ms(40), Route::Relay),
                    Route::Direct(to) if to != self.addresses[1 - side] => continue,
                    Route::Direct(_) => (ms(10), Route::Direct(self.addresses[side])),
                };
                if self.random.below(100) >= self.loss {
                    self.transit
                        .push((self.now + delay, 1 - side, seen_as, packet));
                }
            }
        }
        let now = self.now;
        let (due, later): (Vec<_>, Vec<_>) = self.transit.drain(..).partition(|p| p.0 <= now);
        self.transit = later;
        for (_, side, route, packet) in due {
            self.receive(side, route, &packet);
        }
    }

    fn receive(&mut self, side: usize, route: Route, packet: &[u8]) {
        let machine = &mut self.machines[side];
        if looks_like_address_list(packet) {
            let _ = machine.handle_addresses(route, packet, |_| true, self.now);
        } else {
            let _ = machine.handle_probe(route, packet, self.now);
        }
        let after = machine.route();
        if let Route::Direct(address) = after {
            assert!(
                self.genuine.contains(&address),
                "the path leads to {address}"
            );
        }
    }

    fn replay_anything(&mut self) {
        let (side, relay, packet) =
            self.recorded[self.random.below(self.recorded.len() as u64) as usize].clone();
        let from = match self.random.below(4) {
            0 if relay => Route::Relay,
            1 => Route::Direct(self.addresses[1 - side]), // a false sender address
            _ => Route::Direct(([192, 0, 2, self.random.below(250) as u8], 7).into()),
        };
        self.receive(side, from, &packet);
    }

    fn both_direct(&self) -> bool {
        (0..2).all(|side| self.machines[side].route() == Route::Direct(self.addresses[1 - side]))
    }

    /// Seconds until both use each other's real address.
    fn seconds_until_direct(&mut self, limit: u64) -> Option<u64> {
        for step in 0..limit * 100 {
            if self.both_direct() {
                return Some(step / 100);
            }
            self.step();
        }
        None
    }
}

/// Lets a random world live for a while, with restarts, moves and loss, then leaves it in
/// peace. Returns the seconds until both devices use the direct path again.
fn chaos(seed: u64, attacker: bool, both_clocks: bool, talking: bool) -> u64 {
    let mut world = World::new(seed);
    world.talking = talking;
    for _ in 0..(5 + world.random.below(40)) * 100 {
        world.step();
        if world.random.below(700) == 0 {
            let side = world.random.below(2) as usize;
            if world.random.below(3) == 0 {
                world.addresses[side].set_port(1000 + world.random.below(60_000) as u16);
                world.genuine.insert(world.addresses[side]);
            }
            const CLOCKS: [u64; 7] = [
                0,
                1,
                500_000_000,
                999_999_990,
                1_000_000_050,
                2_000_000_000,
                5_000_000_000,
            ];
            let clock = CLOCKS[world.random.below(CLOCKS.len() as u64) as usize];
            // Later than ever before.
            let right = 10_000_000_000 + world.recorded.len() as u64 * 1_000_000;
            world.restart(
                side,
                if side == 0 || both_clocks {
                    clock
                } else {
                    right
                },
            );
        }
        if attacker && world.random.below(5) == 0 && !world.recorded.is_empty() {
            world.replay_anything();
        }
        if world.random.below(300) == 0 {
            world.loss = world.random.below(30);
        }
    }
    world.loss = 0;
    world
        .seconds_until_direct(600)
        .unwrap_or_else(|| panic!("world {seed}: no direct path within 10 minutes"))
}

#[test]
fn no_clocks_and_no_recordings_keep_two_devices_apart() {
    std::thread::scope(|scope| {
        for situation in 0..8 {
            let [attacker, both_clocks, talking] = [1, 2, 4].map(|bit| situation & bit != 0);
            scope.spawn(move || {
                let slowest = (1..=200).map(|seed| chaos(seed, attacker, both_clocks, talking));
                let slowest = slowest.max().unwrap();
                println!(
                    "attacker: {attacker}, both clocks wrong: {both_clocks}, talking: {talking}: \
                     {slowest} s"
                );
                // Who has nothing to say loses nothing meanwhile: the relay carries the rest.
                let limit = if talking { 40 } else { 120 };
                assert!(slowest <= limit, "{slowest} s");
            });
        }
    });
}

/// As after a power cut at a place where no computer has a clock with a battery. Each
/// remembers a high number that the other cannot reach.
#[test]
fn one_old_ping_to_each_does_not_keep_two_devices_apart() {
    let mut world = World::new(3);
    world.seconds_until_direct(30).unwrap();
    let old = [0, 1].map(|side| {
        let mut newest_first = world.recorded.iter().rev();
        let found = newest_first.find(|(to, _, packet)| *to == side && is_ping(side, packet));
        found.unwrap().2.clone()
    });
    for side in 0..2 {
        world.restart(side, 5_000 + side as u64);
    }
    for (side, ping) in old.iter().enumerate() {
        let far_away = Route::Direct(([192, 0, 2, 66], 7).into());
        world.receive(side, far_away, ping);
    }
    let seconds = world.seconds_until_direct(3600);
    assert!(seconds.is_some_and(|s| s <= 10), "{seconds:?}");
}
