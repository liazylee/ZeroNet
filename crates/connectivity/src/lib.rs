//! Finds a working path between two peers: direct UDP first, relay as fallback.
//!
//! Reading order: [`stun`] (what is my public address?), [`probe`] (is that
//! really my peer answering?), [`addresses`] (where can my peer try me?),
//! [`path`] (which way should packets go?), then [`endpoint`], which connects
//! those four to a real socket and a relay.
//!
//! Payload is opaque: this crate neither encrypts nor authenticates it. The
//! tunnel above must do both.

pub mod addresses;
pub mod endpoint;
pub mod identity;
pub mod path;
pub mod probe;
mod relay_client;
pub mod relay_protocol;
pub mod stun;
mod surroundings;

pub use endpoint::{
    Dropped, Endpoint, EndpointConfig, Excluder, Forwarded, Received, RelayConfig, SendError,
};
pub use identity::{Identity, PeerId};
pub use meshnet_tls::{ClientTls, ConnectError, Fingerprint};
pub use path::{PathConfig, PathStatus, Reason, Route};
pub use probe::ProbeKey;
pub use relay_client::RelayProblem;

/// The system's secure random generator. Without one nothing here is safe, so
/// its absence is fatal.
pub(crate) fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).expect("the operating system must provide secure random bytes");
    bytes
}
