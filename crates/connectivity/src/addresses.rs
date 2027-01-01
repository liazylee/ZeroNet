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
    /// What our sockets are bound to, at most one for each family.
    pub bound: Vec<SocketAddr>,
    pub exclude: Vec<RangeInclusive<IpAddr>>,
}

/// What is known about this device's own addresses.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct Known<'a> {
    /// Ours as the STUN server sees it.
    pub observed: Option<SocketAddr>,
    /// Where the router passes everything on to us.
    pub forwarded: Option<SocketAddr>,
    /// On the cards that lead to the internet.
    pub outward: &'a [IpAddr],
    /// On all cards.
    pub cards: &'a [IpAddr],
}

impl AddressRules {
    pub fn excludes(&self, ip: IpAddr) -> bool {
        let ip = ip.to_canonical();
        self.exclude.iter().any(|range| range.contains(&ip))
    }

    fn bound_for(&self, ip: IpAddr) -> Option<SocketAddr> {
        let same_family = |bound: &&SocketAddr| bound.is_ipv4() == ip.is_ipv4();
        self.bound.iter().find(same_family).copied()
    }

    /// Whether we are bound to all addresses of this computer, and not to a certain one.
    pub fn is_open(&self) -> bool {
        self.bound.iter().any(|bound| bound.ip().is_unspecified())
    }

