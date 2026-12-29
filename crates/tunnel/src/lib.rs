//! Encrypted peer-to-peer tunnel carrying IP packets. Knows nothing about sockets.
//!
//! Give [`Tunnel`] a plaintext IP packet and it returns the encrypted datagram to send;
//! give it a received datagram and it returns the IP packet inside. How the bytes travel
//! (direct UDP, a relay, a test's `Vec`) is the caller's business. The cryptography is
//! WireGuard, done by `boringtun`, which never appears in this API.
//!
//! The caller has three duties:
//! 1. [`Tunnel::send`] each packet read from the OS.
//! 2. [`Tunnel::receive`] each datagram from the network, and send back every reply.
//! 3. [`Tunnel::tick`] about every [`TICK_INTERVAL`]. Retries, key rotation and expiry
//!    all happen there; without it a lost handshake is never retried.

mod error;
mod keys;
mod packet;
mod tunnel;

pub use error::{AddPeerError, KeyParseError, ReceiveError, SendError};
pub use ipnet::IpNet;
pub use keys::{PrivateKey, PublicKey};
pub use tunnel::{
    Datagram, Drops, PeerConfig, PeerStats, Received, TICK_INTERVAL, TUN_MTU, Tunnel,
};
