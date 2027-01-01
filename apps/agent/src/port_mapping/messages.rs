//! What a router is asked, and what it may answer: PCP (RFC 6887), and NAT-PMP (RFC 6886) from
//! before it. Bytes in, bytes out.
//!
//! ```text
//!       PCP, asked       answered         NAT-PMP, asked     answered
//!   0   2, 1, 0, 0       2, 129, 0, why   0, 1, 0, 0         0, 129, why (2)
//!   4   lifetime         lifetime         port, outside      epoch
//!   8   our address      epoch            lifetime           port, outside
//!  12     (16)           0 (12)                              lifetime
//!  24   nonce (12)       the same
//!  36   17 (UDP), 0 (3)  the same
//!  40   port, outside    port, outside
//!  44   address outside  address outside
//!         (16)             (16)           0, 0               0, 128, why (2), epoch, address (4)
//! ```
//!
//! NAT-PMP is asked for its address outside by a question of its own, in the last line. The first
//! "outside" is the port there that we would like, the second one the port that we get.

use std::{
    fmt,
    net::{Ipv4Addr, Ipv6Addr, SocketAddrV4},
};

/// Where every router listens, for both.
pub(super) const PORT: u16 = 5351;
/// The largest that PCP allows.
pub(super) const LONGEST: usize = 1100;
/// The question of NAT-PMP for its address outside.
pub(super) const ADDRESS_REQUEST: [u8; 2] = [0, 0];

const PCP: u8 = 2;
const NAT_PMP: u8 = 0;
/// For UDP. The same in both.
const MAP: u8 = 1;
const ANSWER: u8 = 128;
const UDP: u8 = 17;
const UNSUPPORTED_VERSION: u8 = 1;

/// The port that the router should pass on.
#[derive(Debug, Clone, Copy)]
pub(super) struct Wish {
    /// This computer, as the router sees it.
    pub own: Ipv4Addr,
    pub port: u16,
    /// Only who knows it can answer, or change the mapping later.
    pub nonce: [u8; 12],
    /// What we would like, or have had before. The router may choose something else.
    pub outside: SocketAddrV4,
}

/// The router does it. With a lifetime of 0, it no longer does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Granted {
    /// For how many seconds the router has remembered whom it promised what.
    pub epoch: u32,
    pub outside: SocketAddrV4,
    /// In seconds.
    pub lifetime: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Refused {
    /// It does not speak our version of PCP. Mostly it speaks NAT-PMP.
    Version,
    Pcp(u8),
    NatPmp(u16),
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Version => "the router speaks another version of PCP",
            Self::Pcp(2) | Self::NatPmp(2) => "the router does not allow it",
            Self::Pcp(7) | Self::NatPmp(3) => "the router itself has no internet",
            Self::Pcp(8 | 10) | Self::NatPmp(4) => "the router has no room for one more",
            Self::Pcp(12) => "there is another router between this computer and the one it asks",
            Self::Pcp(_) | Self::NatPmp(_) => "the router refuses",
        })?;
        match self {
            Self::Version => Ok(()),
            Self::Pcp(code) => write!(f, " (PCP {code})"),
            Self::NatPmp(code) => write!(f, " (NAT-PMP {code})"),
        }
    }
}

/// The whole of a message, or nothing if it is no answer to us.
type Answer<T> = Option<Result<T, Refused>>;

impl Wish {
    /// A lifetime of 0 ends it.
    pub fn pcp(&self, lifetime: u32) -> Vec<u8> {
        let outside = self.outside_for(lifetime);
        [
            &[PCP, MAP, 0, 0][..],
            &lifetime.to_be_bytes(),
            &self.own.to_ipv6_mapped().octets(),
            &self.nonce,
            &[UDP, 0, 0, 0],
            &self.port.to_be_bytes(),
            &outside.port().to_be_bytes(),
            &outside.ip().to_ipv6_mapped().octets(),
        ]
        .concat()
    }

    pub fn nat_pmp(&self, lifetime: u32) -> Vec<u8> {
        [
            &[NAT_PMP, MAP, 0, 0][..],
            &self.port.to_be_bytes(),
            &self.outside_for(lifetime).port().to_be_bytes(),
            &lifetime.to_be_bytes(),
        ]
        .concat()
    }

