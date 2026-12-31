//! Picks out what one device may know.

use std::time::SystemTime;

use meshnet_control_domain::{
    DeviceState, Nonce, PeerId, Position, Snapshot,
    snapshot::{self, FORMAT},
};

use crate::{
    Error, Refusal, Store, devices, published,
    rules::{self, Rule},
    seconds, settings, text,
};

impl Store {
    /// The answer to the request `request` of this device. The peers are the devices it
    /// shares a rule with. It learns nothing about the others, not even how many there are.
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
        let peers = tx
            .prepare_cached(&format!(
                "SELECT {} FROM device WHERE state = 'approved' AND id IN
                 (SELECT destination FROM rule WHERE source = ?1
                  UNION SELECT source FROM rule WHERE destination = ?1) ORDER BY id",
                devices::COLUMNS
            ))?
            .query_map([device.id.0], |row| {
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
        let rules = tx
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
            .collect::<Result<_, _>>()?;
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
