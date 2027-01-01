//! A device signs every request with its path key. There is no login and no session, so
//! taking a device out works at once, and nothing on the server has to remember it.
//!
//! This module proves who made a request and that nobody changed it. Whether the request
//! is fresh is a question for the server, which has the clock and the memory.

use std::{fmt, str::FromStr};

use base64::{Engine, prelude::BASE64_STANDARD};
use meshnet_connectivity::{Identity, PeerId, identity::Purpose};
use sha2::{Digest, Sha256};
use thiserror::Error;

/// How the `authorization` header of a device begins.
const SCHEME: &str = "MeshNet ";

/// A number used once. Makes two requests of the same moment different.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Nonce([u8; 16]);

impl Nonce {
    pub fn random() -> Self {
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).expect("the operating system must provide random bytes");
        Self(bytes)
    }

    pub fn to_bytes(self) -> [u8; 16] {
        self.0
    }
}

impl fmt::Display for Nonce {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:032x}", u128::from_be_bytes(self.0))
    }
}

impl fmt::Debug for Nonce {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("a nonce is 32 lowercase hexadecimal digits")]
pub struct InvalidNonce;

impl FromStr for Nonce {
    type Err = InvalidNonce;

    fn from_str(text: &str) -> Result<Self, InvalidNonce> {
        let nonce = u128::from_str_radix(text, 16).map(|number| Self(number.to_be_bytes()));
        match nonce {
            // One spelling only, so that a copy with other letters is not a new nonce.
            Ok(nonce) if nonce.to_string() == text => Ok(nonce),
            _ => Err(InvalidNonce),
        }
    }
}

/// What is asked for, exactly as it travels.
#[derive(Debug, Clone, Copy)]
pub struct Asked<'a> {
    /// `GET`
    pub method: &'a str,
    /// Path and query: `/v1/device/snapshot?after=...`
    pub target: &'a str,
    pub body: &'a [u8],
}

/// Who asked, and when by their own clock. Exists only if the signature was right.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Proof {
    pub device: PeerId,
    /// Milliseconds since 1970.
    pub time: u64,
    pub nonce: Nonce,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum RequestError {
    #[error("the authorization header must be: MeshNet <path id>.<time>.<nonce>.<signature>")]
    Malformed,
    /// One message for every cause. Saying which would only help a forger.
    #[error(
        "the signature does not fit: another key, another server, or something was changed on the way"
    )]
    BadSignature,
}

/// The value of the `authorization` header. `server` is the key of the server that shall
/// accept the request; no other one will. `time` is in milliseconds since 1970.
pub fn sign(
    device: &Identity,
    server: PeerId,
    time: u64,
    nonce: Nonce,
    asked: Asked<'_>,
) -> String {
    let message = message(server, time, nonce, asked);
    let signature = BASE64_STANDARD.encode(device.sign_for(Purpose::DeviceRequest, &message));
    format!("{SCHEME}{}.{time}.{nonce}.{signature}", device.id())
}

pub fn verify(header: &str, server: PeerId, asked: Asked<'_>) -> Result<Proof, RequestError> {
    let (proof, signature) = parse(header).ok_or(RequestError::Malformed)?;
    let message = message(server, proof.time, proof.nonce, asked);
    if proof
        .device
        .verify_for(Purpose::DeviceRequest, &message, &signature)
    {
        Ok(proof)
    } else {
        Err(RequestError::BadSignature)
    }
}

fn parse(header: &str) -> Option<(Proof, [u8; 64])> {
    let mut parts = header.strip_prefix(SCHEME)?.split('.');
    let proof = Proof {
        device: parts.next()?.parse().ok()?,
        time: parts.next()?.parse().ok()?,
        nonce: parts.next()?.parse().ok()?,
    };
    let signature = BASE64_STANDARD.decode(parts.next()?).ok()?;
    let nothing_more = parts.next().is_none();
    nothing_more.then_some((proof, signature.try_into().ok()?))
}

/// Every field has a fixed length or its length before it. So no two requests give the
/// same bytes.
fn message(server: PeerId, time: u64, nonce: Nonce, asked: Asked<'_>) -> Vec<u8> {
    let method = asked.method.as_bytes();
    let mut message = Vec::with_capacity(96 + method.len() + asked.target.len());
    message.extend(server.0);
    message.extend(time.to_be_bytes());
    message.extend(nonce.0);
    message.extend(Sha256::digest(asked.body));
    message.extend((method.len() as u64).to_be_bytes());
    message.extend(method);
    message.extend(asked.target.as_bytes());
    message
}

#[cfg(test)]
mod tests {
    use super::*;

    const ASKED: Asked<'static> = Asked {
        method: "POST",
        target: "/v1/device/register?x=1",
        body: b"{}",
    };

    #[test]
    fn holds_for_exactly_this_request_to_this_server() {
        let (device, server) = (Identity::generate(), Identity::generate().id());
        let nonce = Nonce::random();
        let header = sign(&device, server, 1234, nonce, ASKED);
        let proof = Proof {
            device: device.id(),
            time: 1234,
            nonce,
        };
        assert_eq!(verify(&header, server, ASKED), Ok(proof));

        let bad = Err(RequestError::BadSignature);
        let other_server = Identity::generate().id();
        assert_eq!(verify(&header, other_server, ASKED), bad);
        for changed in [
            Asked {
                method: "PUT",
                ..ASKED
            },
            Asked {
                target: "/v1/device/register?x=2",
                ..ASKED
            },
            Asked {
                body: b"{ }",
                ..ASKED
            },
            // The same letters, divided differently.
            Asked {
                method: "POST/v1",
                target: "/device/register?x=1",
                ..ASKED
            },
        ] {
            assert_eq!(verify(&header, server, changed), bad, "{changed:?}");
        }
        // Everything in the header is signed as well.
        let someone_else = Identity::generate().id().to_string();
        for (from, to) in [
            (device.id().to_string(), someone_else),
            (".1234.".into(), ".1235.".into()),
            (nonce.to_string(), Nonce::random().to_string()),
        ] {
            assert_eq!(verify(&header.replace(&from, &to), server, ASKED), bad);
        }
    }

    #[test]
    fn a_header_has_one_form() {
        let (device, server) = (Identity::generate(), Identity::generate().id());
        let header = sign(&device, server, 1, Nonce([0xab; 16]), ASKED);
        assert!(verify(&header, server, ASKED).is_ok());
        for bad in [
            String::new(),
            "Bearer x".into(),
            header.replace("MeshNet ", ""),
            format!("{header}."),
            format!("{header}.x"),
            header.replace("abab", "ABAB"), // the nonce with other letters
            header.rsplit_once('.').unwrap().0.into(),
            header[..header.len() - 4].into(),
        ] {
            assert_eq!(verify(&bad, server, ASKED), Err(RequestError::Malformed));
        }
    }
}
