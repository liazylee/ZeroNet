//! Who a device is: an Ed25519 key pair whose public half is its name.

use std::{fmt, str::FromStr};

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};

/// What a signature is for. The label is signed together with the message, so a signature
/// made for one purpose proves nothing in another. (The relay login has a label of its own,
/// in [`relay_protocol`](crate::relay_protocol).)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// A device asks its control server for something.
    DeviceRequest,
    /// A control server tells a device what is in its network.
    Snapshot,
}

impl Purpose {
    /// No label is the beginning of another: each ends with a zero byte and has no other.
    fn label(self) -> &'static [u8] {
        match self {
            Self::DeviceRequest => b"MeshNet device request v1\0",
            Self::Snapshot => b"MeshNet snapshot v1\0",
        }
    }
}

/// A device's public identity: its Ed25519 public key.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PeerId(pub [u8; PeerId::LEN]);

impl PeerId {
    pub const LEN: usize = 32;

    /// Whether the owner of this identity signed `message` for this purpose.
    pub fn verify_for(&self, purpose: Purpose, message: &[u8], signature: &[u8; 64]) -> bool {
        self.verify(&[purpose.label(), message].concat(), signature)
    }

    /// Whether the owner of this identity signed `message`.
    pub(crate) fn verify(&self, message: &[u8], signature: &[u8; 64]) -> bool {
        VerifyingKey::from_bytes(&self.0)
            .and_then(|key| key.verify_strict(message, &Signature::from_bytes(signature)))
            .is_ok()
    }
}

impl fmt::Display for PeerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

/// Short form, enough to tell peers apart in logs.
impl fmt::Debug for PeerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0[..4]
            .iter()
            .try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl FromStr for PeerId {
    type Err = InvalidHex;

    fn from_str(text: &str) -> Result<Self, InvalidHex> {
        parse_hex(text).map(Self)
    }
}

/// A device's secret identity. Never leaves the device.
#[derive(Clone)]
pub struct Identity(SigningKey);

impl Identity {
    pub fn generate() -> Self {
        Self::from_bytes(crate::random())
    }

    pub fn from_bytes(secret: [u8; 32]) -> Self {
        Self(SigningKey::from_bytes(&secret))
    }

    pub fn to_bytes(&self) -> [u8; 32] {
        self.0.to_bytes()
    }

    pub fn id(&self) -> PeerId {
        PeerId(self.0.verifying_key().to_bytes())
    }

    /// An Ed25519 signature that counts for `purpose` only.
    pub fn sign_for(&self, purpose: Purpose, message: &[u8]) -> [u8; 64] {
        self.sign(&[purpose.label(), message].concat())
    }

    pub(crate) fn sign(&self, message: &[u8]) -> [u8; 64] {
        self.0.sign(message).to_bytes()
    }
}

/// Prints the public half only.
impl fmt::Debug for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Identity({:?})", self.id())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidHex;

impl fmt::Display for InvalidHex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("expected 64 hexadecimal digits")
    }
}

impl std::error::Error for InvalidHex {}

pub(crate) fn parse_hex(text: &str) -> Result<[u8; 32], InvalidHex> {
    let digits = text.trim().as_bytes();
    let mut bytes = [0; 32];
    if digits.len() != 64 {
        return Err(InvalidHex);
    }
    for (byte, pair) in bytes.iter_mut().zip(digits.as_chunks::<2>().0) {
        let digit = |d: u8| (d as char).to_digit(16).ok_or(InvalidHex);
        *byte = (digit(pair[0])? * 16 + digit(pair[1])?) as u8;
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_signature_counts_for_one_purpose_one_message_and_one_key() {
        const ALL: [Purpose; 2] = [Purpose::DeviceRequest, Purpose::Snapshot];
        let (signer, other) = (Identity::generate(), Identity::generate());
        for made_for in ALL {
            let signature = signer.sign_for(made_for, b"hello");
            for used_for in ALL {
                assert_eq!(
                    signer.id().verify_for(used_for, b"hello", &signature),
                    used_for == made_for
                );
            }
            assert!(!signer.id().verify_for(made_for, b"hellO", &signature));
            assert!(!other.id().verify_for(made_for, b"hello", &signature));
            // Nor does it count as a bare signature, which is what a relay login is.
            assert!(!signer.id().verify(b"hello", &signature));
        }
    }

    #[test]
    fn peer_id_survives_text_and_rejects_garbage() {
        let id = Identity::generate().id();
        assert_eq!(id.to_string().parse(), Ok(id));
        assert_eq!("+1".repeat(32).parse::<PeerId>(), Err(InvalidHex));
        assert_eq!("ab".parse::<PeerId>(), Err(InvalidHex));
        assert_eq!("é".repeat(32).parse::<PeerId>(), Err(InvalidHex));
    }
}
