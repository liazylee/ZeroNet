//! How the admin's page and the server talk where there is no TLS.
//!
//! Both know the token, and neither ever says it. Each request and each answer carries a code
//! that only somebody who knows the token can calculate (HMAC). So a program that gets in
//! between, or takes the server's place, can read what is said. But it cannot ask for
//! anything itself, change anything, or learn the token.
//!
//! The contract is `contracts/admin-api/README.md`; the other side is `apps/web-admin/app.js`.

use hmac::{Hmac, KeyInit, Mac};
use meshnet_control_domain::{Nonce, request::Asked};
use sha2::{Digest, Sha256};

/// How the `authorization` header of the page begins.
const SCHEME: &str = "MeshNetPage ";

/// The header of an answer that holds its code.
pub const PROOF: &str = "meshnet-proof";

/// The value of the `authorization` header. `time` is in milliseconds since 1970.
pub fn sign(token_hash: &[u8; 32], time: u64, nonce: Nonce, asked: Asked<'_>) -> String {
    let code = hex(&request(token_hash, time, nonce, asked)
        .finalize()
        .into_bytes());
    format!("{SCHEME}{time}.{nonce}.{code}")
}

/// When and with which nonce the admin asked for exactly this. Whether that is fresh is a
/// question for the [`guard`](crate::guard).
pub fn verify(token_hash: &[u8; 32], header: &str, asked: Asked<'_>) -> Option<(u64, Nonce)> {
    let (time, nonce, code) = parse(header)?;
    // Compares in a time that says nothing about where the first difference is.
    request(token_hash, time, nonce, asked)
        .verify_slice(&code)
        .ok()?;
    Some((time, nonce))
}

/// The nonce that an answer must repeat, also if the request is refused.
pub fn nonce(header: &str) -> Option<Nonce> {
    parse(header).map(|(_, nonce, _)| nonce)
}

/// The code of an answer to the request with this nonce.
pub fn proof(token_hash: &[u8; 32], nonce: Nonce, status: u16, body: &[u8]) -> String {
    let body = hex(&Sha256::digest(body));
    let answer = format!("MeshNet admin answer v1\n{nonce}\n{status}\n{body}");
    hex(&code(token_hash, &answer).finalize().into_bytes())
}

/// Covers a secret in an answer, because whoever is in between can read along. Each byte is
/// combined with one of a stream that only somebody who knows the token can calculate. A nonce is
/// accepted once, so no stream is ever used for two texts.
pub fn hide(token_hash: &[u8; 32], nonce: Nonce, secret: &str) -> String {
    let stream = (0u32..).flat_map(|number| {
        let block = format!("MeshNet hidden answer v1\n{nonce}\n{number}");
        code(token_hash, &block).finalize().into_bytes()
    });
    let hidden: Vec<_> = secret.bytes().zip(stream).map(|(a, b)| a ^ b).collect();
    hex(&hidden)
}

fn parse(header: &str) -> Option<(u64, Nonce, [u8; 32])> {
    let mut parts = header.strip_prefix(SCHEME)?.split('.');
    let (time, nonce) = (parts.next()?.parse().ok()?, parts.next()?.parse().ok()?);
    let digits = parts.next()?;
    if parts.next().is_some() || digits.len() != 64 || !digits.is_ascii() {
        return None;
    }
    let mut code = [0; 32];
    for (byte, place) in code.iter_mut().zip((0..64).step_by(2)) {
        *byte = u8::from_str_radix(&digits[place..place + 2], 16).ok()?;
    }
    Some((time, nonce, code))
}

/// One part on each line. None of them can contain a line break, so no two requests give the
/// same text.
fn request(token_hash: &[u8; 32], time: u64, nonce: Nonce, asked: Asked<'_>) -> Hmac<Sha256> {
    let Asked {
        method,
        target,
        body,
    } = asked;
    let body = hex(&Sha256::digest(body));
    let request = format!("MeshNet admin request v1\n{time}\n{nonce}\n{method}\n{target}\n{body}");
    code(token_hash, &request)
}

fn code(token_hash: &[u8; 32], text: &str) -> Hmac<Sha256> {
    let mac = Hmac::<Sha256>::new_from_slice(token_hash).expect("HMAC accepts any key length");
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

    #[test]
    fn a_request_holds_for_exactly_this() {
        let nonce = Nonce::random();
        let header = sign(&KEY, 1234, nonce, ASKED);
        assert_eq!(verify(&KEY, &header, ASKED), Some((1234, nonce)));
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
            header.replace(end, ""),
            format!("{header}.x"),
            header.replace(SCHEME, "Bearer "),
        ] {
            assert_eq!(verify(&KEY, &bad, ASKED), None, "{bad}");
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
        assert!(!sign(&KEY, 200, nonce, ASKED).contains(&right));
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

    /// The page calculates these in JavaScript, and others may write their own program. Made
    /// with Python's `hmac`, see the contract.
    #[test]
    fn the_codes_are_the_documented_ones() {
        let hash = Sha256::digest("meshnet-admin-example").into();
        let nonce = "000102030405060708090a0b0c0d0e0f".parse().unwrap();
        let header = sign(&hash, 1_798_628_400_000, nonce, ASKED);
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
    }
}
