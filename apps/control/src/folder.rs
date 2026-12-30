//! The folder on the server that holds everything:
//!
//! - `control.db`: the network, the server's own secret key, the audit log.
//! - `control.toml`: settings, for a person to edit.
//! - `control.lock`: held by the running server.

use std::{
    fs::{self, File, TryLockError},
    io,
    net::SocketAddr,
    path::{Path, PathBuf},
    time::SystemTime,
};

use meshnet_control_domain::{DeviceName, Identity, Prefix, snapshot::Relay};
use meshnet_engine::{Config, ConfigError, Connection};
use meshnet_storage::{Error, LEASES, NewNetwork, Settings, Store};
use serde::Deserialize;
use toml::{Table, Value};

use crate::admin::AdminToken;

const FIRST_SETTINGS: &str = r#"# Settings of the control server. A change counts from the next start.

# Where to listen. The server has no encryption of its own yet, so any address that other
# computers can reach is refused, unless you add --listen-without-encryption.
listen = "127.0.0.1:8070"

# How long a device may go on without hearing from this server. Also: how long a removed
# device can still reach another one that has lost the server. 1440 minutes are a day.
lease_minutes = 1440

# What every device is told about the way to the others. The relay prints its line itself
# when it starts. "tls" is how devices recognise it.
# stun_server = "203.0.113.1:3478"
# relay = { address = "203.0.113.1:8080", name = "my-relay", tls = ["sha256:80fdbee8fdaafb5ed877aeb72720910ce411e50d63af59e355f82a2b07492b20"] }
"#;

/// `control.toml`, checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlFile {
    pub listen: SocketAddr,
    pub settings: Settings,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawControlFile {
    listen: SocketAddr,
    lease_minutes: u32,
    stun_server: Option<Value>,
    relay: Option<Value>,
}

pub struct Folder(PathBuf);

/// Proof that no other server uses the folder. The system lets go of it when the program
/// ends, however it ends.
pub struct Lock {
    _file: File,
}

impl Folder {
    pub fn new(path: &Path) -> Self {
        Self(path.to_owned())
    }

    /// Makes a new network in a new or empty folder, and returns the admin's token.
    pub fn init(&self, name: &DeviceName, prefix: Prefix) -> Result<AdminToken, String> {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder
            .create(&self.0)
            .map_err(|error| format!("cannot create {}: {error}", self.0.display()))?;

        let token = AdminToken::generate();
        let network = NewNetwork {
            name,
            prefix,
            server_key: &Identity::generate(),
            admin_token_hash: token.hash(),
        };
        let database = self.database();
        Store::create(&database, network, SystemTime::now()).map_err(|error| match error {
            Error::Create(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                format!("{} already exists; nothing was changed", database.display())
            }
            error => error.to_string(),
        })?;
        let settings = self.settings_file();
        if !settings.exists() {
            fs::write(&settings, FIRST_SETTINGS)
                .map_err(|error| format!("cannot write {}: {error}", settings.display()))?;
        }
        Ok(token)
    }

    pub fn open(&self) -> Result<Store, String> {
        let database = self.database();
        if !database.exists() {
            return Err(format!(
                "there is no network in {}. Create one with: meshnet-control init",
                self.0.display()
            ));
        }
        Store::open(&database).map_err(|error| format!("{}: {error}", database.display()))
    }

    /// Two servers on one database would not notice each other's changes.
    pub fn lock(&self) -> Result<Lock, String> {
        let path = self.0.join("control.lock");
        let describe = |error| format!("cannot use {}: {error}", path.display());
        let file = File::create(&path).map_err(describe)?;
        match file.try_lock() {
            Ok(()) => Ok(Lock { _file: file }),
            Err(TryLockError::WouldBlock) => Err(format!(
                "a control server is running with {}. Stop it first",
                self.0.display()
            )),
            Err(TryLockError::Error(error)) => Err(describe(error)),
        }
    }

    pub fn read_settings(&self, network: Prefix) -> Result<ControlFile, String> {
        let path = self.settings_file();
        let text = fs::read_to_string(&path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        ControlFile::parse(&text, network).map_err(|error| format!("{}: {error}", path.display()))
    }

    fn database(&self) -> PathBuf {
        self.0.join("control.db")
    }

    fn settings_file(&self) -> PathBuf {
        self.0.join("control.toml")
    }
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
        let connection = read_as_an_agent(raw.stun_server, raw.relay, network)?;
        Ok(Self {
            listen: raw.listen,
            settings: Settings {
                lease_seconds,
                stun_server: connection.stun_server,
                relay: connection.relay.map(|relay| Relay {
                    address: relay.address,
                    name: relay.name,
                    tls: relay.tls,
                }),
            },
        })
    }

    /// Whether only programs on this computer can connect.
    pub fn is_private(&self) -> bool {
        self.listen.ip().to_canonical().is_loopback()
    }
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

/// What a device needs to join: where the server is, and how to recognise it.
pub fn join_text(listen: SocketAddr, server: &Identity) -> String {
    let id = server.id();
    if listen.ip().is_unspecified() {
        format!("http://<address of this computer>:{}#{id}", listen.port())
    } else {
        format!("http://{listen}#{id}")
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
        assert!(file.is_private());

        // The examples in the comments work too.
        let text = FIRST_SETTINGS
            .replace("# stun", "stun")
            .replace("# relay", "relay");
        let settings = parse(&text).unwrap().settings;
        assert!(settings.stun_server.is_some() && settings.relay.is_some());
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
        ] {
            let error = with(&line).unwrap_err();
            assert!(error.contains(expected), "{line}: {error}");
        }
        for minutes in ["0", "4", "43201", "4294967295"] {
            let text = format!("listen = \"127.0.0.1:1\"\nlease_minutes = {minutes}\n");
            assert!(parse(&text).unwrap_err().contains("from 5 to 43200"));
        }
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
            assert_eq!(parse(&text).unwrap().is_private(), expected, "{listen}");
        }
    }
}
