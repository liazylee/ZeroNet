//! The networks this computer can already reach without us, read from its routing
//! tables. Our virtual network and routes to LANs behind a gateway must not hide them.

use std::{
    collections::BTreeSet,
    io,
    net::{IpAddr, Ipv4Addr},
};

use meshnet_engine::Prefix;
use route_manager::{Route, RouteManager};

#[cfg(any(test, target_os = "macos"))]
pub(crate) mod utun;

/// A block of addresses that the system sends somewhere specific.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalNetwork {
    pub prefix: Prefix,
    /// `None` if the system uses several cards at once for this route, or none.
    pub interface: Option<String>,
    pub reach: Reach,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// This computer is plugged into the network.
    Attached,
    /// Through a router.
    Router,
    /// Somebody told the system to throw these packets away. Of two routes for the same block,
    /// the one with the lower `metric` counts.
    Nowhere { metric: u32 },
}

impl LocalNetwork {
    /// Whether this and our route to `prefix`, with this metric, get in each other's way.
    ///
    /// The smaller block wins. A network around `prefix` loses a part of its computers. But if
    /// the system throws away what goes to a wide block, there is nobody to lose, and `prefix`
    /// works. The same block with a worse metric is a safety net: it catches the packets when
    /// our route is gone, and does nothing until then.
    pub fn competes_with(&self, prefix: Prefix, metric: u32) -> bool {
        match self.reach {
            Reach::Attached | Reach::Router => self.prefix.overlaps(prefix),
            Reach::Nowhere { metric: theirs } if self.prefix == prefix => theirs <= metric,
            Reach::Nowhere { .. } => prefix.net().contains(&self.prefix.net()),
        }
    }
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

/// Every network except ours, while we may have the card. `ours` is its address.
pub fn networks_of_others(ours: Option<Ipv4Addr>) -> io::Result<Vec<LocalNetwork>> {
    #[allow(unused_mut)]
    let mut networks = local_networks(crate::card::NAME)?;
    // Darwin lists it on the loopback interface, as if it were somebody else's.
    #[cfg(target_os = "macos")]
    if let Some(ours) = ours {
        utun::without_self(&mut networks, ours);
    }
    #[cfg(not(target_os = "macos"))]
    let _ = ours;
    Ok(networks)
}

/// What the system sends into the card `own_card`.
pub fn routes_into(own_card: &str) -> io::Result<BTreeSet<Prefix>> {
    #[cfg(not(target_os = "macos"))]
    let all = all_networks()?.into_iter();
    // Darwin may have routes for sockets bound to one interface only. An
    // ordinary application needs an unscoped, usable route.
    #[cfg(target_os = "macos")]
    let routes = RouteManager::new()?.list()?;
    #[cfg(target_os = "macos")]
    let all = routes
        .iter()
        .filter(|r| !r.if_scope() && r.kind() == route_manager::RouteKind::Unicast)
        .filter_map(from_route);
    let ours = all.filter(|network| network.interface.as_deref() == Some(own_card));
    Ok(ours.map(|network| network.prefix).collect())
}

/// The router on the way to the internet. `None` without one, also if that way needs none.
pub fn default_router() -> io::Result<Option<Ipv4Addr>> {
    Ok(router_among(&RouteManager::new()?.list()?))
}

fn router_among(routes: &[Route]) -> Option<Ipv4Addr> {
    let everywhere = routes.iter().filter(|route| {
        route.destination() == IpAddr::V4(Ipv4Addr::UNSPECIFIED)
            && route.prefix() == 0
            && leads_somewhere(route)
            && is_for_every_packet(route)
    });
    match everywhere.min_by_key(|route| metric(route))?.gateway()? {
        IpAddr::V4(router) if !router.is_unspecified() => Some(router),
        _ => None,
    }
}

/// Of the route alone. Windows adds another number for each card, which our library does not say.
#[cfg(not(target_os = "macos"))]
fn metric(route: &Route) -> u32 {
    route.metric().unwrap_or(0)
}

#[cfg(target_os = "macos")]
fn metric(_: &Route) -> u32 {
    0
}

/// And does not throw them away.
fn is_for_every_packet(route: &Route) -> bool {
    #[cfg(target_os = "macos")]
    return !route.if_scope() && route.kind() == route_manager::RouteKind::Unicast;
    #[cfg(not(target_os = "macos"))]
    return throws_away(route).is_none();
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
    // Windows says "through 0.0.0.0" for a network that needs no router. Linux also has routes
    // through a router with an IPv6 address, and `throw`, which means "look in the next
    // table". Our library does not tell either from a network without a router.
    let reach = if let Some(metric) = throws_away(route) {
        Reach::Nowhere { metric }
    } else if route.gateway().is_none_or(|router| router.is_unspecified()) {
        Reach::Attached
    } else {
        Reach::Router
    };
    Some(LocalNetwork {
        prefix,
        interface: route.if_name().cloned(),
        reach,
    })
}

/// The metric of a `blackhole`, `unreachable` or `prohibit` route.
#[cfg(target_os = "linux")]
fn throws_away(route: &Route) -> Option<u32> {
    const MAIN: u8 = 254;
    if route.kind() == route_manager::RouteKind::Unicast {
        return None;
    }
    // Ours are in the main table. The others are there to be asked before it, and then their
    // metric does not matter. The table `default` is asked after it, so a route there closes
    // ours without need. Page 07 says so.
    Some(match route.table() {
        MAIN => route.metric().unwrap_or(0),
        _ => 0,
    })
}

#[cfg(not(target_os = "linux"))]
fn throws_away(_: &Route) -> Option<u32> {
    None
}

/// Linux keeps this computer's own addresses in a table of their own. The others all count:
/// Tailscale, for example, does not use the main one.
#[cfg(target_os = "linux")]
fn leads_somewhere(route: &Route) -> bool {
    const LOCAL: u8 = 255;
    route.table() != LOCAL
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
            && one.interface.is_some()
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

    fn network(prefix: &str, interface: &str) -> LocalNetwork {
        LocalNetwork {
            prefix: prefix.parse().unwrap(),
            interface: Some(interface.into()),
            reach: Reach::Attached,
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
        let reach = |route: Route| from_route(&route).unwrap().reach;
        let through = |router: &str| route("10.0.0.0", 8).with_gateway(router.parse().unwrap());
        assert_eq!(reach(route("192.168.1.0", 24)), Reach::Attached);
        assert_eq!(reach(through("0.0.0.0")), Reach::Attached);
        assert_eq!(reach(through("192.168.1.1")), Reach::Router);
    }

    #[test]
    fn the_router_is_where_everything_else_goes() {
        let to =
            |prefix, router: &str| route("0.0.0.0", prefix).with_gateway(router.parse().unwrap());
        let home = Some(Ipv4Addr::new(192, 168, 1, 1));
        assert_eq!(router_among(&[]), None);
        let lan = route("192.168.1.0", 24);
        assert_eq!(
            router_among(&[lan, to(1, "10.8.0.1"), to(0, "192.168.1.1")]),
            home
        );
        // Another VPN takes everything, and there is no router on that way.
        assert_eq!(router_among(&[route("0.0.0.0", 0)]), None);
        assert_eq!(router_among(&[to(0, "0.0.0.0")]), None);
        #[cfg(not(target_os = "macos"))]
        {
            let routes = [(600, "10.0.0.1"), (100, "192.168.1.1"), (9999, "10.9.0.1")]
                .map(|(metric, router)| to(0, router).with_metric(metric));
            assert_eq!(router_among(&routes), home);
        }
        #[cfg(target_os = "linux")]
        {
            let hole = route("0.0.0.0", 0).with_kind(route_manager::RouteKind::Unreachable);
            assert_eq!(router_among(&[hole, to(0, "192.168.1.1")]), home);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_route_that_throws_packets_away_competes_with_the_same_or_a_wider_block() {
        use route_manager::RouteKind::{Blackhole, Prohibit, Unreachable};
        for kind in [Blackhole, Prohibit, Unreachable] {
            let hole = from_route(&route("192.168.10.0", 24).with_kind(kind)).unwrap();
            assert_eq!(hole.reach, Reach::Nowhere { metric: 0 });
            let competes = |prefix: &str| hole.competes_with(prefix.parse().unwrap(), 0);
            assert!(competes("192.168.10.0/24") && competes("192.168.0.0/16"));
            // The smaller one wins. Many people throw away all private addresses that no
            // other route leads to.
            assert!(!competes("192.168.10.0/25") && !competes("192.168.11.0/24"));
        }
        // Many VPNs add one that only counts when their own route is gone.
        let ours = "192.168.10.0/24".parse().unwrap();
        for (metric, table, competes) in [
            (4999, 254, true),
            (5000, 254, true), // ours could not even be added
            (5001, 254, false),
            (4_278_198_272, 254, false),
            (4_278_198_272, 52, true), // asked before the main table
        ] {
            let hole = route("192.168.10.0", 24).with_kind(Unreachable);
            let hole = from_route(&hole.with_metric(metric).with_table(table)).unwrap();
            assert_eq!(hole.competes_with(ours, 5000), competes, "{metric} {table}");
            // A smaller block always wins.
            assert!(hole.competes_with("192.168.0.0/16".parse().unwrap(), 5000));
        }
        // Both say something: which one competes depends on the other block.
        let holes = [("10.1.0.0", 16), ("10.1.0.5", 32)]
            .map(|(address, length)| from_route(&route(address, length).with_kind(Blackhole)));
        assert_eq!(tidy(holes.clone().map(Option::unwrap).to_vec()).len(), 2);
    }

    #[test]
    fn single_addresses_stay_only_if_nothing_covers_them_on_the_same_card() {
        let lan = network("192.168.1.0/24", "eth0");
        let other_vpn = network("192.168.1.9/32", "wg0");
        let own_address = network("192.168.1.10/32", "eth0");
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
            #[cfg(not(target_os = "macos"))]
            let into = routes_into(&card).unwrap();
            #[cfg(not(target_os = "macos"))]
            for one in &all {
                assert!(one.interface.as_ref() != Some(&card) || into.contains(&one.prefix));
            }
            #[cfg(target_os = "macos")]
            for prefix in routes_into(&card).unwrap() {
                assert!(all.iter().any(|one| one.interface.as_ref() == Some(&card)
                    && (one.prefix == prefix || one.prefix.net().contains(&prefix.net()))));
            }
        }
        println!("{all:#?}");
    }
}