    /// Both want nothing there when a mapping ends.
    fn outside_for(&self, lifetime: u32) -> SocketAddrV4 {
        match lifetime {
            0 => SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0),
            _ => self.outside,
        }
    }

    pub fn read_pcp(&self, packet: &[u8]) -> Answer<Granted> {
        if packet.len() > LONGEST || !packet.len().is_multiple_of(4) {
            return None;
        }
        let mut rest = packet;
        let [version, kind, _, result] = take(&mut rest)?;
        // Who knows only NAT-PMP says so in its own way, and sets not even the bit of an answer.
        if version == NAT_PMP || (kind == ANSWER | MAP && result == UNSUPPORTED_VERSION) {
            return Some(Err(Refused::Version));
        }
        if (version, kind) != (PCP, ANSWER | MAP) {
            return None;
        }
        let [lifetime, epoch] = [take(&mut rest)?, take(&mut rest)?].map(u32::from_be_bytes);
        let _: [u8; 12] = take(&mut rest)?;
        let nonce: [u8; 12] = take(&mut rest)?;
        let [protocol, ..]: [u8; 4] = take(&mut rest)?;
        let [port, outside] = [take(&mut rest)?, take(&mut rest)?].map(u16::from_be_bytes);
        let address = Ipv6Addr::from(take::<16>(&mut rest)?);
        // What comes after this are options, and we have asked for none.
        if (nonce, protocol, port) != (self.nonce, UDP, self.port) {
            return None;
        }
        if result != 0 {
            return Some(Err(Refused::Pcp(result)));
        }
        Some(Ok(Granted {
            epoch,
            outside: SocketAddrV4::new(address.to_ipv4_mapped()?, outside),
            lifetime,
        }))
    }

    /// NAT-PMP names only the port. `address` comes from [`read_address`].
    pub fn read_nat_pmp(&self, packet: &[u8], address: Ipv4Addr) -> Answer<Granted> {
        let (result, epoch, mut rest) = open_nat_pmp(packet, MAP)?;
        let [port, outside] = [take(&mut rest)?, take(&mut rest)?].map(u16::from_be_bytes);
        let lifetime = u32::from_be_bytes(take(&mut rest)?);
        if port != self.port || !rest.is_empty() {
            return None;
        }
        Some(result.map(|()| Granted {
            epoch,
            outside: SocketAddrV4::new(address, outside),
            lifetime,
        }))
    }
}

/// The answer to [`ADDRESS_REQUEST`]: the epoch, and the address.
pub(super) fn read_address(packet: &[u8]) -> Answer<(u32, Ipv4Addr)> {
    let (result, epoch, mut rest) = open_nat_pmp(packet, 0)?;
    let address: [u8; 4] = take(&mut rest)?;
    rest.is_empty()
        .then(|| result.map(|()| (epoch, address.into())))
}

/// How it went, the epoch, and what follows.
fn open_nat_pmp(packet: &[u8], asked: u8) -> Option<(Result<(), Refused>, u32, &[u8])> {
    let mut rest = packet;
    let [version, kind] = take(&mut rest)?;
    let result = match u16::from_be_bytes(take(&mut rest)?) {
        0 => Ok(()),
        code => Err(Refused::NatPmp(code)),
    };
    let epoch = u32::from_be_bytes(take(&mut rest)?);
    ((version, kind) == (NAT_PMP, ANSWER | asked)).then_some((result, epoch, rest))
}

