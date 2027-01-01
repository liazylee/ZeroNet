//! How the admin's page and the server talk where there is no TLS.
//!
//! Both know a key, and neither ever says it: the hash of the admin token, what a browser has made
//! from the password of an account, or an invitation. Each request and each answer carries a code
//! that only somebody who knows the key can calculate (HMAC). So a program that gets in between,
//! or takes the server's place, can read what is said. But it cannot ask for anything itself,
//! change anything, or learn the key.
//!
//! People invent passwords, so a code that was made with one can be used to try many of them. The
//! server therefore gives a code only to whoever has shown a right one first.
//!
//! The contract is `contracts/admin-api/README.md`; the other side is `apps/web-admin/app.js`.

use hmac::{Hmac, KeyInit, Mac};
use meshnet_control_domain::{DeviceName, Nonce, request::Asked};
use sha2::{Digest, Sha256};

/// The header of an answer that holds its code.
pub const PROOF: &str = "meshnet-proof";

/// What requests and answers are signed with.
pub type Key = [u8; 32];

/// Whose key it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Signer {
    /// The holder of the admin token.
    Token,
    Account(DeviceName),
    Invitation(u64),
}

/// What an `authorization` header says. Nothing of it is proved before [`is_by`](Self::is_by).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signed {
    pub signer: Signer,
    /// In milliseconds since 1970. Whether that is fresh is a question for the
    /// [`guard`](crate::guard).
    pub time: u64,
    pub nonce: Nonce,
    code: [u8; 32],
}

/// The value of the `authorization` header. `time` is in milliseconds since 1970.
pub fn sign(signer: &Signer, key: &Key, time: u64, nonce: Nonce, asked: Asked<'_>) -> String {
    let code = hex(&request(key, time, nonce, asked).finalize().into_bytes());
    let signer = match signer {
        Signer::Token => "MeshNetPage ".to_owned(),
        Signer::Account(name) => format!("MeshNetAccount {name}."),
        Signer::Invitation(id) => format!("MeshNetInvitation {id}."),
    };
    format!("{signer}{time}.{nonce}.{code}")
}

impl Signed {
    pub fn parse(header: &str) -> Option<Self> {
        let (scheme, rest) = header.split_once(' ')?;
        let mut parts = rest.split('.');
        let signer = match scheme {
            "MeshNetPage" => Signer::Token,
            "MeshNetAccount" => Signer::Account(parts.next()?.parse().ok()?),
            "MeshNetInvitation" => Signer::Invitation(parts.next()?.parse().ok()?),
            _ => return None,
        };
        let signed = Self {
            signer,
            time: parts.next()?.parse().ok()?,
            nonce: parts.next()?.parse().ok()?,
            code: from_hex(parts.next()?)?,
        };
        parts.next().is_none().then_some(signed)
    }

    /// Whether somebody who knows `key` asked for exactly this.
    pub fn is_by(&self, key: &Key, asked: Asked<'_>) -> bool {
        // Compares in a time that says nothing about where the first difference is.
        request(key, self.time, self.nonce, asked)
            .verify_slice(&self.code)
            .is_ok()
    }
}

/// The code of an answer to the request with this nonce.
pub fn proof(key: &Key, nonce: Nonce, status: u16, body: &[u8]) -> String {
    let body = hex(&Sha256::digest(body));
    let answer = format!("MeshNet admin answer v1\n{nonce}\n{status}\n{body}");
    hex(&code(key, &answer).finalize().into_bytes())
}

/// Covers a secret in an answer, because whoever is in between can read along. Each byte is
/// combined with one of a stream that only somebody who knows the key can calculate. A nonce is
/// accepted once, so no stream is ever used for two texts.
pub fn hide(key: &Key, nonce: Nonce, secret: &str) -> String {
    hex(&cover(key, "answer", nonce, secret.as_bytes()))
}

/// The same for a new key in a request, with another stream.
pub fn hide_key(key: &Key, nonce: Nonce, secret: &Key) -> String {
    hex(&cover(key, "request", nonce, secret))
}

/// What [`hide_key`] has covered.
pub fn uncover_key(key: &Key, nonce: Nonce, hidden: &str) -> Option<Key> {
    let secret = cover(key, "request", nonce, &from_hex(hidden)?);
    Some(secret.try_into().expect("as long as before"))
}

