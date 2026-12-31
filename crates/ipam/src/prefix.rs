use ipnet::Ipv4Net;
use std::{fmt, net::Ipv4Addr, str::FromStr};

/// An IPv4 block that is safe to use as a pool or a route: it is not
/// broader than /8, and it is written with its first address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Prefix(Ipv4Net);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrefixError {
    /// Not of the form `a.b.c.d/n`.
    Malformed(String),
    /// Broader than any private network. `/0` is the whole Internet, and so are
    /// two `/1` halves together. MeshNet never takes that over.
    TooBroad(Ipv4Net),
    /// `192.168.10.7/24`: one machine, or its whole block? We don't guess.
    HostBitsSet {
        given: Ipv4Net,
        did_you_mean: Ipv4Net,
    },
}

/// `10.0.0.0/8` is the largest private block (RFC 1918).
const BROADEST: u8 = 8;

impl Prefix {
    pub fn new(net: Ipv4Net) -> Result<Self, PrefixError> {
        if net.prefix_len() < BROADEST {
            Err(PrefixError::TooBroad(net))
        } else if net.addr() != net.network() {
            Err(PrefixError::HostBitsSet {
                given: net,
                did_you_mean: net.trunc(),
            })
        } else {
            Ok(Self(net))
        }
    }

    /// Reads what a person writes about machines: `192.168.10.50` is one of them,
    /// `192.168.10.0/24` a block.
    pub fn of_machines(text: &str) -> Result<Self, PrefixError> {
        match text.parse::<Ipv4Addr>() {
            Ok(address) => Self::new(address.into()),
            Err(_) => text.parse(),
        }
    }

    pub fn net(self) -> Ipv4Net {
        self.0
    }

    pub fn contains(self, address: Ipv4Addr) -> bool {
        self.0.contains(&address)
    }

    /// Whether these addresses are for single machines on a network. Loopback means "this
    /// same computer", link-local "this same cable", and from 224 up there are no single
    /// machines.
    pub fn is_for_machines(self) -> bool {
        let first = self.0.network();
        // No prefix is broader than /8, so the first number is the same for all addresses.
        !matches!(first.octets()[0], 0 | 127 | 224..)
            && !self.contains(Ipv4Addr::new(169, 254, 0, 0))
            && !first.is_link_local()
    }

    /// Whether nobody on the internet has any of these addresses (RFC 1918).
    pub fn is_private(self) -> bool {
        self.0.network().is_private() && self.0.broadcast().is_private()
    }

    /// Whether any address is in both.
    pub fn overlaps(self, other: Self) -> bool {
        self.0.contains(&other.0) || other.0.contains(&self.0)
    }
}

impl FromStr for Prefix {
    type Err = PrefixError;

    fn from_str(text: &str) -> Result<Self, PrefixError> {
        let net = text
            .parse()
            .map_err(|_| PrefixError::Malformed(text.to_owned()))?;
        Self::new(net)
    }
}

impl fmt::Display for Prefix {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl fmt::Display for PrefixError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed(text) => write!(f, "{text:?} is not an IPv4 block like 10.0.0.0/24"),
            Self::TooBroad(net) => write!(
                f,
                "{net} is broader than /{BROADEST}, the largest private network"
            ),
            Self::HostBitsSet {
                given,
                did_you_mean,
            } => write!(
                f,
                "{given} is an address inside a block, did you mean {did_you_mean}?"
            ),
        }
    }
}

impl std::error::Error for PrefixError {}
