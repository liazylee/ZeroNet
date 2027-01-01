//! The document, version 1. `contracts/local-ipc/README.md` explains every field.
//!
//! It holds facts, not advice: what they mean is for the reader to say. It holds no secrets,
//! because every user of this computer may read it.

use std::{
    fmt,
    net::{Ipv4Addr, SocketAddr},
    time::Duration,
};

use serde::{Deserialize, Serialize};

use crate::Text;

/// Peers are asked for a sign of life every five seconds or more often. After this long
/// without an answer, several were lost in a row: the peer is gone, or cannot be reached.
pub const SILENT_AFTER: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub version: Version,
    pub agent: Agent,
    pub device: Device,
    /// `None` if none is configured.
    pub relay: Option<Relay>,
    /// In the order of the config file.
    pub peers: Vec<Peer>,
    /// Networks behind gateways, this device among them.
    pub lans: Vec<Lan>,
    pub packets: Packets,
    /// `None` if this computer's routing table could not be read.
    pub clashes: Option<Vec<Clash>>,
}

impl Status {
    /// Fails with an explanation for a person.
    pub fn from_json(text: &str) -> Result<Self, String> {
        serde_json::from_str(text).map_err(|error| error.to_string())
    }

    pub fn to_json(&self) -> String {
        let mut text =
            serde_json::to_string_pretty(self).expect("plain data can always be written as JSON");
        text.push('\n');
        text
    }
}

/// Always 1. Another number is an error, so that nobody misreads a later document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u32", into = "u32")]
pub struct Version;

impl From<Version> for u32 {
    fn from(_: Version) -> Self {
        1
    }
}

impl TryFrom<u32> for Version {
    type Error = String;