/// Covering twice is uncovering.
fn cover(key: &Key, place: &str, nonce: Nonce, text: &[u8]) -> Vec<u8> {
    let stream = (0u32..).flat_map(|number| {
        let block = format!("MeshNet hidden {place} v1\n{nonce}\n{number}");
        code(key, &block).finalize().into_bytes()
    });
    text.iter().zip(stream).map(|(a, b)| a ^ b).collect()
}

fn from_hex(digits: &str) -> Option<[u8; 32]> {
    // `from_str_radix` would take "+1" too.
    if digits.len() != 64 || !digits.bytes().all(|digit| digit.is_ascii_hexdigit()) {
        return None;
    }
    let mut bytes = [0; 32];
    for (byte, place) in bytes.iter_mut().zip((0..64).step_by(2)) {
        *byte = u8::from_str_radix(&digits[place..place + 2], 16).ok()?;
    }
    Some(bytes)
}

/// One part on each line. None of them can contain a line break, so no two requests give the
/// same text.
fn request(key: &Key, time: u64, nonce: Nonce, asked: Asked<'_>) -> Hmac<Sha256> {
    let Asked {
        method,
        target,
        body,
    } = asked;
    let body = hex(&Sha256::digest(body));
    let request = format!("MeshNet admin request v1\n{time}\n{nonce}\n{method}\n{target}\n{body}");
    code(key, &request)
}

