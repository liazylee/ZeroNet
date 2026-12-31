//! What a device's config says about the server it connects to.

use std::{fmt, str::FromStr};

use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{Error, SeqAccess, Unexpected, Visitor},
};
use sha2::{Digest, Sha256};
use thiserror::Error;

/// How to protect a connection, and how to recognise the server at the other end.
/// There is no default: leaving TLS out must be somebody's decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientTls {
    /// The server shows one of exactly these certificates. More than one while
    /// changing from an old certificate to a new one. Names and dates do not matter.
    Pinned(Vec<Fingerprint>),
    /// An authority that browsers trust confirms the server's name.
    PublicCa,
    /// No TLS.
    None,
}

/// SHA-256 of a certificate. Public: it can be shown to anyone.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Fingerprint([u8; 32]);

const PREFIX: &str = "sha256:";

impl Fingerprint {
    /// `certificate` in its binary form (DER).
    pub fn of(certificate: &[u8]) -> Self {
        Self(Sha256::digest(certificate).into())
    }

    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn to_bytes(self) -> [u8; 32] {
        self.0
    }
}

impl fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(PREFIX)?;
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl fmt::Debug for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// Does not repeat the text, which may be a secret pasted in the wrong place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("a certificate's fingerprint is \"sha256:\" followed by 64 hexadecimal digits")]
pub struct MalformedFingerprint;

impl FromStr for Fingerprint {
    type Err = MalformedFingerprint;

    fn from_str(text: &str) -> Result<Self, MalformedFingerprint> {
        let digits = text.strip_prefix(PREFIX).ok_or(MalformedFingerprint)?;
        let (pairs, []) = digits.as_bytes().as_chunks::<2>() else {
            return Err(MalformedFingerprint);
        };
        let digit = |d: u8| (d as char).to_digit(16).ok_or(MalformedFingerprint);
        let mut bytes = [0; 32];
        if pairs.len() != bytes.len() {
            return Err(MalformedFingerprint);
        }
        for (byte, [high, low]) in bytes.iter_mut().zip(pairs) {
            *byte = (digit(*high)? * 16 + digit(*low)?) as u8;
        }
        Ok(Self(bytes))
    }
}

/// `["sha256:...", ...]`, `"public-ca"` or `"none"`.
impl<'de> Deserialize<'de> for ClientTls {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(AsWritten)
    }
}

/// Written the way it is read. The control server passes it on to devices.
impl Serialize for ClientTls {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Pinned(pins) => serializer.collect_seq(pins.iter().map(Fingerprint::to_string)),
            Self::PublicCa => serializer.serialize_str("public-ca"),
            Self::None => serializer.serialize_str("none"),
        }
    }
}

struct AsWritten;

impl<'de> Visitor<'de> for AsWritten {
    type Value = ClientTls;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(
            "[\"sha256:...\"] with the fingerprint that the server prints, \"public-ca\", or \"none\"",
        )
    }

    fn visit_str<E: Error>(self, word: &str) -> Result<ClientTls, E> {
        match word {
            "public-ca" => Ok(ClientTls::PublicCa),
            "none" => Ok(ClientTls::None),
            _ => Err(E::invalid_value(Unexpected::Other("text"), &self)),
        }
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut list: A) -> Result<ClientTls, A::Error> {
        let mut pins = Vec::new();
        while let Some(text) = list.next_element::<String>()? {
            pins.push(text.parse().map_err(A::Error::custom)?);
        }
        if pins.is_empty() {
            return Err(A::Error::invalid_length(0, &self));
        }
        Ok(ClientTls::Pinned(pins))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn read(value: &str) -> Result<ClientTls, String> {
        toml::from_str::<HashMap<String, ClientTls>>(&format!("tls = {value}"))
            .map(|mut file| file.remove("tls").unwrap())
            .map_err(|error| error.message().to_owned())
    }

    #[test]
    fn a_fingerprint_is_the_sha256_of_the_certificate() {
        // Test vector from FIPS 180-2.
        let text = "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(Fingerprint::of(b"abc").to_string(), text);
        assert_eq!(text.parse(), Ok(Fingerprint::of(b"abc")));
    }

    #[test]
    fn reads_the_three_ways_to_write_it() {
        let (a, b) = (Fingerprint::of(b"a"), Fingerprint::of(b"b"));
        assert_eq!(
            read(&format!("[\"{a}\", \"{b}\"]")),
            Ok(ClientTls::Pinned(vec![a, b]))
        );
        assert_eq!(read("\"public-ca\""), Ok(ClientTls::PublicCa));
        assert_eq!(read("\"none\""), Ok(ClientTls::None));
        // And what is written out reads back as the same.
        for tls in [
            ClientTls::Pinned(vec![a, b]),
            ClientTls::PublicCa,
            ClientTls::None,
        ] {
            let text = toml::Value::try_from(&tls).unwrap().to_string();
            assert_eq!(read(&text), Ok(tls));
        }
    }

    /// Above all, nothing unclear may end up as "no TLS".
    #[test]
    fn everything_else_is_an_error_that_does_not_repeat_the_text() {
        let pin = Fingerprint::of(b"a").to_string();
        let hex = &pin[PREFIX.len()..];
        for bad in [
            "[]".into(),
            "\"\"".into(),
            "\"None\"".into(),
            "false".into(),
            "[\"none\"]".into(),
            "[\"public-ca\"]".into(),
            format!("\"{pin}\""),
            format!("[\"{hex}\"]"),
            format!("[\"{pin}0\"]"),
            format!("[\"{pin}00\"]"),
            format!("[\"{}\"]", &pin[..pin.len() - 2]),
            format!("[\"{}+1\"]", &pin[..pin.len() - 2]),
            format!("[\"{pin}\", \"sha256:\"]"),
        ] {
            let error = read(&bad).expect_err(&bad);
            assert!(!error.contains(&hex[..16]), "{error}");
        }
    }
}
