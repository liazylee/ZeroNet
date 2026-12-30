use std::net::IpAddr;

use boringtun::noise::errors::WireGuardError;
use ipnet::IpNet;
use thiserror::Error;

use crate::PublicKey;

/// The offending text is deliberately not included: it may be a private key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("a key must be 32 bytes in base64")]
pub struct KeyParseError;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum AddPeerError {
    #[error("peer {0} is already configured")]
    DuplicatePeer(PublicKey),
    #[error("peer {0} is not configured")]
    UnknownPeer(PublicKey),
    #[error("{prefix} already belongs to peer {owner}")]
    PrefixInUse { prefix: IpNet, owner: PublicKey },
}

/// Why an outgoing packet was dropped.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SendError {
    #[error("not a complete IPv4 or IPv6 packet")]
    InvalidPacket,
    #[error("no peer is allowed to own {destination}")]
    NoRoute { destination: IpAddr },
    #[error("unexpected failure inside the tunnel library")]
    Internal,
}

/// Why a received datagram was dropped. Any of these can be caused by a stranger sending
/// junk, so treat them as something to count, not as a reason to stop.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ReceiveError {
    #[error("not a tunnel message")]
    Malformed,
    #[error("valid handshake from unconfigured key {0}")]
    UnknownPeer(PublicKey),
    #[error("refers to a session or handshake that does not exist")]
    NoSession,
    #[error("failed authentication: wrong key or altered bytes")]
    Authentication,
    #[error("replayed, or too old to tell")]
    Replay,
    /// Genuine, but older than the last one. A recording, or the peer restarted with an
    /// earlier clock. [`Tunnel::call_back`](crate::Tunnel::call_back) finds out which.
    #[error("handshake from peer {0} that is older than its last one")]
    OldHandshake(PublicKey),
    #[error("too many handshakes; ignored until load drops")]
    UnderLoad,
    #[error("peer {0} sent something that is not an IP packet")]
    InvalidInner(PublicKey),
    #[error("peer {peer} sent a packet from {source_ip}, which it does not own")]
    SourceNotAllowed { peer: PublicKey, source_ip: IpAddr },
    #[error("unexpected failure inside the tunnel library")]
    Internal,
}

impl From<WireGuardError> for ReceiveError {
    fn from(error: WireGuardError) -> Self {
        use WireGuardError as E;
        match error {
            E::InvalidPacket
            | E::IncorrectPacketLength
            | E::WrongPacketType
            | E::InvalidTai64nTimestamp => Self::Malformed,
            E::NoCurrentSession | E::WrongIndex | E::UnexpectedPacket | E::ConnectionExpired => {
                Self::NoSession
            }
            E::InvalidMac | E::InvalidAeadTag | E::WrongKey => Self::Authentication,
            E::DuplicateCounter | E::InvalidCounter | E::WrongTai64nTimestamp => Self::Replay,
            E::UnderLoad => Self::UnderLoad,
            E::DestinationBufferTooSmall | E::LockFailed => Self::Internal,
        }
    }
}
