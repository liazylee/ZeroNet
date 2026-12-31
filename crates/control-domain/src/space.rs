//! The key of a space: one word that leads a device to its server and, if the admin wants it
//! so, in. The decision is `records/decisions/0014-spaces-with-a-key.md`.

use std::{fmt, str::FromStr};

use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD};
use hmac::{Hmac, KeyInit, Mac};
use meshnet_connectivity::{ClientTls, PeerId};
use meshnet_tls::Fingerprint;
use meshnet_tunnel::PublicKey;
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::join::{Join, is_host_and_port};

/// What somebody pastes to join a space: its key, or the join line from before there were
/// keys. The line has no secret, so with it a device can only ask.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceKey {
    pub join: Join,
    pub secret: Option<JoinSecret>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error(
    "this is not a whole space key. It looks like mesh.example.org/AbC123..., and the admin's page \
     has a button to copy it"
)]
pub struct InvalidSpaceKey;

/// Left out of the text, because nearly every server behind a proxy has it.
const USUAL_PORT: &str = ":443";
const PUBLIC_CA: u8 = 1;
/// Plus the number of fingerprints.
const PINNED: u8 = 0x10;
/// Two are enough to change a certificate. More only make the key longer.
const MOST_PINS: usize = 4;
const CHECK: usize = 4;

/// Whoever has it can enter, if the space is set so.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct JoinSecret([u8; JoinSecret::LEN]);

impl JoinSecret {
    pub const LEN: usize = 16;

    pub fn generate() -> Self {
        let mut secret = [0; Self::LEN];
        getrandom::fill(&mut secret).expect("the operating system must provide random bytes");
        Self(secret)
    }

    pub fn from_bytes(bytes: [u8; Self::LEN]) -> Self {
        Self(bytes)
    }

    pub fn expose(&self) -> &[u8; Self::LEN] {
        &self.0
    }

    /// Another one for each secret, so that somebody can see that it was replaced. It says nothing
    /// about the secret itself: nobody can try 2^128 of them.
    pub fn id(&self) -> String {
        let id = Hmac::<Sha256>::new_from_slice(&self.0)
            .expect("HMAC accepts any key length")
            .chain_update("MeshNet space key id v1")
            .finalize()
            .into_bytes();
        id[..8].iter().map(|byte| format!("{byte:02x}")).collect()
    }

    /// Shows the server that this device has the secret, without saying it. A proxy that reads
    /// along cannot use the code for another device.
    pub fn admission(&self, server: PeerId, path_id: PeerId, tunnel_key: PublicKey) -> Admission {
        Admission(
            self.code(server, path_id, tunnel_key)
                .finalize()
                .into_bytes()
                .into(),
        )
    }

    pub fn admits(
        &self,
        admission: &Admission,
        server: PeerId,
        path_id: PeerId,
        tunnel_key: PublicKey,
    ) -> bool {
        // Takes a time that says nothing about where the first difference is.
        self.code(server, path_id, tunnel_key)
            .verify_slice(&admission.0)
            .is_ok()
    }

    fn code(&self, server: PeerId, path_id: PeerId, tunnel_key: PublicKey) -> Hmac<Sha256> {
        Hmac::<Sha256>::new_from_slice(&self.0)
            .expect("HMAC accepts any key length")
            .chain_update(format!(
                "MeshNet admission v1\n{server}\n{path_id}\n{tunnel_key}"
            ))
    }
}

/// Never the secret itself, or it would end up in some log.
impl fmt::Debug for JoinSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("JoinSecret(..)")
    }
}

/// See [`JoinSecret::admission`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Admission([u8; 32]);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("an admission is 64 lowercase hexadecimal digits")]
pub struct InvalidAdmission;

impl fmt::Display for Admission {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl FromStr for Admission {
    type Err = InvalidAdmission;