fn take<const N: usize>(rest: &mut &[u8]) -> Option<[u8; N]> {
    rest.split_off(..N)?.try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const WISH: Wish = Wish {
        own: Ipv4Addr::new(192, 168, 1, 20),
        port: 0xa028, // 41000
        nonce: *b"twelve bytes",
        outside: SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0xa028),
    };
    const GRANTED: Granted = Granted {
        epoch: 0x0102_0304,
        outside: SocketAddrV4::new(Ipv4Addr::new(203, 0, 113, 2), 0xb0b1),
        lifetime: 7200,
    };

    /// As the pictures in the RFCs say, byte by byte.
    fn pcp_answer() -> Vec<u8> {
        let mut answer = vec![2, 0x81, 0, 0, 0, 0, 0x1c, 0x20, 1, 2, 3, 4];
        answer.extend([0; 12]);
        answer.extend(*b"twelve bytes");
        answer.extend([17, 0, 0, 0, 0xa0, 0x28, 0xb0, 0xb1]);
        answer.extend([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, 203, 0, 113, 2]);
        assert_eq!(answer.len(), 60);
        answer
    }

    const NAT_PMP_ANSWER: [u8; 16] = [
        0, 0x81, 0, 0, 1, 2, 3, 4, 0xa0, 0x28, 0xb0, 0xb1, 0, 0, 0x1c, 0x20,
    ];
    const ADDRESS_ANSWER: [u8; 12] = [0, 0x80, 0, 0, 1, 2, 3, 4, 203, 0, 113, 2];

    fn with(bytes: &[u8], at: usize, byte: u8) -> Vec<u8> {
        let mut changed = bytes.to_vec();
        changed[at] = byte;
        changed
    }

    fn read_nat_pmp(packet: &[u8]) -> Answer<Granted> {
        WISH.read_nat_pmp(packet, *GRANTED.outside.ip())
    }

    #[test]
    fn questions_look_as_the_rfcs_say() {
        let mut pcp = vec![2, 1, 0, 0, 0, 0, 0x1c, 0x20];
        pcp.extend([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, 192, 168, 1, 20]);
        pcp.extend(*b"twelve bytes");
        pcp.extend([17, 0, 0, 0, 0xa0, 0x28, 0xa0, 0x28]);
        pcp.extend([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, 0, 0, 0, 0]);
        assert_eq!(pcp.len(), 60);
        assert_eq!(WISH.pcp(7200), pcp);
        assert_eq!(
            WISH.nat_pmp(7200),
            [0, 1, 0, 0, 0xa0, 0x28, 0xa0, 0x28, 0, 0, 0x1c, 0x20]
        );

        // The next time it asks for what it has, and at the end for nothing.
        let again = Wish {
            outside: GRANTED.outside,
            ..WISH
        };
        assert_eq!(again.pcp(7200)[42..], pcp_answer()[42..]);
        assert_eq!(again.nat_pmp(7200)[6..8], [0xb0, 0xb1]);
        let end = again.pcp(0);
        assert_eq!((&end[4..8], &end[42..44]), (&[0; 4][..], &[0; 2][..]));
        assert_eq!(end[56..], [0; 4]);
        assert_eq!(again.nat_pmp(0), [0, 1, 0, 0, 0xa0, 0x28, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn answers_are_read_as_the_rfcs_say() {
        assert_eq!(WISH.read_pcp(&pcp_answer()), Some(Ok(GRANTED)));
        let with_an_option = [&pcp_answer()[..], &[3, 0, 0, 4, 1, 2, 3, 4]].concat();
        assert_eq!(WISH.read_pcp(&with_an_option), Some(Ok(GRANTED)));
        assert_eq!(read_nat_pmp(&NAT_PMP_ANSWER), Some(Ok(GRANTED)));
        let address = (GRANTED.epoch, *GRANTED.outside.ip());
        assert_eq!(read_address(&ADDRESS_ANSWER), Some(Ok(address)));

        let refused = with(&pcp_answer(), 3, 2);
        assert_eq!(WISH.read_pcp(&refused), Some(Err(Refused::Pcp(2))));
        let refused = with(&NAT_PMP_ANSWER, 3, 2);
        assert_eq!(read_nat_pmp(&refused), Some(Err(Refused::NatPmp(2))));
        let refused = with(&ADDRESS_ANSWER, 3, 3);
        assert_eq!(read_address(&refused), Some(Err(Refused::NatPmp(3))));
    }

    #[test]
    fn another_version_is_recognised() {
        let old_router = [0, 0, 0, 1, 1, 2, 3, 4];
        let other_pcp = [1, 0x81, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0];
        for answer in [&old_router[..], &other_pcp] {
            assert_eq!(WISH.read_pcp(answer), Some(Err(Refused::Version)));
        }
    }

    #[test]
    fn what_is_not_for_us_is_no_answer() {
        let good = pcp_answer();
        // Each of these alone: a question, another kind, nonce, protocol, port, and an IPv6
        // address.
        for (at, byte) in [
            (1, 1),
            (1, 0x82),
            (24, 0),
            (35, 0),
            (36, 6),
            (41, 0),
            (44, 1),
        ] {
            assert_eq!(WISH.read_pcp(&with(&good, at, byte)), None, "byte {at}");
        }
        for (at, byte) in [(0, 2), (1, 1), (1, 0x80), (1, 0x82), (9, 0)] {
            assert_eq!(read_nat_pmp(&with(&NAT_PMP_ANSWER, at, byte)), None);
        }
        for (at, byte) in [(0, 2), (1, 0), (1, 0x81)] {
            assert_eq!(read_address(&with(&ADDRESS_ANSWER, at, byte)), None);
        }
    }

    #[test]
    fn only_whole_messages_count() {
        let longer = |bytes: &[u8]| [bytes, &[0]].concat();
        let good = pcp_answer();
        for length in 0..good.len() {
            assert_eq!(WISH.read_pcp(&good[..length]), None, "{length}");
        }
        assert_eq!(WISH.read_pcp(&longer(&good)), None);
        let mut too_long = good;
        too_long.resize(LONGEST + 4, 0);
        assert_eq!(WISH.read_pcp(&too_long), None);
        for length in 0..NAT_PMP_ANSWER.len() {
            assert_eq!(read_nat_pmp(&NAT_PMP_ANSWER[..length]), None, "{length}");
        }
        assert_eq!(read_nat_pmp(&longer(&NAT_PMP_ANSWER)), None);
        for length in 0..ADDRESS_ANSWER.len() {
            assert_eq!(read_address(&ADDRESS_ANSWER[..length]), None, "{length}");
        }
        assert_eq!(read_address(&longer(&ADDRESS_ANSWER)), None);
    }

    /// Whatever somebody sends, it is read without a panic.
    #[test]
    fn rubbish_does_no_harm() {
        // Always the same numbers, so that a failure can be repeated.
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut random = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let examples = [pcp_answer(), NAT_PMP_ANSWER.into(), ADDRESS_ANSWER.into()];
        for round in 0..20_000 {
            let packet: Vec<u8> = if round % 2 == 0 {
                let length = random() as usize % 80;
                (0..length).map(|_| random() as u8).collect()
            } else {
                // Nearly right goes deeper.
                let mut packet = examples[random() as usize % examples.len()].clone();
                for _ in 0..1 + random() % 3 {
                    let at = random() as usize % packet.len();
                    packet[at] = random() as u8;
                }
                packet.truncate(packet.len() + 8 - random() as usize % 16);
                packet
            };
            let _ = WISH.read_pcp(&packet);
            let _ = read_nat_pmp(&packet);
            let _ = read_address(&packet);
        }
    }
}
