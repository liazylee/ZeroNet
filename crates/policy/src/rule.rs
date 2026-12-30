use crate::packet::{ICMP, Packet, TCP, Transport, UDP};
use meshnet_ipam::{DeviceId, NetworkId, Prefix};
use std::{fmt, str::FromStr};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RuleId(pub u64);

/// One permission: `source` may use `service` on `destination`.
///
/// Devices are named by ID, never by IP address, so whoever receives a reused
/// address does not receive the access that came with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rule {
    id: RuleId,
    network: NetworkId,
    source: DeviceId,
    destination: Destination,
    service: Service,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Destination {
    Device(DeviceId),
    /// Machines without MeshNet, reached through a gateway. Use a /32 for one.
    Subnet {
        gateway: DeviceId,
        prefix: Prefix,
    },
}

/// What may be used. Ports exist only where the protocol has them, so
/// "ping on port 443" cannot be written down.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Service {
    Tcp(Ports),
    Udp(Ports),
    Ping,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ports {
    Any,
    Range(PortRange),
}

/// An inclusive range, never empty, never containing port 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PortRange {
    first: u16,
    last: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleError {
    /// The traffic would never cross the mesh.
    SourceIsDestination(DeviceId),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServiceError {
    UnknownProtocol(String),
    /// Ping has no ports.
    PortsOnPing,
    MalformedPorts(String),
    PortZero,
    ReversedRange {
        first: u16,
        last: u16,
    },
}

/// How well a service fits a packet.
pub(crate) enum Fit {
    Yes,
    No,
    /// It depends on ports this fragment does not carry.
    PortsUnknown,
}

impl Rule {
    pub fn new(
        id: RuleId,
        network: NetworkId,
        source: DeviceId,
        destination: Destination,
        service: Service,
    ) -> Result<Self, RuleError> {
        if source == destination.device() {
            return Err(RuleError::SourceIsDestination(source));
        }
        Ok(Self {
            id,
            network,
            source,
            destination,
            service,
        })
    }

    pub fn id(&self) -> RuleId {
        self.id
    }

    pub fn network(&self) -> NetworkId {
        self.network
    }

    pub fn source(&self) -> DeviceId {
        self.source
    }

    pub fn destination(&self) -> Destination {
        self.destination
    }

    pub fn service(&self) -> Service {
        self.service
    }
}

impl Destination {
    /// The member that receives the traffic from the tunnel.
    pub fn device(&self) -> DeviceId {
        match *self {
            Self::Device(device) => device,
            Self::Subnet { gateway, .. } => gateway,
        }
    }
}

impl Service {
    pub(crate) fn fit(&self, packet: &Packet) -> Fit {
        let (ports, port) = match (self, packet.transport) {
            (Self::Tcp(ports), Transport::Tcp { destination, .. })
            | (Self::Udp(ports), Transport::Udp { destination, .. }) => (ports, Some(destination)),
            (Self::Tcp(ports), Transport::LaterFragment { protocol: TCP })
            | (Self::Udp(ports), Transport::LaterFragment { protocol: UDP }) => (ports, None),
            (Self::Ping, Transport::PingRequest { .. }) => return Fit::Yes,
            // A fragment does not say which kind of ICMP message it belongs to.
            (Self::Ping, Transport::LaterFragment { protocol: ICMP }) => return Fit::PortsUnknown,
            _ => return Fit::No,
        };
        match (ports, port) {
            (Ports::Any, _) => Fit::Yes,
            (Ports::Range(_), None) => Fit::PortsUnknown,
            (Ports::Range(range), Some(port)) if range.contains(port) => Fit::Yes,
            (Ports::Range(_), Some(_)) => Fit::No,
        }
    }
}

impl PortRange {
    pub fn new(first: u16, last: u16) -> Result<Self, ServiceError> {
        if first == 0 {
            Err(ServiceError::PortZero)
        } else if first > last {
            Err(ServiceError::ReversedRange { first, last })
        } else {
            Ok(Self { first, last })
        }
    }

    pub fn contains(&self, port: u16) -> bool {
        (self.first..=self.last).contains(&port)
    }
}

/// `tcp/443`, `udp/5000-5010`, `tcp` for every port, or `ping`.
impl FromStr for Service {
    type Err = ServiceError;

    fn from_str(text: &str) -> Result<Self, ServiceError> {
        let (protocol, ports) = match text.split_once('/') {
            Some((protocol, ports)) => (protocol, Some(ports)),
            None => (text, None),
        };
        match (protocol, ports) {
            ("tcp", _) => Ok(Self::Tcp(Ports::parse(ports)?)),
            ("udp", _) => Ok(Self::Udp(Ports::parse(ports)?)),
            ("ping", None) => Ok(Self::Ping),
            ("ping", Some(_)) => Err(ServiceError::PortsOnPing),
            _ => Err(ServiceError::UnknownProtocol(protocol.to_owned())),
        }
    }
}

impl Ports {
    fn parse(text: Option<&str>) -> Result<Self, ServiceError> {
        let Some(text) = text else {
            return Ok(Self::Any);
        };
        let (first, last) = text.split_once('-').unwrap_or((text, text));
        let number = |part: &str| {
            part.parse::<u16>()
                .map_err(|_| ServiceError::MalformedPorts(text.to_owned()))
        };
        Ok(Self::Range(PortRange::new(number(first)?, number(last)?)?))
    }
}

/// The shortest text that reads back as the same service.
impl fmt::Display for Service {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (protocol, ports) = match self {
            Self::Tcp(ports) => ("tcp", *ports),
            Self::Udp(ports) => ("udp", *ports),
            Self::Ping => ("ping", Ports::Any),
        };
        match ports {
            Ports::Any => f.write_str(protocol),
            Ports::Range(PortRange { first, last }) if first == last => {
                write!(f, "{protocol}/{first}")
            }
            Ports::Range(PortRange { first, last }) => write!(f, "{protocol}/{first}-{last}"),
        }
    }
}

impl fmt::Display for RuleId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "rule {}", self.0)
    }
}

impl fmt::Display for RuleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self::SourceIsDestination(device) = self;
        write!(f, "{device} is both the source and the destination")
    }
}

impl fmt::Display for ServiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownProtocol(name) => write!(f, "{name:?} is not tcp, udp or ping"),
            Self::PortsOnPing => write!(f, "ping has no ports"),
            Self::MalformedPorts(text) => write!(f, "{text:?} is not a port or a port range"),
            Self::PortZero => write!(f, "port 0 does not exist"),
            Self::ReversedRange { first, last } => {
                write!(f, "port range {first}-{last} is backwards")
            }
        }
    }
}

impl std::error::Error for RuleError {}
impl std::error::Error for ServiceError {}
