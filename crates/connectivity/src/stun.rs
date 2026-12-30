//! The one STUN question we need: "what address do you see me coming from?"
//!
//! This is the Binding request/response subset of RFC 8489. Left out: STUN's
//! own authentication, FINGERPRINT checking, error responses, TCP and TLS. A
//! STUN answer is only ever a hint: it can suggest an address to try, but only
//! an authenticated [probe](crate::probe) can prove that the address works.

use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    time::Duration,
};

use tokio::net::UdpSocket;

/// Fixed value at bytes 4 to 7 of every STUN message.
pub const MAGIC_COOKIE: [u8; 4] = [0x21, 0x12, 0xa4, 0x42];

pub type TransactionId = [u8; 12];

const HEADER_LEN: usize = 20;
const BINDING_REQUEST: u16 = 0x0001;
const BINDING_SUCCESS: u16 = 0x0101;
const XOR_MAPPED_ADDRESS: u16 = 0x0020;
const FAMILY_IPV4: u8 = 1;
const FAMILY_IPV6: u8 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Message {
    BindingRequest {
        transaction: TransactionId,
    },
    BindingSuccess {
        transaction: TransactionId,
        mapped: SocketAddr,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseError {
    /// Not STUN at all, or its lengths do not add up.
    Malformed,
    /// Valid STUN, but not one of the two messages we speak.
    Unsupported,
    /// The sender says we must understand this attribute, and we do not.
    UnknownRequiredAttribute(u16),
    /// A success response that does not contain the answer.
    NoMappedAddress,
}

/// Cheap test used to sort packets arriving on the shared socket. The first
/// byte cannot be used: a STUN response and a WireGuard handshake both start
/// with 0x01.
pub fn looks_like_stun(packet: &[u8]) -> bool {
    packet.len() >= HEADER_LEN && packet[0] & 0xc0 == 0 && packet[4..8] == MAGIC_COOKIE
}

impl Message {
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Self::BindingRequest { transaction } => header(BINDING_REQUEST, 0, transaction),
            Self::BindingSuccess {
                transaction,
                mapped,
            } => {
                let mut value = vec![0];
                match mapped.ip() {
                    IpAddr::V4(ip) => {
                        value.push(FAMILY_IPV4);
                        value.extend(xor_port(mapped.port()).to_be_bytes());
                        value.extend(xor_address(ip.octets(), transaction));
                    }
                    IpAddr::V6(ip) => {
                        value.push(FAMILY_IPV6);
                        value.extend(xor_port(mapped.port()).to_be_bytes());
                        value.extend(xor_address(ip.octets(), transaction));
                    }
                }
                let value_len = value.len() as u16;
                let mut message = header(BINDING_SUCCESS, 4 + value_len, transaction);
                message.extend(XOR_MAPPED_ADDRESS.to_be_bytes());
                message.extend(value_len.to_be_bytes());
                message.extend(value);
                message
            }
        }
    }

    pub fn parse(packet: &[u8]) -> Result<Self, ParseError> {
        if !looks_like_stun(packet) {
            return Err(ParseError::Malformed);
        }
        let (header, body) = packet.split_at(HEADER_LEN);
        let transaction: TransactionId = header[8..].try_into().expect("20-byte header");
        if usize::from(read_u16(header, 2)) != body.len() || !body.len().is_multiple_of(4) {
            return Err(ParseError::Malformed);
        }

        let mut mapped = None;
        for attribute in Attributes(body) {
            let (kind, value) = attribute?;
            match kind {
                XOR_MAPPED_ADDRESS if mapped.is_none() => {
                    mapped = Some(parse_xor_address(value, &transaction)?);
                }
                // Known attributes that this subset ignores, such as
                // MESSAGE-INTEGRITY, and everything marked as optional.
                0x0001
                | 0x0006
                | 0x0008
                | 0x0009
                | 0x0014..=0x0015
                | 0x001c..=0x0020
                | 0x8000.. => {}
                unknown => return Err(ParseError::UnknownRequiredAttribute(unknown)),
            }
        }

        match read_u16(header, 0) {
            BINDING_REQUEST => Ok(Self::BindingRequest { transaction }),
            BINDING_SUCCESS => mapped
                .map(|mapped| Self::BindingSuccess {
                    transaction,
                    mapped,
                })
                .ok_or(ParseError::NoMappedAddress),
            _ => Err(ParseError::Unsupported),
        }
    }
}

