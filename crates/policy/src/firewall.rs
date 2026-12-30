use crate::{Destination, Packet, Rule, RuleId, Transport, rule::Fit};
use meshnet_ipam::{DeviceId, NetworkId};
use std::{
    collections::{HashMap, hash_map::Entry},
    fmt,
    net::Ipv4Addr,
    time::{Duration, Instant},
};

/// Decides which packets may pass. Nothing passes without a matching rule.
///
/// Invariant: every open flow is permitted by a rule that exists right now.
#[derive(Debug)]
pub struct Firewall {
    rules: RuleSet,
    flows: FlowTable,
}

/// The tunnel a packet came through. The tunnel proved these identities with
/// cryptography. Never fill them in from the packet itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Peers {
    pub network: NetworkId,
    pub from: DeviceId,
    pub to: DeviceId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// A rule permits this packet.
    Allow(RuleId),
    /// This packet answers one that the rule permitted.
    AllowReply(RuleId),
    Deny(DenyReason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DenyReason {
    NotAMember(DeviceId),
    /// The packet claims an address that is not the sender's.
    WrongSourceAddress {
        claimed: Ipv4Addr,
        expected: Ipv4Addr,
    },
    /// No rule lets this source reach this destination at all.
    NoRuleForDestination,
    /// The destination is permitted, but not this protocol or port.
    ServiceNotAllowed,
    /// A later fragment, and every rule that might fit depends on its ports.
    PortsUnknown,
    /// Permitted, but too many flows are open to remember another.
    FlowTableFull,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberError {
    AlreadyMember(DeviceId),
    AddressInUse(Ipv4Addr),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleRejected {
    DuplicateId(RuleId),
    /// Rules may only name current members of their own network.
    NotAMember(DeviceId),
}

impl Firewall {
    /// Flows close after `timeout` without traffic. At most `max_flows` are
    /// open at once.
    pub fn new(timeout: Duration, max_flows: usize) -> Self {
        Self {
            rules: RuleSet::default(),
            flows: FlowTable {
                open: HashMap::new(),
                timeout,
                max: max_flows,
                nothing_expires_before: None,
            },
        }
    }

    pub fn add_member(
        &mut self,
        network: NetworkId,
        device: DeviceId,
        address: Ipv4Addr,
    ) -> Result<(), MemberError> {
        let members = self.rules.members.entry(network).or_default();
        if members.contains_key(&device) {
            Err(MemberError::AlreadyMember(device))
        } else if members.values().any(|&used| used == address) {
            Err(MemberError::AddressInUse(address))
        } else {
            members.insert(device, address);
            Ok(())
        }
    }

    pub fn add_rule(&mut self, rule: Rule) -> Result<(), RuleRejected> {
        self.rules.add(rule)
    }

    /// Removes `members` from `network`, and `rules` wherever they are. Also removes every
    /// rule that names such a member, so that joining again later does not bring old access
    /// back. Closes the flows that no remaining rule permits.
    ///
    /// Hand over everything that goes at the same time: each call looks at every open flow,
    /// and no packet is decided meanwhile.
    pub fn remove(&mut self, network: NetworkId, members: &[DeviceId], rules: &[RuleId]) {
        if let Some(all) = self.rules.members.get_mut(&network) {
            all.retain(|device, _| !members.contains(device));
        }
        let removed = self.rules.remove(|rule| {
            let names_one =
                members.contains(&rule.source()) || members.contains(&rule.destination().device());
            rules.contains(&rule.id()) || (rule.network() == network && names_one)
        });
        if removed {
            let rules = &self.rules;
            self.flows.open.retain(|(peers, request), flow| {
                rules
                    .permits(*peers, request)
                    .map(|rule| flow.rule = rule)
                    .is_ok()
            });
        }
    }

    /// Decides about one packet at time `now`, and remembers the flow if it is
    /// allowed so that answers can come back.
    pub fn check(&mut self, now: Instant, peers: Peers, packet: &Packet) -> Decision {
        if let Some(rule) = self.flows.answers(now, peers, packet) {
            return Decision::AllowReply(rule);
        }
        let opened = self
            .rules
            .permits(peers, packet)
            .and_then(|rule| self.flows.remember(now, peers, packet, rule));
        match opened {
            Ok(rule) => Decision::Allow(rule),
            Err(reason) => Decision::Deny(reason),
        }
    }

    /// Flows held in memory, including expired ones not yet cleaned up.
    pub fn flow_count(&self) -> usize {
        self.flows.open.len()
    }
}

#[derive(Debug, Default)]
struct RuleSet {
    members: HashMap<NetworkId, HashMap<DeviceId, Ipv4Addr>>,
    by_source: HashMap<(NetworkId, DeviceId), Vec<Rule>>,
    /// Where each rule is, to refuse duplicate IDs without a scan.
    sources: HashMap<RuleId, (NetworkId, DeviceId)>,
}

impl RuleSet {
    fn add(&mut self, rule: Rule) -> Result<(), RuleRejected> {
        for device in [rule.source(), rule.destination().device()] {
            if self.address(rule.network(), device).is_none() {
                return Err(RuleRejected::NotAMember(device));
            }
        }
        let source = (rule.network(), rule.source());
        match self.sources.entry(rule.id()) {
            Entry::Occupied(_) => Err(RuleRejected::DuplicateId(rule.id())),
            Entry::Vacant(slot) => {
                slot.insert(source);
                self.by_source.entry(source).or_default().push(rule);
                Ok(())
            }
        }
    }

    fn remove(&mut self, unwanted: impl Fn(&Rule) -> bool) -> bool {
        let before = self.sources.len();
        self.by_source.retain(|_, rules| {
            rules.retain(|rule| {
                let keep = !unwanted(rule);
                if !keep {
                    self.sources.remove(&rule.id());
                }
                keep
            });
            !rules.is_empty()
        });
        self.sources.len() != before
    }

    fn address(&self, network: NetworkId, device: DeviceId) -> Option<Ipv4Addr> {
        self.members.get(&network)?.get(&device).copied()
    }

    /// The rule that permits `packet` as the start of a conversation, or the
    /// most specific reason why there is none.
    fn permits(&self, peers: Peers, packet: &Packet) -> Result<RuleId, DenyReason> {
        let Peers { network, from, to } = peers;
        let member = |device| {
            self.address(network, device)
                .ok_or(DenyReason::NotAMember(device))
        };
        let (expected, receiver) = (member(from)?, member(to)?);
        if packet.source != expected {
            return Err(DenyReason::WrongSourceAddress {
                claimed: packet.source,
                expected,
            });
        }

        let mut reason = DenyReason::NoRuleForDestination;
        for rule in self.by_source.get(&(network, from)).into_iter().flatten() {
            let reaches = match rule.destination() {
                Destination::Device(device) => device == to && packet.destination == receiver,
                Destination::Subnet { gateway, prefix } => {
                    gateway == to && prefix.contains(packet.destination)
                }
            };
            if !reaches {
                continue;
            }
            match rule.service().fit(packet) {
                Fit::Yes => return Ok(rule.id()),
                Fit::PortsUnknown => reason = DenyReason::PortsUnknown,
                Fit::No if reason == DenyReason::NoRuleForDestination => {
                    reason = DenyReason::ServiceNotAllowed;
                }
                Fit::No => {}
            }
        }
        Err(reason)
    }
}

/// Permitted requests we have seen, so that their answers can be recognised.
#[derive(Debug)]
struct FlowTable {
    /// By who asked whom, and [the request](Packet::as_request).
    open: HashMap<(Peers, Packet), Flow>,
    timeout: Duration,
    max: usize,
    /// Cleaning up scans the whole table. When full, this avoids a useless
    /// scan for every refused packet.
    nothing_expires_before: Option<Instant>,
}

#[derive(Debug)]
struct Flow {
    rule: RuleId,
    last_seen: Instant,
}

impl FlowTable {
    /// The rule behind the open flow that `packet` answers, if there is one.
    fn answers(&mut self, now: Instant, peers: Peers, packet: &Packet) -> Option<RuleId> {
        let request = packet.answered_request()?;
        let asked_by = Peers {
            network: peers.network,
            from: peers.to,
            to: peers.from,
        };
        let flow = self.open.get_mut(&(asked_by, request))?;
        if now.saturating_duration_since(flow.last_seen) >= self.timeout {
            return None;
        }
        flow.last_seen = flow.last_seen.max(now);
        Some(flow.rule)
    }

    fn remember(
        &mut self,
        now: Instant,
        peers: Peers,
        packet: &Packet,
        rule: RuleId,
    ) -> Result<RuleId, DenyReason> {
        // A later fragment has no ports to recognise an answer by.
        if !matches!(packet.transport, Transport::LaterFragment { .. }) {
            let key = (peers, packet.as_request());
            if !self.open.contains_key(&key) && !self.has_room(now) {
                return Err(DenyReason::FlowTableFull);
            }
            self.open.insert(
                key,
                Flow {
                    rule,
                    last_seen: now,
                },
            );
        }
        Ok(rule)
    }

    fn has_room(&mut self, now: Instant) -> bool {
        if self.open.len() < self.max {
            return true;
        }
        if self.nothing_expires_before.is_none_or(|time| time <= now) {
            let timeout = self.timeout;
            self.open
                .retain(|_, flow| now.saturating_duration_since(flow.last_seen) < timeout);
            let oldest = self.open.values().map(|flow| flow.last_seen).min();
            self.nothing_expires_before = oldest.map(|time| time + timeout);
        }
        self.open.len() < self.max
    }
}

impl fmt::Display for Decision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Allow(rule) => write!(f, "ALLOW  {rule}"),
            Self::AllowReply(rule) => write!(f, "ALLOW  reply to a flow opened under {rule}"),
            Self::Deny(reason) => write!(f, "DENY   {reason}"),
        }
    }
}

impl fmt::Display for DenyReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAMember(device) => write!(f, "{device} is not a member of this network"),
            Self::WrongSourceAddress { claimed, expected } => write!(
                f,
                "sender owns {expected}, not {claimed}, and this answers no open flow"
            ),
            Self::NoRuleForDestination => write!(f, "no rule lets the sender reach this address"),
            Self::ServiceNotAllowed => {
                write!(
                    f,
                    "a rule covers this address, but not this protocol or port"
                )
            }
            Self::PortsUnknown => write!(f, "later fragment: the ports a rule needs are unknown"),
            Self::FlowTableFull => write!(f, "too many open flows"),
        }
    }
}

impl fmt::Display for MemberError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyMember(device) => write!(f, "{device} is already a member"),
            Self::AddressInUse(address) => write!(f, "{address} belongs to another member"),
        }
    }
}

impl fmt::Display for RuleRejected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateId(id) => write!(f, "{id} already exists"),
            Self::NotAMember(device) => write!(f, "{device} is not a member of this network"),
        }
    }
}

impl std::error::Error for MemberError {}
impl std::error::Error for RuleRejected {}
