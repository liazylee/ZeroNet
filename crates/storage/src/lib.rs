//! The control server's memory: one network, its devices, its rules, and who changed what.
//!
//! A [`Store`] is one SQLite file. Every change goes through [`Store::change`], which
//! writes the change, its audit entry and the new version in one transaction. Either all
//! three are on the disk when a method returns, or none is.
//!
//! The rules that must hold in any case are in the schema (`db/migrations`), so they hold
//! even if the code here is wrong. The code checks them first to give a better message.
//!
//! The time is always an argument, so that tests can let a day pass.

mod audit;
mod devices;
mod rules;
mod schema;
mod settings;
mod snapshot;

use std::{
    fs::OpenOptions,
    io,
    path::Path,
    str::FromStr,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use meshnet_control_domain::{
    DeviceId, DeviceName, DeviceState, Generation, Identity, Position, Prefix,
};
use meshnet_ipam::{Exhausted, Pool, PoolTooSmall};
use rusqlite::{Connection, Row, Transaction, TransactionBehavior, params, types::Type};
use thiserror::Error;

pub use audit::AuditEntry;
pub use devices::{Device, MAX_PENDING};
pub use rules::Rule;
pub use settings::{LEASES, Settings};

pub struct Store {
    db: Connection,
}

/// What a new network starts with. It gets the default [`Settings`].
pub struct NewNetwork<'a> {
    pub name: &'a DeviceName,
    pub prefix: Prefix,
    pub server_key: &'a Identity,
    pub admin_token_hash: [u8; 32],
}

/// The network as a whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Overview {
    pub name: DeviceName,
    pub prefix: Prefix,
    pub position: Position,
    pub settings: Settings,
    /// How many devices are in each state, in the order of [`DeviceState::ALL`].
    pub devices: [(DeviceState, u64); 4],
    pub rules: u64,
    /// Addresses that were given back and cannot be given out yet.
    pub resting_addresses: u64,
}

#[derive(Debug, Error)]
pub enum Error {
    /// The request makes no sense at the moment. Nothing is wrong with the server.
    #[error("{0}")]
    Refused(#[from] Refusal),
    #[error("the database: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("cannot create the database: {0}")]
    Create(io::Error),
    #[error("{0}")]
    PrefixTooSmall(#[from] PoolTooSmall),
    #[error("the database was made by a newer version of this program")]
    NewerProgram,
    #[error(
        "the database holds no network. If `init` was interrupted, delete the folder and repeat it"
    )]
    NoNetwork,
}

/// Every reason to say no, in words for the admin.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum Refusal {
    #[error("there is no device {}", .0.0)]
    UnknownDevice(DeviceId),
    #[error("there is no rule {0}")]
    UnknownRule(u64),
    #[error("this device is not registered")]
    NotRegistered,
    #[error("this device is {0}, not approved")]
    NotApproved(DeviceState),
    #[error(
        "the fingerprint is not the one of device {}. Compare it with what the device itself shows",
        .0.0
    )]
    WrongFingerprint(DeviceId),
    #[error("device {} is {state}. {advice}", device.0)]
    WrongState {
        device: DeviceId,
        state: DeviceState,
        advice: &'static str,
    },
    #[error("device {} is already called {name}. Rename one of them", other.0)]
    NameTaken { name: DeviceName, other: DeviceId },
    #[error("device {} already uses this tunnel key", .0.0)]
    TunnelKeyTaken(DeviceId),
    #[error("this device registered with another tunnel key before. New keys need a new path key")]
    OtherTunnelKey,
    #[error("this tunnel key gives no protection. Create a new one")]
    UnusableTunnelKey,
    #[error("{MAX_PENDING} devices are waiting already. The admin must decide about some first")]
    TooManyPending,
    #[error("no free address: {0}")]
    NoAddress(Exhausted),
    #[error("a rule needs two different devices")]
    SourceIsDestination,
    #[error("the lease must be from {} to {} seconds", LEASES.start(), LEASES.end())]
    LeaseOutOfRange,
}

/// The audit entry of a change.
struct Change {
    actor: Actor,
    action: &'static str,
    detail: String,
    /// Whether a device could notice, so that the version must rise.
    for_devices: bool,
}

#[derive(Clone, Copy)]
enum Actor {
    /// Whoever holds the admin token.
    Admin,
    /// Somebody who can run programs on the server itself.
    Console,
    Device(DeviceId),
}

