use std::{fmt, str::FromStr};

use base64::{Engine, prelude::BASE64_STANDARD};
use boringtun::x25519;
use rand_core::OsRng;

use crate::KeyParseError;

/// A device's secret identity. Wiped from memory on drop; `Debug` never shows it.
#[derive(Clone)]
pub struct PrivateKey(pub(crate) x25519::StaticSecret);

impl PrivateKey {
    /// Creates a new key from the operating system's secure random source.
    pub fn generate() -> Self {
        Self(x25519::StaticSecret::random_from_rng(OsRng))
    }

    pub fn public_key(&self) -> PublicKey {
        PublicKey(x25519::PublicKey::from(&self.0).to_bytes())
    }

    /// The secret itself, in the format `wg` uses. Only for writing to protected storage.
    pub fn expose_base64(&self) -> String {
        BASE64_STANDARD.encode(self.0.as_bytes())
    }
}

impl fmt::Debug for PrivateKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PrivateKey(redacted)")
    }
}

impl FromStr for PrivateKey {
    type Err = KeyParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        decode(s).map(|bytes| Self(bytes.into()))
    }
}

/// A device's public identity: safe to share, and the only name a peer has in this crate.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct PublicKey(pub(crate) [u8; 32]);

impl fmt::Display for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&BASE64_STANDARD.encode(self.0))
    }
}

impl fmt::Debug for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PublicKey({self})")
    }
}

impl FromStr for PublicKey {
    type Err = KeyParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        decode(s).map(Self)
    }
}

fn decode(s: &str) -> Result<[u8; 32], KeyParseError> {
    BASE64_STANDARD
        .decode(s)
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or(KeyParseError)
}
