//! The folder on the server that holds everything:
//!
//! - `control.db`: the first network, its secret key and audit log, and who the admin is.
//! - `networks/<name>.db`: the same for each further network. `networks/deleted/` has those that
//!   the admin has deleted.
//! - `control.toml`: settings, for a person to edit.
//! - `tls.key` and `tls.crt`: how devices recognise the server before they say anything.
//! - `control.lock`: held by whoever needs the folder alone, such as the running server.

use std::{
    fs::{self, File, TryLockError},
    io::Write,
    net::SocketAddr,
    ops::{Deref, DerefMut},
    path::{Path, PathBuf},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use meshnet_control_domain::{
    ClientTls, DeviceName, Identity, Join, PeerId, Prefix, snapshot::Relay,
};
use meshnet_engine::{Config, ConfigError, Connection};
use meshnet_ipam::Pool;
use meshnet_storage::{self as storage, Access, Account, LEASES, NewNetwork, Settings, Store};
use meshnet_tls::{Certificate, CertificateError};
use serde::Deserialize;
use toml::{Table, Value};

use crate::{admin::AdminToken, stun::StunName};

const FIRST_SETTINGS: &str = r#"# Settings of the control server. A change counts from the next start.

# Where to listen. This one can be reached from this computer only. For devices elsewhere,
# write "0.0.0.0:8070", or the address of one network card.
listen = "127.0.0.1:8070"

# The admin's web page, without TLS. So only programs on this computer can reach it, and any
# other address is refused. From elsewhere: ssh -L 8071:127.0.0.1:8071 <this computer>
admin_listen = "127.0.0.1:8071"

# The same page for a proxy on this computer, which must have TLS. Only this server's account may
# be able to write into the folder of this file. Not on Windows.
# admin_socket = "/run/meshnet-admin/socket"

# How devices reach this server, if a proxy with a certificate stands in front of it.
# join = { address = "mesh.example.org:443", tls = "public-ca" }

# Where to write which devices may use the relay, for its option --allow-from. Without a folder,
# it is this one.
# relay_pairs = "/run/meshnet-pairs/pairs"

# How long a device may go on without hearing from this server. Also: how long a removed
# device can still reach another one that has lost the server. 1440 minutes are a day.
lease_minutes = 1440

# What every device is told about the way to the others. The relay prints its line itself
# when it starts. "tls" is how devices recognise it. Both can have a name in place of the
# address, such as "relay.example.org:3478". This server looks up the one of the STUN server,
# every five minutes, and tells devices the address.
# stun_server = "203.0.113.1:3478"
# relay = { address = "203.0.113.1:8080", name = "my-relay", tls = ["sha256:80fdbee8fdaafb5ed877aeb72720910ce411e50d63af59e355f82a2b07492b20"] }
"#;

/// `control.toml`, checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlFile {
    pub listen: SocketAddr,
    /// Always on this computer.
    pub admin_listen: Option<SocketAddr>,
    /// Only on Unix.
    pub admin_socket: Option<PathBuf>,
    pub join: Option<Entrance>,
    pub relay_pairs: Option<PathBuf>,
    /// Without the STUN server, if that has a name.
    pub settings: Settings,
    pub stun_name: Option<StunName>,
}

impl ControlFile {
    /// For a network that has the settings `last`. If the STUN server has a name, the last address
    /// is good until somebody has looked: the server must start without waiting for that.
    pub fn settings_after(&self, last: &Settings) -> Settings {
        let mut settings = self.settings.clone();
        if let Some(name) = &self.stun_name {
            settings.stun_server = name.before_looking(last.stun_server);
        }
        settings
    }
}

/// How devices reach the server, and recognise it. With a network's key it is a [`Join`].
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entrance {
    pub address: String,
    pub tls: ClientTls,
}

impl Entrance {
    /// Without a proxy. If we listen on every address, we do not know which one of them others
    /// can reach, and a person has to fill it in.
    pub fn direct(listen: SocketAddr, tls: ClientTls) -> Self {
        let address = if listen.ip().is_unspecified() {
            format!("<address of this computer>:{}", listen.port())
        } else {
            listen.to_string()
        };
        Self { address, tls }
    }

