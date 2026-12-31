//! Is scanning a list of rules fast enough? Run with `--release`.

use meshnet_ipam::{Claim, Pool, User, conflicts};
use meshnet_policy::{
    Decision, Destination, DeviceId, Firewall, NetworkId, Packet, Peers, Rule, RuleId, Transport,
};
use std::{
    error::Error,
    hint::black_box,
    net::Ipv4Addr,
    time::{Duration, Instant, SystemTime},
};

const PEERS: u64 = 300;
const NET: NetworkId = NetworkId(1);
const FLOWS: usize = 50_000;

fn main() -> Result<(), Box<dyn Error>> {
    if cfg!(debug_assertions) {
        println!("WARNING: not a release build, these numbers mean nothing");
    }
    println!("{PEERS} peers, each with a rule for every other peer\n");

    let mut pool = Pool::new("10.10.0.0/16".parse()?)?;
    let mut firewall = Firewall::new(Duration::from_secs(60), FLOWS);
    for device in 0..PEERS {
        let address = pool.allocate(DeviceId(device), SystemTime::UNIX_EPOCH)?;
        firewall.add_member(NET, DeviceId(device), address)?;
    }
    let mut rules = 0;
    for source in 0..PEERS {
        for destination in (0..PEERS).filter(|&other| other != source) {
            rules += 1;
            firewall.add_rule(Rule::new(
                RuleId(rules),
                NET,
                DeviceId(source),
                Destination::Device(DeviceId(destination)),
                "tcp/443".parse()?,
            )?)?;
        }
    }
    println!("rules in total: {rules}, per source: {}", PEERS - 1);

    let now = Instant::now();
    let (first, last) = (DeviceId(0), DeviceId(PEERS - 1));
    let address = |device| pool.address_of(device).expect("allocated above");
    let there = Peers {
        network: NET,
        from: first,
        to: last,
    };
    let back = Peers {
        network: NET,
        from: last,
        to: first,
    };
    let packet = |from, to, source, destination| Packet {
        source: address(from),
        destination: address(to),
        transport: Transport::Tcp {
            source,
            destination,
            opens: false,
        },
    };

    // The rule for the last peer is the last one scanned: the worst case.
    let request = packet(first, last, 50000, 443);
    let answer = packet(last, first, 443, 50000);
    let refused = packet(first, last, 50000, 22);
    let mut bytes = [0; 40];
    bytes[..4].copy_from_slice(&[0x45, 0, 0, 40]);
    bytes[9] = 6;
    assert!(Packet::parse(&bytes).is_ok());
    assert!(matches!(
        firewall.check(now, there, &request),
        Decision::Allow(_)
    ));
    assert!(matches!(
        firewall.check(now, back, &answer),
        Decision::AllowReply(_)
    ));
    assert!(matches!(
        firewall.check(now, there, &refused),
        Decision::Deny(_)
    ));

    measure("read packet headers", 2_000_000, || {
        black_box(Packet::parse(black_box(&bytes))).is_ok()
    });
    measure("allow, last rule in the list", 300_000, || {
        firewall.check(now, there, black_box(&request)) != Decision::Allow(RuleId(0))
    });
    measure("allow a reply (no scan)", 1_000_000, || {
        firewall.check(now, back, black_box(&answer)) != Decision::Allow(RuleId(0))
    });
    measure("deny, whole list scanned", 300_000, || {
        firewall.check(now, there, black_box(&refused)) != Decision::Allow(RuleId(0))
    });

    for flow in 1..FLOWS as u32 {
        let port = 1 + (flow % 60_000) as u16;
        firewall.check(now, there, &packet(first, last, port, 443));
    }
    let flows = firewall.flow_count();
    let started = Instant::now();
    firewall.remove(NET, &[], &[RuleId(PEERS - 1)]);
    let elapsed = started.elapsed();
    println!(
        "revoke one rule, {flows} flows open {:>9.2} ms",
        elapsed.as_secs_f64() * 1e3
    );
    assert_eq!(firewall.flow_count(), 0);

    let claims: Vec<Claim> = (0..PEERS as u32)
        .map(|i| Claim {
            prefix: format!("{}/24", Ipv4Addr::from(0xAC10_0000 + (i << 8)))
                .parse()
                .expect("valid"),
            user: User::PublishedRoute {
                network: NET,
                gateway: DeviceId(u64::from(i)),
            },
        })
        .collect();
    let candidate = Claim {
        prefix: "192.168.10.0/24".parse()?,
        ..claims[0]
    };
    measure("conflict check, 300 routes", 50_000, || {
        black_box(conflicts(black_box(&candidate), black_box(&claims))).is_empty()
    });
    Ok(())
}

/// Prints the median and slowest of nine runs.
fn measure(name: &str, repeats: u32, mut work: impl FnMut() -> bool) {
    let mut runs: Vec<f64> = (0..9)
        .map(|_| {
            let started = Instant::now();
            for _ in 0..repeats {
                assert!(work());
            }
            started.elapsed().as_secs_f64() * 1e9 / f64::from(repeats)
        })
        .collect();
    runs.sort_by(f64::total_cmp);
    println!(
        "{name:<32} {:>9.1} ns   (slowest run {:.1})",
        runs[4], runs[8]
    );
}
