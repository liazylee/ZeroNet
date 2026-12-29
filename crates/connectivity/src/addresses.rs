//! "Try me here": the list of addresses a device sends its peer over the relay,
//! and the rules for which addresses may be offered or accepted.
//!
//! ```text
//!  0        4   5            37         45      46                   end-32
//!  | "MNP1" | 3 | sender id  | sequence | count | addresses (0 to 8) | tag |
//!
//!  one address:  | 4 | IPv4 (4) | port (2) |   or   | 6 | IPv6 (16) | port (2) |
//! ```
//!
//! The tag works as in [`probe`](crate::probe). Byte 4 is covered by it and
//! differs from ping (1) and pong (2), so one can never pass for the other.

use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket},
    ops::RangeInclusive,
};

use crate::{
    identity::PeerId,
    probe::{MAGIC, ProbeKey, Rejected, TAG_LEN},
};

/// Most addresses in one list.
pub const MAX_ADDRESSES: usize = 8;
const KIND: u8 = 3;
const HEADER_LEN: usize = 46;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddressList {
    pub sender: PeerId,
    /// Drawn from the same ever-growing counter as the sender's pings.
    pub sequence: u64,
    pub addresses: Vec<SocketAddr>,
}

pub fn looks_like_address_list(packet: &[u8]) -> bool {
    packet.starts_with(&MAGIC) && packet.get(4) == Some(&KIND)
}

impl AddressList {
    /// Addresses beyond [`MAX_ADDRESSES`] are left out.
    pub fn seal(&self, key: &ProbeKey, receiver: &PeerId) -> Vec<u8> {
        let count = self.addresses.len().min(MAX_ADDRESSES);
        let mut packet = [
            &MAGIC,
            [KIND].as_slice(),
            &self.sender.0,
            &self.sequence.to_be_bytes(),
            &[count as u8],
        ]
        .concat();
        for address in &self.addresses[..count] {
            match address.ip() {
                IpAddr::V4(ip) => {
                    packet.push(4);
                    packet.extend(ip.octets());
                }
                IpAddr::V6(ip) => {
                    packet.push(6);
                    packet.extend(ip.octets());
                }
            }
            packet.extend(address.port().to_be_bytes());
        }
        packet.extend(key.tag(&packet, receiver));
        packet
    }

    /// Proves the list was made by `peer`, for `local`, by a key holder. Every
    /// byte must be accounted for.
    pub fn open(
        packet: &[u8],
        key: &ProbeKey,
        local: &PeerId,
        peer: &PeerId,
    ) -> Result<Self, Rejected> {
        if !looks_like_address_list(packet) || packet.len() < HEADER_LEN + TAG_LEN {
            return Err(Rejected::Malformed);
        }
        let sender = PeerId(packet[5..37].try_into().expect("32 bytes"));
        if sender != *peer {
            return Err(Rejected::WrongPeer);
        }
        let (signed, tag) = packet.split_at(packet.len() - TAG_LEN);
        key.check(signed, local, tag)?;

        let count = usize::from(signed[45]);
        let mut rest = &signed[HEADER_LEN..];
        if count > MAX_ADDRESSES {
            return Err(Rejected::Malformed);
        }
        let addresses = (0..count)
            .map(|_| take_address(&mut rest))
            .collect::<Option<_>>()
            .filter(|_| rest.is_empty())
            .ok_or(Rejected::Malformed)?;
        Ok(Self {
            sender,
            sequence: u64::from_be_bytes(signed[37..45].try_into().expect("8 bytes")),
            addresses,
        })
    }
}

fn take_address(rest: &mut &[u8]) -> Option<SocketAddr> {
    let ip: IpAddr = match rest.split_off_first()? {
        4 => take::<4>(rest)?.into(),
        6 => take::<16>(rest)?.into(),
        _ => return None,
    };
    Some((ip, u16::from_be_bytes(take(rest)?)).into())
}

fn take<const N: usize>(rest: &mut &[u8]) -> Option<[u8; N]> {
    rest.split_off(..N)?.try_into().ok()
}

/// Which addresses may be offered to peers, or accepted from them.
pub(crate) struct AddressRules {
    /// What our socket is bound to.
    pub bound: SocketAddr,
    pub exclude: Vec<RangeInclusive<IpAddr>>,
}

impl AddressRules {
    pub fn excludes(&self, ip: IpAddr) -> bool {
        let ip = ip.to_canonical();
        self.exclude.iter().any(|range| range.contains(&ip))
    }