    pub fn to(&self, network: PeerId) -> Join {
        Join {
            address: self.address.clone(),
            server: network,
            tls: self.tls.clone(),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawControlFile {
    listen: SocketAddr,
    admin_listen: Option<SocketAddr>,
    admin_socket: Option<PathBuf>,
    join: Option<Entrance>,
    relay_pairs: Option<PathBuf>,
    lease_minutes: u32,
    stun_server: Option<Value>,
    relay: Option<Value>,
}

#[derive(Clone)]
pub struct Folder(PathBuf);

/// The store of a folder that nobody else uses. The lock is a part of it, so nobody can let
/// go of the folder while something may still be written. The system does it when the program
/// ends, however it ends.
pub struct LockedStore {
    // Dropped in this order: closing the store still writes.
    store: Store,
    _lock: Arc<Lock>,
}

/// A folder that nobody else uses, as long as this or one of its stores exists.
pub struct LockedFolder {
    folder: Folder,
    lock: Arc<Lock>,
}

/// Lets go of the folder itself. Closing the file is not enough: a program that is being
/// started at this moment has a copy of it, and would hold the lock until it runs.
struct Lock(File);

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

impl Deref for LockedStore {
    type Target = Store;

    fn deref(&self) -> &Store {
        &self.store
    }
}

impl DerefMut for LockedStore {
    fn deref_mut(&mut self) -> &mut Store {
        &mut self.store
    }
}

impl Folder {
    pub fn new(path: &Path) -> Self {
        Self(path.to_owned())
    }

    /// Makes a new network in a new or empty folder, and returns the admin's token.
    pub fn init(&self, name: &DeviceName, prefix: Prefix) -> Result<AdminToken, String> {
        check_prefix(prefix, &Settings::default())?;
        create_private(&self.0)?;

        let _lock = self.lock()?;
        let database = self.database();
        if is_there(&database)? {
            return Err(format!(
                "{} already exists; nothing was changed. If you do not have its admin token,\n\
                 make a new one with: meshnet-control new-admin-token",
                database.display()
            ));
        }
        // They belong to a network that lost its database, and to its admin.
        let further = self.networks_folder();
        if is_there(&further)? {
            return Err(format!(
                "{} is left from an earlier server; nothing was changed. Move it away, or put its\n\
                 control.db back beside it",
                further.display()
            ));
        }
        // The settings first and the database last, each complete or not there at all. So
        // whenever we are interrupted: either there is a network, or `init` can be repeated.
        let settings = self.settings_file();
        if !is_there(&settings)? {
            let unfinished = settings.with_extension("unfinished");
            File::create(&unfinished)
                .and_then(|mut file| {
                    file.write_all(FIRST_SETTINGS.as_bytes())?;
                    // Or the new name could survive a power failure, and the text not.
                    file.sync_all()
                })
                .and_then(|()| fs::rename(&unfinished, &settings))
                .map_err(|error| format!("cannot write {}: {error}", settings.display()))?;
        }
        let token = AdminToken::generate();
        let network = NewNetwork {
            name,
            prefix,
            server_key: &Identity::generate(),
            admin_token_hash: token.hash(),
            access: Access::default(),
            owner: None,
        };
        Store::create(&database, network, SystemTime::now()).map_err(|error| error.to_string())?;
        Ok(token)
    }

    /// For whoever needs the folder alone. The lock comes first: opening may change the
    /// databases, and another server that is running would no longer understand them.
    pub fn lock_all(&self) -> Result<LockedFolder, String> {
        self.existing_database()?;
        Ok(LockedFolder {
            lock: Arc::new(self.lock()?),
            folder: self.clone(),
        })
    }

    /// The first network alone.
    pub fn open(&self) -> Result<LockedStore, String> {
        self.lock_all()?.open(&self.database())
    }

    /// Like [`LockedFolder::networks`], for databases that somebody has just put here. If one
    /// is damaged, nothing is changed.
    pub fn open_restored(&self) -> Result<Vec<LockedStore>, String> {
        let folder = self.lock_all()?;
        for database in folder.databases()? {
            Store::check(&database).map_err(|error| {
                let advice = match error {
                    storage::Error::Damaged(_) => {
                        "\nNothing was changed. Perhaps the backup was copied over an older folder, and what a\n\
                         server left there, in a file with -wal at the end, does not fit.\n\
                         Put the backup into an empty folder, and run this again there."
                    }
                    _ => "",
                };
                format!("{}: {error}{advice}", database.display())
            })?;
        }
        folder.networks()
    }

    /// For a small change next to a server that may be running.
    pub fn open_beside(&self) -> Result<Store, String> {
        let database = self.existing_database()?;
        Store::open_beside(&database).map_err(|error| format!("{}: {error}", database.display()))
    }

    fn existing_database(&self) -> Result<PathBuf, String> {
        let database = self.database();
        if is_there(&database)? {
            Ok(database)
        } else {
            Err(format!(
                "there is no network in {}. Create one with: meshnet-control init",
                self.0.display()
            ))
        }
    }

    /// Two servers on one database would not notice each other's changes.
    fn lock(&self) -> Result<Lock, String> {
        let path = self.0.join("control.lock");
        let describe = |error| format!("cannot use {}: {error}", path.display());
        let file = File::create(&path).map_err(describe)?;
        match file.try_lock() {
            Ok(()) => Ok(Lock(file)),
            Err(TryLockError::WouldBlock) => Err(format!(
                "a control server is running with {}. Stop it first",
                self.0.display()
            )),
            Err(TryLockError::Error(error)) => Err(describe(error)),
        }
    }

    /// Made at the first start. The caller holds the lock, or two would be made.
    pub fn certificate(&self) -> Result<Certificate, CertificateError> {
        Certificate::load_or_make(&self.0)
    }

    /// Checked against the first network. [`check_prefix`] does it for the others.
    pub fn read_settings(&self, network: Prefix) -> Result<ControlFile, String> {
        let path = self.settings_file();
        let text = fs::read_to_string(&path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        let mut file = ControlFile::parse(&text, network)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        // Not from where somebody happened to start the server.
        for path in [&mut file.relay_pairs, &mut file.admin_socket] {
            *path = path.take().map(|path| self.0.join(path));
        }
        Ok(file)
    }

    fn database(&self) -> PathBuf {
        self.0.join("control.db")
    }

    fn settings_file(&self) -> PathBuf {
        self.0.join("control.toml")
    }

    /// For all networks but the first. That one came before there were several, and stays
    /// where it is.
    fn networks_folder(&self) -> PathBuf {
        self.0.join("networks")
    }
}

impl LockedFolder {
    /// Every network, the first one first.
    pub fn networks(&self) -> Result<Vec<LockedStore>, String> {
        let databases = self.databases()?;
        databases.iter().map(|file| self.open(file)).collect()
    }

    /// For the running server: the networks, and why others are left out. One broken file must
    /// not stop them all. But if the file is only busy, or the disk has a problem, this fails:
    /// at the next try it may be fine, and until then its devices still have their lease.
    pub fn usable_networks(&self) -> Result<(Vec<LockedStore>, Vec<String>), String> {
        let mut left_out = Vec::new();
        let mut databases = self.databases()?.into_iter();
        let first = databases.next().expect("it is always listed");
        let mut networks = vec![self.open(&first)?];
        let taken = name_of(&networks[0], &first)?;
        for database in databases {
            // All of it is read once: damage in the middle would otherwise show only later, in
            // something that concerns the other networks too.
            let network = match Store::check(&database).and_then(|()| self.try_open(&database)) {
                Ok(network) => network,
                Err(error) if error.is_about_the_file() => {
                    left_out.push(format!("{}: {error}", database.display()));
                    continue;
                }
                Err(error) => return Err(format!("{}: {error}", database.display())),
            };
            let name = name_of(&network, &database)?;
            // Otherwise a copy that somebody left there could take the place of the network.
            if name == taken || database.file_stem() != Some(name.as_str().as_ref()) {
                left_out.push(format!(
                    "{}: this is a copy of the network {name}, or it was renamed",
                    database.display()
                ));
            } else {
                networks.push(network);
            }
        }
        Ok((networks, left_out))
    }

    /// Adds a network to those that are served already. Only the first one knows who the
    /// admin is, so no token fits to this one.
    pub fn add(
        &self,
        name: &DeviceName,
        prefix: Prefix,
        settings: &Settings,
        access: Access,
        owner: Option<&Account>,
    ) -> Result<LockedStore, String> {
        let folder = self.folder.networks_folder();
        create_private(&folder)?;
        let database = self.database(name);
        let network = NewNetwork {
            name,
            prefix,
            server_key: &Identity::generate(),
            admin_token_hash: nobody(),
            access,
            owner,
        };
        let describe = |error| format!("{}: {error}", database.display());
        Store::create(&database, network, SystemTime::now()).map_err(describe)?;
        let mut store = self.open(&database)?;
        // If we are interrupted before this, the next start does it.
        store
            .apply_settings(settings, SystemTime::now())
            .map_err(describe)?;
        Ok(store)
    }

    /// Takes a network out of those that are served, for good. Its file is only moved: a person
    /// can put it back while the server is stopped. If that fails, `store` is open again, unless
    /// the file is gone already.
    pub fn delete(&self, name: &DeviceName, store: &mut Option<LockedStore>) -> Result<(), String> {
        // Closes the database, so what is left in its `-wal` goes into it.
        *store = None;
        let from = self.database(name);
        let move_away = || {
            let folder = self.folder.networks_folder().join("deleted");
            create_private(&folder)?;
            let time = SystemTime::now().duration_since(UNIX_EPOCH);
            let time = time.unwrap_or_default().as_secs();
            let mut to = folder.join(format!("{name}-{time}.db"));
            // Two of the same name within a second.
            for n in 2.. {
                if !is_there(&to)? {
                    break;
                }
                to = folder.join(format!("{name}-{time}-{n}.db"));
            }
            Store::set_aside(&from, &to)
                .map_err(|error| format!("cannot move {}: {error}", from.display()))
        };
        move_away().inspect_err(|_| *store = self.open(&from).ok())
    }

    fn database(&self, name: &DeviceName) -> PathBuf {
        self.folder.networks_folder().join(format!("{name}.db"))
    }

    fn databases(&self) -> Result<Vec<PathBuf>, String> {
        let folder = self.folder.networks_folder();
        let describe = |error| format!("cannot read {}: {error}", folder.display());
        let mut further = Vec::new();
        if is_there(&folder)? {
            for entry in fs::read_dir(&folder).map_err(describe)? {
                let path = entry.map_err(describe)?.path();
                if path.extension().is_some_and(|extension| extension == "db") {
                    further.push(path);
                }
            }
        }
        further.sort();
        further.insert(0, self.folder.database());
        Ok(further)
    }

    fn open(&self, database: &Path) -> Result<LockedStore, String> {
        self.try_open(database)
            .map_err(|error| format!("{}: {error}", database.display()))
    }

    fn try_open(&self, database: &Path) -> Result<LockedStore, storage::Error> {
        Ok(LockedStore {
            store: Store::open(database)?,
            _lock: Arc::clone(&self.lock),
        })
    }
}

fn name_of(store: &Store, database: &Path) -> Result<DeviceName, String> {
    let overview = store.overview(SystemTime::now());
    overview
        .map(|overview| overview.name)
        .map_err(|error| format!("{}: {error}", database.display()))
}

/// For the networks that do not know the admin: the hash of a token that nobody has seen. Not a
/// fixed value, because whoever knows a hash can [sign](crate::seal) with it.
pub fn nobody() -> [u8; 32] {
    AdminToken::generate().hash()
}

/// Every agent refuses such a network, so nothing is made that could never be used.
pub fn check_prefix(prefix: Prefix, settings: &Settings) -> Result<(), String> {
    if !prefix.is_private() {
        return Err(format!(
            "{prefix} cannot be the virtual network: others have these addresses, or computers keep\n\
             them for other purposes. Take a private block, for example 10.77.0.0/24"
        ));
    }
    Pool::new(prefix).map_err(|error| error.to_string())?;
    let stun_server = settings.stun_server.map(|address| address.to_string());
    let relay = settings
        .relay
        .as_ref()
        .map(|relay| Value::try_from(relay).expect("only text"));
    read_as_an_agent(stun_server.map(Value::from), relay, prefix).map(drop)
}

fn create_private(folder: &Path) -> Result<(), String> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder
        .create(folder)
        .map_err(|error| format!("cannot create {}: {error}", folder.display()))
}

/// Not being allowed to look is an error, and not the same as "no".
fn is_there(file: &Path) -> Result<bool, String> {
    file.try_exists()
        .map_err(|error| format!("cannot look for {}: {error}", file.display()))
}

impl ControlFile {
    pub fn parse(text: &str, network: Prefix) -> Result<Self, String> {
        let raw: RawControlFile = toml::from_str(text).map_err(|error| error.to_string())?;
        let lease_seconds = raw.lease_minutes.saturating_mul(60);
        if !LEASES.contains(&lease_seconds) {
            return Err(format!(
                "lease_minutes must be from {} to {}",
                LEASES.start() / 60,
                LEASES.end() / 60
            ));
        }
        if let Some(address) = raw.admin_listen.filter(|address| !is_private(*address)) {
            return Err(format!(
                "admin_listen: {address} can be reached from outside, and this page has no TLS.\n\
                 Take 127.0.0.1 and a port"
            ));
        }
        if let Some(join) = &raw.join {
            let line = join.to(Identity::generate().id()).to_string();
            if join.tls == ClientTls::None || line.parse::<Join>().is_err() {
                return Err(
                    "join: devices need an address like mesh.example.org:443, and TLS".into(),
                );
            }
        }
        if raw.admin_socket.is_some() && cfg!(not(unix)) {
            return Err(
                "admin_socket: there are no such sockets on this system. Use admin_listen".into(),
            );
        }
        let stun_name = raw.stun_server.as_ref().and_then(Value::as_str);
        let stun_name = stun_name.and_then(StunName::new);
        let stun_address = raw.stun_server.filter(|_| stun_name.is_none());
        let connection = read_as_an_agent(stun_address, raw.relay, network)?;
        Ok(Self {
            listen: raw.listen,
            admin_listen: raw.admin_listen,
            admin_socket: raw.admin_socket,
            join: raw.join,
            relay_pairs: raw.relay_pairs,
            settings: Settings {
                lease_seconds,
                stun_server: connection.stun_server,
                relay: connection.relay.map(|relay| Relay {
                    address: relay.address,
                    name: relay.name,
                    tls: relay.tls,
                }),
            },
            stun_name,
        })
    }
}

/// Whether only programs on this computer can connect to it.
pub fn is_private(address: SocketAddr) -> bool {
    address.ip().to_canonical().is_loopback()
}

/// Lets the agent's own config reader look at the settings that are meant for devices.
/// Whatever it refuses, every device would refuse, and then have no network at all.
fn read_as_an_agent(
    stun_server: Option<Value>,
    relay: Option<Value>,
    network: Prefix,
) -> Result<Connection, String> {
    let connection: Table = [("stun_server", stun_server), ("relay", relay)]
        .into_iter()
        .filter_map(|(name, value)| Some((name.to_owned(), value?)))
        .collect();
    let some_device = network.net().hosts().nth(1).expect("`init` made sure");
    let config = format!(
        "[device]\nname = \"any\"\nid = 1\naddress = \"{some_device}\"\nnetwork = \"{network}\"\n\
         tunnel_key_file = \"\"\npath_key_file = \"\"\n\n{}",
        Table::from_iter([("connection".to_owned(), connection.into())])
    );
    match config.parse::<Config>() {
        Ok(config) => Ok(config.connection().clone()),
        // Its line number would be about the text above.
        Err(ConfigError::Syntax { message, .. }) => Err(message),
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<ControlFile, String> {
        ControlFile::parse(text, "10.77.0.0/24".parse().unwrap())
    }

    #[test]
    fn the_first_settings_are_valid_and_private() {
        let file = parse(FIRST_SETTINGS).unwrap();
        assert_eq!(file.listen, "127.0.0.1:8070".parse().unwrap());
        assert_eq!(file.settings, Settings::default());
        assert!(is_private(file.listen));

        // The examples in the comments work too.
        let text = FIRST_SETTINGS
            .replace("# stun", "stun")
            .replace("# relay", "relay");
        let settings = parse(&text).unwrap().settings;
        assert!(settings.stun_server.is_some() && settings.relay.is_some());
        let text = text.replace("# admin_socket", "admin_socket");
        let with_socket = parse(&text);
        if cfg!(unix) {
            assert!(with_socket.unwrap().admin_socket.is_some());
        } else {
            assert!(with_socket.unwrap_err().contains("Use admin_listen"));
        }
    }

    #[test]
    fn a_network_that_no_agent_accepts_is_not_even_begun() {
        let path = std::env::temp_dir().join(format!("ct6-reserved-{}", std::process::id()));
        for reserved in ["127.0.0.0/8", "0.0.0.0/8", "169.254.0.0/16", "224.0.0.0/8"] {
            let prefix = reserved.parse().unwrap();
            let error = Folder::new(&path).init(&"home".parse().unwrap(), prefix);
            assert!(
                error
                    .err()
                    .unwrap()
                    .contains("cannot be the virtual network")
            );
            assert!(ControlFile::parse(FIRST_SETTINGS, prefix).is_err());
            assert!(!path.exists());
        }
    }

    /// Opening can change the database. Under a running server of an older version, that
    /// would be the end of it.
    #[test]
    fn a_folder_in_use_is_not_even_looked_at() {
        let path = std::env::temp_dir().join(format!("ct6-folder-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        let folder = Folder::new(&path);
        let prefix = "10.77.0.0/24".parse().unwrap();
        folder.init(&"home".parse().unwrap(), prefix).unwrap();
        let lock = folder.lock().unwrap();
        fs::write(folder.database(), "whoever opens this, fails").unwrap();
        let error = |folder: &Folder| folder.open().err().unwrap();
        assert!(error(&folder).contains("is running with"));
        drop(lock);
        assert!(error(&folder).contains("control.db: the database"));
        fs::remove_dir_all(&path).unwrap();
    }

    #[test]
    fn mistakes_are_found_before_a_device_hears_of_them() {
        let with = |line: &str| {
            parse(&format!(
                "listen = \"127.0.0.1:1\"\nlease_minutes = 5\n{line}\n"
            ))
        };
        assert!(with("").is_ok());
        let relay = |address: &str, tls: &str| {
            format!("relay = {{ address = \"{address}\", name = \"r\", tls = {tls} }}")
        };
        for (line, expected) in [
            (
                "stun_server = \"10.77.0.9:3478\"".into(),
                "inside the virtual",
            ),
            (
                "stun_server = \"203.0.113.1:0\"".into(),
                "nothing can be sent",
            ),
            ("stun_server = 5".into(), "invalid type"),
            (relay("x", "\"none\""), "host:port"),
            (relay("10.77.0.9:1", "\"none\""), "inside the virtual"),
            // Whether the way to the relay is protected must be written down, and clearly.
            (
                "relay = { address = \"x:1\", name = \"r\" }".into(),
                "the relay needs a `tls` entry",
            ),
            (
                relay("x:1", "[]"),
                "with the fingerprint that the server prints",
            ),
            (
                relay("x:1", "\"None\""),
                "with the fingerprint that the server prints",
            ),
            (relay("x:1", "[\"sha256:12\"]"), "64 hexadecimal digits"),
            ("lease = 5".into(), "unknown field"),
            (
                "stun_server = \"relay.example.org\"".into(),
                "socket address",
            ),
            (
                "stun_server = \"relay.example.org:0\"".into(),
                "socket address",
            ),
        ] {
            let error = with(&line).unwrap_err();
            assert!(error.contains(expected), "{line}: {error}");
        }
        for minutes in ["0", "4", "43201", "4294967295"] {
            let text = format!("listen = \"127.0.0.1:1\"\nlease_minutes = {minutes}\n");
            assert!(parse(&text).unwrap_err().contains("from 5 to 43200"));
        }
    }

    /// A server moves, and only one entry in the DNS changes. Neither name is an address here, so
    /// nobody can say yet whether it fits.
    #[test]
    fn the_relay_and_the_stun_server_can_have_a_name() {
        let file = parse(
            "listen = \"127.0.0.1:1\"\nlease_minutes = 5\nstun_server = \"relay.example.org:3478\"\n\
             relay = { address = \"relay.example.org:8080\", name = \"r\", tls = \"public-ca\" }\n",
        )
        .unwrap();
        assert_eq!(file.stun_name, StunName::new("relay.example.org:3478"));
        assert_eq!(
            file.settings.stun_server, None,
            "not before somebody looked"
        );
        assert_eq!(
            file.settings.relay.as_ref().unwrap().address,
            "relay.example.org:8080"
        );
        // What the network has from before a restart is better than nothing.
        let mut last = Settings {
            stun_server: Some("192.0.2.1:3478".parse().unwrap()),
            ..Settings::default()
        };
        let after = file.settings_after(&last);
        assert_eq!(after.stun_server, last.stun_server);
        assert_eq!(after.lease_seconds, 300, "all else is from the file");
        // An address in the file counts, whatever there was.
        let file = parse("listen = \"127.0.0.1:1\"\nlease_minutes = 5\n").unwrap();
        last.lease_seconds = 300;
        assert_eq!(file.settings_after(&last).stun_server, None);
    }

    #[test]
    fn only_this_computer_counts_as_private() {
        for (listen, expected) in [
            ("127.0.0.1:1", true),
            ("[::1]:1", true),
            ("[::ffff:127.0.0.1]:1", true),
            ("0.0.0.0:1", false),
            ("[::]:1", false),
            ("192.168.1.5:1", false),
        ] {
            let text = format!("listen = \"{listen}\"\nlease_minutes = 5\n");
            assert_eq!(
                is_private(parse(&text).unwrap().listen),
                expected,
                "{listen}"
            );
        }
    }
}