impl Store {
    /// Makes a new database with a new network. The file must not exist.
    pub fn create(file: &Path, new: NewNetwork<'_>, now: SystemTime) -> Result<Self, Error> {
        Pool::new(new.prefix)?;
        // SQLite would make it readable for everybody. Its helper files copy this mode.
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options.open(file).map_err(Error::Create)?;

        let mut db = Connection::open(file)?;
        schema::prepare(&db)?;
        schema::migrate(&mut db, schema::MIGRATIONS, |tx| {
            let defaults = Settings::default();
            tx.execute(
                "INSERT INTO network (id, name, prefix, server_secret, admin_token_hash, version,
                                      generation, lease_seconds, older_leases_end)
                 VALUES (1, ?1, ?2, ?3, ?4, 1, ?5, ?6, 0)",
                params![
                    new.name.as_str(),
                    new.prefix.to_string(),
                    new.server_key.to_bytes(),
                    new.admin_token_hash,
                    Generation::random().to_string(),
                    defaults.lease_seconds,
                ],
            )?;
            let change = Change {
                actor: Actor::Console,
                action: "network created",
                detail: format!("{} with {}", new.name, new.prefix),
                for_devices: false,
            };
            audit::write(tx, &change, now)
        })?;
        Ok(Self { db })
    }

    pub fn open(file: &Path) -> Result<Self, Error> {
        let mut db =
            Connection::open_with_flags(file, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        schema::prepare(&db)?;
        if db.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))? == 0 {
            return Err(Error::NoNetwork);
        }
        schema::migrate(&mut db, schema::MIGRATIONS, |_| Ok(()))?;
        Ok(Self { db })
    }

    /// The key that signs snapshots.
    pub fn server_key(&self) -> Result<Identity, Error> {
        Ok(self.network("server_secret").map(Identity::from_bytes)?)
    }

    pub fn admin_token_hash(&self) -> Result<[u8; 32], Error> {
        Ok(self.network("admin_token_hash")?)
    }

    pub fn version(&self) -> Result<u64, Error> {
        Ok(self.network("version")?)
    }

    pub fn overview(&self) -> Result<Overview, Error> {
        let count = |sql: &str| self.db.query_row(sql, [], |row| row.get(0));
        let mut devices = DeviceState::ALL.map(|state| (state, 0));
        for (state, number) in &mut devices {
            *number = self.db.query_row(
                "SELECT count(*) FROM device WHERE state = ?1",
                [state.name()],
                |row| row.get(0),
            )?;
        }
        Ok(Overview {
            name: self.network_text("name")?,
            prefix: self.network_text("prefix")?,
            position: Position {
                generation: self.network_text("generation")?,
                version: self.version()?,
            },
            settings: settings::read(&self.db)?,
            devices,
            rules: count("SELECT count(*) FROM rule")?,
            resting_addresses: count("SELECT count(*) FROM resting_address")?,
        })
    }

    /// The old token stops working when this returns.
    pub fn replace_admin_token(&mut self, hash: [u8; 32], now: SystemTime) -> Result<(), Error> {
        self.change(now, |tx| {
            tx.execute("UPDATE network SET admin_token_hash = ?1", [hash])?;
            let change = Change {
                actor: Actor::Console,
                action: "admin token replaced",
                detail: String::new(),
                for_devices: false,
            };
            Ok(((), Some(change)))
        })
    }

    /// To be called after a backup was put back. Devices refuse a version lower than the
    /// one they have, until the generation says that this is meant.
    pub fn declare_restored(&mut self, now: SystemTime) -> Result<(), Error> {
        self.change(now, |tx| {
            let generation = Generation::random();
            tx.execute(
                "UPDATE network SET generation = ?1",
                [generation.to_string()],
            )?;
            let change = Change {
                actor: Actor::Console,
                action: "backup restored",
                detail: format!("new generation {generation}"),
                for_devices: true,
            };
            Ok(((), Some(change)))
        })
    }

    /// The only way to change anything. `work` returns no [`Change`] if there was nothing
    /// to do, for example because the same request came twice.
    fn change<T>(
        &mut self,
        now: SystemTime,
        work: impl FnOnce(&Transaction<'_>) -> Result<(T, Option<Change>), Error>,
    ) -> Result<T, Error> {
        // Immediate: from here on nobody else can write, so what `work` reads stays true.
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        // An error returns here, and dropping the transaction undoes it.
        let (result, change) = work(&tx)?;
        if let Some(change) = change {
            if change.for_devices {
                tx.execute("UPDATE network SET version = version + 1", [])?;
            }
            audit::write(&tx, &change, now)?;
        }
        tx.commit()?;
        Ok(result)
    }

    fn network<T: rusqlite::types::FromSql>(&self, column: &str) -> rusqlite::Result<T> {
        network(&self.db, column)
    }

    fn network_text<T: FromStr<Err: std::error::Error + Send + Sync + 'static>>(
        &self,
        column: &str,
    ) -> rusqlite::Result<T> {
        self.db
            .query_row(&format!("SELECT {column} FROM network"), [], |row| {
                text(row, 0)
            })
    }
}

/// `column` is always one of our own words, never something from outside.
fn network<T: rusqlite::types::FromSql>(db: &Connection, column: &str) -> rusqlite::Result<T> {
    db.query_row(&format!("SELECT {column} FROM network"), [], |row| {
        row.get(0)
    })
}

/// Reads a value that is stored in its own text form.
fn text<T>(row: &Row<'_>, column: usize) -> rusqlite::Result<T>
where
    T: FromStr<Err: std::error::Error + Send + Sync + 'static>,
{
    row.get_ref(column)?.as_str()?.parse().map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(column, Type::Text, Box::new(error))
    })
}

/// Seconds since 1970. A clock before that is so wrong that 0 is as good.
fn seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_secs()
}

fn time(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(seconds)
}

impl std::fmt::Display for Actor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Admin => f.write_str("admin"),
            Self::Console => f.write_str("console"),
            Self::Device(id) => write!(f, "{id}"),
        }
    }
}
