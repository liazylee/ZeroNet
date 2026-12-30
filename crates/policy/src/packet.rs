use std::{fmt, net::Ipv4Addr};

/// What the policy needs to know about one IPv4 packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Packet {
    pub source: Ipv4Addr,
    pub destination: Ipv4Addr,
    pub transport: Transport,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Transport {
    Tcp {
        source: u16,
        destination: u16,
        /// SYN without ACK: asks for a new connection, whatever other flags are set. So it
        /// answers nothing, and only a rule can permit it.
        opens: bool,
    },
    Udp {
        source: u16,
        destination: u16,
    },
    PingRequest {
        id: u16,
    },
    PingReply {
        id: u16,
    },
    OtherIcmp {
        kind: u8,
    },
    /// A later piece of a split packet. Only the first piece carries ports, so
    /// these are unknown here.
    LaterFragment {
        protocol: u8,
    },
    Other {
        protocol: u8,
    },
}

/// The bytes are not an IPv4 packet we are willing to judge. Drop it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseError {
    Truncated,
    NotIpv4,
    BadLength,
    /// IP options can redirect a packet past the address we checked ("source
    /// routing"), and normal traffic has none.
    HasOptions,
}

pub(crate) const ICMP: u8 = 1;
pub(crate) const TCP: u8 = 6;
pub(crate) const UDP: u8 = 17;

const SYN: u8 = 0x02;
const ACK: u8 = 0x10;

impl Packet {
    /// Reads the headers. Never panics, whatever the bytes. Checksums are left
    /// to the receiving system.
    pub fn parse(bytes: &[u8]) -> Result<Self, ParseError> {
        let first = *bytes.first().ok_or(ParseError::Truncated)?;
        if first >> 4 != 4 {
            return Err(ParseError::NotIpv4);
        }
        let (header, rest) = bytes
            .split_first_chunk::<20>()
            .ok_or(ParseError::Truncated)?;
        match first & 0x0F {
            0..5 => return Err(ParseError::BadLength),
            5 => {}
            _ => return Err(ParseError::HasOptions),
        }
        let total = usize::from(u16::from_be_bytes([header[2], header[3]]));
        let body_length = total.checked_sub(20).ok_or(ParseError::BadLength)?;
        // Bytes past the stated length are padding, not part of the packet.
        let body = rest.get(..body_length).ok_or(ParseError::Truncated)?;

        let protocol = header[9];
        let fragment_offset = u16::from_be_bytes([header[6], header[7]]) & 0x1FFF;
        let transport = if fragment_offset != 0 {
            Transport::LaterFragment { protocol }
        } else {
            Transport::parse(protocol, body)?
        };
        Ok(Self {
            source: Ipv4Addr::new(header[12], header[13], header[14], header[15]),
            destination: Ipv4Addr::new(header[16], header[17], header[18], header[19]),
            transport,
        })
    }

    /// What all packets of one sender in one conversation have in common.
    pub(crate) fn as_request(mut self) -> Self {
        if let Transport::Tcp { opens, .. } = &mut self.transport {
            *opens = false;
        }
        self
    }

    /// The request, as [`as_request`](Self::as_request) gives it, that this packet would
    /// be the answer to, if it can be one.
    pub(crate) fn answered_request(&self) -> Option<Self> {
        let transport = match self.transport {
            Transport::Tcp {
                source,
                destination,
                opens: false,
            } => Transport::Tcp {
                source: destination,
                destination: source,
                opens: false,
            },
            Transport::Udp {
                source,
                destination,
            } => Transport::Udp {
                source: destination,
                destination: source,
            },
            Transport::PingReply { id } => Transport::PingRequest { id },
            _ => return None,
        };
        Some(Self {
            source: self.destination,
            destination: self.source,
            transport,
        })
    }
}

impl Transport {
    fn parse(protocol: u8, body: &[u8]) -> Result<Self, ParseError> {
        // Demand the whole fixed header, so that no part of it can arrive
        // later in a fragment we would not look at.
        let header_length = match protocol {
            TCP => 20,
            UDP | ICMP => 8,
            _ => return Ok(Self::Other { protocol }),
        };
        let header = body.get(..header_length).ok_or(ParseError::Truncated)?;
        let word = |at: usize| u16::from_be_bytes([header[at], header[at + 1]]);
        Ok(match (protocol, header[0]) {
            (TCP, _) => Self::Tcp {
                source: word(0),
                destination: word(2),
                opens: header[13] & (SYN | ACK) == SYN,
            },
            (UDP, _) => Self::Udp {
                source: word(0),
                destination: word(2),
            },
            (_, 8) => Self::PingRequest { id: word(4) },
            (_, 0) => Self::PingReply { id: word(4) },
            (_, kind) => Self::OtherIcmp { kind },
        })
    }
}

impl fmt::Display for Packet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (from, to) = (self.source, self.destination);
        match self.transport {
            Transport::Tcp {
                source,
                destination,
                ..
            } => write!(f, "TCP {from}:{source} -> {to}:{destination}"),
            Transport::Udp {
                source,
                destination,
            } => write!(f, "UDP {from}:{source} -> {to}:{destination}"),
            Transport::PingRequest { .. } => write!(f, "ping {from} -> {to}"),
            Transport::PingReply { .. } => write!(f, "ping reply {from} -> {to}"),
            Transport::OtherIcmp { kind } => write!(f, "ICMP type {kind} {from} -> {to}"),
            Transport::LaterFragment { protocol } => {
                write!(f, "later fragment (protocol {protocol}) {from} -> {to}")
            }
            Transport::Other { protocol } => write!(f, "protocol {protocol} {from} -> {to}"),
        }
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Truncated => "packet is cut short",
            Self::NotIpv4 => "not an IPv4 packet",
            Self::BadLength => "impossible length field",
            Self::HasOptions => "IP options are not accepted",
        })
    }
}

impl std::error::Error for ParseError {}
