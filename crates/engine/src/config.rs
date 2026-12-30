//! Reads and checks the configuration. A [`Config`] that exists is valid, except for what
//! only the private keys can tell; [`Engine`](crate::Engine) checks that.

use std::{
    collections::HashMap,
    fmt,
    hash::Hash,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::PathBuf,
    str::FromStr,
};

use meshnet_connectivity::{ClientTls, PeerId};
use meshnet_policy::{Destination, DeviceId, Prefix, PrefixError, Service, ServiceError};
use meshnet_tunnel::PublicKey;
use serde::Deserialize;
use thiserror::Error;

use crate::publish::Published;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub(crate) device: Device,
    pub(crate) connection: Connection,
    pub(crate) peers: Vec<Peer>,
    pub(crate) rules: Vec<RuleEntry>,
}

/// This device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub name: String,
    pub id: DeviceId,
    pub address: Ipv4Addr,
    pub network: Prefix,
    pub tunnel_key_file: PathBuf,
    pub path_key_file: PathBuf,
    /// Networks of real machines that this device leads others to. It is their gateway.
    pub publishes: Vec<Prefix>,
}

/// For the program around the engine; the engine itself never connects to anything.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Connection {
    /// Local UDP address. Port 0 lets the system choose.
    #[serde(default = "any_port")]
    pub listen: SocketAddr,
    pub stun_server: Option<SocketAddr>,
    pub relay: Option<Relay>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "RawRelay")]
pub struct Relay {
    /// `host:port`
    pub address: String,
    /// The name the relay knows itself by.
    pub name: String,
    pub tls: ClientTls,
}

/// One other device. These fields together are its identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    pub name: String,
    pub id: DeviceId,
    pub tunnel_key: PublicKey,
    pub path_id: PeerId,
    pub address: Ipv4Addr,
    pub static_addresses: Vec<SocketAddr>,
    /// Networks of real machines that are reached through this device.
    pub publishes: Vec<Prefix>,
}

/// `source` may use `service` on `destination`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuleEntry {
    pub source: DeviceId,
    pub destination: Destination,
    pub service: Service,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ConfigError {
    #[error("line {line}: {message}")]
    Syntax { line: usize, message: String },
    #[error("{entry}: {problem}")]
    Invalid { entry: Entry, problem: Problem },
    #[error("changing {0} needs a restart")]
    NeedsRestart(&'static str),
}

/// The part of the file an error is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    ThisDevice,
    Connection,
    Peer(String),
    /// Counted from 1, in the order of the file.
    Rule(usize),
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum Problem {
    #[error("the name is empty")]
    EmptyName,
    /// Names are printed, and a terminal would obey them.
    #[error("a name must not contain control characters, such as a line end")]
    ControlCharacterInName,
    /// Or a rule could mean the device or the machine.
    #[error("a name must not look like an address")]
    NameIsAddress,
    #[error("{0}")]
    Network(PrefixError),
    #[error(
        "{0} cannot be the virtual network: computers keep these addresses for other purposes. Take a private block, for example 10.77.0.0/24"
    )]
    ReservedNetwork(Prefix),
    #[error("a key file entry must be the name of the file, not the key itself")]
    KeyAsFileName,
    #[error("address must be one IPv4 address; a network behind this device goes into publishes")]
    MalformedAddress,
    #[error("{address} is outside the network {network}")]
    OutsideNetwork { address: Ipv4Addr, network: Prefix },
    #[error("{0} is reserved: the first and last address and the gateway cannot be used")]
    ReservedAddress(Ipv4Addr),
    /// The text is not repeated: it may be a private key pasted in the wrong place.
    #[error("tunnel_key must be 32 bytes in base64")]
    MalformedTunnelKey,
    #[error("path_id must be 64 hexadecimal digits")]
    MalformedPathId,
    #[error("tunnel_key is one of a few values that give no secrecy")]
    WeakTunnelKey,
    #[error("the {field} is already used by {other}")]
    Duplicate { field: &'static str, other: Entry },
    #[error("nothing can be sent to {0}")]
    UnusableAddress(SocketAddr),
    #[error("{0} lies inside the virtual network, so it cannot be the way to reach it")]
    InsideTunnel(SocketAddr),
    #[error("publishes must be a list of networks, for example [\"192.168.10.0/24\"]")]
    MalformedPublishes,
    #[error("{0} is not a network of real machines, so it cannot be published")]
    NotALan(Prefix),
    #[error("{prefix} overlaps the virtual network {network}, so it cannot be published")]
    PublishesVirtualNetwork { prefix: Prefix, network: Prefix },
    #[error("{prefix} overlaps {other}, which {by} publishes")]
    PublishedTwice {
        prefix: Prefix,
        other: Prefix,
        by: Entry,
    },
    #[error(
        "{address} lies inside {prefix}, which is reached through the tunnel, so it cannot be the way to build the tunnel"
    )]
    BehindGateway { address: SocketAddr, prefix: Prefix },
    #[error("the relay address must look like host:port, for example 203.0.113.1:8080")]
    MalformedRelay,
    #[error("no device is named {0:?}")]
    UnknownDevice(String),
    #[error("{0:?} cannot be a source: only a device can prove who it is")]
    AddressAsSource(String),
    #[error("{0} is neither a device nor inside a network that a device publishes")]
    NotPublished(Prefix),
    #[error("source and destination are the same device")]
    SourceIsDestination,
    #[error("{0}")]
    Service(ServiceError),
    #[error("says the same as {0}")]
    DuplicateRule(Entry),
}