    /// Whether one device on a network could be at this address, and our socket
    /// could send there.
    pub fn allow(&self, address: SocketAddr) -> bool {
        let ip = address.ip();
        if address.port() == 0 || ip.is_ipv4() != self.bound.is_ipv4() || self.excludes(ip) {
            return false;
        }
        // "This same computer" is only meant when we ourselves are bound to it,
        // as in tests. Otherwise a peer could aim us at our own local services.
        if self.bound.ip().is_loopback() || ip.is_loopback() {
            return self.bound.ip().is_loopback() && ip.is_loopback();
        }
        match ip {
            // 0.x is "this network"; from 224 up is multicast, reserved, broadcast.
            IpAddr::V4(ip) => (1..224).contains(&ip.octets()[0]) && !ip.is_link_local(),
            IpAddr::V6(ip) => {
                !ip.is_unspecified()
                    && !ip.is_multicast()
                    && !ip.is_unicast_link_local()
                    && ip.to_ipv4_mapped().is_none()
            }
        }
    }

    /// The addresses to offer: what the outside sees first, then our own.
    /// `servers` are only used to find out which network card leads to them.
    pub fn offer(
        &self,
        observed: Option<SocketAddr>,
        servers: impl IntoIterator<Item = SocketAddr>,
    ) -> Vec<SocketAddr> {
        let local: Vec<_> = if self.bound.ip().is_unspecified() {
            servers.into_iter().filter_map(local_ip_towards).collect()
        } else {
            vec![self.bound.ip()]
        };
        let local = local
            .into_iter()
            .map(|ip| SocketAddr::new(ip, self.bound.port()));
        let mut offer = Vec::new();
        for address in observed.into_iter().chain(local) {
            if self.allow(address) && !offer.contains(&address) {
                offer.push(address);
            }
        }
        offer
    }
}