    fn try_from(version: u32) -> Result<Self, String> {
        match version {
            1 => Ok(Self),
            _ => Err(format!(
                "the agent sent version {version} of the status document, but this program \
                 only knows version 1. Use meshnet and meshnet-agent from the same release"
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Agent {
    pub release: Text,
    pub uptime_seconds: u64,
    /// The config file was changed, but has a mistake or cannot be read. The last good
    /// one stays in force. The reason is only in the agent's log: it may quote the file.
    pub config_refused: bool,
}

/// This computer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    pub name: Text,
    pub address: Ipv4Addr,
    pub network: Text,
    pub card: Text,
    pub listen: SocketAddr,
    pub stun_server: Option<SocketAddr>,
    /// Where the internet sees us, according to the STUN server.
    pub public_address: Option<SocketAddr>,
    /// Where peers are told to try this device. Older agents do not say.
    #[serde(default)]
    pub offered_addresses: Vec<SocketAddr>,
    /// `None` if nobody has asked for it.
    pub port_mapping: Option<PortMapping>,
}

/// What came of asking the router to pass on our UDP port to us.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PortMapping {
    /// For a few seconds, at first and on each new network.
    Asking,
    /// What arrives at `address` comes to us.
    Open {
        address: SocketAddr,
        protocol: MappingProtocol,
    },
    /// In words that may change. It is tried again by itself.
    Failed { why: Text },
}

/// How the router was asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MappingProtocol {
    Pcp,
    NatPmp,
}

impl fmt::Display for MappingProtocol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Pcp => "PCP",
            Self::NatPmp => "NAT-PMP",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Relay {
    pub address: Text,
    #[serde(flatten)]
    pub state: RelayState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum RelayState {
    Connected {
        for_seconds: u64,
    },
    NotConnected {
        for_seconds: u64,
        /// What the last attempt ran into. `None` before the first one has failed.
        problem: Option<RelayProblem>,
    },
    /// The agent only finds out while it has a peer.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayProblem {
    pub kind: RelayProblemKind,
    /// The same in more detail, for people. The words may change. It never contains the
    /// fingerprint that was shown: in an attack that is the attacker's, and people would
    /// copy it into their config.
    pub text: Text,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelayProblemKind {
    Unreachable,
    /// Something accepted the connection, but did not answer in time.
    Silent,
    /// Whoever answers cannot prove to be the relay that the config names.
    NotProven,
    /// TLS did not come about for another reason.
    TlsFailed,
    NotARelay,
    LoginRefused,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Peer {
    pub name: Text,
    pub address: Ipv4Addr,
    /// Where packets go at the moment. `None` if nowhere. This does not prove that the peer
    /// is still there: see [`Self::is_answering`].
    pub path: Option<Path>,
    /// Why this path, in words that may change.
    pub path_reason: Text,
    pub round_trip_ms: Option<f64>,
    pub last_answer_seconds: Option<u64>,
    pub session: Session,
    pub sent: Traffic,
    pub received: Traffic,
}

impl Peer {
    pub fn is_answering(&self) -> bool {
        self.last_answer_seconds
            .is_some_and(|age| age < SILENT_AFTER.as_secs())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Path {
    Relay,
    Direct { address: SocketAddr },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Session {
    /// Both sides proved who they are and share keys this old.
    Ready {
        age_seconds: u64,
    },
    Missing {
        for_seconds: u64,
    },
}

/// A network that a gateway publishes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lan {
    pub network: Text,
    /// The name of the peer that leads there. `None` if this device does.
    pub gateway: Option<Text>,
    #[serde(flatten)]
    pub state: LanState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum LanState {
    /// The way there is in place. Who may use it is for the rules to say.
    Open,
    /// This computer is itself in the network `behind`, which goes first. Only for a peer's.
    Hidden { behind: Text },
    /// Why there is no way, in words that may change.
    Failed { why: Text },
}

impl fmt::Display for Lan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Some(gateway) = &self.gateway else {
            return match &self.state {
                LanState::Open => f.write_str("published by this device"),
                LanState::Hidden { behind: why } | LanState::Failed { why } => {
                    write!(f, "NOT published by this device: {why}")
                }
            };
        };
        match &self.state {
            LanState::Open => write!(f, "reached through {gateway}"),
            LanState::Hidden { behind } => write!(
                f,
                "not reached through {gateway}, because this computer is itself in {behind}"
            ),
            LanState::Failed { why } => write!(f, "NOT reached through {gateway}: {why}"),
        }
    }
}

/// Packets inside the tunnel, without what encryption adds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Traffic {
    pub packets: u64,
    pub bytes: u64,
}

/// Everything counted since the agent started.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Packets {
    pub outgoing: Direction,
    pub incoming: Direction,
    pub dropped: Dropped,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Direction {
    pub passed: u64,
    /// By this device's own access rules.
    pub refused: u64,
}

/// Packets lost for other reasons than the rules.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dropped {
    /// There was no path to the peer, or the path was full.
    pub no_path: u64,
    /// Programs sent faster than this computer could encrypt or send.
    pub sending_too_fast: u64,
    /// Packets arrived faster than this computer could take them.
    pub arriving_too_fast: u64,
    pub card_refused: u64,
    /// A program here sent to an address that no device has or publishes.
    pub unknown_address: u64,
    /// A peer sent something for an address that this device neither has nor publishes.
    pub not_for_this_device: u64,
    pub not_decryptable: u64,
    /// Not a well-formed IPv4 packet.
    pub unreadable: u64,
    /// Not supported. Every system sends some, unasked.
    pub ipv6: u64,
}

/// Another network of this computer uses addresses of the virtual one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Clash {
    pub network: Text,
    /// The card that leads there. `None` if there are several.
    pub interface: Option<Text>,
    pub overlap: Overlap,
}

/// The more specific of two overlapping routes wins. So who loses depends on this.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Overlap {
    /// The same block of addresses: it is up to the system which one works.
    Same,
    /// The other network is a part of ours, and wins.
    InsideOurs,
    /// The other network contains ours, and loses that part.
    AroundOurs,
}

impl Clash {
    /// Which other network this is about.
    pub fn place(&self) -> String {
        match &self.interface {
            Some(interface) => format!("{} on card {interface}", self.network),
            None => format!("{} on several cards", self.network),
        }
    }

    /// Whether MeshNet itself suffers.
    pub fn harms_us(&self) -> bool {
        self.overlap != Overlap::AroundOurs
    }

    /// For a member of a space, whose addresses are for its admin to choose.
    pub fn advice_in_a_space(&self) -> &'static str {
        match self.overlap {
            Overlap::Same | Overlap::InsideOurs => {
                "leave that network. If you need it, ask the admin of the space for one with \
                 other addresses"
            }
            Overlap::AroundOurs => {
                "nothing, if you do not need those computers. Otherwise ask the admin of the \
                 space for one with other addresses"
            }
        }
    }

    /// For whoever has written the config.
    pub fn advice(&self) -> &'static str {
        match self.overlap {
            Overlap::Same | Overlap::InsideOurs => {
                "leave that network, or choose another virtual network and change it in the \
                 config of every device"
            }
            Overlap::AroundOurs => {
                "nothing, if you do not need those computers. Otherwise choose a virtual \
                 network outside of it and change it in the config of every device"
            }
        }
    }
}

/// What was seen, and what it means.
impl fmt::Display for Clash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.place())?;
        f.write_str(match self.overlap {
            Overlap::Same => {
                " has the same addresses as the virtual network. Only one of the two can be reached"
            }
            Overlap::InsideOurs => {
                " lies inside the virtual network. Devices with those addresses cannot be \
                 reached through MeshNet"
            }
            Overlap::AroundOurs => {
                " contains the addresses of the virtual network. MeshNet works, but computers \
                 of that other network with the same addresses are hidden"
            }
        })
    }
}
