//! A pretend computer, which writes down what is asked of it, in order.

use std::sync::{Arc, Mutex};

use meshnet_gateway::{Blocker, foreign::Owner};

use super::*;

#[derive(Default)]
struct State {
    networks: Vec<LocalNetwork>,
    routes: BTreeSet<Prefix>,
    asked: Vec<String>,
    said: Vec<String>,
    fails: Option<&'static str>,
    blockers: Vec<Blocker>,
    /// Another program has removed this device's address from the card.
    no_address: bool,
    /// Or the route to the virtual network.
    no_way_in: bool,
}

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<State>>);

impl Fake {
    fn with<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        change(&mut self.0.lock().unwrap())
    }

    fn ask(&self, what: &str, detail: String) -> io::Result<()> {
        self.with(|state| {
            state.asked.push(format!("{what} {detail}"));
            match state.fails {
                Some(fails) if fails == what => Err(io::Error::other("no")),
                _ => Ok(()),
            }
        })
    }

    /// Since the last call.
    fn asked(&self) -> Vec<String> {
        self.with(|state| std::mem::take(&mut state.asked))
    }

    fn said(&self) -> Vec<String> {
        self.with(|state| std::mem::take(&mut state.said))
    }

    fn is_in(&self, networks: &[(&str, &str, bool)]) {
        let networks = networks
            .iter()
            .map(|(prefix, card, attached)| LocalNetwork {
                prefix: prefix.parse().unwrap(),
                interface: Some((*card).into()),
                reach: match attached {
                    true => Reach::Attached,
                    false => Reach::Router,
                },
            });
        self.with(|state| state.networks = networks.collect());
    }
}

impl System for Fake {
    fn restore_address(&mut self) -> io::Result<bool> {
        if !self.with(|state| state.no_address) {
            return Ok(false);
        }
        self.ask("address", String::new())?;
        // The route comes with it.
        self.with(|state| (state.no_address, state.no_way_in) = (false, false));
        Ok(true)
    }

    fn restore_way_in(&mut self) -> io::Result<()> {
        self.ask("way in", String::new())?;
        self.with(|state| state.no_way_in = false);
        Ok(())
    }

    fn local_networks(&mut self) -> io::Result<Vec<LocalNetwork>> {
        self.with(|state| match state.fails {
            Some("networks") => Err(io::Error::other("no")),
            _ => Ok(state.networks.clone()),
        })
    }

    fn own_routes(&mut self) -> io::Result<BTreeSet<Prefix>> {
        Ok(self.with(|state| {
            let mut routes = state.routes.clone();
            if !state.no_way_in {
                routes.insert("10.77.0.0/24".parse().unwrap());
            }
            routes
        }))
    }

    fn add_route(&mut self, to: Prefix) -> io::Result<()> {
        self.ask("add", to.to_string())?;
        self.with(|state| state.routes.insert(to));
        Ok(())
    }

    fn remove_route(&mut self, to: Prefix) -> io::Result<()> {
        self.ask("remove", to.to_string())?;
        self.with(|state| state.routes.remove(&to));
        Ok(())
    }

    fn exclude(&mut self, addresses: Vec<RangeInclusive<IpAddr>>) {
        let first = addresses.iter().map(|range| range.start().to_string());
        let _ = self.ask("exclude", first.collect::<Vec<_>>().join(" "));
    }

    fn forward(&mut self, lans: &[Lan]) -> Result<Report, String> {
        let lans: Vec<_> = lans
            .iter()
            .map(|lan| format!("{} on {}", lan.prefix, lan.card))
            .collect();
        self.ask("forward", lans.join(", "))
            .map_err(|error| error.to_string())?;
        Ok(Report {
            restored: false,
            blockers: Ok(self.with(|state| state.blockers.clone())),
        })
    }

    fn stop(&mut self) -> Result<(), String> {
        self.ask("stop", String::new())
            .map_err(|error| error.to_string())
    }
}

/// `own` is published by this device, `theirs` by its peer "gate".
fn config(own: &[&str], theirs: &[&str]) -> Config {
    let key = "3p7bfXt9wbTTW2HC7OQ1Nz+DQ8hbeGdNrfx+FG+IK08=";
    let id = "8139770ea87d175f56a35466c34c7ecccb8d8a91b4ee37a25df60f5b8fc9b394";
    format!(
        "[device]\nname = \"me\"\nid = 1\naddress = \"10.77.0.2\"\nnetwork = \"10.77.0.0/24\"\n\
         tunnel_key_file = \"a\"\npath_key_file = \"b\"\npublishes = {own:?}\n\
         [[peers]]\nname = \"gate\"\nid = 2\naddress = \"10.77.0.3\"\ntunnel_key = \"{key}\"\n\
         path_id = \"{id}\"\npublishes = {theirs:?}\n"
    )
    .parse()
    .unwrap()
}