/// An IPv6 socket on "any address" may serve IPv4 too, and then calls 192.0.2.1
/// `::ffff:192.0.2.1`. Everybody else knows only the plain name.
pub(crate) fn plain(address: SocketAddr) -> SocketAddr {
    match address.ip().to_canonical() {
        ip @ IpAddr::V4(_) => (ip, address.port()).into(),
        // As it was: it may say which network card leads there.
        IpAddr::V6(_) => address,
    }
}

/// Answers Binding requests forever. Anything else is dropped without a reply.
pub async fn serve(socket: UdpSocket) -> ! {
    let mut buffer = [0; 1500];
    loop {
        // One bad datagram, or Windows reporting that an earlier reply bounced,
        // must not stop the server.
        let Ok((len, from)) = socket.recv_from(&mut buffer).await else {
            tokio::time::sleep(Duration::from_millis(1)).await;
            continue;
        };
        if let Ok(Message::BindingRequest { transaction }) = Message::parse(&buffer[..len]) {
            let reply = Message::BindingSuccess {
                transaction,
                mapped: plain(from),
            };
            let _ = socket.send_to(&reply.encode(), from).await;
        }
    }
}

fn header(kind: u16, body_len: u16, transaction: &TransactionId) -> Vec<u8> {
    let mut message = Vec::with_capacity(HEADER_LEN + usize::from(body_len));
    message.extend(kind.to_be_bytes());
    message.extend(body_len.to_be_bytes());
    message.extend(MAGIC_COOKIE);
    message.extend(transaction);
    message
}

/// Walks type-length-value attributes, each padded to a multiple of 4 bytes.
struct Attributes<'a>(&'a [u8]);

impl<'a> Iterator for Attributes<'a> {
    type Item = Result<(u16, &'a [u8]), ParseError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.0.is_empty() {
            return None;
        }
        // Clearing the slice on error guarantees the walk ends.
        let rest = std::mem::take(&mut self.0);
        if rest.len() < 4 {
            return Some(Err(ParseError::Malformed));
        }
        let len = usize::from(read_u16(rest, 2));
        let (Some(value), Some(next)) = (
            rest.get(4..4 + len),
            rest.get(4 + len.next_multiple_of(4)..),
        ) else {
            return Some(Err(ParseError::Malformed));
        };
        self.0 = next;
        Some(Ok((read_u16(rest, 0), value)))
    }
}

fn parse_xor_address(value: &[u8], transaction: &TransactionId) -> Result<SocketAddr, ParseError> {
    let (&[_, family, port_high, port_low], address) =
        value.split_first_chunk().ok_or(ParseError::Malformed)?;
    let malformed = |_| ParseError::Malformed;
    let ip = match family {
        FAMILY_IPV4 => {
            let bytes: [u8; 4] = address.try_into().map_err(malformed)?;
            Ipv4Addr::from(xor_address(bytes, transaction)).into()
        }
        FAMILY_IPV6 => {
            let bytes: [u8; 16] = address.try_into().map_err(malformed)?;
            Ipv6Addr::from(xor_address(bytes, transaction)).into()
        }
        _ => return Err(ParseError::Malformed),
    };
    Ok(SocketAddr::new(
        ip,
        xor_port(u16::from_be_bytes([port_high, port_low])),
    ))
}

/// The address is scrambled because some routers rewrite anything in a packet
/// that looks like one of their own addresses. XOR is its own inverse, so the
/// same function encodes and decodes.
fn xor_address<const N: usize>(mut address: [u8; N], transaction: &TransactionId) -> [u8; N] {
    for (byte, mask) in address
        .iter_mut()
        .zip(MAGIC_COOKIE.iter().chain(transaction))
    {
        *byte ^= mask;
    }
    address
}

fn xor_port(port: u16) -> u16 {
    port ^ u16::from_be_bytes([MAGIC_COOKIE[0], MAGIC_COOKIE[1]])
}

fn read_u16(bytes: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([bytes[at], bytes[at + 1]])
}

#[cfg(test)]
mod tests {
    use super::*;

    const RFC_TRANSACTION: TransactionId = *b"\xb7\xe7\xa7\x01\xbc\x34\xd6\x86\xfa\x87\xdf\xae";

