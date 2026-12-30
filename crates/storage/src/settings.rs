//! What the server tells every device besides who is in the network.

use std::{net::SocketAddr, ops::RangeInclusive, time::SystemTime};

use meshnet_control_domain::snapshot::Relay;
use rusqlite::{Connection, params, types::Type};

use crate::{Actor, Change, Error, Refusal, Store, network, seconds};

/// Five minutes to 30 days, in seconds. Shorter, and every short trouble of the server cuts
/// the network. Longer, and a device that was removed keeps its access for too long.
pub const LEASES: RangeInclusive<u32> = 300..=30 * 24 * 3600;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// How long a device may go on without hearing from the server. So also how long a
    /// removed device can still reach another one that has lost the server.
    pub lease_seconds: u32,
    pub stun_server: Option<SocketAddr>,
    pub relay: Option<Relay>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            lease_seconds: 24 * 3600,
            stun_server: None,
            relay: None,
        }
    }
}

impl Store {
    /// Returns whether anything changed. If so, every device hears about it.
    pub fn apply_settings(&mut self, new: &Settings, now: SystemTime) -> Result<bool, Error> {
        if !LEASES.contains(&new.lease_seconds) {
            return Err(Refusal::LeaseOutOfRange.into());
        }
        self.change(now, |tx| {
            let old = read(tx)?;
            if old == *new {
                return Ok((false, None));
            }
            // Snapshots that promised the old lease are still out there.
            tx.execute(
                "UPDATE network SET older_leases_end = max(older_leases_end, ?1 + lease_seconds)
                 WHERE lease_seconds <> ?2",
                params![seconds(now), new.lease_seconds],
            )?;
            tx.execute(
                "UPDATE network SET lease_seconds = ?1, stun_server = ?2, relay = ?3",
                params![
                    new.lease_seconds,
                    new.stun_server.map(|address| address.to_string()),
                    new.relay
                        .as_ref()
                        .map(|relay| serde_json::to_string(relay).expect("only text")),
                ],
            )?;
            let change = Change {
                actor: Actor::Console,
                action: "settings changed",
                detail: format!(
                    "lease {} s, STUN {}, relay {}",
                    new.lease_seconds,
                    new.stun_server
                        .map_or("none".into(), |address| address.to_string()),
                    new.relay
                        .as_ref()
                        .map_or("none", |relay| relay.address.as_str()),
                ),
                for_devices: true,
            };
            Ok((true, Some(change)))
        })
    }
}

pub(crate) fn read(db: &Connection) -> rusqlite::Result<Settings> {
    let stun: Option<String> = network(db, "stun_server")?;
    let relay: Option<String> = network(db, "relay")?;
    let broken = |error| rusqlite::Error::FromSqlConversionFailure(0, Type::Text, error);
    Ok(Settings {
        lease_seconds: network(db, "lease_seconds")?,
        stun_server: stun
            .map(|text| text.parse())
            .transpose()
            .map_err(|error| broken(Box::new(error)))?,
        relay: relay
            .map(|text| serde_json::from_str(&text))
            .transpose()
            .map_err(|error| broken(Box::new(error)))?,
    })
}