fn lookout(fake: &Fake, config: Config) -> Lookout<Fake, impl Fn(String) + use<>> {
    let listener = fake.clone();
    Lookout {
        system: fake.clone(),
        say: move |line| listener.with(|state| state.said.push(line)),
        config,
        routes: BTreeSet::new(),
        excluded: BTreeSet::new(),
        said: BTreeMap::new(),
        found: watch::channel(Found::default()).0,
    }
}

const LAN: &str = "192.168.10.0/24";
const HOME: (&str, &str, bool) = ("192.168.1.0/24", "wlan0", true);

/// A route into the tunnel must never exist while encrypted packets may still use it.
#[test]
fn addresses_are_excluded_before_the_route_exists_and_until_it_is_gone() {
    let fake = Fake::default();
    fake.is_in(&[HOME]);
    let mut lookout = lookout(&fake, config(&[], &[LAN]));
    lookout.look().unwrap();
    assert_eq!(
        fake.asked(),
        [
            "exclude 10.77.0.0 192.168.10.0",
            "add 192.168.10.0/24",
            "forward "
        ]
    );
    assert_eq!(
        fake.said(),
        ["192.168.10.0/24: the way there is through gate"]
    );
    lookout.look().unwrap();
    assert_eq!(fake.asked(), ["forward "], "nothing twice");

    lookout.config = config(&[], &["192.168.11.0/24"]);
    lookout.look().unwrap();
    assert_eq!(
        fake.asked(),
        [
            "remove 192.168.10.0/24",
            "exclude 10.77.0.0 192.168.11.0",
            "add 192.168.11.0/24",
            "forward "
        ]
    );

    // While the old route is stuck, its addresses stay excluded.
    fake.with(|state| state.fails = Some("remove"));
    lookout.config = config(&[], &[]);
    lookout.look().unwrap();
    assert_eq!(fake.asked(), ["remove 192.168.11.0/24", "forward "]);
    fake.with(|state| state.fails = None);
    lookout.look().unwrap();
    assert_eq!(
        fake.asked(),
        ["remove 192.168.11.0/24", "exclude 10.77.0.0", "forward "]
    );
}

#[test]
fn the_computers_own_network_goes_first_whenever_it_appears() {
    let fake = Fake::default();
    fake.is_in(&[HOME, (LAN, "eth0", true)]);
    let mut lookout = lookout(&fake, config(&[], &[LAN, "192.168.11.0/24"]));
    lookout.look().unwrap();
    // The other network works, and the gateway can be reached directly in the own one.
    assert_eq!(
        fake.asked(),
        [
            "exclude 10.77.0.0 192.168.11.0",
            "add 192.168.11.0/24",
            "forward "
        ]
    );
    let why = "192.168.10.0/24: not reachable through gate, because this computer is itself in 192.168.10.0/24. Its own network goes first";
    assert_eq!(fake.said()[0], why);

    fake.is_in(&[HOME]);
    lookout.look().unwrap();
    assert_eq!(
        fake.asked(),
        [
            "exclude 10.77.0.0 192.168.10.0 192.168.11.0",
            "add 192.168.10.0/24",
            "forward "
        ]
    );
    assert_eq!(
        fake.said(),
        ["192.168.10.0/24: the way there is through gate"]
    );

    // A part of it, or something around it, through another VPN: just the same.
    for other in ["192.168.10.128/25", "192.168.0.0/16"] {
        fake.is_in(&[HOME, (other, "tun7", false)]);
        lookout.look().unwrap();
        assert_eq!(fake.asked()[0], "remove 192.168.10.0/24");
        fake.is_in(&[HOME]);
        lookout.look().unwrap();
        assert_eq!(fake.asked()[1], "add 192.168.10.0/24");
    }
}

