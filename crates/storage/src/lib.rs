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

mod access;
mod accounts;
mod audit;
mod devices;
mod published;
mod rules;
mod schema;
mod settings;
mod snapshot;

use std::{
    fs::{self, OpenOptions},
    io,
    net::SocketAddr,
    path::Path,
    str::FromStr,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use meshnet_control_domain::{
    DeviceId, DeviceName, DeviceState, Generation, Identity, JoinSecret, Position, Prefix,
};
use meshnet_ipam::{Exhausted, Pool, PoolTooSmall};
use rusqlite::{
    Connection, ErrorCode, OpenFlags, Row, Transaction, TransactionBehavior, config::DbConfig,
    params, types::Type,
};
use thiserror::Error;

pub use access::{Access, Admission, InvalidAdmission, InvalidMembersMay, MembersMay};
pub use accounts::{
    Account, AccountId, Credential, INVITATION_LASTS, InvalidRole, Invitation, Key, Purpose, Role,
};
pub use audit::AuditEntry;
pub use devices::{Device, MAX_PENDING, MOST_BY_KEY};
pub use published::Published;
pub use rules::Rule;
pub use settings::{LEASES, Settings};

pub struct Store {
    db: Connection,
    /// Who changes something as an admin at the moment. `None` is whoever holds the token.
    acting: Option<DeviceName>,
}

/// What a new network starts with. It gets the default [`Settings`], and a secret for its key.
pub struct NewNetwork<'a> {
    pub name: &'a DeviceName,
    pub prefix: Prefix,
    pub server_key: &'a Identity,
    pub admin_token_hash: [u8; 32],
    pub access: Access,
    /// The account that makes it, and will own it.
    pub owner: Option<&'a Account>,
}

/// The network as a whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Overview {
    pub name: DeviceName,
    pub prefix: Prefix,
    pub position: Position,
    pub settings: Settings,
    pub access: Access,
    /// How many devices are in each state, in the order of [`DeviceState::ALL`].
    pub devices: [(DeviceState, u64); 4],
    pub rules: u64,
    /// Networks behind gateways.
    pub published: u64,
    /// Addresses that were given back and cannot be given out yet.
    pub resting_addresses: u64,
}

impl Overview {
    pub fn members(&self) -> u64 {
        let approved = |(state, _): &&(DeviceState, u64)| *state == DeviceState::Approved;
        self.devices.iter().find(approved).map_or(0, |(_, n)| *n)
    }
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
    #[error("the database holds no network")]
    NoNetwork,
    #[error("the database is damaged: {0}")]
    Damaged(String),
    #[error(
        "the database was last used by another version of this program. Use that one, or start the server once with this one"
    )]
    OtherProgram,
}

impl Error {
    /// Whether it is the file that is no good, so that trying again changes nothing.
    pub fn is_about_the_file(&self) -> bool {
        match self {
            Self::NoNetwork | Self::Damaged(_) | Self::NewerProgram => true,
            Self::Database(error) => is_damage(error),
            _ => false,
        }
    }
}

fn is_damage(error: &rusqlite::Error) -> bool {
    matches!(
        error.sqlite_error_code(),
        Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
    )
}

/// Every reason to say no, in words for the admin.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum Refusal {
    #[error("there is no device {}", .0.0)]
    UnknownDevice(DeviceId),
    #[error("there is no rule {0}")]
    UnknownRule(u64),
    #[error("there is no published network {0}")]
    UnknownPublished(u64),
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
    #[error(
        "{0} is not a private network. Others on the internet have such addresses, and devices would \
         send what is meant for them to the gateway. Private are 10.0.0.0/8, 172.16.0.0/12 and \
         192.168.0.0/16"
    )]
    NotPrivate(Prefix),
    #[error("{prefix} overlaps the virtual network {network}")]
    OverlapsVirtualNetwork { prefix: Prefix, network: Prefix },
    #[error(
        "{prefix} overlaps {}, which {} publishes already. Each address can have only one gateway",
        other.prefix, other.gateway
    )]
    OverlapsPublished { prefix: Prefix, other: Published },
    #[error("{gateway} publishes no network with {prefix} in it. Publish that first")]
    NotPublished { gateway: DeviceId, prefix: Prefix },
    #[error(
        "{prefix} includes {server}, which devices need to build the tunnel, so they cannot reach it \
         through the tunnel. Name single machines instead"
    )]
    HidesServer { prefix: Prefix, server: SocketAddr },
    #[error("there is no account {0}")]
    UnknownAccount(DeviceName),
    #[error("there is an account {0} already")]
    AccountNameTaken(DeviceName),
    #[error("the password or token that this was signed with was replaced meanwhile")]
    ReplacedMeanwhile,
    #[error("that is the password until now. Choose another one")]
    SamePassword,
    #[error("invitation {0} was used or withdrawn, or it has run out")]
    UnknownInvitation(u64),
    #[error("this invitation is for a new password of {0}")]
    InvitationOfAnother(DeviceName),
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

