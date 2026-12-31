//! Picks out what one device may know.

use std::time::SystemTime;

use meshnet_control_domain::{
    Destination, DeviceId, DeviceState, Nonce, PeerId, Position, Service, Snapshot,
    snapshot::{self, FORMAT},
};

use rusqlite::params;

use crate::{
    Error, Refusal, Store, access, devices, published,
    rules::{self, Rule},
    seconds, settings, text,
};

impl Store {
    /// The answer to the request `request` of this device. The peers are the devices it
    /// shares a rule with: all members, if they may do something with each other anyway.
    /// Otherwise it learns nothing about the others, not even how many there are.
    /// Of a network behind a gateway it learns the part that its rules name. The gateway
    /// itself is told all that it publishes.
    pub fn snapshot(
        &mut self,
        path_id: PeerId,
        request: Nonce,
        now: SystemTime,
    ) -> Result<Snapshot, Error> {
        // One transaction, so that the version and the content belong together.
        let tx = self.db.transaction()?;
        let device = devices::by_path_id(&tx, path_id)?.ok_or(Refusal::NotRegistered)?;
        let (DeviceState::Approved, Some(address)) = (device.state, device.address) else {
            return Err(Refusal::NotApproved(device.state).into());
        };
        let services = access::read(&tx)?.members_may.services();
        let peers: Vec<_> = tx
            .prepare_cached(&format!(
                "SELECT {} FROM device WHERE state = 'approved' AND id <> ?1 AND (?2 OR id IN
                 (SELECT destination FROM rule WHERE source = ?1
                  UNION SELECT source FROM rule WHERE destination = ?1)) ORDER BY id",
                devices::COLUMNS
            ))?
            .query_map(params![device.id.0, !services.is_empty()], |row| {
                let peer = devices::Device::read(row)?;
                Ok(snapshot::Peer {
                    id: peer.id,
                    name: peer.name,
                    tunnel_key: peer.tunnel_key,
                    path_id: peer.path_id,
                    address: text(row, 5)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        let explicit = tx
            .prepare_cached(&format!(
                "SELECT {} FROM rule WHERE source = ?1 OR destination = ?1 ORDER BY id",
                rules::COLUMNS
            ))?
            .query_map([device.id.0], |row| {
                let rule = Rule::read(row)?;
                Ok(snapshot::Rule {
                    source: rule.source,
                    destination: rule.destination,
                    service: rule.service,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let rules = with_defaults(device.id, &peers, services, explicit);
        let publishes = published::of(&tx, device.id)?;
        let settings = settings::read(&tx)?;
        let (network, position) = tx.query_row(
            "SELECT name, prefix, generation, version FROM network",
            [],
            |row| {
                let network = snapshot::Network {
                    name: text(row, 0)?,
                    prefix: text(row, 1)?,
                };
                let position = Position {
                    generation: text(row, 2)?,
                    version: row.get(3)?,
                };
                Ok((network, position))
            },
        )?;
        Ok(Snapshot {
            format: FORMAT,
            network,
            device: snapshot::Device {
                id: device.id,
                name: device.name,
                path_id,
                address,
                publishes,
            },
            generation: position.generation,
            version: position.version,
            request,
            issued_at: seconds(now),
            lease_seconds: settings.lease_seconds,
            stun_server: settings.stun_server,
            relay: settings.relay,
            peers,
            rules,
        })
    }
}

/// Adds what members may do anyway, in both directions with each one. **An agent refuses a
/// snapshot in which a rule is there twice, and then nothing passes at all.** So what the admin
/// also allowed by hand counts once. The defaults come first and always in the same order, so that
/// such a rule changes nothing for the device: a change makes it build its connections anew. It is
/// the order in which `meshnet-admin allow-ping 1 2 3` makes them, so with those a device notices
/// nothing when the setting takes their place. Rules that the page made with each approval are in
/// another order. There, each device begins anew once.
fn with_defaults(
    device: DeviceId,
    peers: &[snapshot::Peer],
    services: &[Service],
    mut explicit: Vec<snapshot::Rule>,
) -> Vec<snapshot::Rule> {
    // Only about devices themselves. Nothing here opens machines behind one.
    explicit.retain(|rule| {
        matches!(rule.destination, Destination::Subnet { .. }) || !services.contains(&rule.service)
    });
    let mut rules = Vec::with_capacity(2 * peers.len() * services.len() + explicit.len());
    for peer in peers {
        for (source, destination) in [(device, peer.id), (peer.id, device)] {
            rules.extend(services.iter().map(|&service| snapshot::Rule {
                source,
                destination: Destination::Device(destination),
                service,
            }));
        }
    }
    rules.sort_by_key(|rule| (rule.source, rule.destination.device()));
    rules.append(&mut explicit);
    rules
}
