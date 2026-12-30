//! Networks behind gateways: who publishes what, and who a rule about one is meant for.
//!
//! Publishing says "this is the way there". It permits nothing; only rules do.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use meshnet_policy::{DeviceId, Prefix, PrefixError};

use crate::config::{ConfigError, Entry, Problem};

/// Every published network. No two of them overlap, so each address behind a gateway
/// belongs to exactly one device.
pub(crate) struct Published {
    /// The virtual network, which nobody may publish.
    network: Prefix,
    all: Vec<(Prefix, DeviceId, Entry)>,
}

impl Published {
    pub fn new(network: Prefix) -> Self {
        Self {
            network,
            all: Vec::new(),
        }
    }

    /// Checks the `publishes` list of one device and adds it.
    pub fn add(
        &mut self,
        gateway: DeviceId,
        list: Vec<String>,
        entry: &Entry,
    ) -> Result<Vec<Prefix>, ConfigError> {
        let mut own = Vec::with_capacity(list.len());
        for text in list {
            let prefix = text.parse().map_err(|error| {
                entry.error(match error {
                    // The text is not repeated: it could be anything.
                    PrefixError::Malformed(_) => Problem::MalformedPublishes,
                    error => Problem::Network(error),
                })
            })?;
            if !is_a_place(prefix) {
                return Err(entry.error(Problem::NotALan(prefix)));
            }
            if prefix.overlaps(self.network) {
                let network = self.network;
                return Err(entry.error(Problem::PublishesVirtualNetwork { prefix, network }));
            }
            if let Some((other, _, by)) = self.all.iter().find(|(p, ..)| p.overlaps(prefix)) {
                return Err(entry.error(Problem::PublishedTwice {
                    prefix,
                    other: *other,
                    by: by.clone(),
                }));
            }
            self.all.push((prefix, gateway, entry.clone()));
            own.push(prefix);
        }
        Ok(own)
    }

    /// The gateway that leads to every address of `wanted`.
    pub fn gateway_to(&self, wanted: Prefix) -> Option<DeviceId> {
        self.all
            .iter()
            .find(|(prefix, ..)| prefix.net().contains(&wanted.net()))
            .map(|(_, gateway, _)| *gateway)
    }

    /// `address` is where encrypted packets go. If it lay in a network that `device`
    /// reaches through the tunnel, they would go into the tunnel again. A device's own
    /// network is no such place.
    pub fn check_outer_address(
        &self,
        device: DeviceId,
        address: SocketAddr,
        entry: &Entry,
    ) -> Result<(), ConfigError> {
        let IpAddr::V4(ip) = address.ip().to_canonical() else {
            return Ok(());
        };
        let through_tunnel = |(prefix, gateway, _): &&(Prefix, DeviceId, Entry)| {
            *gateway != device && prefix.contains(ip)
        };
        match self.all.iter().find(through_tunnel) {
            Some(&(prefix, ..)) => Err(entry.error(Problem::BehindGateway { address, prefix })),
            None => Ok(()),
        }
    }
}

/// Whether machines on a network could have these addresses. Loopback means "this same
/// computer", link-local "this same cable", and from 224 up there are no single machines.
fn is_a_place(prefix: Prefix) -> bool {
    let first = prefix.net().network();
    // No prefix is broader than /8, so the first number is the same for all addresses.
    !matches!(first.octets()[0], 0 | 127 | 224..)
        && !prefix.contains(Ipv4Addr::new(169, 254, 0, 0))
        && !first.is_link_local()
}
