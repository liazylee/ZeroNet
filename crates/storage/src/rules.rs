//! Who may use what. There is nothing but permission: without a rule, no.

use std::time::SystemTime;

use meshnet_control_domain::{DeviceId, DeviceState, Service};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::{Actor, Change, Error, Refusal, Store, devices, text};

/// `source` may use `service` on `destination`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub id: u64,
    pub source: DeviceId,
    pub destination: DeviceId,
    pub service: Service,
}

impl Rule {
    pub(crate) fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            source: DeviceId(row.get(1)?),
            destination: DeviceId(row.get(2)?),
            service: text(row, 3)?,
        })
    }
}

impl Store {
    pub fn rules(&self) -> Result<Vec<Rule>, Error> {
        let mut query = self
            .db
            .prepare_cached("SELECT id, source, destination, service FROM rule ORDER BY id")?;
        let rules = query.query_map([], Rule::read)?;
        Ok(rules.collect::<Result<_, _>>()?)
    }

    /// The second value says whether the rule is new. If it exists already, that one is
    /// returned, so a request can be repeated safely.
    pub fn add_rule(
        &mut self,
        source: DeviceId,
        destination: DeviceId,
        service: Service,
        now: SystemTime,
    ) -> Result<(Rule, bool), Error> {
        self.change(now, |tx| {
            if source == destination {
                return Err(Refusal::SourceIsDestination.into());
            }
            let mut names = Vec::with_capacity(2);
            for id in [source, destination] {
                let device = devices::by_id(tx, id)?;
                if device.state != DeviceState::Approved {
                    return Err(Refusal::WrongState {
                        device: id,
                        state: device.state,
                        advice: "Rules are only possible between approved devices",
                    }
                    .into());
                }
                names.push(device.name);
            }
            if let Some(rule) = find(tx, source, destination, service)? {
                return Ok(((rule, false), None));
            }
            tx.execute(
                "INSERT INTO rule (source, destination, service) VALUES (?1, ?2, ?3)",
                params![source.0, destination.0, service.to_string()],
            )?;
            let rule = find(tx, source, destination, service)?.expect("just written");
            let change = Change {
                actor: Actor::Admin,
                action: "rule added",
                detail: format!("rule {}: {} -> {} {service}", rule.id, names[0], names[1]),
                for_devices: true,
            };
            Ok(((rule, true), Some(change)))
        })
    }

    pub fn remove_rule(&mut self, id: u64, now: SystemTime) -> Result<(), Error> {
        self.change(now, |tx| {
            let unknown = || Error::from(Refusal::UnknownRule(id));
            let id = i64::try_from(id).map_err(|_| unknown())?;
            let detail: String = tx
                .query_row(
                    "SELECT 'rule ' || rule.id || ': ' || s.name || ' -> ' || d.name || ' ' || service
                     FROM rule JOIN device s ON s.id = source JOIN device d ON d.id = destination
                     WHERE rule.id = ?1",
                    [id],
                    |row| row.get(0),
                )
                .optional()?
                .ok_or_else(unknown)?;
            tx.execute("DELETE FROM rule WHERE id = ?1", [id])?;
            let change = Change {
                actor: Actor::Admin,
                action: "rule removed",
                detail,
                for_devices: true,
            };
            Ok(((), Some(change)))
        })
    }
}

fn find(
    db: &Connection,
    source: DeviceId,
    destination: DeviceId,
    service: Service,
) -> rusqlite::Result<Option<Rule>> {
    db.query_row(
        "SELECT id, source, destination, service FROM rule
         WHERE source = ?1 AND destination = ?2 AND service = ?3",
        params![source.0, destination.0, service.to_string()],
        Rule::read,
    )
    .optional()
}
