//! TLS 1.3 between a device and a server that belongs to the same people, without
//! needing a domain name or a certificate authority.
//!
//! The server makes one certificate for itself. The device's config holds the
//! [`Fingerprint`] of that certificate, so the device recognises the server the way
//! it recognises other devices: by a key, not by a name or an address.
//!
//! Reading order: [`ClientTls`] (what a config can say), [`Connector`] (the device's
//! side), then `Certificate` and `Acceptor` (the server's side, behind the feature
//! `server`, so that a device's program contains nothing to make certificates with).

mod client;
mod config;
#[cfg(feature = "server")]
mod server;

use std::sync::Arc;

use tokio::io::{AsyncRead, AsyncWrite};
use tokio_rustls::rustls::{
    SupportedProtocolVersion,
    crypto::{CryptoProvider, ring},
    version::TLS13,
};

pub use client::{ConnectError, Connector};
pub use config::{ClientTls, Fingerprint, MalformedFingerprint};
#[cfg(feature = "server")]
pub use server::{Acceptor, CERTIFICATE_FILE, Certificate, CertificateError, KEY_FILE, LOOK_EVERY};

/// One connection, with or without TLS below it.
pub type Stream = Box<dyn Duplex>;

/// What [`Stream`] can do. Implemented for everything that qualifies.
pub trait Duplex: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Duplex for T {}

const VERSIONS: &[&SupportedProtocolVersion] = &[&TLS13];

/// Named explicitly everywhere: rustls's own choice depends on what else happens to be
/// compiled into the program.
///
/// rustls discourages *ring* for one reason only: it has no key exchange that would
/// resist a future quantum computer. Nor has WireGuard, which protects the contents.
#[allow(deprecated)]
fn provider() -> Arc<CryptoProvider> {
    Arc::new(ring::default_provider())
}
