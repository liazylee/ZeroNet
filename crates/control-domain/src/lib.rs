//! What a control server and its devices say to each other, and how each side checks it.
//! No sockets, no files, no database.
//!
//! - [`join`]: the line that a person copies from the server to a device.
//! - [`registration`]: a device introduces itself, and a person compares its fingerprint.
//! - [`request`]: every request of a device is signed with its path key.
//! - [`space`]: the key that lets a device in, which contains the join line.
//! - [`snapshot`]: what one device needs to know, signed by the server.
//!
//! `contracts/device-sync/README.md` describes the same for other programs.

pub mod join;
pub mod registration;
pub mod request;
pub mod snapshot;
pub mod space;
pub mod text;

pub use join::{InvalidJoin, Join};
pub use registration::{DeviceName, DeviceState, Fingerprint, Registration, RegistrationAnswer};
pub use request::{Nonce, Proof, RequestError};
pub use snapshot::{Generation, Position, SignedSnapshot, Snapshot, SnapshotError};
pub use space::{Admission, InvalidSpaceKey, JoinSecret, SpaceKey};

pub use meshnet_connectivity::{ClientTls, Identity, PeerId};
pub use meshnet_policy::{Destination, DeviceId, Ports, Prefix, Service};
pub use meshnet_tunnel::PublicKey;

use serde::{Deserialize, Serialize};

/// The body of every answer that is not a success.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorAnswer {
    /// For programs. The contract lists them.
    pub error: String,
    /// For people.
    pub message: String,
    /// Only with `clock`: the time to sign the next request with, as in
    /// [`request::sign`]. It is not signed, so never set a clock by it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_time: Option<u64>,
}
