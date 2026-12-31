//! What one device needs to know about its network, as a document signed by the server.
//!
//! The signature covers the exact bytes that travel. Nobody ever takes the document apart
//! and puts it together again to check it.

use std::{
    fmt,
    net::{Ipv4Addr, SocketAddr},
    str::FromStr,
};

use base64::{Engine, prelude::BASE64_STANDARD};
use meshnet_connectivity::{ClientTls, Identity, PeerId, identity::Purpose};
use meshnet_policy::{Destination, DeviceId, Prefix, Service};
use meshnet_tunnel::PublicKey;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{DeviceName, Nonce, text};

/// Which form of the document this is. It rises with every change that an older program
/// would misunderstand. Format 1 had no networks behind gateways.
pub const FORMAT: u32 = 2;

/// An unknown field makes the whole document unusable, on purpose. It may be a limit, and a
/// program that skips what it does not know would allow more than was meant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    /// Always [`FORMAT`].
    pub format: u32,
    pub network: Network,
    /// The device this is for.
    pub device: Device,
    #[serde(with = "text")]
    pub generation: Generation,
    pub version: u64,
    /// The nonce of the request that this answers.
    #[serde(with = "text")]
    pub request: Nonce,
    /// Seconds since 1970, by the server's clock.
    pub issued_at: u64,
    /// How long the device may use this without hearing from the server again. It counts
    /// from the moment the device *sent* the request, so never longer than the server thinks.
    pub lease_seconds: u32,
    pub stun_server: Option<SocketAddr>,
    pub relay: Option<Relay>,
    /// Only devices that share a rule with this one.
    pub peers: Vec<Peer>,
    /// Only rules in which this device is the source or the destination.
    pub rules: Vec<Rule>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Network {
    #[serde(with = "text")]
    pub name: DeviceName,
    #[serde(with = "text")]
    pub prefix: Prefix,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Device {
    #[serde(with = "text::device_id")]
    pub id: DeviceId,
    #[serde(with = "text")]
    pub name: DeviceName,
    #[serde(with = "text")]
    pub path_id: PeerId,
    pub address: Ipv4Addr,
    /// Networks of real machines that it is the gateway to. The server alone must not be
    /// able to open them: a device does this only if somebody has allowed it there too.
    #[serde(with = "text::list")]
    pub publishes: Vec<Prefix>,
}

/// It does not say what this device is the gateway to. That is
/// [`Snapshot::networks_behind`], and nobody needs to know more.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Peer {
    #[serde(with = "text::device_id")]
    pub id: DeviceId,
    #[serde(with = "text")]
    pub name: DeviceName,
    #[serde(with = "text")]
    pub tunnel_key: PublicKey,
    #[serde(with = "text")]
    pub path_id: PeerId,
    pub address: Ipv4Addr,
}

/// `source` may use `service` on `destination`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    #[serde(with = "text::device_id")]
    pub source: DeviceId,
    #[serde(with = "text::destination")]
    pub destination: Destination,
    #[serde(with = "text")]
    pub service: Service,
}

/// How to reach the relay, and how to recognise it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Relay {
    /// `host:port`
    pub address: String,
    /// The name the relay knows itself by.
    pub name: String,
    /// The same as in a device's own config file.
    pub tls: ClientTls,
}

/// One life of the server's database. Drawn anew when a backup was restored, since that
/// turns the version back.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Generation(u64);

impl Generation {
    pub fn random() -> Self {
        let mut bytes = [0; 8];
        getrandom::fill(&mut bytes).expect("the operating system must provide random bytes");
        Self(u64::from_be_bytes(bytes))
    }
}

/// How new a snapshot is. Versions can be compared only within one generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Position {
    pub generation: Generation,
    pub version: u64,
}

/// `/v1/device/snapshot`, asking only for something else than `held`. With `None` the
/// server answers at once, which is also how to renew a lease.
pub fn snapshot_target(held: Option<Position>) -> String {
    match held {
        None => "/v1/device/snapshot".into(),
        Some(position) => format!("/v1/device/snapshot?after={position}"),
    }
}

/// A snapshot as it travels and as a device may store it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedSnapshot {
    pub document: Vec<u8>,
    pub signature: Signature,
}

/// Written as base64, in the header `meshnet-signature`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Signature([u8; 64]);

/// Why a snapshot must not be used. In every case the one already in use stays.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SnapshotError {
    #[error("the snapshot is not signed by our server")]
    BadSignature,
    #[error("the snapshot has format {0}, this program knows only {FORMAT}: update it")]
    UnknownFormat(u32),
    #[error("the snapshot cannot be understood: {0}")]
    Malformed(String),
    #[error("the snapshot is for another device")]
    OtherDevice,
    #[error("the snapshot answers another request, so it may be old")]
    OtherRequest,
    #[error(
        "the snapshot has version {offered}, older than the version {held} in use. Was a backup of the server restored without telling it?"
    )]
    Older { held: u64, offered: u64 },
}

