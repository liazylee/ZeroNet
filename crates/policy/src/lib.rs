//! Default-deny access rules. Pure logic: it decides, something else must
//! enforce.
//!
//! - [`Packet::parse`]: the few header fields a decision needs, from raw bytes.
//! - [`Rule`]: one permission. There are no "deny" rules, so order is irrelevant.
//! - [`Firewall`]: members, rules and open flows. [`Firewall::check`] decides.

mod firewall;
mod packet;
mod rule;

pub use firewall::{Decision, DenyReason, Firewall, MemberError, Peers, RuleRejected};
pub use meshnet_ipam::{DeviceId, NetworkId, Prefix, PrefixError};
pub use packet::{Packet, ParseError, Transport};
pub use rule::{Destination, PortRange, Ports, Rule, RuleError, RuleId, Service, ServiceError};
