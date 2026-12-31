//! Networks of real machines behind a member. Publishing says where a network is. It
//! permits nothing: that is what rules do.

use std::{
    net::{IpAddr, SocketAddr},
    time::SystemTime,
};

use meshnet_control_domain::{Destination, DeviceId, DeviceState, Prefix};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::{
    Actor, Change, Error, Refusal, Settings, Store, devices,
    rules::{self, Rule},
    settings, text,
};

/// `prefix` is reached through `gateway`. No two of them overlap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Published {
    pub id: u64,
    pub gateway: DeviceId,
    pub prefix: Prefix,
}

impl Published {
    fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            gateway: DeviceId(row.get(1)?),
            prefix: text(row, 2)?,
        })
    }
}

impl Store {
    pub fn published(&self) -> Result<Vec<Published>, Error> {
        Ok(all(&self.db)?)
    }

    /// Makes `gateway` the way to `prefix`. The second value says whether that is new.
    pub fn publish(
        &mut self,
        gateway: DeviceId,
        prefix: Prefix,
        now: SystemTime,
    ) -> Result<(Published, bool), Error> {
        self.change(now, |tx| {
            let device = devices::by_id(tx, gateway)?;
            if device.state != DeviceState::Approved {
                return Err(Refusal::WrongState {
                    device: gateway,
                    state: device.state,
                    advice: "Only an approved device can be a gateway",
                }
                .into());
            }
            if !prefix.is_private() {
                return Err(Refusal::NotPrivate(prefix).into());
            }
            let network = tx.query_row("SELECT prefix FROM network", [], |row| text(row, 0))?;
            if prefix.overlaps(network) {
                return Err(Refusal::OverlapsVirtualNetwork { prefix, network }.into());
            }
            let mut others = all(tx)?.into_iter();
            if let Some(other) = others.find(|other| other.prefix.overlaps(prefix)) {
                return if (other.gateway, other.prefix) == (gateway, prefix) {
                    Ok(((other, false), None))
                } else {
                    Err(Refusal::OverlapsPublished { prefix, other }.into())
                };
            }
            let (first, length) = numbers(prefix);
            tx.execute(
                "INSERT INTO published (gateway, first, length) VALUES (?1, ?2, ?3)",
                params![gateway.0, first, length],
            )?;
            let id = tx.last_insert_rowid();
            let published = tx.query_row(
                "SELECT id, gateway, prefix FROM published WHERE id = ?1",
                [id],
                Published::read,
            )?;
            let change = Change {
                actor: Actor::Admin,
                action: "network published",
                detail: format!("{prefix} behind {}", device.label()),
                for_devices: true,
            };
            Ok(((published, true), Some(change)))
        })
    }

    /// Deletes the rules about this network too, and returns them. If they only slept, the
    /// next one to publish the same addresses would wake them.
    pub fn withdraw(&mut self, id: u64, now: SystemTime) -> Result<(Published, Vec<Rule>), Error> {
        self.change(now, |tx| {
            let mut every = all(tx)?.into_iter();
            let published = every
                .find(|published| published.id == id)
                .ok_or(Refusal::UnknownPublished(id))?;
            let (rules, change) = delete(tx, &published)?;
            Ok(((published, rules), Some(change)))
        })
    }

    /// Rules about machines whose addresses include the one of the STUN server or the relay.
    /// The devices they are for need that address to build the tunnel, so they leave such a
    /// rule out. [`add_rule`](Self::add_rule) refuses it, but settings can change later.
    pub fn rules_that_hide_a_server(&self) -> Result<Vec<(Rule, SocketAddr)>, Error> {
        let settings = settings::read(&self.db)?;
        let hides = |rule: Rule| match rule.destination {
            Destination::Subnet { prefix, .. } => Some((rule, server_in(prefix, &settings)?)),
            Destination::Device(_) => None,
        };
        Ok(self.rules()?.into_iter().filter_map(hides).collect())
    }
}

/// Withdraws everything behind a gateway that leaves.
pub(crate) fn delete_all_of(db: &Connection, gateway: DeviceId) -> Result<Vec<Change>, Error> {
    let mut all = all(db)?;
    all.retain(|published| published.gateway == gateway);
    let delete = |published| delete(db, published).map(|(_, change)| change);
    all.iter().map(delete).collect()
}

/// With the rules about it. The log keeps all that is needed to add them again.
fn delete(db: &Connection, published: &Published) -> Result<(Vec<Rule>, Change), Error> {
    let rules = rules::about(db, published.id)?;
    let gateway = devices::by_id(db, published.gateway)?.label();
    let mut detail = format!(
        "{} behind {gateway}, rules: {}",
        published.prefix,
        rules.len()
    );
    for rule in &rules {
        detail += &format!("; {}", rules::label(db, rule)?);
    }
    db.execute("DELETE FROM rule WHERE published = ?1", [published.id])?;
    db.execute("DELETE FROM published WHERE id = ?1", [published.id])?;
    let change = Change {
        actor: Actor::Admin,
        action: "network withdrawn",
        detail,
        for_devices: true,
    };
    Ok((rules, change))
}

/// The STUN server or the relay, if its address is in `prefix`. A relay can also have a name.
/// What that stands for, only the devices will know.
pub(crate) fn server_in(prefix: Prefix, settings: &Settings) -> Option<SocketAddr> {
    let relay = settings.relay.as_ref();
    let relay = relay.and_then(|relay| relay.address.parse().ok());
    let mut servers = settings.stun_server.into_iter().chain(relay);
    servers.find(|server| match server.ip().to_canonical() {
        IpAddr::V4(ip) => prefix.contains(ip),
        IpAddr::V6(_) => false,
    })
}

/// The published network of `gateway` that every address of `wanted` is in.
pub(crate) fn around(
    db: &Connection,
    gateway: DeviceId,
    wanted: Prefix,
) -> rusqlite::Result<Option<Published>> {
    let (first, length) = numbers(wanted);
    db.query_row(
        "SELECT id, gateway, prefix FROM published
         WHERE gateway = ?1 AND length <= ?3 AND ?2 BETWEEN first AND last",
        params![gateway.0, first, length],
        Published::read,
    )
    .optional()
}

/// Everything that `gateway` publishes, in the order of the addresses.
pub(crate) fn of(db: &Connection, gateway: DeviceId) -> rusqlite::Result<Vec<Prefix>> {
    db.prepare_cached("SELECT prefix FROM published WHERE gateway = ?1 ORDER BY first")?
        .query_map([gateway.0], |row| text(row, 0))?
        .collect()
}

fn all(db: &Connection) -> rusqlite::Result<Vec<Published>> {
    db.prepare_cached("SELECT id, gateway, prefix FROM published ORDER BY id")?
        .query_map([], Published::read)?
        .collect()
}

/// How the database stores a block: its first address, and how many bits all of them share.
pub(crate) fn numbers(prefix: Prefix) -> (u32, u8) {
    let net = prefix.net();
    (net.network().into(), net.prefix_len())
}