/// Such a route has the better number, so ours would be there and do nothing.
#[test]
fn a_route_that_throws_the_same_addresses_away_goes_first_too() {
    let fake = Fake::default();
    let throws_away = |prefix: &str, metric| {
        fake.with(|state| {
            state.networks = vec![LocalNetwork {
                prefix: prefix.parse().unwrap(),
                interface: None,
                reach: Reach::Nowhere { metric },
            }];
        });
    };
    let mut lookout = lookout(&fake, config(&[], &[LAN]));
    for prefix in [LAN, "192.168.10.128/25"] {
        throws_away(prefix, 0);
        lookout.look().unwrap();
        assert_eq!(fake.asked(), ["forward "], "no route");
        let why = format!(
            "192.168.10.0/24: not reachable through gate, because a route of this computer throws away what goes to {prefix}. Its own routes go first"
        );
        assert_eq!(fake.said(), [why]);
    }
    // Ours is the smaller one, and wins. Or it has the better number.
    for (prefix, metric) in [("192.168.0.0/16", 0), (LAN, 4_278_198_272)] {
        throws_away(prefix, metric);
        lookout.look().unwrap();
        assert_eq!(
            fake.said(),
            ["192.168.10.0/24: the way there is through gate"]
        );
        throws_away(LAN, 0);
        lookout.look().unwrap();
        assert_eq!(fake.said().len(), 1);
    }
}

#[test]
fn a_route_that_somebody_deletes_is_put_back() {
    let fake = Fake::default();
    fake.is_in(&[HOME]);
    let mut lookout = lookout(&fake, config(&[], &[LAN]));
    lookout.look().unwrap();
    fake.asked();
    fake.said();
    fake.with(|state| state.routes.clear());
    lookout.look().unwrap();
    // Its addresses were excluded all the time.
    assert_eq!(fake.asked(), ["add 192.168.10.0/24", "forward "]);
    assert_eq!(
        fake.said(),
        ["192.168.10.0/24: another program had deleted the route. It is back"]
    );
    // One that is not wanted any more needs no removing.
    fake.with(|state| state.routes.clear());
    lookout.config = config(&[], &[]);
    lookout.look().unwrap();
    assert_eq!(fake.asked(), ["exclude 10.77.0.0", "forward "]);
    assert_eq!(fake.said(), [""; 0]);
}

/// Otherwise packets for other devices would leave this computer as they are.
#[test]
fn the_way_into_the_virtual_network_is_put_back() {
    let fake = Fake::default();
    let mut lookout = lookout(&fake, config(&[], &[]));
    let program = "10.77.0.0/24: another program had";
    let address = format!(
        "{program} changed the address of the card {}. It is 10.77.0.2 again",
        card::NAME
    );
    let route = format!("{program} deleted the route. It is back");
    lookout.look().unwrap();
    assert_eq!(
        (fake.asked(), fake.said()),
        (vec!["forward ".into()], vec![])
    );

    for _ in 0..2 {
        fake.with(|state| (state.no_address, state.no_way_in) = (true, true));
        lookout.look().unwrap();
        lookout.look().unwrap();
        assert_eq!(fake.asked(), ["address ", "forward ", "forward "]);
        assert_eq!(fake.said(), [address.as_str()], "once for each time");
        fake.with(|state| state.no_way_in = true);
        lookout.look().unwrap();
        lookout.look().unwrap();
        assert_eq!(fake.asked(), ["way in ", "forward ", "forward "]);
        assert_eq!(fake.said(), [route.as_str()]);
    }

    // The card is down. That can last, and it is said once.
    fake.with(|state| (state.no_way_in, state.fails) = (true, Some("way in")));
    for _ in 0..3 {
        lookout.look().unwrap();
        assert_eq!(fake.asked(), ["way in ", "forward "], "tried each time");
    }
    let why =
        "As long as this lasts, packets for other devices may leave this computer UNENCRYPTED";
    let line = format!("10.77.0.0/24: cannot add the route: no. {why}");
    assert_eq!(fake.said(), [line]);
    // It is up again, and the system itself has put the route back.
    fake.with(|state| state.no_way_in = false);
    for _ in 0..2 {
        lookout.look().unwrap();
    }
    assert_eq!(
        fake.said(),
        ["10.77.0.0/24: the way into the card is open again"]
    );

    fake.with(|state| (state.no_address, state.fails) = (true, Some("address")));
    for _ in 0..2 {
        lookout.look().unwrap();
    }
    fake.with(|state| state.fails = None);
    lookout.look().unwrap();
    let line = format!("10.77.0.0/24: cannot give the card its address back: no. {why}");
    assert_eq!(fake.said(), [line, address]);
}