/// The file as written, before any checks beyond its shape.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    device: RawDevice,
    #[serde(default)]
    connection: Connection,
    #[serde(default)]
    peers: Vec<RawPeer>,
    #[serde(default)]
    rules: Vec<RawRule>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDevice {
    name: Text,
    id: u64,
    address: String,
    network: Text,
    tunnel_key_file: PathBuf,
    path_key_file: PathBuf,
    #[serde(default)]
    publishes: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRelay {
    address: Text,
    name: Text,
    tls: Option<ClientTls>,
}

impl TryFrom<RawRelay> for Relay {
    type Error = &'static str;

    /// Going without TLS must be written down. It never follows from saying nothing.
    fn try_from(raw: RawRelay) -> Result<Self, Self::Error> {
        Ok(Self {
            address: raw.address.0,
            name: raw.name.0,
            tls: raw.tls.ok_or(
                "the relay needs a `tls` entry. Copy it from the line that the relay prints when it \
                 starts: tls = [\"sha256:...\"]. Or write tls = \"public-ca\" if it has a \
                 certificate from a public authority, or tls = \"none\" to go without protection",
            )?,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPeer {
    name: Text,
    id: u64,
    tunnel_key: String,
    path_id: String,
    address: String,
    #[serde(default)]
    static_addresses: Vec<SocketAddr>,
    #[serde(default)]
    publishes: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRule {
    source: Text,
    destination: Text,
    service: Text,
}

/// A text that an error or the log may repeat. So it is refused if somebody pasted a key
/// there, which could be a private one.
#[derive(Deserialize)]
#[serde(try_from = "String")]
struct Text(String);

impl TryFrom<String> for Text {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        if holds_key(&text) {
            Err(MISPLACED_KEY)
        } else {
            Ok(Self(text))
        }
    }
}

const MISPLACED_KEY: &str =
    "there is a key where none belongs. It is not repeated here, because it may be a private one";

/// 32 bytes in base64, or 64 hexadecimal digits. Private and public keys look the same. The
/// "=" at the end of base64 may be missing: a double click often leaves it out.
fn is_key(text: &str) -> bool {
    text.parse::<PublicKey>().is_ok()
        || (text.len() == 43 && format!("{text}=").parse::<PublicKey>().is_ok())
        || text.parse::<PeerId>().is_ok()
}

/// Whether a key stands anywhere in `text`, as in `tcp/<key>`.
fn holds_key(text: &str) -> bool {
    let is_key_of = |length| {
        let part = move |start| text.get(start..start + length);
        (0..text.len()).filter_map(part).any(is_key)
    };
    // Without its "=", a key must stand alone. Else every long word would hold one.
    let is_edge = |c: Option<char>| c.is_none_or(|c| !c.is_ascii_alphanumeric());
    let stands_alone = |start: usize| {
        text.get(start..start + 43).is_some_and(|part| {
            is_edge(text[..start].chars().next_back())
                && is_edge(text[start + 43..].chars().next())
                && is_key(part)
        })
    };
    is_key_of(44) || is_key_of(64) || (0..text.len()).any(stands_alone)
}

impl Default for Connection {
    fn default() -> Self {
        Self {
            listen: any_port(),
            stun_server: None,
            relay: None,
        }
    }
}

fn any_port() -> SocketAddr {
    (Ipv4Addr::UNSPECIFIED, 0).into()
}

impl FromStr for Config {
    type Err = ConfigError;

    fn from_str(text: &str) -> Result<Self, ConfigError> {
        let raw: RawConfig = toml::from_str(text).map_err(|error| syntax_error(text, &error))?;

        let own = Entry::ThisDevice;
        let network: Prefix = raw
            .device
            .network
            .0
            .parse()
            .map_err(|error| own.error(Problem::Network(error)))?;
        if !network.is_for_machines() {
            return Err(own.error(Problem::ReservedNetwork(network)));
        }
        // Not a `Text`, as a folder on the way there may be named after a hash.
        let files = [&raw.device.tunnel_key_file, &raw.device.path_key_file];
        if files
            .iter()
            .any(|file| file.to_str().is_some_and(|text| is_key(text.trim())))
        {
            return Err(own.error(Problem::KeyAsFileName));
        }
        let mut published = Published::new(network);
        let device = Device {
            publishes: published.add(DeviceId(raw.device.id), raw.device.publishes, &own)?,
            address: member_address(&raw.device.address, network, &own)?,
            name: raw.device.name.0,
            id: DeviceId(raw.device.id),
            network,
            tunnel_key_file: raw.device.tunnel_key_file,
            path_key_file: raw.device.path_key_file,
        };

        let mut names = Unique::new("name");
        let mut ids = Unique::new("device id");
        let mut addresses = Unique::new("virtual address");
        let mut tunnel_keys = Unique::new("tunnel key");
        let mut path_ids = Unique::new("path id");
        check_name(&device.name, &own)?;
        names.claim(device.name.clone(), &own)?;
        ids.claim(device.id, &own)?;
        addresses.claim(device.address, &own)?;

        let mut devices = HashMap::from([(device.name.clone(), device.id)]);
        let mut peers = Vec::with_capacity(raw.peers.len());
        for raw in raw.peers {
            let name = raw.name.0;
            let entry = Entry::Peer(name.clone());
            check_name(&name, &entry)?;
            let peer = Peer {
                id: DeviceId(raw.id),
                tunnel_key: raw
                    .tunnel_key
                    .parse()
                    .map_err(|_| entry.error(Problem::MalformedTunnelKey))?,
                path_id: raw
                    .path_id
                    .parse()
                    .map_err(|_| entry.error(Problem::MalformedPathId))?,
                address: member_address(&raw.address, network, &entry)?,
                static_addresses: raw.static_addresses,
                publishes: published.add(DeviceId(raw.id), raw.publishes, &entry)?,
                name,
            };
            names.claim(peer.name.clone(), &entry)?;
            ids.claim(peer.id, &entry)?;
            addresses.claim(peer.address, &entry)?;
            tunnel_keys.claim(peer.tunnel_key, &entry)?;
            path_ids.claim(peer.path_id, &entry)?;
            for &address in &peer.static_addresses {
                check_outer_address(address, network, &entry)?;
            }
            devices.insert(peer.name.clone(), peer.id);
            peers.push(peer);
        }
        if let Some(server) = raw.connection.stun_server {
            check_outer_address(server, network, &Entry::Connection)?;
        }
        if let Some(relay) = &raw.connection.relay {
            check_relay_address(&relay.address, network)?;
        }
        let relay = raw.connection.relay.as_ref();
        let servers = relay.and_then(|relay| relay.address.parse().ok());
        for address in servers.into_iter().chain(raw.connection.stun_server) {
            published.check_outer_address(device.id, address, &Entry::Connection)?;
        }
        for peer in &peers {
            for &address in &peer.static_addresses {
                published.check_outer_address(
                    device.id,
                    address,
                    &Entry::Peer(peer.name.clone()),
                )?;
            }
        }

        let mut rules: Vec<RuleEntry> = Vec::with_capacity(raw.rules.len());
        for (index, raw) in raw.rules.into_iter().enumerate() {
            let entry = Entry::Rule(index + 1);
            let source = match devices.get(&raw.source.0) {
                Some(&id) => id,
                None if looks_like_address(&raw.source.0) => {
                    return Err(entry.error(Problem::AddressAsSource(raw.source.0)));
                }
                None => return Err(entry.error(Problem::UnknownDevice(raw.source.0))),
            };
            let destination = match devices.get(&raw.destination.0) {
                Some(&id) => Destination::Device(id),
                None if looks_like_address(&raw.destination.0) => {
                    let prefix = one_address_or_block(&raw.destination.0)
                        .map_err(|error| entry.error(Problem::Network(error)))?;
                    let gateway = published
                        .gateway_to(prefix)
                        .ok_or_else(|| entry.error(Problem::NotPublished(prefix)))?;
                    Destination::Subnet { gateway, prefix }
                }
                None => return Err(entry.error(Problem::UnknownDevice(raw.destination.0))),
            };
            let rule = RuleEntry {
                source,
                destination,
                service: raw
                    .service
                    .0
                    .parse()
                    .map_err(|error| entry.error(Problem::Service(error)))?,
            };
            if rule.source == rule.destination.device() {
                return Err(entry.error(Problem::SourceIsDestination));
            }
            if let Some(earlier) = rules.iter().position(|other| *other == rule) {
                return Err(entry.error(Problem::DuplicateRule(Entry::Rule(earlier + 1))));
            }
            rules.push(rule);
        }

        Ok(Self {
            device,
            connection: raw.connection,
            peers,
            rules,
        })
    }
}

impl Config {
    pub fn device(&self) -> &Device {
        &self.device
    }

    pub fn connection(&self) -> &Connection {
        &self.connection
    }

    pub fn peers(&self) -> &[Peer] {
        &self.peers
    }

    pub fn rules(&self) -> &[RuleEntry] {
        &self.rules
    }

    /// Refuses `new` if it changes something that is only read at start.
    pub(crate) fn check_same_device(&self, new: &Self) -> Result<(), ConfigError> {
        let (old, new_device) = (&self.device, &new.device);
        let changed = [
            ("this device's id", old.id != new_device.id),
            ("this device's address", old.address != new_device.address),
            ("the network", old.network != new_device.network),
            (
                "this device's key files",
                old.tunnel_key_file != new_device.tunnel_key_file
                    || old.path_key_file != new_device.path_key_file,
            ),
            (
                "the [connection] settings",
                self.connection != new.connection,
            ),
        ];
        match changed.into_iter().find(|(_, changed)| *changed) {
            Some((what, _)) => Err(ConfigError::NeedsRestart(what)),
            None => Ok(()),
        }
    }
}

/// Finds two entries that claim the same value.
struct Unique<T> {
    field: &'static str,
    claimed: HashMap<T, Entry>,
}

impl<T: Eq + Hash> Unique<T> {
    fn new(field: &'static str) -> Self {
        Self {
            field,
            claimed: HashMap::new(),
        }
    }

    fn claim(&mut self, value: T, entry: &Entry) -> Result<(), ConfigError> {
        match self.claimed.insert(value, entry.clone()) {
            None => Ok(()),
            Some(other) => Err(entry.error(Problem::Duplicate {
                field: self.field,
                other,
            })),
        }
    }
}

fn member_address(text: &str, network: Prefix, entry: &Entry) -> Result<Ipv4Addr, ConfigError> {
    let address = text
        .parse()
        .map_err(|_| entry.error(Problem::MalformedAddress))?;
    if !network.contains(address) {
        return Err(entry.error(Problem::OutsideNetwork { address, network }));
    }
    // The same three that `meshnet_ipam::Pool` never hands out. In a /31 every address is
    // a host, and the gateway takes the first.
    let net = network.net();
    let edge = net.prefix_len() < 31 && [net.network(), net.broadcast()].contains(&address);
    if edge || net.hosts().next() == Some(address) {
        return Err(entry.error(Problem::ReservedAddress(address)));
    }
    Ok(address)
}

fn check_outer_address(
    address: SocketAddr,
    network: Prefix,
    entry: &Entry,
) -> Result<(), ConfigError> {
    let ip = address.ip().to_canonical();
    if address.port() == 0 || ip.is_unspecified() || ip.is_multicast() {
        return Err(entry.error(Problem::UnusableAddress(address)));
    }
    match ip {
        IpAddr::V4(ip) if network.contains(ip) => Err(entry.error(Problem::InsideTunnel(address))),
        _ => Ok(()),
    }
}

/// A host name is only looked up when connecting, so it is not checked further.
fn check_relay_address(address: &str, network: Prefix) -> Result<(), ConfigError> {
    let entry = Entry::Connection;
    if let Ok(address) = address.parse() {
        return check_outer_address(address, network, &entry);
    }
    let is_host_and_port = address.rsplit_once(':').is_some_and(|(host, port)| {
        let is_host =
            !host.is_empty() && !host.contains(|c: char| "/:".contains(c) || c.is_control());
        is_host && port.parse::<u16>().is_ok_and(|p| p > 0)
    });
    if is_host_and_port {
        Ok(())
    } else {
        Err(entry.error(Problem::MalformedRelay))
    }
}

fn check_name(name: &str, entry: &Entry) -> Result<(), ConfigError> {
    if name.is_empty() {
        Err(entry.error(Problem::EmptyName))
    } else if name.contains(char::is_control) {
        Err(entry.error(Problem::ControlCharacterInName))
    } else if looks_like_address(name) {
        Err(entry.error(Problem::NameIsAddress))
    } else {
        Ok(())
    }
}

fn looks_like_address(name: &str) -> bool {
    let address = name.split_once('/').map_or(name, |(address, _)| address);
    address.parse::<IpAddr>().is_ok()
}

/// `192.168.10.50` is one machine, `192.168.10.0/24` a network.
fn one_address_or_block(text: &str) -> Result<Prefix, PrefixError> {
    if text.contains('/') {
        text.parse()
    } else {
        format!("{text}/32").parse()
    }
}

/// `toml`'s own message quotes the offending line, which could hold a misplaced secret.
/// This keeps the line number and what was expected, but no values. It may name a field that
/// does not exist, unless that is a key.
fn syntax_error(text: &str, error: &toml::de::Error) -> ConfigError {
    let start = error.span().map_or(0, |span| span.start);
    let line = 1 + text.bytes().take(start).filter(|&b| b == b'\n').count();
    let message = error.message();
    let message = match message.split_once(": ") {
        Some((kind, rest)) if kind.starts_with("invalid ") => match rest.rsplit_once(", expected ")
        {
            Some((_, expected)) => format!("{kind}, expected {expected}"),
            None => kind.to_owned(),
        },
        _ => message.to_owned(),
    };
    let message = if holds_key(&message) {
        MISPLACED_KEY.to_owned()
    } else {
        message
    };
    ConfigError::Syntax { line, message }
}

impl Entry {
    pub(crate) fn error(&self, problem: Problem) -> ConfigError {
        ConfigError::Invalid {
            entry: self.clone(),
            problem,
        }
    }
}

impl fmt::Display for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ThisDevice => write!(f, "this device"),
            Self::Connection => write!(f, "[connection]"),
            Self::Peer(name) => write!(f, "peer {name:?}"),
            Self::Rule(number) => write!(f, "rule {number}"),
        }
    }
}
