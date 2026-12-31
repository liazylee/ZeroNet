//! A point-to-point utun does not get the whole virtual network with its
//! address. Install one interface route. Darwin removes it with the interface,
//! even if the agent is killed. Never delete by destination on this platform:
//! it could already be another VPN's route.

use std::{io, net::Ipv4Addr};

use meshnet_engine::Prefix;

use super::LocalNetwork;

#[cfg(target_os = "macos")]
use super::{local_networks, routes_into};
#[cfg(target_os = "macos")]
use crate::card::NAME;

#[cfg(target_os = "macos")]
pub(crate) fn preflight(network: Prefix) -> io::Result<()> {
    // We don't own any card yet. Even a route on utun90 is somebody else's.
    check(network, &local_networks("")?)
}

fn check(network: Prefix, others: &[LocalNetwork]) -> io::Result<()> {
    if let Some(other) = others.iter().find(|other| other.prefix.overlaps(network)) {
        return Err(io::Error::other(format!(
            "{network} overlaps an existing route to {} on {}",
            other.prefix,
            other.interface.as_deref().unwrap_or("an unknown interface")
        )));
    }
    Ok(())
}

/// Only after we own the card. Darwin can list the local end of a
/// point-to-point link separately on the loopback interface.
pub(crate) fn without_self(routes: &mut Vec<LocalNetwork>, address: Ipv4Addr) {
    routes.retain(|route| {
        !(route.interface.as_deref() == Some("lo0")
            && route.prefix.net().prefix_len() == 32
            && route.prefix.contains(address))
    });
}

#[cfg(target_os = "macos")]
pub(crate) fn ensure_route(network: Prefix, address: Ipv4Addr) -> io::Result<()> {
    use route_manager::{Route, RouteManager};

    let mut others = local_networks(NAME)?;
    without_self(&mut others, address);
    check(network, &others)?;
    if routes_into(NAME)?.contains(&network) {
        return Ok(());
    }
    let net = network.net();
    let route = Route::new(net.network().into(), net.prefix_len()).with_if_name(NAME.into());
    RouteManager::new()?.add(&route)?;
    if !routes_into(NAME)?.contains(&network) {
        return Err(io::Error::other(format!(
            "macOS did not install the route to {network} through {NAME}"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_networks::Reach;

    fn route(prefix: &str, card: &str) -> LocalNetwork {
        LocalNetwork {
            prefix: prefix.parse().unwrap(),
            interface: Some(card.into()),
            reach: Reach::Attached,
        }
    }

    #[test]
    fn before_opening_the_card_every_conflicting_route_counts() {
        let network = "10.77.0.0/24".parse().unwrap();
        check(network, &[route("10.77.1.0/24", "en0")]).unwrap();
        for (prefix, interface) in [
            ("10.0.0.0/8", "utun3"),
            ("10.77.0.0/24", "utun90"),
            ("10.77.0.0/25", "en0"),
            ("10.77.0.2/32", "lo0"),
        ] {
            let error = check(network, &[route(prefix, interface)]).unwrap_err();
            assert!(error.to_string().contains(interface));
        }
    }

    #[test]
    fn after_opening_only_our_exact_loopback_address_is_ours() {
        let others = [
            route("10.77.0.2/32", "en0"),
            route("10.77.0.3/32", "lo0"),
            route("10.77.0.0/24", "lo0"),
        ];
        let mut routes = others.to_vec();
        routes.push(route("10.77.0.2/32", "lo0"));
        without_self(&mut routes, "10.77.0.2".parse().unwrap());
        assert_eq!(routes, others);
    }
}