#[test]
fn a_gateway_publishes_only_the_network_it_is_in() {
    let fake = Fake::default();
    let (half, wide) = ("192.168.10.0/25", "172.16.0.0/16");
    let behind_router = "10.9.0.0/16";
    let mut lookout = lookout(&fake, config(&[half, wide, behind_router], &[]));
    fake.is_in(&[
        (LAN, "eth0", true),
        (LAN, "wlan0", true),
        ("172.16.5.0/24", "eth1", true),
        ("10.9.0.0/16", "eth0", false),
    ]);
    lookout.look().unwrap();
    assert_eq!(
        fake.asked(),
        ["forward 192.168.10.0/25 on eth0, 192.168.10.0/25 on wlan0"]
    );
    assert_eq!(
        fake.said(),
        [
            "10.9.0.0/16: NOT published: this computer is not in that network right now",
            "172.16.0.0/16: NOT published: this computer is only in 172.16.5.0/24. A gateway can publish its own network or a part of it, not more",
            "192.168.10.0/25: published, on the card eth0 and wlan0",
        ]
    );
    // It leaves the network, and the packets must not go to the next one.
    fake.is_in(&[HOME]);
    lookout.look().unwrap();
    assert_eq!(fake.asked(), ["forward "]);
    assert_eq!(fake.said().len(), 2);
}

#[test]
fn problems_are_said_once_and_tried_again() {
    let fake = Fake::default();
    fake.is_in(&[HOME, ("192.168.20.0/24", "eth0", true)]);
    let mut lookout = lookout(&fake, config(&["192.168.20.0/24"], &[LAN]));
    fake.with(|state| state.fails = Some("add"));
    for _ in 0..2 {
        lookout.look().unwrap();
        assert!(fake.asked().contains(&"add 192.168.10.0/24".to_owned()));
    }
    fake.with(|state| state.fails = Some("forward"));
    for _ in 0..2 {
        assert!(lookout.look().is_err());
    }
    // Without knowing the networks, nothing is changed.
    fake.asked();
    fake.with(|state| state.fails = Some("networks"));
    for _ in 0..2 {
        lookout.look().unwrap();
    }
    assert_eq!(fake.asked(), [""; 0]);
    assert_eq!(
        fake.said(),
        [
            "192.168.10.0/24: cannot add the route: no",
            "192.168.20.0/24: published, on the card eth0",
            "192.168.10.0/24: the way there is through gate",
            "cannot forward into the published networks: no",
            "cannot find out which networks this computer is in: no",
        ]
    );

    fake.with(|state| {
        state.fails = None;
        state.blockers = vec![Blocker {
            family: "ip".into(),
            table: "filter".into(),
            chain: "FORWARD".into(),
            owner: Owner::Ufw,
        }];
    });
    for _ in 0..2 {
        lookout.look().unwrap();
    }
    fake.with(|state| state.blockers.clear());
    for _ in 0..2 {
        lookout.look().unwrap();
    }
    assert_eq!(
        fake.said(),
        [
            &format!(
                "ufw (table ip filter, chain FORWARD) drops everything we forward. To let it through, run as root:\n    ufw route allow in on {} out on eth0",
                card::NAME
            ),
            "no other firewall stops what we forward any more",
        ]
    );
}

/// Even if nobody publishes anything.
#[test]
fn a_clash_with_the_virtual_network_is_said_once_and_so_is_its_end() {
    let fake = Fake::default();
    fake.is_in(&[HOME]);
    let mut lookout = lookout(&fake, config(&[], &[]));
    let found = lookout.found.subscribe();
    let clashes = || found.borrow().clashes.clone();
    assert_eq!(clashes(), None, "nobody has looked yet");
    lookout.look().unwrap();
    assert_eq!(clashes(), Some(Vec::new()));

    fake.is_in(&[HOME, ("10.77.0.0/24", "wlan1", true)]);
    for _ in 0..2 {
        lookout.look().unwrap();
        assert_eq!(clashes().unwrap().len(), 1);
    }
    let said = fake.said();
    let [line] = &said[..] else {
        panic!("{said:?}")
    };
    let start = "address clash: 10.77.0.0/24 on card wlan1 has the same addresses";
    assert!(line.starts_with(start), "{line}");

    // Not knowing is not the same as "no clash", and not the same as "over".
    fake.with(|state| state.fails = Some("networks"));
    lookout.look().unwrap();
    assert_eq!(clashes(), None);
    fake.with(|state| state.fails = None);
    fake.is_in(&[HOME]);
    lookout.look().unwrap();
    assert_eq!(clashes(), Some(Vec::new()));
    assert_eq!(
        fake.said(),
        [
            "cannot find out which networks this computer is in: no",
            "address clash with 10.77.0.0/24 on card wlan1 is over",
        ]
    );
}