/// Our own address on the network card that leads to `target`. Connecting a UDP
/// socket sends nothing: the system only looks up the way and picks the source.
fn local_ip_towards(target: SocketAddr) -> Option<IpAddr> {
    let any: IpAddr = match target {
        SocketAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
        SocketAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
    };
    let socket = UdpSocket::bind((any, 0)).ok()?;
    socket.connect(target).ok()?;
    Some(socket.local_addr().ok()?.ip())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probe::{Kind, Probe};

    const ALICE: PeerId = PeerId([1; 32]);
    const BOB: PeerId = PeerId([2; 32]);

    fn key() -> ProbeKey {
        ProbeKey::from_bytes([9; 32])
    }

    fn list(addresses: &[&str]) -> AddressList {
        AddressList {
            sender: ALICE,
            sequence: 4,
            addresses: addresses.iter().map(|text| text.parse().unwrap()).collect(),
        }
    }

    fn open(packet: &[u8]) -> Result<AddressList, Rejected> {
        AddressList::open(packet, &key(), &BOB, &ALICE)
    }

    /// Signs any bytes correctly, as a misbehaving peer could.
    fn signed(body: &[u8]) -> Vec<u8> {
        [body, &key().tag(body, &BOB)].concat()
    }

    #[test]
    fn opens_only_unaltered_and_for_the_right_key_and_people() {
        let list = list(&["203.0.113.2:4000", "[2001:db8::1]:5"]);
        let packet = list.seal(&key(), &BOB);
        assert_eq!(open(&packet), Ok(list));

        let wrong_key = ProbeKey::from_bytes([8; 32]);
        for (key, local, peer, expected) in [
            (&wrong_key, BOB, ALICE, Rejected::BadTag),
            (&key(), PeerId([5; 32]), ALICE, Rejected::BadTag),
            // Alice's own list reflected back to her.
            (&key(), ALICE, BOB, Rejected::WrongPeer),
        ] {
            assert_eq!(
                AddressList::open(&packet, key, &local, &peer),
                Err(expected)
            );
        }
        for bit in 0..packet.len() * 8 {
            let mut altered = packet.clone();
            altered[bit / 8] ^= 1 << (bit % 8);
            assert!(open(&altered).is_err(), "bit {bit}");
        }
        for len in 0..packet.len() {
            assert!(open(&packet[..len]).is_err(), "length {len}");
        }
    }

    #[test]
    fn a_correct_signature_does_not_excuse_a_wrong_shape() {
        let full = list(&["192.0.2.1:1"; MAX_ADDRESSES]).seal(&key(), &BOB);
        assert_eq!(open(&full).unwrap().addresses.len(), MAX_ADDRESSES);
        let body = &full[..full.len() - TAG_LEN];
        assert_eq!(open(&signed(body)), open(&full), "the helper signs well");

        let change = |index: usize, value: u8| {
            let mut body = body.to_vec();
            body[index] = value;
            signed(&body)
        };
        let ninth = [&body[..45], &[9], &body[46..], &body[46..53]].concat();
        for (what, packet) in [
            ("nine addresses", signed(&ninth)),
            ("count too high", change(45, 255)),
            ("count too low", change(45, 7)),
            ("unknown family", change(46, 5)),
            ("longer family than data", change(95, 6)),
            ("bytes left over", signed(&[body, &[0]].concat())),
            ("cut short", signed(&body[..body.len() - 1])),
            ("no count", signed(&body[..45])),
        ] {
            assert_eq!(open(&packet), Err(Rejected::Malformed), "{what}");
        }
        let too_many = list(&["192.0.2.1:1"; 100]).seal(&key(), &BOB);
        assert_eq!(too_many.len(), full.len(), "never sends more than allowed");
    }

    #[test]
    fn lists_and_probes_cannot_pass_for_each_other() {
        let ping = Probe {
            kind: Kind::Ping,
            sender: ALICE,
            transaction: [0; 12],
            sequence: 4,
        };
        let mut ping = ping.seal(&key(), &BOB);
        assert_eq!(open(&ping), Err(Rejected::Malformed));
        ping[4] = KIND;
        assert_eq!(open(&ping), Err(Rejected::BadTag));

        // A key holder signs a list the size of a ping.
        ping.truncate(ping.len() - TAG_LEN);
        assert_eq!(
            Probe::open(&signed(&ping), &key(), &BOB, &ALICE),
            Err(Rejected::Malformed)
        );
    }

    fn rules(bound: &str) -> AddressRules {
        AddressRules {
            bound: bound.parse().unwrap(),
            exclude: vec!["100.64.0.0".parse().unwrap()..="100.127.255.255".parse().unwrap()],
        }
    }

    #[test]
    fn unusable_and_excluded_addresses_are_refused() {
        let allowed = |bound: &str, text: &str| rules(bound).allow(text.parse().unwrap());
        for good in ["203.0.113.2:4000", "192.168.1.5:1", "100.63.255.255:9"] {
            assert!(allowed("0.0.0.0:7", good), "{good}");
            assert!(!allowed("[::]:7", good), "other family: {good}");
            assert!(!allowed("127.0.0.1:7", good), "from loopback: {good}");
        }
        for bad in [
            "203.0.113.2:0",
            "0.0.0.0:4000",
            "0.1.2.3:4000",
            "127.0.0.1:4000",
            "127.8.8.8:4000",
            "169.254.169.254:80",
            "224.0.0.251:5353",
            "240.0.0.1:4000",
            "255.255.255.255:4000",
            "100.64.0.1:4000",
            "100.127.255.255:4000",
            "[2001:db8::1]:4000",
        ] {
            assert!(!allowed("0.0.0.0:7", bad), "{bad}");
        }
        assert!(allowed("[::]:7", "[2001:db8::1]:4000"));
        for bad in [
            "[::]:4000",
            "[::1]:4000",
            "[ff02::1]:4000",
            "[fe80::1]:4000",
            "[::ffff:203.0.113.2]:4000",
        ] {
            assert!(!allowed("[::]:7", bad), "{bad}");
        }
        assert!(allowed("127.0.0.1:7", "127.0.0.1:4000"));
        assert!(rules("[::]:7").excludes("::ffff:100.64.0.1".parse().unwrap()));
    }

    #[test]
    fn offers_the_public_address_then_the_local_one() {
        let offer = |bound: &str, observed: Option<&str>| -> Vec<String> {
            let server = "127.0.0.1:9".parse().unwrap();
            rules(bound)
                .offer(observed.map(|text| text.parse().unwrap()), [server])
                .iter()
                .map(SocketAddr::to_string)
                .collect()
        };
        let public = Some("203.0.113.2:9");
        assert_eq!(offer("10.1.0.2:7", public), ["203.0.113.2:9", "10.1.0.2:7"]);
        assert_eq!(offer("10.1.0.2:7", Some("10.1.0.2:7")), ["10.1.0.2:7"]);
        // The only card found leads to this same computer, so it is no use.
        assert_eq!(offer("0.0.0.0:7", public), ["203.0.113.2:9"]);
        assert_eq!(offer("100.64.0.1:7", None), [""; 0], "our virtual card");
        assert_eq!(
            local_ip_towards("127.0.0.1:9".parse().unwrap()),
            Some(Ipv4Addr::LOCALHOST.into())
        );
    }
}