    /// Whether one device on a network could be at this address, and our socket
    /// could send there.
    pub fn allow(&self, address: SocketAddr) -> bool {
        let ip = address.ip();
        let Some(bound) = self.bound_for(ip) else {
            return false;
        };
        if address.port() == 0 || self.excludes(ip) {
            return false;
        }
        // "This same computer" is only meant when we ourselves are bound to it,
        // as in tests. Otherwise a peer could aim us at our own local services.
        if bound.ip().is_loopback() || ip.is_loopback() {
            return bound.ip().is_loopback() && ip.is_loopback();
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

    /// The addresses to offer, the most useful first, because only [`MAX_ADDRESSES`] fit in a
    /// list: what the outside sees, then our own.
    pub fn offer(&self, known: Known) -> Vec<SocketAddr> {
        let own: Vec<IpAddr> = match self.is_open() {
            true => [known.outward, known.cards].concat(),
            false => self.bound.iter().map(SocketAddr::ip).collect(),
        };
        let own = own.into_iter().filter_map(|ip| {
            let port = self.bound_for(ip)?.port();
            Some(SocketAddr::new(ip, port))
        });
        let mut offer = Vec::new();
        let outside = known.observed.into_iter().chain(known.forwarded);
        for address in outside.chain(own) {
            if self.allow(address) && !offer.contains(&address) && offer.len() < MAX_ADDRESSES {
                offer.push(address);
            }
        }
        offer
    }
}

/// Our own address on the network card that leads to `target`. Connecting a UDP
/// socket sends nothing: the system only looks up the way and picks the source.
pub(crate) fn local_ip_towards(target: SocketAddr) -> Option<IpAddr> {
    let any: IpAddr = match target {
        SocketAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
        SocketAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
    };
    let socket = UdpSocket::bind((any, 0)).ok()?;
    socket.connect(target).ok()?;
    Some(socket.local_addr().ok()?.ip())
}

/// Whether this computer has this address at the moment.
pub(crate) fn is_ours(ip: IpAddr) -> bool {
    UdpSocket::bind((ip, 0)).is_ok()
}

/// The IPv6 address that this computer uses towards the internet. Systems have several, and
/// change the one they send from for privacy. Only that one is of use to a peer: its router
/// and ours let in only what fits to something that was sent.
pub(crate) fn ipv6_towards_the_internet() -> Option<IpAddr> {
    // Some address of the internet. Nothing is sent there.
    let anywhere = Ipv6Addr::new(0x2000, 0, 0, 0, 0, 0, 0, 1);
    local_ip_towards((anywhere, 9).into())
}

/// The IPv4 addresses of all cards, without those of no use. One may lead to the peer although
/// the internet is elsewhere: cable and Wi-Fi at the same time, or another VPN that takes
/// everything. Takes milliseconds on Windows.
pub(crate) fn ipv4_of_cards() -> Vec<IpAddr> {
    use getifaddrs::InterfaceFlags;
    let Ok(cards) = getifaddrs::getifaddrs() else {
        return Vec::new();
    };
    let up = cards.filter(|card| card.flags.contains(InterfaceFlags::UP));
    let found = up.filter_map(|card| match card.address.ip_addr()? {
        IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_link_local() => {
            Some((card.flags.contains(InterfaceFlags::RUNNING), ip))
        }
        _ => None,
    });
    in_order(found.collect())
}

/// Each with whether anybody is connected to its card. Always in the same order, as the system
/// may list them in another one each time. The bridges of Docker, WSL and other virtual machines
/// come last: there can be many, and hardly ever does one lead to a peer.
fn in_order(mut found: Vec<(bool, Ipv4Addr)>) -> Vec<IpAddr> {
    let is_bridge = |ip: Ipv4Addr| ip.octets()[0] == 172 && ip.is_private();
    found.sort_by_key(|&(is_connected, ip)| (!is_connected, is_bridge(ip), ip));
    found.dedup();
    found.into_iter().map(|(_, ip)| ip.into()).collect()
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
            bound: bound.split(' ').map(|one| one.parse().unwrap()).collect(),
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
        for good in ["203.0.113.2:4000", "[2001:db8::1]:4000"] {
            assert!(allowed("0.0.0.0:7 [::]:7", good), "{good}");
        }
        assert!(allowed("127.0.0.1:7", "127.0.0.1:4000"));
        assert!(rules("[::]:7").excludes("::ffff:100.64.0.1".parse().unwrap()));
    }

    #[test]
    fn offers_what_the_outside_sees_then_its_own_addresses() {
        let ips = |text: &str| -> Vec<IpAddr> {
            let words = text.split_whitespace();
            words.map(|one| one.parse().unwrap()).collect()
        };
        let offer = |bound: &str, observed: &str, outward: &str, cards: &str| -> String {
            let known = Known {
                observed: observed.parse().ok(),
                forwarded: None,
                outward: &ips(outward),
                cards: &ips(cards),
            };
            let offer = rules(bound).offer(known);
            let offer: Vec<_> = offer.iter().map(SocketAddr::to_string).collect();
            offer.join(" ")
        };
        let public = "203.0.113.2:9";
        // Bound to one address, it has no other.
        let cards = "10.1.0.2 192.168.1.5";
        assert_eq!(
            offer("10.1.0.2:7", public, "10.1.0.2", cards),
            "203.0.113.2:9 10.1.0.2:7"
        );
        assert_eq!(offer("10.1.0.2:7", "10.1.0.2:7", "", ""), "10.1.0.2:7");

        let both = "0.0.0.0:7 [::]:8";
        assert_eq!(
            offer(both, public, "2001:db8::5 10.1.0.2", cards),
            "203.0.113.2:9 [2001:db8::5]:8 10.1.0.2:7 192.168.1.5:7"
        );
        // Our virtual card, this same computer, and a card without a network.
        let useless = "100.64.0.1 127.0.0.1 169.254.7.7";
        assert_eq!(offer(both, "", useless, useless), "");
        assert_eq!(
            offer("0.0.0.0:7", "", "2001:db8::5", "10.1.0.2"),
            "10.1.0.2:7"
        );

        let many: Vec<_> = (1..20).map(|n| format!("192.168.{n}.1")).collect();
        let offer = offer(both, public, "10.1.0.2", &many.join(" "));
        assert_eq!(offer.split(' ').count(), MAX_ADDRESSES);
        assert!(offer.starts_with("203.0.113.2:9 10.1.0.2:7 192.168.1.1:7 "));
    }

    #[test]
    fn many_bridges_do_not_push_a_real_card_off_the_list() {
        let cards = [
            (true, [172, 17, 0, 1]),
            (false, [10, 9, 9, 9]),
            (true, [192, 168, 1, 5]),
            (false, [172, 18, 0, 1]),
            (true, [10, 1, 0, 2]),
            (true, [172, 17, 0, 1]),
        ];
        let order = in_order(cards.map(|(up, ip)| (up, ip.into())).into());
        let expected = [
            [10, 1, 0, 2],
            [192, 168, 1, 5],
            [172, 17, 0, 1],
            [10, 9, 9, 9],
            [172, 18, 0, 1],
        ];
        assert_eq!(order, expected.map(IpAddr::from));
    }

    #[test]
    fn the_system_says_what_our_own_addresses_are() {
        let here = "127.0.0.1:9".parse().unwrap();
        assert_eq!(local_ip_towards(here), Some(Ipv4Addr::LOCALHOST.into()));
        // Whatever it finds, it is ours: a socket can be bound to it.
        for ip in ipv4_of_cards()
            .into_iter()
            .chain(ipv6_towards_the_internet())
        {
            assert!(!ip.is_loopback() && is_ours(ip), "{ip}");
        }
        assert!(!is_ours([192, 0, 2, 1].into()), "only for examples");
    }
}
