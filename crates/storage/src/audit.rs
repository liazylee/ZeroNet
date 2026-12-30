//! Who did what, and when. Entries are only ever added.

use std::time::SystemTime;

use rusqlite::{Transaction, params};

use crate::{Change, Error, Store, seconds};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditEntry {
    pub id: u64,
    /// Seconds since 1970.
    pub at: u64,
    pub actor: String,
    pub action: String,
    pub detail: String,
    /// The version of the network after this.
    pub version: u64,
}

pub(crate) fn write(tx: &Transaction<'_>, change: &Change, now: SystemTime) -> Result<(), Error> {
    tx.execute(
        "INSERT INTO audit (at, actor, action, detail, version)
         SELECT ?1, ?2, ?3, ?4, version FROM network",
        params![
            seconds(now),
            change.actor.to_string(),
            change.action,
            change.detail
        ],
    )?;
    Ok(())
}

impl Store {
    /// The newest entry in short, for people: `2026-12-30 17:05:09 UTC, device removed`.
    pub fn last_entry(&self) -> Result<String, Error> {
        Ok(self.db.query_row(
            "SELECT datetime(at, 'unixepoch') || ' UTC, ' || action
             FROM audit ORDER BY id DESC LIMIT 1",
            [],
            |row| row.get(0),
        )?)
    }

    /// The newest entries first, at most `limit`. To go on, pass the last id as `before`.
    pub fn audit(&self, before: Option<u64>, limit: u32) -> Result<Vec<AuditEntry>, Error> {
        // A larger number than the database knows means the same as no number.
        let before = before.and_then(|id| i64::try_from(id).ok());
        let mut query = self.db.prepare_cached(
            "SELECT id, at, actor, action, detail, version FROM audit
             WHERE ?1 IS NULL OR id < ?1 ORDER BY id DESC LIMIT ?2",
        )?;
        let entries = query.query_map(params![before, limit], |row| {
            Ok(AuditEntry {
                id: row.get(0)?,
                at: row.get(1)?,
                actor: row.get(2)?,
                action: row.get(3)?,
                detail: row.get(4)?,
                version: row.get(5)?,
            })
        })?;
        Ok(entries.collect::<Result<_, _>>()?)
    }
}
