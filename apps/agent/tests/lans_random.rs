//! Many quick reloads, changing networks, deleted routes and a system that sometimes refuses,
//! in random order. No route may ever lead into the tunnel without being excluded.

use std::{
    collections::BTreeSet,
    io,
    net::IpAddr,
    ops::RangeInclusive,
    sync::{Arc, Mutex},
    time::Duration,
};

use meshnet_agent::{
    lans::{self, METRIC, System, range},
    local_networks::{LocalNetwork, Reach},
};
use meshnet_engine::{Config, Prefix};
use meshnet_gateway::{Lan, Report};

struct Random(u64);
impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % limit as u64) as usize
    }
}

struct State {
    random: Random,
    fails: bool,
    networks: Vec<LocalNetwork>,
    routes: BTreeSet<Prefix>,
    /// The address is on the card, and the route to the virtual network is there.
    way_in: (bool, bool),
    excluded: Vec<RangeInclusive<IpAddr>>,
    forwarded: Vec<Lan>,
    stopped: bool,
}

impl State {
    fn refuses(&mut self) -> bool {
        self.fails && self.random.below(6) == 0
    }
    fn check(&self) {
        for route in &self.routes {
            assert!(
                self.excluded.contains(&range(*route)),
                "{route} leads into the tunnel but is not excluded"
            );
        }
    }
}

#[derive(Clone)]
struct Fake(Arc<Mutex<State>>);

impl Fake {
    fn with<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        change(&mut self.0.lock().unwrap())
    }
}

impl System for Fake {
    fn restore_address(&mut self) -> io::Result<bool> {
        let mut state = self.0.lock().unwrap();
        if state.way_in.0 {
            return Ok(false);
        }
        if state.refuses() {
            return Err(io::Error::other("no"));
        }
        state.way_in = (true, true);
        Ok(true)
    }
    fn restore_way_in(&mut self) -> io::Result<()> {
        let mut state = self.0.lock().unwrap();
        if state.refuses() {
            return Err(io::Error::other("no"));
        }
        assert!(!state.way_in.1, "added twice");
        state.way_in.1 = true;
        Ok(())
    }
    fn local_networks(&mut self) -> io::Result<Vec<LocalNetwork>> {
        let mut state = self.0.lock().unwrap();
        if state.refuses() {
            Err(io::Error::other("no"))
        } else {
            Ok(state.networks.clone())
        }
    }
    fn own_routes(&mut self) -> io::Result<BTreeSet<Prefix>> {
        let mut state = self.0.lock().unwrap();
        if state.refuses() {
            Err(io::Error::other("no"))
        } else {
            let mut routes = state.routes.clone();
            if state.way_in.1 {
                routes.insert("10.77.0.0/24".parse().unwrap());
            }
            Ok(routes)
        }
    }
    fn add_route(&mut self, to: Prefix) -> io::Result<()> {
        let mut state = self.0.lock().unwrap();
        if state.refuses() {
            return Err(io::Error::other("no"));
        }
        assert!(state.routes.insert(to), "{to} added twice");
        state.check();
        Ok(())
    }
    fn remove_route(&mut self, to: Prefix) -> io::Result<()> {
        let mut state = self.0.lock().unwrap();
        if state.refuses() {
            return Err(io::Error::other("no"));
        }
        // Somebody else may have been faster.
        state.routes.remove(&to);
        Ok(())
    }
    fn exclude(&mut self, addresses: Vec<RangeInclusive<IpAddr>>) {
        let mut state = self.0.lock().unwrap();
        state.excluded = addresses;
        state.check();
    }
    fn forward(&mut self, lans: &[Lan]) -> Result<Report, String> {
        let mut state = self.0.lock().unwrap();
        if state.refuses() {
            return Err("no".into());
        }
        state.forwarded = lans.to_vec();
        Ok(Report {
            restored: false,
            blockers: Ok(Vec::new()),
        })
    }
    fn stop(&mut self) -> Result<(), String> {
        self.0.lock().unwrap().stopped = true;
        Ok(())
    }
}

const BLOCKS: [&str; 5] = [
    "192.168.10.0/24",
    "192.168.20.0/24",
    "192.168.20.128/25",
    "10.5.0.0/16",
    "172.16.5.8/32",
];