    fn from_str(text: &str) -> Result<Self, InvalidAdmission> {
        let digits = text.as_bytes();
        let allowed = |b: &u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
        if digits.len() != 64 || !digits.iter().all(allowed) {
            return Err(InvalidAdmission);
        }
        let mut code = [0; 32];
        for (byte, place) in code.iter_mut().zip((0..64).step_by(2)) {
            *byte =
                u8::from_str_radix(&text[place..place + 2], 16).map_err(|_| InvalidAdmission)?;
        }
        Ok(Self(code))
    }
}

/// Finds a key that lost a part on its way. The address is in it too, because a person might
/// "correct" that by hand.
fn check(address: &str, payload: &[u8]) -> [u8; CHECK] {
    let hash = Sha256::new()
        .chain_update(b"MeshNet space key v1\0")
        .chain_update(address)
        .chain_update(b"\0")
        .chain_update(payload)
        .finalize();
    *hash.first_chunk().expect("a hash has 32 bytes")
}

impl fmt::Display for SpaceKey {
    /// Without a secret, or without TLS, it is still the join line.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Join {
            address,
            server,
            tls,
        } = &self.join;
        let (kind, pins): (u8, &[Fingerprint]) = match tls {
            ClientTls::PublicCa => (PUBLIC_CA, &[]),
            ClientTls::Pinned(pins) if (1..=MOST_PINS).contains(&pins.len()) => {
                (PINNED + pins.len() as u8, pins)
            }
            ClientTls::Pinned(_) | ClientTls::None => return self.join.fmt(f),
        };
        let Some(secret) = &self.secret else {
            return self.join.fmt(f);
        };
        let mut payload = vec![kind];
        payload.extend(server.0);
        payload.extend(secret.0);
        payload.extend(pins.iter().flat_map(|pin| pin.to_bytes()));
        payload.extend(check(address, &payload));
        let place = address.strip_suffix(USUAL_PORT).unwrap_or(address);
        write!(f, "{place}/{}", BASE64_URL_SAFE_NO_PAD.encode(payload))
    }
}

impl FromStr for SpaceKey {
    type Err = InvalidSpaceKey;

    fn from_str(text: &str) -> Result<Self, InvalidSpaceKey> {
        let text = text.trim();
        if text.contains("://") {
            let join = text.parse().map_err(|_| InvalidSpaceKey)?;
            return Ok(Self { join, secret: None });
        }
        let (place, letters) = text.split_once('/').ok_or(InvalidSpaceKey)?;
        // `[::1]` has colons, but no port.
        let has_port = place.rsplit_once(':').is_some() && !place.ends_with(']');
        let address = match has_port {
            true => place.to_owned(),
            false => format!("{place}{USUAL_PORT}"),
        };
        if !is_host_and_port(&address) {
            return Err(InvalidSpaceKey);
        }
        let bytes = BASE64_URL_SAFE_NO_PAD
            .decode(letters)
            .map_err(|_| InvalidSpaceKey)?;
        let (payload, end) = bytes.split_last_chunk::<CHECK>().ok_or(InvalidSpaceKey)?;
        if *end != check(&address, payload) {
            return Err(InvalidSpaceKey);
        }
        let (&kind, rest) = payload.split_first().ok_or(InvalidSpaceKey)?;
        let (server, rest) = rest.split_first_chunk().ok_or(InvalidSpaceKey)?;
        let (secret, rest) = rest.split_first_chunk().ok_or(InvalidSpaceKey)?;
        let (pins, rest) = rest.as_chunks::<32>();
        let tls = match (kind, pins.len(), rest) {
            (PUBLIC_CA, 0, []) => ClientTls::PublicCa,
            (kind, count @ 1..=MOST_PINS, []) if kind == PINNED + count as u8 => {
                ClientTls::Pinned(pins.iter().copied().map(Fingerprint::from_bytes).collect())
            }
            _ => return Err(InvalidSpaceKey),
        };
        Ok(Self {
            join: Join {
                address,
                server: PeerId(*server),
                tls,
            },
            secret: Some(JoinSecret(*secret)),
        })
    }
}

#[cfg(test)]
mod tests {
    use meshnet_connectivity::Identity;
    use meshnet_tunnel::PrivateKey;

    use super::*;

    fn keys() -> Vec<SpaceKey> {
        let (a, b) = (Fingerprint::of(b"a"), Fingerprint::of(b"b"));
        let mut keys = Vec::new();
        for address in [
            "mesh.example.org:443",
            "mesh.example.org:8070",
            "[::1]:443",
            "127.0.0.1:1",
        ] {
            for tls in [
                ClientTls::PublicCa,
                ClientTls::Pinned(vec![a]),
                ClientTls::Pinned(vec![a, b]),
            ] {
                keys.push(SpaceKey {
                    join: Join {
                        address: address.into(),
                        server: Identity::generate().id(),
                        tls,
                    },
                    secret: Some(JoinSecret::generate()),
                });
            }
        }
        keys
    }

    #[test]
    fn a_key_survives_text_and_needs_no_quotes() {
        for key in keys() {
            let text = key.to_string();
            assert_eq!(format!(" {text}\n").parse(), Ok(key.clone()));
            let harmless = |b: u8| b.is_ascii_alphanumeric() || b"-_./:[]".contains(&b);
            assert!(text.bytes().all(harmless), "{text}");
            assert!(!format!("{key:?}").contains(&format!("{:?}", key.secret.unwrap().0)));
        }
    }

