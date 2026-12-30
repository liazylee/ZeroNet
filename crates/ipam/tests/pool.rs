use meshnet_ipam::{DeviceId, Exhausted, Pool, PoolTooSmall, Prefix, PrefixError};
use std::{
    collections::{HashMap, HashSet},
    net::Ipv4Addr,
    time::{Duration, SystemTime},
};

fn pool(prefix: &str) -> Pool {
    Pool::new(prefix.parse().unwrap()).unwrap()
}

fn at(seconds: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)
}

fn ip(text: &str) -> Ipv4Addr {
    text.parse().unwrap()
}

/// Allocates until the pool is full.
fn drain(pool: &mut Pool) -> (Vec<Ipv4Addr>, Exhausted) {
    let mut given = Vec::new();
    loop {
        match pool.allocate(DeviceId(given.len() as u64), at(0)) {
            Ok(address) => given.push(address),
            Err(error) => return (given, error),
        }
    }
}

#[test]
fn prefixes_are_validated() {
    // The default route, also when disguised as two halves.
    for broad in [
        "0.0.0.0/0",
        "10.0.0.1/0",
        "0.0.0.0/1",
        "128.0.0.0/1",
        "10.0.0.0/7",
    ] {
        assert_eq!(
            broad.parse::<Prefix>(),
            Err(PrefixError::TooBroad(broad.parse().unwrap()))
        );
    }
    assert!("10.0.0.0/8".parse::<Prefix>().is_ok());
    assert_eq!(
        "192.168.10.7/24".parse::<Prefix>(),
        Err(PrefixError::HostBitsSet {
            given: "192.168.10.7/24".parse().unwrap(),
            did_you_mean: "192.168.10.0/24".parse().unwrap(),
        })
    );
    for bad in ["", "10.0.0.0", "10.0.0.0/33", "::/64", "lan"] {
        assert_eq!(
            bad.parse::<Prefix>(),
            Err(PrefixError::Malformed(bad.into()))
        );
    }
}

#[test]
fn addresses_with_a_special_meaning_are_not_for_machines() {
    let is_for_machines = |text: &str| text.parse::<Prefix>().unwrap().is_for_machines();
    for good in [
        "10.0.0.0/8",
        "100.64.0.0/10",
        "169.253.0.0/16",
        "192.168.10.0/24",
        "223.0.0.0/8",
    ] {
        assert!(is_for_machines(good), "{good}");
    }
    for bad in [
        "0.0.0.0/8",
        "0.1.0.0/16",
        "127.0.0.0/8",
        "127.0.0.1/32",
        "169.0.0.0/8",
        "169.254.0.0/16",
        "169.254.7.0/24",
        "224.0.0.0/24",
        "240.0.0.0/8",
        "255.255.255.255/32",
    ] {
        assert!(!is_for_machines(bad), "{bad}");
    }
}

#[test]
fn same_device_keeps_its_address() {
    let mut pool = pool("10.10.0.0/24");
    assert_eq!(pool.gateway(), ip("10.10.0.1"));
    assert_eq!(pool.allocate(DeviceId(1), at(0)), Ok(ip("10.10.0.2")));
    assert_eq!(pool.allocate(DeviceId(2), at(0)), Ok(ip("10.10.0.3")));
    assert_eq!(pool.allocate(DeviceId(1), at(9)), Ok(ip("10.10.0.2")));
}

#[test]
fn every_small_prefix_hands_out_exactly_its_usable_addresses() {
    for (prefix, first, last, count) in [
        ("10.0.0.0/24", "10.0.0.2", "10.0.0.254", 253),
        ("10.0.0.0/29", "10.0.0.2", "10.0.0.6", 5),
        ("10.0.0.0/30", "10.0.0.2", "10.0.0.2", 1),
        ("10.0.0.0/31", "10.0.0.1", "10.0.0.1", 1),
        (
            "255.255.255.254/31",
            "255.255.255.255",
            "255.255.255.255",
            1,
        ),
    ] {
        let (given, error) = drain(&mut pool(prefix));
        assert_eq!(given.first(), Some(&ip(first)), "{prefix}");
        assert_eq!(given.last(), Some(&ip(last)), "{prefix}");
        assert_eq!(given.iter().collect::<HashSet<_>>().len(), count);
        assert_eq!(
            error,
            Exhausted {
                pool: prefix.parse().unwrap(),
                assigned: count,
                quarantined: 0,
                next_free: None,
            }
        );
    }
    let single = "10.0.0.0/32".parse().unwrap();
    assert_eq!(Pool::new(single).unwrap_err(), PoolTooSmall(single));
}

