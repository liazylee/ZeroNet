//! How a device introduces itself, and how a person makes sure it is the right one.

use std::{fmt, str::FromStr};

use meshnet_connectivity::PeerId;
use meshnet_policy::DeviceId;
use meshnet_tunnel::{PrivateKey, PublicKey, Tunnel};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::{space::Admission, text};

/// `POST /v1/device/register`. The path key is not in here: it is the one that signed
/// the request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Registration {
    /// A wish. The admin can change it.
    #[serde(with = "text")]
    pub name: DeviceName,
    #[serde(with = "text")]
    pub tunnel_key: PublicKey,
    /// Shows that this device has the secret of the space's key. Servers from before do not
    /// know this field, so it is there only if there is something to show.
    #[serde(
        default,
        with = "text::option",
        skip_serializing_if = "Option::is_none"
    )]
    pub admission: Option<Admission>,
}

/// What the server knows about the device now. Asking again changes nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistrationAnswer {
    #[serde(with = "text::device_id")]
    pub device: DeviceId,
    #[serde(with = "text")]
    pub state: DeviceState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeviceState {
    /// Waits for a person to decide.
    Pending,
    /// A member of the network, with an address.
    Approved,
    /// Was never a member.
    Rejected,
    /// Was a member once.
    Removed,
}

impl DeviceState {
    pub const ALL: [Self; 4] = [Self::Pending, Self::Approved, Self::Rejected, Self::Removed];

    pub fn name(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
            Self::Removed => "removed",
        }
    }
}

impl fmt::Display for DeviceState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("a state is pending, approved, rejected or removed")]
pub struct InvalidState;

impl FromStr for DeviceState {
    type Err = InvalidState;

    fn from_str(text: &str) -> Result<Self, InvalidState> {
        Self::ALL
            .into_iter()
            .find(|state| state.name() == text)
            .ok_or(InvalidState)
    }
}

/// Also fit to be a host name, so that devices can be found by name one day.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DeviceName(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error(
    "a name has 1 to 63 characters: lowercase letters, digits and hyphens, with no hyphen at either end"
)]
pub struct InvalidName;

impl DeviceName {
    pub const LONGEST: usize = 63;

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for DeviceName {
    type Err = InvalidName;

    fn from_str(text: &str) -> Result<Self, InvalidName> {
        let allowed = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
        let fits = (1..=Self::LONGEST).contains(&text.len())
            && text.bytes().all(allowed)
            && !text.starts_with('-')
            && !text.ends_with('-');
        fits.then(|| Self(text.to_owned())).ok_or(InvalidName)
    }
}

impl fmt::Display for DeviceName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Both public keys of a device in 20 digits, short enough for a person to compare.
///
/// The signature on a registration proves the path key only. Somebody could register a
/// tunnel key that is not theirs, or a familiar name. So the device shows its fingerprint
/// on its own screen, and the admin approves only what shows the same one. 80 bits are
/// too many to find other keys that give the same digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fingerprint([u8; 10]);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("a fingerprint looks like 0a1b-2c3d-4e5f-6071-8293")]
pub struct InvalidFingerprint;

impl Fingerprint {
    pub fn of(path_id: PeerId, tunnel_key: PublicKey) -> Self {
        let hash = Sha256::new()
            .chain_update(b"MeshNet device fingerprint v1\0")
            .chain_update(path_id.0)
            .chain_update(tunnel_key.to_bytes())
            .finalize();
        Self(*hash.first_chunk().expect("a hash has 32 bytes"))
    }
}

impl fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, [a, b]) in self.0.as_chunks().0.iter().enumerate() {
            let separator = if index == 0 { "" } else { "-" };
            write!(f, "{separator}{a:02x}{b:02x}")?;
        }
        Ok(())
    }
}

impl FromStr for Fingerprint {
    type Err = InvalidFingerprint;

    fn from_str(text: &str) -> Result<Self, InvalidFingerprint> {
        let mut bytes = [0; 10];
        let mut groups = text.split('-');
        for pair in bytes.as_chunks_mut::<2>().0 {
            let group = groups.next().ok_or(InvalidFingerprint)?;
            if group.len() != 4 || !group.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(InvalidFingerprint);
            }
            *pair = u16::from_str_radix(group, 16)
                .map_err(|_| InvalidFingerprint)?
                .to_be_bytes();
        }
        match groups.next() {
            None => Ok(Self(bytes)),
            Some(_) => Err(InvalidFingerprint),
        }
    }
}

/// Whether a tunnel key can belong to a device. A few values give everybody the same
/// "secret"; every device refuses a network in which one of them occurs. And the highest
/// bit does not count, so a key that has it set is another spelling of somebody's key.
pub fn is_usable_tunnel_key(key: &PublicKey) -> bool {
    let highest_bit = key.to_bytes()[31] & 0x80 != 0;
    let anyone = Tunnel::new(PrivateKey::generate());
    !highest_bit && anyone.derive_shared_key(key, b"").is_some()
}

#[cfg(test)]
mod tests {
    use base64::{Engine, prelude::BASE64_STANDARD};
    use meshnet_connectivity::Identity;

    use super::*;

    fn key(bytes: [u8; 32]) -> PublicKey {
        BASE64_STANDARD.encode(bytes).parse().unwrap()
    }

    #[test]
    fn names_are_host_names() {
        for good in ["a", "7", "laptop", "plc-2", &"x".repeat(63)] {
            assert_eq!(good.parse::<DeviceName>().unwrap().as_str(), good);
        }
        let too_long = "x".repeat(64);
        for bad in [
            "", "-a", "a-", "Laptop", "a b", "a.b", "a\n", "a\"b", "é", &too_long,
        ] {
            assert_eq!(bad.parse::<DeviceName>(), Err(InvalidName), "{bad:?}");
        }
    }

    #[test]
    fn a_fingerprint_depends_on_both_keys_and_survives_text() {
        let (path, other_path) = (Identity::generate().id(), Identity::generate().id());
        let [tunnel, other_tunnel] = [(); 2].map(|()| PrivateKey::generate().public_key());
        let fingerprint = Fingerprint::of(path, tunnel);
        assert_ne!(fingerprint, Fingerprint::of(other_path, tunnel));
        assert_ne!(fingerprint, Fingerprint::of(path, other_tunnel));

        let text = fingerprint.to_string();
        assert_eq!(text.len(), 24);
        assert_eq!(text.parse(), Ok(fingerprint));
        for bad in [
            "",
            &text[1..],
            &text[5..],
            &format!("{text}-0000"),
            "+a1b-2c3d-4e5f-6071-8293",
        ] {
            assert_eq!(bad.parse::<Fingerprint>(), Err(InvalidFingerprint));
        }
    }

    /// Computed with Python's hashlib, for a path id of 32 bytes 01 and a tunnel key of 32
    /// bytes 02. A person compares what two programs show, so it may never change.
    #[test]
    fn a_fingerprint_is_calculated_as_the_contract_says() {
        assert_eq!(
            Fingerprint::of(PeerId([1; 32]), key([2; 32])).to_string(),
            "0bfc-3b74-63db-366b-49de"
        );
    }

    #[test]
    fn keys_without_secrecy_and_second_spellings_are_refused() {
        let good = PrivateKey::generate().public_key();
        assert!(is_usable_tunnel_key(&good));
        let mut second_spelling = good.to_bytes();
        second_spelling[31] |= 0x80;
        let mut one = [0; 32];
        one[0] = 1;
        for bad in [[0; 32], one, second_spelling] {
            assert!(!is_usable_tunnel_key(&key(bad)));
        }
    }
}