#[test]
fn whoever_asks_learns_which_way_is_open_and_why_another_is_not() {
    let fake = Fake::default();
    let (theirs, hidden) = ("192.168.10.0/24", "192.168.1.128/25");
    let (own, elsewhere) = ("172.16.5.0/24", "172.16.9.0/24");
    let config = config(&[own, elsewhere], &[theirs, hidden]);
    let mut lookout = lookout(&fake, config);
    let found = lookout.found.subscribe();
    let lans = || {
        let lans = found.borrow().lans.clone();
        let line = |lan: &telemetry::Lan| format!("{}: {lan}", lan.network);
        lans.iter().map(line).collect::<Vec<_>>()
    };
    fake.is_in(&[HOME, (own, "eth0", true)]);
    lookout.look().unwrap();
    let mut expected = [
        "192.168.1.128/25: not reached through gate, because this computer is itself in 192.168.1.0/24",
        "192.168.10.0/24: reached through gate",
        "172.16.5.0/24: published by this device",
        "172.16.9.0/24: NOT published by this device: this computer is not in that network right now",
    ];
    assert_eq!(lans(), expected);

    // The kernel would forward, but the packets do not get past somebody else's firewall.
    fake.with(|state| {
        state.blockers = vec![Blocker {
            family: "ip".into(),
            table: "filter".into(),
            chain: "FORWARD".into(),
            owner: Owner::Ufw,
        }];
    });
    lookout.look().unwrap();
    expected[2] = "172.16.5.0/24: NOT published by this device: ufw (table ip filter, chain FORWARD) drops everything we forward. The agent's log has the commands that let it through";
    assert_eq!(lans(), expected);

    fake.with(|state| state.fails = Some("forward"));
    lookout.look().unwrap_err();
    expected[2] = "172.16.5.0/24: NOT published by this device: cannot forward into the published networks: no";
    assert_eq!(lans(), expected);

    fake.with(|state| {
        state.fails = Some("add");
        state.blockers.clear();
        state.routes.clear();
    });
    lookout.look().unwrap();
    expected[1] = "192.168.10.0/24: NOT reached through gate: cannot add the route: no";
    expected[2] = "172.16.5.0/24: published by this device";
    assert_eq!(lans(), expected);
}

#[tokio::test]
async fn the_thread_follows_the_config_and_puts_everything_back_at_the_end() {
    let start = |fake: &Fake, own: &[&str], every| {
        let listener = fake.clone();
        let say = move |line| listener.with(|state| state.said.push(line));
        start(fake.clone(), config(own, &[]), every, say)
    };
    let fake = Fake::default();
    fake.is_in(&[HOME]);
    let never = Duration::from_secs(1000);
    let lans = start(&fake, &[], never).await.unwrap();
    assert_eq!(fake.asked(), ["forward "], "before `start` returns");
    let changed = lans.config_changed();
    changed(&config(&["192.168.1.0/24"], &[]));
    lans.stop().await; // although `changed` still exists
    assert_eq!(fake.asked(), ["forward 192.168.1.0/24 on wlan0", "stop "]);

    // It also looks by itself.
    let lans = start(&fake, &["192.168.1.0/24"], Duration::from_millis(1))
        .await
        .unwrap();
    while fake.with(|state| state.asked.len()) < 3 {
        tokio::task::yield_now().await;
    }
    lans.stop().await;
    fake.asked();

    fake.with(|state| state.fails = Some("forward"));
    let failed = start(&fake, &["192.168.1.0/24"], never).await;
    let why = "cannot forward into the published networks: no";
    assert_eq!(failed.err().as_deref(), Some(why));
    assert_eq!(fake.asked(), ["forward 192.168.1.0/24 on wlan0", "stop "]);
}

/// Nothing on the system is touched: without Linux there is no gateway to ask.
#[cfg(not(target_os = "linux"))]
#[tokio::test]
async fn publishing_without_linux_is_refused_with_a_reason() {
    use meshnet_connectivity::{Endpoint, EndpointConfig, Identity, PathConfig};
    let endpoint = Endpoint::bind(EndpointConfig {
        bind: "127.0.0.1:0".parse().unwrap(),
        identity: Identity::generate(),
        stun_server: None,
        relay: None,
        path: PathConfig::default(),
        exclude: Vec::new(),
    });
    let excluder = endpoint.await.unwrap().excluder();
    let mut computer =
        ThisComputer::new(&config(&[LAN], &[]), excluder, || Ok(false), drop).unwrap();
    assert!(computer.forward(&[]).is_ok());
    #[cfg(target_os = "macos")]
    {
        let prefix = LAN.parse().unwrap();
        assert_eq!(
            computer.add_route(prefix).unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
        assert_eq!(
            computer.remove_route(prefix).unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
    }
    let lan = Lan {
        card: "eth0".parse().unwrap(),
        prefix: LAN.parse().unwrap(),
    };
    assert_eq!(
        computer.forward(&[lan]).unwrap_err(),
        "a gateway needs Linux so far. Remove `publishes` from [device]"
    );
}