fn code(key: &Key, text: &str) -> Hmac<Sha256> {
    let mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts any key length");
    mac.chain_update(text)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: [u8; 32] = [7; 32];
    const ASKED: Asked<'static> = Asked {
        method: "POST",
        target: "/v1/admin/rules?x=1",
        body: b"{}",
    };

    fn verify(key: &Key, header: &str, asked: Asked<'_>) -> Option<Signed> {
        Signed::parse(header).filter(|signed| signed.is_by(key, asked))
    }

    #[test]
    fn a_request_holds_for_exactly_this() {
        for signer in [
            Signer::Token,
            Signer::Account("alice".parse().unwrap()),
            Signer::Invitation(7),
        ] {
            let nonce = Nonce::random();
            let header = sign(&signer, &KEY, 1234, nonce, ASKED);
            let signed = verify(&KEY, &header, ASKED).unwrap();
            assert_eq!(
                (signed.signer, signed.time, signed.nonce),
                (signer, 1234, nonce)
            );
            assert_eq!(verify(&[8; 32], &header, ASKED), None);
            for changed in [
                Asked {
                    method: "GET",
                    ..ASKED
                },
                Asked {
                    target: "/v1/admin/rules?x=2",
                    ..ASKED
                },
                Asked {
                    body: b"{ }",
                    ..ASKED
                },
            ] {
                assert_eq!(verify(&KEY, &header, changed), None, "{changed:?}");
            }
            let end = &header[header.len() - 64..];
            for bad in [
                String::new(),
                header.replace("1234", "1235"),
                header.replace(&nonce.to_string(), &Nonce::random().to_string()),
                header.replace(end, &"0".repeat(64)),
                header.replace(end, &"é".repeat(32)),
                header.replace(end, &"+1".repeat(32)),
                header.replace(end, ""),
                format!("{header}.x"),
                header.replace("MeshNet", "Bearer "),
            ] {
                assert_eq!(verify(&KEY, &bad, ASKED), None, "{bad}");
            }
        }
        // Nobody is called that, so nobody needs to look.
        let header = sign(&Signer::Token, &KEY, 1, Nonce::random(), ASKED);
        for who in ["Alice", "a b", "", "a\nb"] {
            let named = header.replace("MeshNetPage ", &format!("MeshNetAccount {who}."));
            assert_eq!(Signed::parse(&named), None, "{who}");
        }
    }

    /// Or a program in between could take the code of one for the other.
    #[test]
    fn an_answer_holds_for_one_request_and_is_none_itself() {
        let nonce = Nonce::random();
        let right = proof(&KEY, nonce, 200, b"{}");
        for other in [
            proof(&[8; 32], nonce, 200, b"{}"),
            proof(&KEY, Nonce::random(), 200, b"{}"),
            proof(&KEY, nonce, 201, b"{}"),
            proof(&KEY, nonce, 200, b"{ }"),
        ] {
            assert_ne!(right, other);
        }
        assert!(!sign(&Signer::Token, &KEY, 200, nonce, ASKED).contains(&right));
    }

    /// Of any length, also longer than one block, and different for each request.
    #[test]
    fn what_is_hidden_comes_back_with_the_same_key_and_nonce_only() {
        let nonce = Nonce::random();
        let read = |key: &[u8; 32], nonce, hidden: &str| {
            let bytes = (0..hidden.len())
                .step_by(2)
                .map(|place| u8::from_str_radix(&hidden[place..place + 2], 16).unwrap());
            // Covering twice is uncovering, so we cover what is ASCII only by chance.
            let text: String = bytes.map(char::from).collect();
            let stream = hide(key, nonce, &"\0".repeat(hidden.len() / 2));
            let stream = (0..stream.len())
                .step_by(2)
                .map(|place| u8::from_str_radix(&stream[place..place + 2], 16).unwrap());
            let plain = text.chars().zip(stream).map(|(a, b)| a as u8 ^ b);
            plain.collect::<Vec<u8>>()
        };
        for length in [0, 1, 31, 32, 33, 64, 200] {
            let secret = "k".repeat(length);
            let hidden = hide(&KEY, nonce, &secret);
            assert_eq!(hidden.len(), 2 * length);
            assert_eq!(read(&KEY, nonce, &hidden), secret.as_bytes());
            if length > 30 {
                assert_ne!(read(&[8; 32], nonce, &hidden), secret.as_bytes());
                assert_ne!(read(&KEY, Nonce::random(), &hidden), secret.as_bytes());
                // Two equal parts of it do not look alike.
                assert!(length < 64 || hidden[..64] != hidden[64..128]);
            }
        }
    }

    /// The stream is another one than for an answer with the same nonce, or whoever reads along
    /// could take one away from the other.
    #[test]
    fn a_new_key_travels_covered() {
        let (nonce, new) = (Nonce::random(), [9; 32]);
        let hidden = hide_key(&KEY, nonce, &new);
        assert_eq!(uncover_key(&KEY, nonce, &hidden), Some(new));
        assert_ne!(uncover_key(&[8; 32], nonce, &hidden), Some(new));
        assert_ne!(uncover_key(&KEY, Nonce::random(), &hidden), Some(new));
        let same = String::from_utf8(vec![9; 32]).unwrap();
        assert_ne!(hide(&KEY, nonce, &same), hidden);
        for bad in ["", "00", &"0".repeat(66), &"x".repeat(64)] {
            assert_eq!(uncover_key(&KEY, nonce, bad), None, "{bad}");
        }
    }

    /// The page calculates these in JavaScript, and others may write their own program. Made
    /// with Python's `hmac`, see the contract.
    #[test]
    fn the_codes_are_the_documented_ones() {
        let hash = Sha256::digest("meshnet-admin-example").into();
        let nonce = "000102030405060708090a0b0c0d0e0f".parse().unwrap();
        let header = sign(&Signer::Token, &hash, 1_798_628_400_000, nonce, ASKED);
        assert_eq!(
            header.rsplit_once('.').unwrap().1,
            "d7f2ef6686b3511987372f1e6de50d1807e44d609885dee8bf7c25c3099d735b"
        );
        assert_eq!(
            proof(&hash, nonce, 200, b"{}"),
            "f9562cc9089d4a04d6eac8c0fdd507ab55da401830b6c0abf0d286eb4dada5e9"
        );
        // The key of a space in the other contract, longer than two blocks.
        let key = "mesh.example.org/AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAgICAgICAgICAgICAgICAquv2cs";
        let hidden = "f8d02a2c0812f9689432f274c446aaf9d248b4b860c5ca074d737e0c0fe3b316\
                      9adb98adf6996e86e25301e5bc476263de03a0dc2a19617967219e9edc47506b\
                      58c0bb291e92d2503adf4a688e66879202f551eb56c7826d";
        assert_eq!(hide(&hash, nonce, key), hidden);
        // The key of an account, as somebody with an invitation sends it.
        let key = from_hex("ee8a9072817fbf380e7e6bb1ce8985562764a728b8aab999268f552c556125d3");
        let hidden = "c8c8449642380085d85239e46502f081be2fe381036c2b5ce3d8292f831f7bc3";
        assert_eq!(hide_key(&KEY, nonce, &key.unwrap()), hidden);
    }
}
