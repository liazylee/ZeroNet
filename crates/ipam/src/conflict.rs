use crate::{DeviceId, NetworkId, Prefix};
use std::fmt;

/// Somebody uses, or wants to use, a block of addresses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Claim {
    pub prefix: Prefix,
    pub user: User,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum User {
    /// The virtual addresses of a network.
    VirtualPool(NetworkId),
    /// A LAN that a gateway offers to the other members of a network.
    PublishedRoute {
        network: NetworkId,
        gateway: DeviceId,
    },
    /// A physical network (Wi-Fi, Ethernet) a device is plugged into.
    /// Never list MeshNet's own virtual adapter here.
    LocalLan(DeviceId),
}

/// An existing claim that the candidate cannot coexist with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Conflict {
    pub existing: Claim,
    pub overlap: Overlap,
    pub reason: Reason,
}

/// How the candidate's block relates to the existing one. Two blocks can only
/// be equal, nested or disjoint: they never overlap halfway.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overlap {
    Same,
    CandidateInsideExisting,
    CandidateCoversExisting,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    CompetingRoutes,
    RouteHidesLocalLan,
    PoolHidesLocalLan,
    PoolOverlapsRoute,
    CompetingPools,
    /// A gateway may publish its own LAN or part of it, but not more.
    WiderThanOwnLan,
}

/// Every existing claim that `candidate` conflicts with.
///
/// `existing` is one routing space: what a single machine has to route. The
/// control server passes a network's routes, pools and the gateway's own LANs.
/// A client passes everything it has joined plus its own LANs, and repeats the
/// check when it changes Wi-Fi. A [`User::LocalLan`] conflict only affects the
/// device named in it. The order of the two arguments never changes whether a
/// pair conflicts.
pub fn conflicts(candidate: &Claim, existing: &[Claim]) -> Vec<Conflict> {
    existing
        .iter()
        .filter_map(|other| {
            let overlap = Overlap::between(candidate.prefix, other.prefix)?;
            let reason = clash(candidate, other)?;
            Some(Conflict {
                existing: *other,
                overlap,
                reason,
            })
        })
        .collect()
}

impl Overlap {
    fn between(candidate: Prefix, existing: Prefix) -> Option<Self> {
        let (candidate, existing) = (candidate.net(), existing.net());
        if candidate == existing {
            Some(Self::Same)
        } else if existing.contains(&candidate) {
            Some(Self::CandidateInsideExisting)
        } else if candidate.contains(&existing) {
            Some(Self::CandidateCoversExisting)
        } else {
            None
        }
    }
}

/// Why two claims on overlapping blocks cannot coexist, or `None` if they can.
fn clash(a: &Claim, b: &Claim) -> Option<Reason> {
    use User::*;
    match (a.user, b.user) {
        // Two people whose homes both use 192.168.1.0/24. Not our business.
        (LocalLan(_), LocalLan(_)) => None,

        // The gateway's own LAN is the way out, not an obstacle.
        (PublishedRoute { gateway, .. }, LocalLan(device)) if gateway == device => {
            (!b.prefix.net().contains(&a.prefix.net())).then_some(Reason::WiderThanOwnLan)
        }
        (PublishedRoute { .. }, LocalLan(_)) => Some(Reason::RouteHidesLocalLan),
        (VirtualPool(_), LocalLan(_)) => Some(Reason::PoolHidesLocalLan),
        (VirtualPool(_), PublishedRoute { .. }) => Some(Reason::PoolOverlapsRoute),

        // Same user twice: both blocks lead to the same place.
        (VirtualPool(x), VirtualPool(y)) => (x != y).then_some(Reason::CompetingPools),
        (PublishedRoute { .. }, PublishedRoute { .. }) => {
            (a.user != b.user).then_some(Reason::CompetingRoutes)
        }

        (LocalLan(_), _) | (PublishedRoute { .. }, VirtualPool(_)) => clash(b, a),
    }
}

impl fmt::Display for Claim {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let prefix = self.prefix;
        match self.user {
            User::VirtualPool(network) => write!(f, "{prefix} (virtual pool of {network})"),
            User::PublishedRoute { network, gateway } => {
                write!(f, "{prefix} (published by {gateway} in {network})")
            }
            User::LocalLan(device) => write!(f, "{prefix} (local network of {device})"),
        }
    }
}

impl fmt::Display for Conflict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let overlap = match self.overlap {
            Overlap::Same => "same block as",
            Overlap::CandidateInsideExisting => "lies inside",
            Overlap::CandidateCoversExisting => "covers",
        };
        let reason = match self.reason {
            Reason::CompetingRoutes => "two routes would compete for the same addresses",
            Reason::RouteHidesLocalLan => "the device could not tell the remote LAN from its own",
            Reason::PoolHidesLocalLan => "virtual addresses would hide a physical network",
            Reason::PoolOverlapsRoute => "an address could be a member or a machine on a LAN",
            Reason::CompetingPools => "two networks would share virtual addresses",
            Reason::WiderThanOwnLan => "a gateway may only publish its own LAN or part of it",
        };
        write!(f, "{overlap} {}: {reason}", self.existing)
    }
}
