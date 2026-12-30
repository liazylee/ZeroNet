//! Joins identity, access rules and the tunnel. No sockets, no virtual card.
//!
//! - [`Config`]: who is in the network and who may do what, fully checked when read.
//! - [`Engine`]: takes a packet or a datagram, decides, and returns the bytes to pass on.
//!
//! The caller has four duties:
//! 1. [`Engine::from_tun`] for each packet read from the virtual card.
//! 2. [`Engine::from_network`] for each datagram, passing on everything it returns.
//! 3. [`Engine::tick`] about every [`TICK_INTERVAL`].
//! 4. Hand each [`PeerChanges`] to the path finder: first `removed`, then `added`.

mod config;
mod counters;
mod engine;
mod keys;
mod publish;

pub use config::{Config, ConfigError, Connection, Device, Entry, Peer, Problem, Relay, RuleEntry};
pub use counters::{Counters, Denied, Direction, DropReason};
pub use engine::{AddedPeer, Engine, Output, PeerChanges};
pub use keys::{KeyFileError, Keys};

pub use meshnet_connectivity::{Identity, PeerId, ProbeKey};
pub use meshnet_policy::{
    DenyReason, Destination, DeviceId, ParseError, Prefix, PrefixError, Service,
};
pub use meshnet_tunnel::{
    Drops, PeerStats, PrivateKey, PublicKey, ReceiveError, SendError, TICK_INTERVAL, TUN_MTU,
};
