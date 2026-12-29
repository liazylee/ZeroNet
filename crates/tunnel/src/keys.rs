use std::{fmt, str::FromStr};

use base64::{Engine, prelude::BASE64_STANDARD};
use boringtun::x25519;
use hkdf::Hkdf;
use rand_core::OsRng;
use sha2::Sha256;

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

    /// A secret that only the owners of this key and of `peer` can compute, bound to
    /// `info`: HKDF-SHA256 over the static Diffie-Hellman result, which itself never
    /// leaves this function. `None` if `peer` is a degenerate key, whose result would be
    /// zero for everyone and so not secret at all.
    pub(crate) fn derive_shared_key(&self, peer: &PublicKey, info: &[u8]) -> Option<[u8; 32]> {
        let shared = self.0.diffie_hellman(&peer.0.into());
        if !shared.was_contributory() {
            return None;
        }
        let mut key = [0; 32];
        Hkdf::<Sha256>::new(None, shared.as_bytes())
            .expand(info, &mut key)
            .expect("32 bytes is far below HKDF's limit");
        Some(key)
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

impl PublicKey {
    pub fn to_bytes(&self) -> [u8; 32] {
        self.0
    }
}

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