#[test]
fn released_address_rests_until_the_given_time() {
    let mut pool = pool("10.0.0.0/30");
    let only = pool.allocate(DeviceId(1), at(0)).unwrap();
    assert_eq!(pool.release(DeviceId(1), at(100)), Some(only));
    assert_eq!(pool.release(DeviceId(1), at(0)), None, "already released");

    let error = pool.allocate(DeviceId(2), at(99)).unwrap_err();
    assert_eq!((error.assigned, error.quarantined), (0, 1));
    assert_eq!(error.next_free, Some(at(100)));
    assert_eq!(pool.allocate(DeviceId(2), at(100)), Ok(only));
}

#[test]
fn never_used_addresses_go_before_rested_ones() {
    let mut pool = pool("10.0.0.0/29");
    let first = pool.allocate(DeviceId(1), at(0)).unwrap();
    pool.release(DeviceId(1), at(1));
    for device in 2..6 {
        assert_ne!(pool.allocate(DeviceId(device), at(50)), Ok(first));
    }
    assert_eq!(pool.allocate(DeviceId(6), at(50)), Ok(first));
}

/// 200 000 random requests and releases, compared with a simple model.
#[test]
fn random_use_never_duplicates_or_breaks_quarantine() {
    let mut random = 0x9E37_79B9_7F4A_7C15_u64;
    let mut pool = pool("10.0.0.0/27");
    let mut held: HashMap<DeviceId, Ipv4Addr> = HashMap::new();
    let mut resting: HashMap<Ipv4Addr, u64> = HashMap::new();
    let mut full = 0;
    for now in 0..200_000 {
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        let device = DeviceId(random % 40);
        if random >> 32 & 1 == 0 {
            let until = now + (random >> 40) % 50;
            let released = pool.release(device, at(until));
            assert_eq!(released, held.remove(&device));
            resting.extend(released.map(|address| (address, until)));
        } else {
            match pool.allocate(device, at(now)) {
                Ok(address) => {
                    if let Some(&before) = held.get(&device) {
                        assert_eq!(address, before);
                        continue;
                    }
                    assert!(held.values().all(|&other| other != address));
                    assert!(resting.remove(&address).is_none_or(|until| until <= now));
                    assert!((2..=30).contains(&address.octets()[3]));
                    held.insert(device, address);
                }
                Err(_) => {
                    full += 1;
                    let busy = resting.values().filter(|&&until| until > now).count();
                    assert_eq!(held.len() + busy, 29);
                }
            }
        }
    }
    assert!(full > 100, "the test must reach exhaustion, got {full}");
}

/// The control server keeps the pool in a database and rebuilds it for every decision.
#[test]
fn a_restored_pool_decides_like_the_one_that_was_saved() {
    let mut original = pool("10.0.0.0/29"); // .1 is the gateway, .2 to .6 are for devices
    for id in 1..=5 {
        original.allocate(DeviceId(id), at(0)).unwrap();
    }
    original.release(DeviceId(2), at(200));
    original.release(DeviceId(4), at(100));

    let mut restored = Pool::restore(
        "10.0.0.0/29".parse().unwrap(),
        [1, 3, 5].map(|id| (DeviceId(id), original.address_of(DeviceId(id)).unwrap())),
        [(ip("10.0.0.3"), at(200)), (ip("10.0.0.5"), at(100))],
    )
    .unwrap();
    for (device, now) in [(3, 0), (6, 99), (6, 100), (7, 199), (7, 200), (8, 999)] {
        assert_eq!(
            restored.allocate(DeviceId(device), at(now)),
            original.allocate(DeviceId(device), at(now)),
            "device {device} at {now}"
        );
    }
    assert!(Pool::restore("10.0.0.0/32".parse().unwrap(), [], []).is_err());
}
