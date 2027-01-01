//! Brings a database file to the form this program expects.

use rusqlite::{Connection, Transaction, TransactionBehavior};

use crate::Error;

/// In order, each one once. `PRAGMA user_version` counts how many have run. Never change
/// one that has been released: add another.
pub(crate) const MIGRATIONS: &[&str] = &[
    include_str!("../../../db/migrations/0001_control_server.sql"),
    include_str!("../../../db/migrations/0002_networks_behind_gateways.sql"),
    include_str!("../../../db/migrations/0003_spaces_with_a_key.sql"),
    include_str!("../../../db/migrations/0004_accounts.sql"),
];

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

    /// The second step replaces the table of rules. Nothing about them may change by that.
    #[test]
    fn a_database_from_before_the_gateways_keeps_its_rules() {
        let device = |id: u8, state: &str, address: &str| {
            let (path, key) = (format!("{id:064}"), format!("{id:044}"));
            format!(
                "INSERT INTO device (id, name, path_id, tunnel_key, state, address, registered_at)
                 VALUES ({id}, 'd{id}', '{path}', '{key}', '{state}', {address}, 0);"
            )
        };
        let rules = |db: &Connection| -> Vec<(i64, i64, i64, String)> {
            let mut query = db
                .prepare("SELECT id, source, destination, service FROM rule ORDER BY id")
                .unwrap();
            let read =
                |row: &rusqlite::Row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?));
            query
                .query_map([], read)
                .unwrap()
                .map(Result::unwrap)
                .collect()
        };
        let add = "INSERT INTO rule (source, destination, service) VALUES";
        // With some rules, with none left, and with none ever.
        for (old_rules, next) in [
            (
                format!(
                    "{add} (1, 2, 'tcp'); {add} (2, 1, 'tcp'); {add} (1, 2, 'udp'); DELETE FROM rule WHERE id = 3;"
                ),
                4,
            ),
            (
                format!("{add} (1, 2, 'tcp'); {add} (2, 1, 'tcp'); DELETE FROM rule;"),
                3,
            ),
            (String::new(), 1),
        ] {
            let mut db = Connection::open_in_memory().unwrap();
            prepare(&db).unwrap();
            migrate(&mut db, &MIGRATIONS[..1], |_| Ok(())).unwrap();
            for sql in [
                device(1, "approved", "'10.77.0.2'"),
                device(2, "approved", "'10.77.0.3'"),
                device(3, "pending", "NULL"),
                old_rules,
            ] {
                db.execute_batch(&sql).unwrap();
            }
            let before = rules(&db);

            migrate(&mut db, MIGRATIONS, |_| Ok(())).unwrap();
            assert_eq!(rules(&db), before);
            let problems = db
                .prepare("PRAGMA foreign_key_check")
                .unwrap()
                .exists([])
                .unwrap();
            assert!(!problems);
            // No number is given out again, and what the old triggers forbade still is.
            db.execute_batch(&format!("{add} (1, 2, 'ping')")).unwrap();
            assert_eq!(rules(&db).last().unwrap().0, next);
            for wrong in [
                format!("{add} (1, 2, 'ping')"),
                format!("{add} (1, 3, 'ping')"),
                format!("{add} (1, 1, 'ping')"),
                "UPDATE device SET state = 'removed', address = NULL WHERE id = 1".into(),
            ] {
                assert!(db.execute_batch(&wrong).is_err(), "{wrong}");
            }
        }
    }

    /// What is in use today must go on as it is: nobody comes in by a key, and nobody may more
    /// than before. And it gets a secret that nobody can guess.
    #[test]
    fn a_database_from_before_the_keys_stays_as_closed_as_it_was() {
        let folder = std::env::temp_dir().join(format!("ct12-schema-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir(&folder).unwrap();
        let mut secrets = Vec::new();
        for n in 0..3 {
            let file = folder.join(format!("{n}.db"));
            let mut db = Connection::open(&file).unwrap();
            prepare(&db).unwrap();
            migrate(&mut db, &MIGRATIONS[..2], |_| Ok(())).unwrap();
            db.execute_batch(&format!(
                "INSERT INTO network VALUES (1, 'home', '10.77.0.0/24', x'{0}', x'{0}', 9,
                                             '0123456789abcdef', 3600, 0, NULL, NULL);
                 INSERT INTO audit VALUES (1, 0, 'console', 'network created', '', 1);",
                "07".repeat(32)
            ))
            .unwrap();
            drop(db);
            // Whoever only looks, changes nothing.
            crate::Store::check(&file).unwrap();
            assert!(matches!(
                crate::Store::open_beside(&file),
                Err(Error::OtherProgram)
            ));
            let store = crate::Store::open(&file).unwrap();
            let secret = *store.join_secret().unwrap().expose();
            let overview = store.overview(std::time::SystemTime::now()).unwrap();
            assert_eq!(overview.access, crate::Access::default());
            assert_eq!(overview.access.admission, crate::Admission::Approval);
            assert!(overview.access.members_may.services().is_empty());
            assert_eq!(overview.position.version, 9, "no device needs to ask");
            drop(store);
            // It stays the same from now on.
            let store = crate::Store::open(&file).unwrap();
            assert_eq!(*store.join_secret().unwrap().expose(), secret);
            secrets.push(secret);
        }
        secrets.sort();
        secrets.dedup();
        assert!(secrets.len() == 3 && !secrets.contains(&[0; 16]));
        std::fs::remove_dir_all(&folder).unwrap();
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