impl Snapshot {
    /// The machines behind `gateway` that this device may use something on. So also what it
    /// sends there. Blocks inside others are left out, and the rest never overlaps. A rule
    /// that this device cannot accept must go before: here it would hide smaller ones.
    pub fn networks_behind(&self, gateway: DeviceId) -> Vec<Prefix> {
        let mut all: Vec<_> = self
            .rules
            .iter()
            .filter(|rule| rule.source == self.device.id)
            .filter_map(|rule| match rule.destination {
                Destination::Subnet {
                    gateway: this,
                    prefix,
                } if this == gateway => Some(prefix),
                _ => None,
            })
            .collect();
        // A block comes right before everything inside it.
        all.sort();
        all.dedup_by(|next, kept| kept.overlaps(*next));
        all
    }

    pub fn position(&self) -> Position {
        Position {
            generation: self.generation,
            version: self.version,
        }
    }

    pub fn sign(&self, server: &Identity) -> SignedSnapshot {
        let document = serde_json::to_vec(self).expect("only text and numbers");
        let signature = Signature(server.sign_for(Purpose::Snapshot, &document));
        SignedSnapshot {
            document,
            signature,
        }
    }
}

impl SignedSnapshot {
    /// Opens the answer to a request that was sent with `request`, by a device that uses
    /// the snapshot at `held` so far.
    ///
    /// The nonce is what makes an answer fresh. Without it, somebody on the way could keep
    /// old answers and hand them out later, and so prolong what was taken away long ago.
    pub fn open_answer(
        &self,
        server: PeerId,
        device: PeerId,
        request: Nonce,
        held: Option<Position>,
    ) -> Result<Snapshot, SnapshotError> {
        let snapshot = self.open_stored(server, device)?;
        if snapshot.request != request {
            return Err(SnapshotError::OtherRequest);
        }
        match held {
            Some(held)
                if held.generation == snapshot.generation && snapshot.version < held.version =>
            {
                Err(SnapshotError::Older {
                    held: held.version,
                    offered: snapshot.version,
                })
            }
            _ => Ok(snapshot),
        }
    }

    /// Opens a snapshot that this device itself stored earlier. It is genuine, but whether
    /// its lease still runs is for the caller to find out. Never for an answer from the
    /// network: see [`open_answer`](Self::open_answer).
    pub fn open_stored(&self, server: PeerId, device: PeerId) -> Result<Snapshot, SnapshotError> {
        if !server.verify_for(Purpose::Snapshot, &self.document, &self.signature.0) {
            return Err(SnapshotError::BadSignature);
        }
        #[derive(Deserialize)]
        struct OnlyFormat {
            format: u32,
        }
        let malformed = |error: serde_json::Error| SnapshotError::Malformed(error.to_string());
        let OnlyFormat { format } = serde_json::from_slice(&self.document).map_err(malformed)?;
        if format != FORMAT {
            return Err(SnapshotError::UnknownFormat(format));
        }
        let snapshot: Snapshot = serde_json::from_slice(&self.document).map_err(malformed)?;
        if snapshot.device.path_id != device {
            return Err(SnapshotError::OtherDevice);
        }
        Ok(snapshot)
    }
}

impl fmt::Display for Generation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:016x}", self.0)
    }
}

impl fmt::Debug for Generation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("expected {0}")]
pub struct InvalidText(&'static str);

impl FromStr for Generation {
    type Err = InvalidText;

    fn from_str(text: &str) -> Result<Self, InvalidText> {
        match u64::from_str_radix(text, 16).map(Self) {
            Ok(generation) if generation.to_string() == text => Ok(generation),
            _ => Err(InvalidText("16 lowercase hexadecimal digits")),
        }
    }
}

impl fmt::Display for Position {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.generation, self.version)
    }
}

impl FromStr for Position {
    type Err = InvalidText;

    fn from_str(text: &str) -> Result<Self, InvalidText> {
        text.split_once('.')
            .and_then(|(generation, version)| {
                Some(Self {
                    generation: generation.parse().ok()?,
                    version: version.parse().ok()?,
                })
            })
            .ok_or(InvalidText("<generation>.<version>"))
    }
}

impl fmt::Display for Signature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&BASE64_STANDARD.encode(self.0))
    }
}

impl FromStr for Signature {
    type Err = InvalidText;

    fn from_str(text: &str) -> Result<Self, InvalidText> {
        BASE64_STANDARD
            .decode(text)
            .ok()
            .and_then(|bytes| bytes.try_into().ok())
            .map(Self)
            .ok_or(InvalidText("64 bytes in base64"))
    }
}
