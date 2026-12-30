//! The networks this computer can already reach without us, read from its routing
//! tables. Our virtual network and routes to LANs behind a gateway must not hide them.

use std::{collections::BTreeSet, io, net::IpAddr};

use meshnet_engine::Prefix;
use route_manager::{Route, RouteManager};

/// A block of addresses that the system sends somewhere specific.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalNetwork {
    pub prefix: Prefix,
    /// `None` if the system uses several cards at once for this route.
    pub interface: Option<String>,
    /// This computer is plugged into the network, instead of reaching it through a router.
    pub attached: bool,
}

/// Every network except those behind the card `own_card`.
///
/// Left out, because everybody has them or they are not a place: default routes, loopback,
/// link-local, multicast and broadcast. A block wider than /8 counts as a default route:
/// some VPNs write theirs as two or more halves.
pub fn local_networks(own_card: &str) -> io::Result<Vec<LocalNetwork>> {
    let mut all = all_networks()?;
    all.retain(|network| network.interface.as_deref() != Some(own_card));
    Ok(tidy(all))
}

/// What the system sends into the card `own_card`.
pub fn routes_into(own_card: &str) -> io::Result<BTreeSet<Prefix>> {
    let all = all_networks()?.into_iter();
    let ours = all.filter(|network| network.interface.as_deref() == Some(own_card));
    Ok(ours.map(|network| network.prefix).collect())
}

fn all_networks() -> io::Result<Vec<LocalNetwork>> {
    let routes = RouteManager::new()?.list()?;
    Ok(routes.iter().filter_map(from_route).collect())
}

fn from_route(route: &Route) -> Option<LocalNetwork> {
    if !leads_somewhere(route) {
        return None;
    }
    let IpAddr::V4(address) = route.destination() else {
        return None;
    };
    if address.is_loopback()
        || address.is_link_local()
        || address.is_multicast()
        || address.is_broadcast()
    {
        return None;
    }
    let prefix = format!("{address}/{}", route.prefix()).parse().ok()?;
    Some(LocalNetwork {
        prefix,
        interface: route.if_name().cloned(),
        // Windows says "through 0.0.0.0" for a network that needs no router.
        attached: route.gateway().is_none_or(|router| router.is_unspecified()),
    })
}

/// Linux keeps this computer's own addresses in a table of their own. The others all count:
/// Tailscale, for example, does not use the main one.
#[cfg(target_os = "linux")]
fn leads_somewhere(route: &Route) -> bool {
    const LOCAL: u8 = 255;
    route.table() != LOCAL && route.kind() == route_manager::RouteKind::Unicast
}

#[cfg(not(target_os = "linux"))]
fn leads_somewhere(_: &Route) -> bool {
    true
}

/// Windows lists its own address and the broadcast address of each network as well. They
/// say nothing new.
fn tidy(all: Vec<LocalNetwork>) -> Vec<LocalNetwork> {
    let says_nothing_new = |one: &LocalNetwork| {
        let net = one.prefix.net();
        net.prefix_len() == 32
            && all.iter().any(|other| {
                other.interface == one.interface
                    && other.prefix != one.prefix
                    && other.prefix.contains(net.addr())
            })
    };
    let mut kept: Vec<_> = all
        .iter()
        .filter(|one| !says_nothing_new(one))
        .cloned()
        .collect();
    kept.sort_by(|a, b| (a.prefix, &a.interface).cmp(&(b.prefix, &b.interface)));
    kept.dedup();
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    fn network(prefix: &str, interface: &str, attached: bool) -> LocalNetwork {
        LocalNetwork {
            prefix: prefix.parse().unwrap(),
            interface: Some(interface.into()),
            attached,
        }
    }

    fn route(destination: &str, prefix: u8) -> Route {
        Route::new(destination.parse().unwrap(), prefix)
    }

    #[test]
    fn routes_that_are_not_a_place_are_left_out() {
        for (destination, prefix) in [
            ("0.0.0.0", 0),
            ("0.0.0.0", 1),
            ("128.0.0.0", 1),
            ("127.0.0.0", 8),
            ("169.254.0.0", 16),
            ("224.0.0.0", 4),
            ("239.255.255.250", 32),
            ("255.255.255.255", 32),
            ("fd00::", 8),
        ] {
            assert_eq!(from_route(&route(destination, prefix)), None);
        }
    }

    #[test]
    fn a_router_makes_the_difference_between_attached_and_not() {
        let attached = |route: Route| from_route(&route).unwrap().attached;
        assert!(attached(route("192.168.1.0", 24)));
        assert!(attached(
            route("192.168.1.0", 24).with_gateway("0.0.0.0".parse().unwrap())
        ));
        assert!(!attached(
            route("10.0.0.0", 8).with_gateway("192.168.1.1".parse().unwrap())
        ));
    }

    #[test]
    fn single_addresses_stay_only_if_nothing_covers_them_on_the_same_card() {
        let lan = network("192.168.1.0/24", "eth0", true);
        let other_vpn = network("192.168.1.9/32", "wg0", true);
        let own_address = network("192.168.1.10/32", "eth0", true);
        assert_eq!(
            tidy(vec![
                own_address,
                other_vpn.clone(),
                lan.clone(),
                lan.clone()
            ]),
            [lan, other_vpn]
        );
    }

    /// Asks the real system. It has at least been asked, and our own card is not in it.
    #[test]
    fn the_system_answers() {
        let all = local_networks("no such card").unwrap();
        for one in &all {
            assert!(!one.prefix.net().addr().is_loopback(), "{one:?}");
        }
        if let Some(card) = all.iter().find_map(|one| one.interface.clone()) {
            let without = local_networks(&card).unwrap();
            assert!(
                without
                    .iter()
                    .all(|one| one.interface.as_ref() != Some(&card))
            );
            let into = routes_into(&card).unwrap();
            for one in &all {
                assert!(one.interface.as_ref() != Some(&card) || into.contains(&one.prefix));
            }
        }
        println!("{all:#?}");
    }
}
