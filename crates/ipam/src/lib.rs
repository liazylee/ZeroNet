//! Virtual IP allocation and route-overlap detection. Pure logic: no OS access.
//!
//! - [`Prefix`]: a validated block of addresses such as `192.168.10.0/24`.
//! - [`Pool`]: hands out one virtual address per device.
//! - [`conflicts`]: who else already uses the addresses somebody wants to claim.

mod conflict;
mod pool;
mod prefix;

pub use conflict::{Claim, Conflict, Overlap, Reason, User, conflicts};
pub use pool::{Exhausted, Pool, PoolTooSmall};
pub use prefix::{Prefix, PrefixError};

use std::fmt;

/// A device, whatever address it currently has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DeviceId(pub u64);

/// One isolated virtual network.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NetworkId(pub u64);

impl fmt::Display for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "device {}", self.0)
    }
}

impl fmt::Display for NetworkId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "network {}", self.0)
    }
}