    /// RFC 5769 section 2.2.
    const RFC_IPV4: &[u8] = b"\x01\x01\x00\x3c\x21\x12\xa4\x42\
        \xb7\xe7\xa7\x01\xbc\x34\xd6\x86\xfa\x87\xdf\xae\
        \x80\x22\x00\x0btest vector\x20\
        \x00\x20\x00\x08\x00\x01\xa1\x47\xe1\x12\xa6\x43\
        \x00\x08\x00\x14\x2b\x91\xf5\x99\xfd\x9e\x90\xc3\x8c\x74\
        \x89\xf9\x2a\xf9\xba\x53\xf0\x6b\xe7\xd7\
        \x80\x28\x00\x04\xc0\x7d\x4c\x96";

    /// RFC 5769 section 2.3.
    const RFC_IPV6: &[u8] = b"\x01\x01\x00\x48\x21\x12\xa4\x42\
        \xb7\xe7\xa7\x01\xbc\x34\xd6\x86\xfa\x87\xdf\xae\
        \x80\x22\x00\x0btest vector\x20\
        \x00\x20\x00\x14\x00\x02\xa1\x47\x01\x13\xa9\xfa\
        \xa5\xd3\xf1\x79\xbc\x25\xf4\xb5\xbe\xd2\xb9\xd9\
        \x00\x08\x00\x14\xa3\x82\x95\x4e\x4b\xe6\x7b\xf1\x17\x84\
        \xc9\x7c\x82\x92\xc2\x75\xbf\xe3\xed\x41\
        \x80\x28\x00\x04\xc8\xfb\x0b\x4c";

    #[test]
    fn reads_the_rfc_5769_sample_responses() {
        for (packet, address) in [
            (RFC_IPV4, "192.0.2.1:32853"),
            (RFC_IPV6, "[2001:db8:1234:5678:11:2233:4455:6677]:32853"),
        ] {
            let mapped = address.parse().unwrap();
            assert_eq!(
                Message::parse(packet),
                Ok(Message::BindingSuccess {
                    transaction: RFC_TRANSACTION,
                    mapped
                })
            );
        }
    }

    #[test]
    fn encoding_then_parsing_gives_the_same_message() {
        for message in [
            Message::BindingRequest {
                transaction: [7; 12],
            },
            Message::BindingSuccess {
                transaction: [8; 12],
                mapped: "203.0.113.9:4500".parse().unwrap(),
            },
            Message::BindingSuccess {
                transaction: [9; 12],
                mapped: "[2001:db8::1]:1".parse().unwrap(),
            },
        ] {
            assert_eq!(Message::parse(&message.encode()), Ok(message));
        }
    }

    #[test]
    fn malformed_input_is_an_error_and_never_a_panic() {
        for sample in [RFC_IPV4, RFC_IPV6] {
            for len in 0..sample.len() {
                assert_eq!(Message::parse(&sample[..len]), Err(ParseError::Malformed));
            }
            // Every possible value of every single byte: must not panic.
            for index in 0..sample.len() {
                for value in 0..=255 {
                    let mut packet = sample.to_vec();
                    packet[index] = value;
                    let _ = Message::parse(&packet);
                }
            }
        }
        // Random attribute soup behind a valid header.
        for _ in 0..20_000 {
            let body: [u8; 32] = crate::random();
            let mut packet = header(BINDING_SUCCESS, 32, &[0; 12]);
            packet.extend(body);
            let _ = Message::parse(&packet);
        }
    }

    #[test]
    fn unknown_attributes_follow_the_rfc_rule() {
        let with_attribute = |kind: u16| {
            let mut packet = header(BINDING_REQUEST, 4, &[0; 12]);
            packet.extend(kind.to_be_bytes());
            packet.extend([0, 0]);
            Message::parse(&packet)
        };
        assert!(with_attribute(0xffff).is_ok(), "optional: ignored");
        assert_eq!(
            with_attribute(0x7fff),
            Err(ParseError::UnknownRequiredAttribute(0x7fff))
        );
    }

    #[test]
    fn a_wireguard_handshake_is_not_stun_although_both_start_with_1() {
        let mut handshake = [0u8; 148];
        handshake[0] = 1;
        assert_eq!(RFC_IPV4[0], handshake[0]);
        assert!(!looks_like_stun(&handshake));
        assert!(looks_like_stun(RFC_IPV4));
    }
}