fn config(own: &[&str], theirs: &[&str]) -> Option<Config> {
    format!(
        "[device]\nname = \"me\"\nid = 1\naddress = \"10.77.0.2\"\nnetwork = \"10.77.0.0/24\"\ntunnel_key_file = \"a\"\n\
         path_key_file = \"b\"\npublishes = {own:?}\n[[peers]]\nname = \"gate\"\nid = 2\naddress = \"10.77.0.3\"\n\
         tunnel_key = \"3p7bfXt9wbTTW2HC7OQ1Nz+DQ8hbeGdNrfx+FG+IK08=\"\n\
         path_id = \"8139770ea87d175f56a35466c34c7ecccb8d8a91b4ee37a25df60f5b8fc9b394\"\npublishes = {theirs:?}\n"
    )
    .parse()
    .ok()
}

#[tokio::test(flavor = "multi_thread")]
async fn quick_reloads_in_changing_networks_end_in_the_right_state() {
    let runs: Vec<_> = (1..=6).map(|seed| tokio::spawn(run(seed))).collect();
    for run in runs {
        run.await.unwrap();
    }
}

async fn run(seed: u64) {
    let mut random = Random(seed * 0x9E37_79B9);
    let fake = Fake(Arc::new(Mutex::new(State {
        random: Random(seed * 77),
        fails: false,
        networks: Vec::new(),
        routes: BTreeSet::new(),
        way_in: (true, true),
        excluded: Vec::new(),
        forwarded: Vec::new(),
        stopped: false,
    })));
    let mut last = config(&[], &[]).unwrap();
    let running = lans::start(fake.clone(), last.clone(), Duration::from_millis(3), |_| {})
        .await
        .unwrap();
    let tell = running.config_changed();
    for _ in 0..300 {
        let mut some = |n| {
            BLOCKS
                .iter()
                .copied()
                .filter(|_| random.below(n) == 0)
                .collect::<Vec<_>>()
        };
        let (own, theirs, here) = (some(5), some(2), some(4));
        if let Some(new) = config(&own, &theirs) {
            tell(&new);
            last = new;
        }
        let networks = here
            .iter()
            .map(|prefix| LocalNetwork {
                prefix: prefix.parse().unwrap(),
                interface: Some("eth0".into()),
                reach: match random.below(5) {
                    0 => Reach::Router,
                    1 => Reach::Nowhere {
                        metric: [0, METRIC, u32::MAX][random.below(3)],
                    },
                    _ => Reach::Attached,
                },
            })
            .collect();
        fake.with(|state| {
            state.fails = true;
            state.networks = networks;
            if random.below(4) == 0 {
                state.routes.pop_first();
            }
            match random.below(12) {
                0 => state.way_in = (false, false),
                1 => state.way_in.1 = false,
                _ => {}
            }
        });
        if random.below(5) == 0 {
            tokio::time::sleep(Duration::from_millis(random.below(6) as u64)).await;
        }
    }

    // Nothing refuses any more. Orders are followed in turn, so when it has stopped, it has
    // looked at least once more, with the last config.
    fake.with(|state| {
        state.fails = false;
        state.routes.pop_last();
        state.way_in = [(true, true), (true, false), (false, false)][seed as usize % 3];
    });
    tell(&last);
    running.stop().await;
    fake.with(|state| {
        assert!(state.stopped);
        assert_eq!(state.way_in, (true, true), "seed {seed}");
        let theirs = last.peers()[0].publishes.iter().copied();
        let wanted: BTreeSet<_> = theirs
            .filter(|p| !state.networks.iter().any(|n| n.competes_with(*p, METRIC)))
            .collect();
        assert_eq!(state.routes, wanted, "seed {seed}");
        assert_eq!(
            state.excluded.len().max(1),
            wanted.len() + 1,
            "seed {seed}: {:?}",
            state.excluded
        );
        let is_in = |p: &Prefix| {
            let mut networks = state.networks.iter();
            networks.any(|n| n.reach == Reach::Attached && n.prefix.net().contains(&p.net()))
        };
        let own = last.device().publishes.iter().copied();
        let published: Vec<_> = own.filter(is_in).collect();
        let forwarded: Vec<_> = state.forwarded.iter().map(|lan| lan.prefix).collect();
        assert_eq!(forwarded, published, "seed {seed}");
    });
}