    #[test]
    fn the_usual_port_is_not_written() {
        let text = keys()[0].to_string();
        assert!(text.starts_with("mesh.example.org/"), "{text}");
        assert_eq!(text.len(), "mesh.example.org/".len() + 71);
    }

    /// Calculated with Python, see the contract. A key may be older than the program.
    #[test]
    fn a_key_is_written_as_the_contract_says() {
        let key = SpaceKey {
            join: Join {
                address: "mesh.example.org:443".into(),
                server: PeerId([1; 32]),
                tls: ClientTls::PublicCa,
            },
            secret: Some(JoinSecret([2; 16])),
        };
        assert_eq!(key.to_string(), KEY);
    }
    const KEY: &str =
        "mesh.example.org/AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAgICAgICAgICAgICAgICAquv2cs";

    #[test]
    fn whatever_is_lost_or_changed_is_noticed() {
        for key in keys() {
            let text = key.to_string();
            for end in 0..text.len() {
                assert_eq!(text[..end].parse::<SpaceKey>(), Err(InvalidSpaceKey));
            }
            for (at, _) in text.char_indices() {
                let mut changed = text.clone().into_bytes();
                changed[at] = if changed[at] == b'A' { b'B' } else { b'A' };
                let changed = String::from_utf8(changed).unwrap();
                assert_ne!(changed.parse(), Ok(key.clone()), "{changed}");
            }
        }
        for bad in ["", "/", "mesh.example.org", "mesh.example.org/", "x y/AQ"] {
            assert_eq!(bad.parse::<SpaceKey>(), Err(InvalidSpaceKey), "{bad}");
        }
    }

    #[test]
    fn an_old_join_line_is_a_key_without_a_secret() {
        let join = Join {
            address: "mesh.example.org:443".into(),
            server: Identity::generate().id(),
            tls: ClientTls::PublicCa,
        };
        let line = join.to_string();
        let key: SpaceKey = line.parse().unwrap();
        assert_eq!((&key.join, key.secret), (&join, None));
        assert_eq!(key.to_string(), line);
        let without_tls = Join {
            tls: ClientTls::None,
            ..join
        };
        let secret = Some(JoinSecret::generate());
        let line = without_tls.to_string();
        let key = SpaceKey {
            join: without_tls,
            secret,
        };
        assert_eq!(key.to_string(), line);
    }

    #[test]
    fn the_id_changes_with_the_secret_and_does_not_contain_it() {
        let [a, b] = [(); 2].map(|()| JoinSecret::generate());
        assert_eq!(a.id(), JoinSecret::from_bytes(*a.expose()).id());
        assert_ne!(a.id(), b.id());
        assert_eq!(a.id().len(), 16);
        let digits: String = a.expose().iter().map(|b| format!("{b:02x}")).collect();
        assert!(!digits.contains(&a.id()));
    }

    #[test]
    fn an_admission_is_for_one_device_in_one_space() {
        let secret = JoinSecret::generate();
        let [server, path, other] = [(); 3].map(|()| Identity::generate().id());
        let [tunnel, other_tunnel] = [(); 2].map(|()| PrivateKey::generate().public_key());
        let admission = secret.admission(server, path, tunnel);
        assert!(secret.admits(&admission, server, path, tunnel));
        assert!(!secret.admits(&admission, other, path, tunnel));
        assert!(!secret.admits(&admission, server, other, tunnel));
        assert!(!secret.admits(&admission, server, path, other_tunnel));
        assert!(!JoinSecret::generate().admits(&admission, server, path, tunnel));

        let text = admission.to_string();
        assert_eq!(text.parse(), Ok(admission));
        for bad in ["", &text[1..], &text.to_uppercase(), &format!("{text}0")] {
            // All digits could be decimal, but not in this lifetime.
            assert_eq!(bad.parse::<Admission>(), Err(InvalidAdmission), "{bad}");
        }
    }

    /// Calculated with Python, see the contract.
    #[test]
    fn an_admission_is_calculated_as_the_contract_says() {
        let tunnel = base64::prelude::BASE64_STANDARD
            .encode([4; 32])
            .parse()
            .unwrap();
        let admission = JoinSecret([2; 16]).admission(PeerId([1; 32]), PeerId([3; 32]), tunnel);
        assert_eq!(admission.to_string(), ADMISSION);
    }
    const ADMISSION: &str = "a2fc5b68039ab1361f7a13c6d2e11b85ce8e04c54632f03520fb4986d5fce875";
}
