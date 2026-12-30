use std::net::Ipv4Addr;

use meshnet_policy::{DenyReason, ParseError};
use meshnet_tunnel::{Drops, ReceiveError, SendError};
use thiserror::Error;

/// Why one packet or datagram went no further. Already counted, and strangers can cause
/// it at will, so do not log each one.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DropReason {
    #[error("IPv6 is not supported")]
    Ipv6,
    #[error("{0}")]
    Unparseable(ParseError),
    /// Outgoing: no peer has or publishes this address. Incoming: neither do we.
    #[error("nobody here has the address {0}")]
    WrongDestination(Ipv4Addr),
    #[error("{0}")]
    Denied(DenyReason),
    #[error("{0}")]
    Encrypt(SendError),
    #[error("{0}")]
    Decrypt(ReceiveError),
}

/// Everything that passed or was dropped since the engine started.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Counters {
    /// From the virtual card.
    pub outgoing: Direction,
    /// Out of the tunnel, so already decrypted and authenticated.
    pub incoming: Direction,
    /// Datagrams that never became a packet, and failures to encrypt.
    pub tunnel: Drops,
    /// Not a drop: genuine datagrams that arrived under another peer's path identity.
    pub arrived_under_other_peer: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Direction {
    /// Outgoing, this includes packets still waiting for a handshake.
    pub passed: u64,
    pub ipv6: u64,
    pub unparseable: u64,
    pub wrong_destination: u64,
    pub denied: Denied,
}

/// Mirrors [`DenyReason`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Denied {
    pub not_a_member: u64,
    pub wrong_source_address: u64,
    pub no_rule_for_destination: u64,
    pub service_not_allowed: u64,
    pub ports_unknown: u64,
    pub flow_table_full: u64,
}

impl Direction {
    pub(crate) fn count<T>(&mut self, result: &Result<T, DropReason>) {
        let denied = &mut self.denied;
        *match result {
            Ok(_) => &mut self.passed,
            Err(DropReason::Ipv6) => &mut self.ipv6,
            Err(DropReason::Unparseable(_)) => &mut self.unparseable,
            Err(DropReason::WrongDestination(_)) => &mut self.wrong_destination,
            Err(DropReason::Denied(reason)) => match reason {
                DenyReason::NotAMember(_) => &mut denied.not_a_member,
                DenyReason::WrongSourceAddress { .. } => &mut denied.wrong_source_address,
                DenyReason::NoRuleForDestination => &mut denied.no_rule_for_destination,
                DenyReason::ServiceNotAllowed => &mut denied.service_not_allowed,
                DenyReason::PortsUnknown => &mut denied.ports_unknown,
                DenyReason::FlowTableFull => &mut denied.flow_table_full,
            },
            // The tunnel keeps its own count.
            Err(DropReason::Encrypt(_) | DropReason::Decrypt(_)) => return,
        } += 1;
    }
}
