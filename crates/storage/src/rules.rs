//! Who may use what. There is nothing but permission: without a rule, no.

use std::time::SystemTime;

use meshnet_control_domain::{Destination, DeviceId, DeviceState, PeerId, Service};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::{
    Actor, Change, Error, MembersMay, Refusal, Store, access, devices,
    published::{self, numbers},
    settings, text,
};

/// `source` may use `service` on `destination`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub id: u64,
    pub source: DeviceId,
    pub destination: Destination,
    pub service: Service,
}

/// The columns that [`Rule::read`] expects.
pub(crate) const COLUMNS: &str = "id, source, destination, service, prefix";

impl Rule {
    pub(crate) fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        let device = DeviceId(row.get(2)?);
        let prefix: Option<String> = row.get(4)?;
        Ok(Self {
            id: row.get(0)?,
            source: DeviceId(row.get(1)?),
            destination: match prefix {
                None => Destination::Device(device),
                Some(_) => Destination::Subnet {
                    gateway: device,
                    prefix: text(row, 4)?,
                },
            },
            service: text(row, 3)?,
        })
    }
}

impl Store {
    pub fn rules(&self) -> Result<Vec<Rule>, Error> {
        let mut query = self
            .db
            .prepare_cached(&format!("SELECT {COLUMNS} FROM rule ORDER BY id"))?;
        let rules = query.query_map([], Rule::read)?;
        Ok(rules.collect::<Result<_, _>>()?)
    }

    /// The path ids of all devices that share a rule, each pair once. Only they need the relay.
    /// If members may do something with each other anyway, those are all of them.
    pub fn pairs(&self) -> Result<Vec<(PeerId, PeerId)>, Error> {
        let two = match access::read(&self.db)?.members_may {
            MembersMay::Nothing => {
                "rule JOIN device a ON a.id = source JOIN device b ON b.id = destination"
            }
            MembersMay::Ping | MembersMay::Everything => {
                "device a JOIN device b ON a.id < b.id
                 AND a.state = 'approved' AND b.state = 'approved'"
            }
        };
        let mut query = self.db.prepare_cached(&format!(
            "SELECT DISTINCT min(a.path_id, b.path_id), max(a.path_id, b.path_id)
             FROM {two} ORDER BY 1, 2"
        ))?;
        let pairs = query.query_map([], |row| Ok((text(row, 0)?, text(row, 1)?)))?;
        Ok(pairs.collect::<Result<_, _>>()?)
    }

    /// The second value says whether the rule is new. If it exists already, that one is
    /// returned, so a request can be repeated safely.
    pub fn add_rule(
        &mut self,
        source: DeviceId,
        destination: Destination,
        service: Service,
        now: SystemTime,
    ) -> Result<(Rule, bool), Error> {
        self.change(now, |tx| {
            let receiver = destination.device();
            if source == receiver {
                return Err(Refusal::SourceIsDestination.into());
            }
            for id in [source, receiver] {
                let device = devices::by_id(tx, id)?;
                if device.state != DeviceState::Approved {
                    return Err(Refusal::WrongState {
                        device: id,
                        state: device.state,
                        advice: "Rules are only possible between approved devices",
                    }
                    .into());
                }
            }
            if let Some(rule) = find(tx, source, destination, service)? {
                return Ok(((rule, false), None));
            }
            let (published, block) = match destination {
                Destination::Device(_) => (None, None),
                Destination::Subnet { gateway, prefix } => {
                    let Some(network) = published::around(tx, gateway, prefix)? else {
                        return Err(Refusal::NotPublished { gateway, prefix }.into());
                    };
                    if let Some(server) = published::server_in(prefix, &settings::read(tx)?) {
                        return Err(Refusal::HidesServer { prefix, server }.into());
                    }
                    (Some(network.id), Some(numbers(prefix)))
                }
            };
            tx.execute(
                "INSERT INTO rule (source, destination, service, published, first, length)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    source.0,
                    receiver.0,
                    service.to_string(),
                    published,
                    block.map(|(first, _)| first),
                    block.map(|(_, length)| length),
                ],
            )?;
            let rule = find(tx, source, destination, service)?.expect("just written");
            let change = Change {
                actor: Actor::Admin,
                action: "rule added",
                detail: label(tx, &rule)?,
                for_devices: true,
            };
            Ok(((rule, true), Some(change)))
        })
    }

    pub fn remove_rule(&mut self, id: u64, now: SystemTime) -> Result<(), Error> {
        self.change(now, |tx| {
            let unknown = || Error::from(Refusal::UnknownRule(id));
            let id = i64::try_from(id).map_err(|_| unknown())?;
            let rule = tx
                .query_row(
                    &format!("SELECT {COLUMNS} FROM rule WHERE id = ?1"),
                    [id],
                    Rule::read,
                )
                .optional()?
                .ok_or_else(unknown)?;
            let change = Change {
                actor: Actor::Admin,
                action: "rule removed",
                detail: label(tx, &rule)?,
                for_devices: true,
            };
            tx.execute("DELETE FROM rule WHERE id = ?1", [id])?;
            Ok(((), Some(change)))
        })
    }
}

/// For the audit log: `rule 3: laptop (device 1) -> 192.168.10.50/32 behind factory (device 2)
/// tcp/443`. With the numbers, because names can change.
pub(crate) fn label(db: &Connection, rule: &Rule) -> Result<String, Error> {
    let source = devices::by_id(db, rule.source)?.label();
    let receiver = devices::by_id(db, rule.destination.device())?.label();
    let machines = match rule.destination {
        Destination::Device(_) => String::new(),
        Destination::Subnet { prefix, .. } => format!("{prefix} behind "),
    };
    let (id, service) = (rule.id, rule.service);
    Ok(format!(
        "rule {id}: {source} -> {machines}{receiver} {service}"
    ))
}

/// The rules about machines in one published network.
pub(crate) fn about(db: &Connection, published: u64) -> rusqlite::Result<Vec<Rule>> {
    db.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM rule WHERE published = ?1 ORDER BY id"
    ))?
    .query_map([published], Rule::read)?
    .collect()
}

fn find(
    db: &Connection,
    source: DeviceId,
    destination: Destination,
    service: Service,
) -> rusqlite::Result<Option<Rule>> {
    let prefix = match destination {
        Destination::Device(_) => None,
        Destination::Subnet { prefix, .. } => Some(prefix.to_string()),
    };
    db.query_row(
        &format!(
            "SELECT {COLUMNS} FROM rule
             WHERE source = ?1 AND destination = ?2 AND service = ?3 AND prefix IS ?4"
        ),
        params![
            source.0,
            destination.device().0,
            service.to_string(),
            prefix
        ],
        Rule::read,
    )
    .optional()
}
