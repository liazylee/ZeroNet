//! Everything that was counted, in words.

use std::fmt;

use meshnet_connectivity::Dropped;
use meshnet_engine::{Counters, Direction, Drops};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Totals {
    pub engine: Counters,
    pub path: Dropped,
    pub agent: Losses,
}

/// Packets lost in the agent itself, because something could not keep up.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Losses {
    /// Programs sent faster than we could encrypt.
    pub card_queue_full: u64,
    /// The operating system had no room for packets that arrived.
    pub card_full: u64,
    /// The card refused a packet for another reason.
    pub card_refused: u64,
    /// We encrypted faster than the path finder could send.
    pub path_queue_full: u64,
}

impl Totals {
    /// The same with everything left out that says "traffic flowed" or happens on
    /// its own. If this changes, there may be something worth looking at.
    pub fn problems(&self) -> Self {
        let mut problems = self.clone();
        for direction in [&mut problems.engine.outgoing, &mut problems.engine.incoming] {
            direction.passed = 0;
            // Systems try IPv6 on every card, unasked.
            direction.ipv6 = 0;
        }
        problems
    }
}

pub(crate) fn refused(direction: &Direction) -> u64 {
    let denied = &direction.denied;
    denied.not_a_member
        + denied.wrong_source_address
        + denied.no_rule_for_destination
        + denied.service_not_allowed
        + denied.ports_unknown
        + denied.flow_table_full
}

/// Datagrams that arrived but never became a packet.
pub(crate) fn not_decrypted(tunnel: &Drops) -> u64 {
    tunnel.malformed
        + tunnel.unknown_peer
        + tunnel.no_session
        + tunnel.authentication
        + tunnel.replay
        + tunnel.under_load
        + tunnel.invalid_inner
        + tunnel.source_not_allowed
        + tunnel.internal
}

impl fmt::Display for Totals {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Counters {
            outgoing,
            incoming,
            tunnel,
            arrived_under_other_peer: _,
        } = &self.engine;
        write!(
            f,
            "out: {} passed, {} refused by the rules; in: {} passed, {} refused by the rules",
            outgoing.passed,
            refused(outgoing),
            incoming.passed,
            refused(incoming)
        )?;
        let unusual = [
            (outgoing.ipv6 + incoming.ipv6, "IPv6, not supported"),
            (
                outgoing.unparseable + incoming.unparseable,
                "not readable as a packet",
            ),
            (
                outgoing.wrong_destination,
                "to an address that no device has",
            ),
            (incoming.wrong_destination, "arrived but not meant for us"),
            (not_decrypted(tunnel), "arrived but not decryptable"),
            (self.agent.card_queue_full, "queue from the card full"),
            (self.agent.path_queue_full, "queue to the network full"),
            (self.path.outgoing, "no path, or the path was full"),
            (self.path.incoming, "arrived faster than we could decrypt"),
            (self.agent.card_full, "the card was full"),
            (self.agent.card_refused, "the card refused it"),
        ];
        let mut separator = "; dropped: ";
        for (count, reason) in unusual {
            if count > 0 {
                write!(f, "{separator}{count} {reason}")?;
                separator = ", ";
            }
        }
        Ok(())
    }
}