#[derive(Clone)]
enum Actor {
    /// Whoever may change this network: the holder of the admin token, or the account that is
    /// [acting](Store::act_for).
    Admin,
    Account(DeviceName),
    /// Somebody who can run programs on the server itself.
    Console,
    Device(DeviceId),
}

/// What SQLite puts next to a database, under the same name with one of these at the end.
const HELPERS: [&str; 3] = ["-wal", "-shm", "-journal"];

/// Not to be there is fine.
fn remove(database: &Path, helper: &str) -> Result<(), Error> {
    let mut name = database.as_os_str().to_owned();
    name.push(helper);
    match fs::remove_file(name) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(Error::Create(error)),
        _ => Ok(()),
    }
}

impl Store {
    /// Makes a new database with a new network. The file must not exist, and appears only
    /// when it is complete: until then it has another name. The caller makes sure that
    /// nobody else does the same at the same moment.
    pub fn create(file: &Path, new: NewNetwork<'_>, now: SystemTime) -> Result<(), Error> {
        Pool::new(new.prefix)?;
        if file.try_exists().map_err(Error::Create)? {
            return Err(Error::Create(io::ErrorKind::AlreadyExists.into()));
        }
        let unfinished = file.with_extension("unfinished");
        // Left behind if we were interrupted here before. Nobody was told of it.
        remove(&unfinished, "")?;
        for helper in HELPERS {
            remove(&unfinished, helper)?;
        }
        // SQLite would make it readable for everybody. Its helper files copy this mode.
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options.open(&unfinished).map_err(Error::Create)?;

        let mut db = Connection::open(&unfinished)?;
        schema::prepare(&db)?;
        schema::migrate(&mut db, schema::MIGRATIONS, |tx| {
            let defaults = Settings::default();
            tx.execute(
                "INSERT INTO network (id, name, prefix, server_secret, admin_token_hash, version,
                                      generation, lease_seconds, older_leases_end, join_secret,
                                      admission, members_may, owner)
                 VALUES (1, ?1, ?2, ?3, ?4, 1, ?5, ?6, 0, ?7, ?8, ?9, ?10)",
                params![
                    new.name.as_str(),
                    new.prefix.to_string(),
                    new.server_key.to_bytes(),
                    new.admin_token_hash,
                    Generation::random().to_string(),
                    defaults.lease_seconds,
                    JoinSecret::generate().expose(),
                    new.access.admission.name(),
                    new.access.members_may.to_string(),
                    new.owner.map(|account| account.id.as_str()),
                ],
            )?;
            let change = Change {
                actor: new.owner.map_or(Actor::Console, |account| {
                    Actor::Account(account.name.clone())
                }),
                action: "network created",
                detail: format!(
                    "{} with {}, {}",
                    new.name,
                    new.prefix,
                    access::describe(new.access)
                ),
                for_devices: false,
            };
            audit::write(tx, &change, now)
        })?;
        // Brings everything into the one file that is renamed. `open` turns it back.
        db.pragma_update(None, "journal_mode", "DELETE")?;
        db.close().map_err(|(_, error)| error)?;
        // A server that was killed leaves its last changes next to its database. SQLite would
        // apply them to whatever has the name now, and the old network would be back with its
        // keys. So they go before the new database gets that name, and only when nothing else
        // can fail: until then they may be all that is left of the old one.
        for helper in HELPERS {
            remove(file, helper)?;
        }
        fs::rename(&unfinished, file).map_err(Error::Create)?;
        // The name is in the folder, which goes to the disk by itself only later. Windows does
        // not let us ask for that.
        #[cfg(unix)]
        if let Some(folder) = file
            .parent()
            .filter(|folder| !folder.as_os_str().is_empty())
        {
            let folder = fs::File::open(folder).map_err(Error::Create)?;
            folder.sync_all().map_err(Error::Create)?;
        }
        Ok(())
    }

    /// Reads a whole database that nobody is using, to see whether it is sound and the state
    /// of one moment. Leaves it and its `-wal` as they are: whoever finds it damaged can still
    /// save what is there.
    pub fn check(file: &Path) -> Result<(), Error> {
        let db = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        // Otherwise the end of a connection writes the changes from `-wal` into the database,
        // and deletes them there.
        db.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
        look_for_damage(&db).map_err(|error| match error {
            Error::Database(error) if is_damage(&error) => Error::Damaged(error.to_string()),
            other => other,
        })
    }

    /// Moves a database that nobody is using, with what SQLite may have left beside it. `to` must
    /// not exist.
    pub fn set_aside(file: &Path, to: &Path) -> io::Result<()> {
        let beside = |file: &Path| {
            let mut name = file.as_os_str().to_owned();
            name.push("-wal");
            name
        };
        // In this order. If we are interrupted in between, the network is gone, and only its
        // copy lacks the last changes. The other way round it would be back without them.
        fs::rename(file, to)?;
        if let Err(error) = fs::rename(beside(file), beside(to))
            && error.kind() != io::ErrorKind::NotFound
        {
            fs::rename(to, file)?;
            return Err(error);
        }
        // As in `create`: the names are on the disk only when the folders are.
        #[cfg(unix)]
        for folder in [file, to].into_iter().filter_map(Path::parent) {
            fs::File::open(folder)?.sync_all()?;
        }
        Ok(())
    }

    /// Opens an existing database, and brings it to the form that this program expects. So
    /// nobody else may be using it: a running server would no longer understand it.
    pub fn open(file: &Path) -> Result<Self, Error> {
        let mut store = Self::connect(file)?;
        schema::migrate(&mut store.db, schema::MIGRATIONS, |tx| {
            Ok(access::complete(tx)?)
        })?;
        Ok(store)
    }

    /// Opens a database that a server may be using at the moment, and leaves its form alone.
    pub fn open_beside(file: &Path) -> Result<Self, Error> {
        let store = Self::connect(file)?;
        if schema::steps_done(&store.db)? != schema::MIGRATIONS.len() {
            return Err(Error::OtherProgram);
        }
        Ok(store)
    }

    fn connect(file: &Path) -> Result<Self, Error> {
        let db = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        if schema::steps_done(&db)? == 0 {
            return Err(Error::NoNetwork);
        }
        schema::prepare(&db)?;
        Ok(Self { db, acting: None })
    }

    /// Whom the log names for what the admin does from now on: this account, or whoever holds the
    /// token.
    pub fn act_for(&mut self, account: Option<DeviceName>) {
        self.acting = account;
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

    pub fn overview(&self, now: SystemTime) -> Result<Overview, Error> {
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
            access: access::read(&self.db)?,
            devices,
            rules: self
                .db
                .query_row("SELECT count(*) FROM rule", [], |row| row.get(0))?,
            published: self
                .db
                .query_row("SELECT count(*) FROM published", [], |row| row.get(0))?,
            // An address whose rest has ended stays in the table until it is given out.
            resting_addresses: self.db.query_row(
                "SELECT count(*) FROM resting_address WHERE free_at > ?1",
                [seconds(now)],
                |row| row.get(0),
            )?,
        })
    }

    /// The old token stops working when this returns, and so do all open invitations. Accounts stay.
    pub fn replace_admin_token(&mut self, hash: [u8; 32], now: SystemTime) -> Result<(), Error> {
        self.change(now, |tx| {
            tx.execute("UPDATE network SET admin_token_hash = ?1", [hash])?;
            accounts::withdraw_all(tx)?;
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
    ///
    /// The admin token must change too, and so does the space's key. The ones in the backup may
    /// have been replaced since, perhaps because somebody had stolen them, and nothing here would
    /// tell. For the same reason no account can sign in until it has a new password.
    pub fn declare_restored(
        &mut self,
        admin_token_hash: [u8; 32],
        now: SystemTime,
    ) -> Result<(), Error> {
        self.change(now, |tx| {
            let generation = Generation::random();
            tx.execute(
                "UPDATE network SET generation = ?1, admin_token_hash = ?2",
                params![generation.to_string(), admin_token_hash],
            )?;
            access::set_secret(tx, JoinSecret::generate())?;
            accounts::lock_all(tx)?;
            let change = Change {
                actor: Actor::Console,
                action: "backup restored",
                detail: format!("new generation {generation}, new admin token, new key"),
                for_devices: true,
            };
            Ok(((), Some(change)))
        })
    }

    /// The only way to change anything. `work` returns no [`Change`] if there was nothing
    /// to do, for example because the same request came twice. Several are one step for the
    /// devices, and one entry each in the log.
    fn change<T, C: IntoIterator<Item = Change>>(
        &mut self,
        now: SystemTime,
        work: impl FnOnce(&Transaction<'_>) -> Result<(T, C), Error>,
    ) -> Result<T, Error> {
        // Immediate: from here on nobody else can write, so what `work` reads stays true.
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        // An error returns here, and dropping the transaction undoes it.
        let (result, changes) = work(&tx)?;
        let changes: Vec<_> = changes.into_iter().collect();
        if changes.iter().any(|change| change.for_devices) {
            tx.execute("UPDATE network SET version = version + 1", [])?;
        }
        for mut change in changes {
            if let (Actor::Admin, Some(account)) = (&change.actor, &self.acting) {
                change.actor = Actor::Account(account.clone());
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

fn look_for_damage(db: &Connection) -> Result<(), Error> {
    if schema::steps_done(db)? == 0 {
        return Err(Error::NoNetwork);
    }
    let report: String = db.query_row("PRAGMA integrity_check(1)", [], |row| row.get(0))?;
    if report != "ok" {
        return Err(Error::Damaged(report));
    }
    // SQLite finds nothing wrong with some mixtures of an old database and a later `-wal`. But
    // every change adds one entry to the log, and notes its number elsewhere. So if anything
    // later came in, either the log does not fit to that number, or it ends with a later entry.
    let (entries, newest, given): (u64, u64, u64) = db.query_row(
        "SELECT count(*), max(id), (SELECT seq FROM sqlite_sequence WHERE name = 'audit')
         FROM audit",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    if (entries, newest) != (given, given) {
        return Err(Error::Damaged(format!(
            "{given} changes were made, but the log has {entries} entries, up to number {newest}"
        )));
    }
    // A short `-wal` can bring the whole log and leave other tables behind.
    let in_log = |plus: [&str; 2], minus: &str| -> rusqlite::Result<i64> {
        db.query_row(
            "SELECT sum((action IN (?1, ?2)) - (action = ?3)) FROM audit",
            [plus[0], plus[1], minus],
            |row| row.get(0),
        )
    };
    let compare = |what: &str, there: i64, in_log: i64| {
        if there == in_log {
            return Ok(());
        }
        Err(Error::Damaged(format!(
            "it has {there} {what}, but {in_log} according to the log"
        )))
    };
    let count = |query: &str| db.query_row(query, [], |row| row.get(0));
    compare(
        "members",
        count("SELECT count(*) FROM device WHERE state = 'approved'")?,
        in_log(["device approved", devices::ENTERED], "device removed")?,
    )?;
    // A backup of an older version has no such table yet, and no such entries.
    let has_networks = db.table_exists(None, "published")?;
    let published = match has_networks {
        true => count("SELECT count(*) FROM published")?,
        false => 0,
    };
    compare(
        "published networks",
        published,
        in_log(["network published"; 2], "network withdrawn")?,
    )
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
            Self::Account(name) => write!(f, "account {name}"),
            Self::Console => f.write_str("console"),
            Self::Device(id) => write!(f, "{id}"),
        }
    }
}
