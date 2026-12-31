//! The two secret keys of this device, and the probe secrets derived from one of them.

use std::{
    fmt, fs, io,
    path::{Path, PathBuf},
};

use meshnet_connectivity::{Identity, PeerId, ProbeKey};
use meshnet_tunnel::{PrivateKey, PublicKey, Tunnel};
use thiserror::Error;

use crate::Config;

/// This device's secrets. `Debug` shows neither.
#[derive(Debug, Clone)]
pub struct Keys {
    /// Decides who we are for access rules.
    pub tunnel: PrivateKey,
    /// Only our postal address, on the relay and in probes.
    pub path: Identity,
}

/// Names the file, never what is in it.
#[derive(Debug, Error)]
pub enum KeyFileError {
    #[error("cannot read key file {}: {error}", path.display())]
    Unreadable { path: PathBuf, error: io::Error },
    #[error("key file {} must hold {expected}", path.display())]
    Malformed {
        path: PathBuf,
        expected: &'static str,
    },
}

impl Config {
    /// Reads both private keys. Relative paths start at `base`, normally the folder of
    /// the config file. Protecting the files is up to whoever creates them.
    pub fn load_keys(&self, base: &Path) -> Result<Keys, KeyFileError> {
        let device = self.device();
        Keys::from_files(
            base.join(&device.tunnel_key_file),
            base.join(&device.path_key_file),
        )
    }
}

impl Keys {
    /// Also used before the device has a config, when asking to join a network.
    pub fn from_files(tunnel_file: PathBuf, path_file: PathBuf) -> Result<Self, KeyFileError> {
        let read = |path: PathBuf| match fs::read_to_string(&path) {
            Ok(text) => Ok((path, text)),
            Err(error) => Err(KeyFileError::Unreadable { path, error }),
        };
        let (path, text) = read(tunnel_file)?;
        let tunnel = text.trim().parse().map_err(|_| KeyFileError::Malformed {
            path,
            expected: "32 bytes in base64",
        })?;
        let (path, text) = read(path_file)?;
        // A path secret is written like a PeerId: 64 hexadecimal digits.
        let secret: PeerId = text.parse().map_err(|_| KeyFileError::Malformed {
            path,
            expected: "64 hexadecimal digits",
        })?;
        Ok(Keys {
            tunnel,
            path: Identity::from_bytes(secret.0),
        })
    }
}

/// One device's two public keys, which only count together.
#[derive(Clone, Copy)]
pub(crate) struct PublicKeys {
    pub tunnel: PublicKey,
    pub path: PeerId,
}

/// The secret that protects path probes between us and `peer`. Both sides compute the
/// same one, and nobody else can. `None` if the peer's tunnel key is degenerate.
pub(crate) fn probe_key(tunnel: &Tunnel, own_path: PeerId, peer: PublicKeys) -> Option<ProbeKey> {
    let own = PublicKeys {
        tunnel: tunnel.public_key(),
        path: own_path,
    };
    tunnel
        .derive_shared_key(&peer.tunnel, &probe_info(own, peer))
        .map(ProbeKey::from_bytes)
}

/// Which pair of devices a probe secret is for. If either side has the wrong key for the
/// other, or pairs the right keys wrongly, the secrets differ and no probe is accepted.
fn probe_info(a: PublicKeys, b: PublicKeys) -> Vec<u8> {
    // Both sides must build the same text, so the order cannot be "me, you".
    let mut devices = [a, b].map(|keys| [keys.tunnel.to_bytes(), keys.path.0]);
    devices.sort();
    let mut info = b"MeshNet probe key v1".to_vec();
    info.extend(devices.as_flattened().as_flattened());
    info
}

impl fmt::Debug for PublicKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?} at {:?}", self.tunnel, self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Computed by `tests/probe_key_vector.py`, which shares no code with this crate. The tunnel keys
    /// are those of RFC 7748 section 6.1; the path keys are Ed25519 seeds 01..01, 02..02.
    #[test]
    fn matches_an_independent_calculation_from_both_sides() {
        const EXPECTED: &str = "73f51dffcc1aec60946e5df9b3b2545462ecbf04948a124361a5f26141cc68c7";
        let sides = [
            ("dwdtCnMYpX08FsFyUbJmRd9ML4frwJkqsXf7pR25LCo=", 1),
            ("XasIfmJKikt54X+Lg4AO5m87sSkmGLb9HC+LJ/+I4Os=", 2),
        ]
        .map(|(key, seed)| {
            let tunnel = Tunnel::new(key.parse().unwrap());
            let keys = PublicKeys {
                tunnel: tunnel.public_key(),
                path: Identity::from_bytes([seed; 32]).id(),
            };
            (tunnel, keys)
        });
        let [(a, a_keys), (b, b_keys)] = &sides;
        for (from, own, to) in [(a, a_keys, b_keys), (b, b_keys, a_keys)] {
            let key = from.derive_shared_key(&to.tunnel, &probe_info(*own, *to));
            // PeerId prints bytes as hexadecimal.
            assert_eq!(PeerId(key.unwrap()).to_string(), EXPECTED);
        }
        // Swapping the two path keys must not give the same secret.
        let swapped = [(a_keys, b_keys), (b_keys, a_keys)].map(|(one, other)| PublicKeys {
            tunnel: one.tunnel,
            path: other.path,
        });
        assert_ne!(
            probe_info(*a_keys, *b_keys),
            probe_info(swapped[0], swapped[1])
        );
    }
}
