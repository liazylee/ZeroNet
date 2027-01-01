//! Five cases: two sites with the same block, a remote one like the local one, the virtual pool
//! inside a physical network, a block inside another, and a gateway's own LAN, which is fine.
//! Then an exhaustive check.

use ipnet::Ipv4Net;
use meshnet_ipam::{Claim, DeviceId, NetworkId, Overlap, Prefix, Reason, User, conflicts};
use std::net::Ipv4Addr;

const NET: NetworkId = NetworkId(1);
const A: DeviceId = DeviceId(1);
const B: DeviceId = DeviceId(2);
const D: DeviceId = DeviceId(4);

fn claim(prefix: &str, user: User) -> Claim {
    Claim {
        prefix: prefix.parse().unwrap(),
        user,
    }
}

fn route(gateway: DeviceId, prefix: &str) -> Claim {
    let network = NET;
    claim(prefix, User::PublishedRoute { network, gateway })
}

fn lan(device: DeviceId, prefix: &str) -> Claim {
    claim(prefix, User::LocalLan(device))
}

fn pool(network: u64, prefix: &str) -> Claim {
    claim(prefix, User::VirtualPool(NetworkId(network)))
}

/// Checks `candidate` against `existing` plus unrelated claims.
fn check(candidate: Claim, existing: Claim) -> Option<(Overlap, Reason)> {
    let all = [
        pool(1, "10.99.0.0/24"),
        existing,
        route(B, "172.20.0.0/16"),
        lan(D, "192.168.77.0/24"),
    ];
    let found = conflicts(&candidate, &all);
    assert!(found.len() <= 1, "unrelated claims reported: {found:?}");
    found.first().map(|conflict| {
        assert_eq!(conflict.existing, existing);
        (conflict.overlap, conflict.reason)
    })
}

#[test]
fn case_1_two_sites_with_the_same_subnet() {
    assert_eq!(
        check(route(D, "192.168.10.0/24"), route(A, "192.168.10.0/24")),
        Some((Overlap::Same, Reason::CompetingRoutes))
    );
}

#[test]
fn case_2_remote_lan_equals_site_lan() {
    let wifi = lan(B, "192.168.10.0/24");
    let expected = Some((Overlap::Same, Reason::RouteHidesLocalLan));
    assert_eq!(check(route(A, "192.168.10.0/24"), wifi), expected);
    // B changes Wi-Fi while the route is active.
    assert_eq!(check(wifi, route(A, "192.168.10.0/24")), expected);
    // Handing out only the one machine does not help.
    assert_eq!(
        check(route(A, "192.168.10.50/32"), wifi),
        Some((Overlap::CandidateInsideExisting, Reason::RouteHidesLocalLan))
    );
}

#[test]
fn case_3_virtual_pool_inside_a_physical_network() {
    assert_eq!(
        check(pool(1, "10.10.0.0/24"), lan(B, "10.10.0.0/16")),
        Some((Overlap::CandidateInsideExisting, Reason::PoolHidesLocalLan))
    );
}

#[test]
fn case_4_partial_containment_between_gateways() {
    let (wide, narrow) = ("192.168.10.0/24", "192.168.10.128/25");
    assert_eq!(
        check(route(D, narrow), route(A, wide)),
        Some((Overlap::CandidateInsideExisting, Reason::CompetingRoutes))
    );
    assert_eq!(
        check(route(D, wide), route(A, narrow)),
        Some((Overlap::CandidateCoversExisting, Reason::CompetingRoutes))
    );
}

#[test]
fn case_5_a_gateway_may_publish_its_own_lan() {
    let own = lan(A, "192.168.10.0/24");
    assert_eq!(check(route(A, "192.168.10.0/24"), own), None);
    assert_eq!(check(route(A, "192.168.10.50/32"), own), None);
    assert_eq!(
        check(route(A, "192.168.10.0/23"), own),
        Some((Overlap::CandidateCoversExisting, Reason::WiderThanOwnLan))
    );
    // Being the gateway excuses nothing else.
    let found = conflicts(
        &route(A, "192.168.10.0/24"),
        &[own, route(D, "192.168.10.0/24"), lan(B, "192.168.10.0/24")],
    );
    assert_eq!(found.len(), 2);
}

#[test]
fn pools_and_repeats() {
    let block = "10.10.0.0/24";
    assert_eq!(
        check(pool(1, block), pool(2, block)),
        Some((Overlap::Same, Reason::CompetingPools))
    );
    assert_eq!(
        check(route(A, block), pool(1, block)),
        Some((Overlap::Same, Reason::PoolOverlapsRoute))
    );
    assert_eq!(check(route(A, block), route(A, block)), None);
    assert_eq!(check(lan(A, block), lan(B, block)), None);
    // Same gateway, but two networks: B would not know which tunnel to use.
    let other_network = claim(
        block,
        User::PublishedRoute {
            network: NetworkId(2),
            gateway: A,
        },
    );
    assert_eq!(
        check(route(A, block), other_network),
        Some((Overlap::Same, Reason::CompetingRoutes))
    );
}

/// Every pair of blocks in a 32-address space, for every pair of users: a
/// conflict requires a shared address, and swapping the pair changes nothing
/// but the direction.
#[test]
fn exhaustive_overlap_matches_shared_addresses_and_is_symmetric() {
    let base = u32::from(Ipv4Addr::new(192, 168, 10, 0));
    let blocks: Vec<Prefix> = (27..=32)
        .flat_map(|length| {
            let size = 1u32 << (32 - length);
            (0..32 / size).map(move |i| {
                let first = Ipv4Addr::from(base + i * size);
                Prefix::new(Ipv4Net::new(first, length as u8).unwrap()).unwrap()
            })
        })
        .collect();
    assert_eq!(blocks.len(), 63);
    let network = NET;
    let users = [
        User::VirtualPool(NetworkId(1)),
        User::VirtualPool(NetworkId(2)),
        User::PublishedRoute {
            network,
            gateway: A,
        },
        User::PublishedRoute {
            network,
            gateway: B,
        },
        User::LocalLan(A),
        User::LocalLan(B),
    ];
    for &x in &blocks {
        for &y in &blocks {
            let share = (base..base + 32)
                .map(Ipv4Addr::from)
                .any(|address| x.contains(address) && y.contains(address));
            for &user_x in &users {
                for &user_y in &users {
                    let a = Claim {
                        prefix: x,
                        user: user_x,
                    };
                    let b = Claim {
                        prefix: y,
                        user: user_y,
                    };
                    let forward = conflicts(&a, &[b]);
                    let backward = conflicts(&b, &[a]);
                    assert_eq!(forward.is_empty(), backward.is_empty(), "{a} / {b}");
                    assert!(share || forward.is_empty(), "{a} / {b}");
                    if let (Some(f), Some(r)) = (forward.first(), backward.first()) {
                        assert_eq!(f.reason, r.reason);
                    }
                    if user_x == users[2] && user_y == users[3] {
                        assert_eq!(share, !forward.is_empty(), "{a} / {b}");
                    }
                }
            }
        }
    }
}
