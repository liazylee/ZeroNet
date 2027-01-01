//! Authenticated ping and pong, used to test whether a path works.
//!
//! ```text
//!  0        4      5            37                 49         57        89
//!  | "MNP1" | kind | sender id  | transaction id   | sequence | tag     |
//! ```
//!
//! The tag is HMAC-SHA256 over everything before it plus the receiver's id,
//! using a key only these two peers hold. Sender id and sequence are readable
//! by anyone on the wire, but nobody without the key can alter or invent them.
//!
//! A ping can also be as large as a full tunnel packet, with zeros before the tag and a kind
//! of its own. Its answer proves that full packets get through.

use std::{fmt, str::FromStr};

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

use crate::identity::{InvalidHex, PeerId, parse_hex};

pub const MAGIC: [u8; 4] = *b"MNP1";
pub const LEN: usize = 89;
pub(crate) const TAG_LEN: usize = 32;
/// A full packet of the virtual card (1280 bytes) and what the tunnel adds to it.
pub const FULL_LEN: usize = 1312;

/// Secret shared by exactly two peers. Where it comes from is the caller's
/// business; see decision 0004.
#[derive(Clone)]
pub struct ProbeKey([u8; 32]);

impl ProbeKey {
    pub fn from_bytes(key: [u8; 32]) -> Self {
        Self(key)
    }

    fn mac(&self, signed: &[u8], receiver: &PeerId) -> Hmac<Sha256> {
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.0).expect("HMAC accepts any key length");
        mac.update(signed);
        mac.update(&receiver.0);
        mac
    }

    pub(crate) fn tag(&self, signed: &[u8], receiver: &PeerId) -> [u8; TAG_LEN] {
        self.mac(signed, receiver).finalize().into_bytes().into()
    }

    pub(crate) fn check(
        &self,
        signed: &[u8],
        receiver: &PeerId,
        tag: &[u8],
    ) -> Result<(), Rejected> {
        self.mac(signed, receiver)
            .verify_slice(tag)
            .map_err(|_| Rejected::BadTag)
    }
}

impl FromStr for ProbeKey {
    type Err = InvalidHex;

    fn from_str(text: &str) -> Result<Self, InvalidHex> {
        parse_hex(text).map(Self)
    }
}

impl fmt::Debug for ProbeKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ProbeKey(secret)")
    }
}

// 3 is an address list.
const PING: u8 = 1;
const PONG: u8 = 2;
const FULL_PING: u8 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Ping,
    Pong,
}

