//! Brings a database file to the form this program expects.

use rusqlite::{Connection, Transaction, TransactionBehavior};

use crate::Error;

/// In order, each one once. `PRAGMA user_version` counts how many have run. Never change
/// one that has been released: add another.
pub(crate) const MIGRATIONS: &[&str] = &[include_str!(
    "../../../db/migrations/0001_control_server.sql"
)];

/// Settings of a connection, not of the file. They cannot be changed inside a transaction.
pub(crate) fn prepare(db: &Connection) -> rusqlite::Result<()> {
    // Several programs may open the file: the server, and a command that replaces the token.
    db.busy_timeout(std::time::Duration::from_secs(5))?;
    db.pragma_update(None, "journal_mode", "WAL")?;
    // The default in this mode is to let the last changes go in a power failure. A device
    // that was removed could come back that way.
    db.pragma_update(None, "synchronous", "FULL")?;
    // On macOS the usual request leaves the data in the drive's own memory. These ask for
    // more there, and mean nothing elsewhere.
    db.pragma_update(None, "fullfsync", true)?;
    db.pragma_update(None, "checkpoint_fullfsync", true)?;
    db.pragma_update(None, "foreign_keys", true)
}

/// Runs what has not run yet, then `then`, all in one transaction.
pub(crate) fn migrate<T>(
    db: &mut Connection,
    migrations: &[&str],
    then: impl FnOnce(&Transaction<'_>) -> Result<T, Error>,
) -> Result<T, Error> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let done = steps_done(&tx)?;
    if done > migrations.len() {
        return Err(Error::NewerProgram);
    }
    for sql in &migrations[done..] {
        tx.execute_batch(sql)?;
    }
    if done < migrations.len() {
        tx.pragma_update(None, "user_version", migrations.len())?;
    }
    let result = then(&tx)?;
    tx.commit()?;
    Ok(result)
}

/// How many migrations have run on this file.
pub(crate) fn steps_done(db: &Connection) -> rusqlite::Result<usize> {
    db.pragma_query_value(None, "user_version", |row| row.get(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: &str = "CREATE TABLE a (x INTEGER) STRICT; INSERT INTO a VALUES (1);";

    fn sum(db: &Connection) -> i64 {
        db.query_row("SELECT sum(x) FROM a", [], |row| row.get(0))
            .unwrap()
    }

    /// `kill -9` cannot show whether a change would survive a power failure: the system
    /// keeps what a program wrote. For that, the disk must be asked each time.
    #[test]
    fn every_change_waits_for_the_disk() {
        let file = std::env::temp_dir().join(format!("ct6-schema-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let db = Connection::open(&file).unwrap();
        prepare(&db).unwrap();
        let setting = |name| {
            db.pragma_query_value(None, name, |row| row.get::<_, rusqlite::types::Value>(0))
                .unwrap()
        };
        assert_eq!(setting("synchronous"), 2.into(), "FULL");
        assert_eq!(setting("fullfsync"), 1.into());
        assert_eq!(setting("checkpoint_fullfsync"), 1.into());
        assert_eq!(setting("journal_mode"), "wal".to_owned().into());
        assert_eq!(setting("foreign_keys"), 1.into());
        drop(db);
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn each_migration_runs_once_and_a_broken_one_leaves_nothing() {
        let mut db = Connection::open_in_memory().unwrap();
        let run = |db: &mut Connection, list: &[&str]| migrate(db, list, |_| Ok(()));
        run(&mut db, &[FIRST]).unwrap();
        run(&mut db, &[FIRST]).unwrap();
        assert_eq!(sum(&db), 1);

        let broken = "INSERT INTO a VALUES (10); INSERT INTO nowhere VALUES (1);";
        assert!(run(&mut db, &[FIRST, broken]).is_err());
        assert_eq!(sum(&db), 1);
        run(&mut db, &[FIRST, "INSERT INTO a VALUES (10);"]).unwrap();
        assert_eq!(sum(&db), 11);
        // An older program must not touch what a newer one made.
        assert!(matches!(run(&mut db, &[FIRST]), Err(Error::NewerProgram)));
    }
}
