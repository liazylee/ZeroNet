//! Which networks of this computer use addresses of the virtual one. We only warn: which
//! of the two matters more is not for a program to decide.

use meshnet_engine::Prefix;
use meshnet_ipam::{self as ipam, Claim, DeviceId, NetworkId, User};
use meshnet_telemetry::{Clash, Overlap, Text};

use crate::local_networks::LocalNetwork;

/// `ours` is the virtual network, `others` must not contain it.
pub fn find(ours: Prefix, others: &[LocalNetwork]) -> Vec<Clash> {
    // One virtual network and one computer, so the numbers do not matter.
    let ours = Claim {
        prefix: ours,
        user: User::VirtualPool(NetworkId(0)),
    };
    let clash = |other: &LocalNetwork| {
        let theirs = Claim {
            prefix: other.prefix,
            user: User::LocalLan(DeviceId(0)),
        };
        let conflict = ipam::conflicts(&ours, &[theirs]).pop()?;
        Some(Clash {
            network: other.prefix.to_string().into(),
            interface: other.interface.clone().map(Text::from),
            overlap: match conflict.overlap {
                ipam::Overlap::Same => Overlap::Same,
                ipam::Overlap::CandidateInsideExisting => Overlap::AroundOurs,
                ipam::Overlap::CandidateCoversExisting => Overlap::InsideOurs,
            },
        })
    };
    let others = others
        .iter()
        .filter(|other| other.competes_with(ours.prefix));
    others.filter_map(clash).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_networks::Reach;

    #[test]
    fn only_overlapping_networks_clash_and_the_smaller_one_wins() {
        let network = |prefix: &str| LocalNetwork {
            prefix: prefix.parse().unwrap(),
            interface: Some("eth0".into()),
            reach: Reach::Attached,
        };
        let others = [
            "10.0.0.0/8",
            "10.76.0.0/16",
            "10.77.0.0/24",
            "10.77.0.64/26",
            "192.168.1.0/24",
        ];
        let clashes = find("10.77.0.0/24".parse().unwrap(), &others.map(network));
        let seen: Vec<_> = clashes
            .iter()
            .map(|c| (c.network.to_string(), c.overlap, c.harms_us()))
            .collect();
        assert_eq!(
            seen,
            [
                ("10.0.0.0/8".into(), Overlap::AroundOurs, false),
                ("10.77.0.0/24".into(), Overlap::Same, true),
                ("10.77.0.64/26".into(), Overlap::InsideOurs, true),
            ]
        );
    }
}