pub type TransactionId = [u8; 12];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probe {
    pub kind: Kind,
    pub sender: PeerId,
    /// Random. A pong repeats it to show which ping it answers.
    pub transaction: TransactionId,
    /// A ping's own number, which only ever grows for a given sender. A pong carries the
    /// number that its sender will use next.
    pub sequence: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejected {
    /// Marked as a probe, but not shaped like one.
    Malformed,
    /// Sent by someone other than the expected peer (including our own probe
    /// reflected back at us).
    WrongPeer,
    /// Forged or altered.
    BadTag,
    /// A ping we have already seen, or one too old to tell; or an address list
    /// no newer than the last one.
    Replayed,
    /// A pong for a ping we did not send on this route, that was already
    /// answered, or that we stopped waiting for.
    UnknownTransaction,
    /// An address list that did not come over the relay.
    WrongRoute,
}

pub fn looks_like_probe(packet: &[u8]) -> bool {
    packet.starts_with(&MAGIC)
}

/// The claimed sender, before any proof. Only good for picking a key.
pub fn claimed_sender(packet: &[u8]) -> Option<PeerId> {
    [LEN, FULL_LEN]
        .contains(&packet.len())
        .then(|| PeerId(packet[5..37].try_into().expect("32 bytes")))
}

impl Probe {
    pub fn seal(&self, key: &ProbeKey, receiver: &PeerId) -> Vec<u8> {
        let kind = match self.kind {
            Kind::Ping => PING,
            Kind::Pong => PONG,
        };
        self.seal_as(kind, LEN, key, receiver)
    }

    /// A ping as large as a full tunnel packet. Releases up to 0.2.0 drop it without a word.
    pub fn seal_full_ping(&self, key: &ProbeKey, receiver: &PeerId) -> Vec<u8> {
        self.seal_as(FULL_PING, FULL_LEN, key, receiver)
    }

    fn seal_as(&self, kind: u8, len: usize, key: &ProbeKey, receiver: &PeerId) -> Vec<u8> {
        let mut packet = Vec::with_capacity(len);
        packet.extend(MAGIC);
        packet.push(kind);
        packet.extend(self.sender.0);
        packet.extend(self.transaction);
        packet.extend(self.sequence.to_be_bytes());
        packet.resize(len - TAG_LEN, 0);
        packet.extend(key.tag(&packet, receiver));
        packet
    }

    /// Proves the packet was made by `peer`, for `local`, by a key holder.
    pub fn open(
        packet: &[u8],
        key: &ProbeKey,
        local: &PeerId,
        peer: &PeerId,
    ) -> Result<Self, Rejected> {
        let sender = claimed_sender(packet)
            .filter(|_| looks_like_probe(packet))
            .ok_or(Rejected::Malformed)?;
        if sender != *peer {
            return Err(Rejected::WrongPeer);
        }
        let (signed, tag) = packet.split_at(packet.len() - TAG_LEN);
        key.check(signed, local, tag)?;
        Ok(Self {
            kind: match (signed[4], packet.len()) {
                (PING, LEN) | (FULL_PING, FULL_LEN) => Kind::Ping,
                (PONG, LEN) => Kind::Pong,
                _ => return Err(Rejected::Malformed),
            },
            sender,
            transaction: signed[37..49].try_into().expect("12 bytes"),
            sequence: u64::from_be_bytes(signed[49..57].try_into().expect("8 bytes")),
        })
    }
}

/// Remembers which ping sequence numbers were used. Pings may arrive slightly
/// out of order, so the last 64 are tracked one by one; older ones are refused.
#[derive(Debug, Default)]
pub struct ReplayWindow {
    highest: u64,
    /// Bit `n` set means `highest - n` was seen.
    seen: u64,
}

impl ReplayWindow {
    /// How far a packet may be overtaken by later ones.
    pub const WIDTH: u64 = u64::BITS as u64;

    /// Everything below `next` counts as used.
    pub fn starting_at(next: u64) -> Self {
        Self {
            highest: next.saturating_sub(1),
            seen: u64::MAX,
        }
    }

    /// The highest number used so far.
    pub fn highest(&self) -> u64 {
        self.highest
    }

    /// Marks `sequence` as used. Returns false if it was used before or is too old.
    pub fn accept(&mut self, sequence: u64) -> bool {
        if sequence > self.highest {
            let shift = u32::try_from(sequence - self.highest).unwrap_or(u32::MAX);
            self.seen = self.seen.checked_shl(shift).unwrap_or(0) | 1;
            self.highest = sequence;
            return true;
        }
        let age = self.highest - sequence;
        if age >= Self::WIDTH || self.seen & (1 << age) != 0 {
            return false;
        }
        self.seen |= 1 << age;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALICE: PeerId = PeerId([1; 32]);
    const BOB: PeerId = PeerId([2; 32]);

    fn ping() -> Probe {
        Probe {
            kind: Kind::Ping,
            sender: ALICE,
            transaction: [3; 12],
            sequence: 4,
        }
    }

    #[test]
    fn opens_only_for_the_right_key_and_people() {
        let key = ProbeKey::from_bytes([9; 32]);
        let packet = ping().seal(&key, &BOB);
        assert_eq!(packet.len(), LEN);
        assert_eq!(Probe::open(&packet, &key, &BOB, &ALICE), Ok(ping()));

        let wrong_key = ProbeKey::from_bytes([8; 32]);
        assert_eq!(
            Probe::open(&packet, &wrong_key, &BOB, &ALICE),
            Err(Rejected::BadTag)
        );
        assert_eq!(
            Probe::open(&packet, &key, &PeerId([5; 32]), &ALICE),
            Err(Rejected::BadTag)
        );
        // Alice's own ping reflected back to her.
        assert_eq!(
            Probe::open(&packet, &key, &ALICE, &BOB),
            Err(Rejected::WrongPeer)
        );
    }

    #[test]
    fn changing_any_bit_or_the_length_is_detected() {
        let key = ProbeKey::from_bytes([9; 32]);
        let packet = ping().seal(&key, &BOB);
        for bit in 0..LEN * 8 {
            let mut altered = packet.clone();
            altered[bit / 8] ^= 1 << (bit % 8);
            assert!(
                Probe::open(&altered, &key, &BOB, &ALICE).is_err(),
                "bit {bit}"
            );
        }
        for len in 0..LEN {
            assert_eq!(
                Probe::open(&packet[..len], &key, &BOB, &ALICE),
                Err(Rejected::Malformed)
            );
        }
    }

    #[test]
    fn a_full_ping_is_a_ping_and_nothing_else_may_be_that_long() {
        let key = ProbeKey::from_bytes([9; 32]);
        let packet = ping().seal_full_ping(&key, &BOB);
        assert_eq!(packet.len(), FULL_LEN);
        assert_eq!(claimed_sender(&packet), Some(ALICE));
        assert_eq!(Probe::open(&packet, &key, &BOB, &ALICE), Ok(ping()));
        for index in 0..FULL_LEN {
            let mut altered = packet.clone();
            altered[index] ^= 1;
            assert!(Probe::open(&altered, &key, &BOB, &ALICE).is_err());
        }
        // Signed correctly, but the kind does not fit the length.
        for (kind, len) in [(PING, FULL_LEN), (PONG, FULL_LEN), (FULL_PING, LEN)] {
            let odd = ping().seal_as(kind, len, &key, &BOB);
            let opened = Probe::open(&odd, &key, &BOB, &ALICE);
            assert_eq!(opened, Err(Rejected::Malformed), "{kind} {len}");
        }
    }

    #[test]
    fn replay_window_accepts_each_number_once() {
        let mut window = ReplayWindow::default();
        assert!(window.accept(1000));
        assert!(!window.accept(1000));
        assert!(window.accept(998), "a little late is fine");
        assert!(!window.accept(998));
        assert!(!window.accept(936), "too old to judge, so refused");
        assert!(window.accept(937));
        assert!(window.accept(u64::MAX));
        assert!(!window.accept(1000));
    }
}
