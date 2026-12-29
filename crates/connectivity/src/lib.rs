//! Finds a working path between two peers: direct UDP first, relay as fallback.
//!
//! Reading order: [`stun`] (what is my public address?), [`probe`] (is that
//! really my peer answering?), [`path`] (which way should packets go?), then
//! [`endpoint`], which connects those three to a real socket and a relay.
//!
//! Payload is opaque: this crate neither encrypts nor authenticates it. The
//! tunnel above must do both.

pub mod endpoint;
pub mod identity;
pub mod path;
pub mod probe;
mod relay_client;
pub mod relay_protocol;
pub mod stun;

pub use endpoint::{Endpoint, EndpointConfig, Received, RelayConfig, SendError};
pub use identity::{Identity, PeerId};
pub use path::{PathConfig, PathStatus, Reason, Route};
pub use probe::ProbeKey;

/// The system's secure random generator. Without one nothing here is safe, so
/// its absence is fatal.
pub(crate) fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).expect("the operating system must provide secure random bytes");
    bytes
}
