//! What a device and the relay say to each other, one WebSocket binary message
//! per step:
//!
//! ```text
//! relay  -> device   challenge   32 random bytes
//! device -> relay    login       public key (32) + Ed25519 signature (64)
//! relay  -> device   welcome     1 byte
//! device -> relay    datagram    destination id (32) + payload
//! relay  -> device   datagram    source id (32)      + payload
//! ```
//!
//! The device never states its source on a datagram: the relay fills it in from
//! the identity proven at login.

use std::time::Duration;

use tokio_tungstenite::tungstenite::{Bytes, protocol::WebSocketConfig};

use crate::identity::{Identity, PeerId};

/// Largest payload carried by any path. Leaves room for one encrypted packet
/// of ordinary internet size.
pub const MAX_PAYLOAD: usize = 1500;
pub const MAX_FRAME: usize = PeerId::LEN + MAX_PAYLOAD;

pub const WELCOME: &[u8] = &[1];
/// Clients ping the relay this often, so both ends can spot a dead connection.
pub const PING_INTERVAL: Duration = Duration::from_secs(10);
/// Either end hangs up after hearing nothing for this long.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(30);
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

/// Purpose label: a signature made for this login is useless anywhere else.
const LOGIN_LABEL: &[u8] = b"MeshNet relay login v1\0";
const LOGIN_LEN: usize = PeerId::LEN + 64;

pub type Challenge = [u8; 32];

pub fn new_challenge() -> Challenge {
    crate::random()
}

/// Including the relay's name stops one relay from forwarding another relay's
/// challenge and logging in there as you.
fn login_message(relay_name: &str, challenge: &Challenge) -> Vec<u8> {
    [LOGIN_LABEL, challenge, relay_name.as_bytes()].concat()
}

pub fn encode_login(identity: &Identity, relay_name: &str, challenge: &Challenge) -> Vec<u8> {
    let signature = identity.sign(&login_message(relay_name, challenge));
    [identity.id().0.as_slice(), &signature].concat()
}

/// Returns who logged in, or nothing if the proof does not hold.
pub fn verify_login(login: &[u8], relay_name: &str, challenge: &Challenge) -> Option<PeerId> {
    let login: &[u8; LOGIN_LEN] = login.try_into().ok()?;
    let (id, signature) = login.split_first_chunk().expect("fixed length");
    let id = PeerId(*id);
    let signature = signature.try_into().expect("fixed length");
    id.verify(&login_message(relay_name, challenge), signature)
        .then_some(id)
}

/// `other` is the destination on the way in and the source on the way out.
pub fn encode_datagram(other: &PeerId, payload: &[u8]) -> Bytes {
    [&other.0, payload].concat().into()
}

pub fn decode_datagram(frame: &Bytes) -> Option<(PeerId, Bytes)> {
    let id = frame.first_chunk()?;
    Some((PeerId(*id), frame.slice(PeerId::LEN..)))
}

/// What a connection may hold ready for an other end that does not take it. Both sides send
/// one frame of at most [`MAX_FRAME`] at a time, so nearly all of this is room for answers to
/// pings. Who lets it fill up gets no more of those, and loses the connection when a frame no
/// longer fits.
const MAX_UNSENT: usize = 64 * 1024;

/// Limits what the other end can make us keep. Those for reading apply before a large message
/// is buffered.
pub fn websocket_config() -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(Some(MAX_FRAME))
        .max_frame_size(Some(MAX_FRAME))
        .read_buffer_size(8 * 1024)
        .write_buffer_size(8 * 1024)
        .max_write_buffer_size(MAX_UNSENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_holds_only_for_this_relay_challenge_and_key() {
        let identity = Identity::generate();
        let challenge = new_challenge();
        let login = encode_login(&identity, "relay-1", &challenge);
        assert_eq!(
            verify_login(&login, "relay-1", &challenge),
            Some(identity.id())
        );
        assert_eq!(verify_login(&login, "relay-2", &challenge), None);
        assert_eq!(verify_login(&login, "relay-1", &new_challenge()), None);
        assert_eq!(verify_login(&login[1..], "relay-1", &challenge), None);

        let mut impostor = login;
        impostor[..32].copy_from_slice(&Identity::generate().id().0);
        assert_eq!(verify_login(&impostor, "relay-1", &challenge), None);
    }
}
