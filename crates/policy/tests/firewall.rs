use meshnet_policy::{
    Decision, DenyReason, Destination, DeviceId, Firewall, MemberError, NetworkId, Packet, Peers,
    PortRange, Rule, RuleError, RuleId, RuleRejected, Service, ServiceError, Transport,
};
use std::{
    collections::HashMap,
    net::Ipv4Addr,
    time::{Duration, Instant},
};

const NET: NetworkId = NetworkId(1);
const OTHER_NET: NetworkId = NetworkId(2);
const A: DeviceId = DeviceId(1);
const B: DeviceId = DeviceId(2);
const C: DeviceId = DeviceId(3);
const E: Ipv4Addr = Ipv4Addr::new(192, 168, 10, 50);
const TIMEOUT: Duration = Duration::from_secs(60);

fn address(device: DeviceId) -> Ipv4Addr {
    Ipv4Addr::new(10, 10, 0, device.0 as u8 + 1)
}

fn firewall(max_flows: usize) -> Firewall {
    let mut firewall = Firewall::new(TIMEOUT, max_flows);
    for network in [NET, OTHER_NET] {
        for device in [A, B, C] {
            firewall
                .add_member(network, device, address(device))
                .unwrap();
        }
    }
    firewall
}

fn behind_a(prefix: &str) -> Destination {
    Destination::Subnet {
        gateway: A,
        prefix: prefix.parse().unwrap(),
    }
}

fn rule(id: u64, source: DeviceId, destination: Destination, service: &str) -> Rule {
    let service = service.parse().unwrap();
    Rule::new(RuleId(id), NET, source, destination, service).unwrap()
}

fn peers(from: DeviceId, to: DeviceId) -> Peers {
    Peers {
        network: NET,
        from,
        to,
    }
}

fn packet(source: Ipv4Addr, destination: Ipv4Addr, transport: Transport) -> Packet {
    Packet {
        source,
        destination,
        transport,
    }
}

fn tcp(source: u16, destination: u16) -> Transport {
    Transport::Tcp {
        source,
        destination,
        opens: false,
    }
}

/// The first segment of a connection.
fn syn(source: u16, destination: u16) -> Transport {
    Transport::Tcp {
        source,
        destination,
        opens: true,
    }
}

fn udp(source: u16, destination: u16) -> Transport {
    Transport::Udp {
        source,
        destination,
    }
}

fn allow(id: u64) -> Decision {
    Decision::Allow(RuleId(id))
}

fn reply(id: u64) -> Decision {
    Decision::AllowReply(RuleId(id))
}

#[test]
fn invalid_services_cannot_be_built() {
    let parse = |text: &str| text.parse::<Service>();
    assert_eq!(parse("ping/443"), Err(ServiceError::PortsOnPing));
    assert_eq!(parse("tcp/0"), Err(ServiceError::PortZero));
    assert_eq!(
        parse("udp/20-10"),
        Err(ServiceError::ReversedRange {
            first: 20,
            last: 10
        })
    );
    for ports in ["", "http", "1-", "-1", "65536", "1-2-3"] {
        assert_eq!(
            parse(&format!("tcp/{ports}")),
            Err(ServiceError::MalformedPorts(ports.into()))
        );
    }
    for name in ["", "gre", "TCP", "icmp"] {
        assert_eq!(parse(name), Err(ServiceError::UnknownProtocol(name.into())));
    }
    let range = PortRange::new(10, 20).unwrap();
    let inside: Vec<u16> = (0..=u16::MAX)
        .filter(|&port| range.contains(port))
        .collect();
    assert_eq!(inside, (10..=20).collect::<Vec<_>>());
}

/// Two texts for one service must not count as two rules.
#[test]
fn a_service_has_one_shortest_text() {
    for (written, shortest) in [
        ("tcp", "tcp"),
        ("ping", "ping"),
        ("udp/53", "udp/53"),
        ("tcp/0443", "tcp/443"),
        ("tcp/80-80", "tcp/80"),
        ("udp/5000-5010", "udp/5000-5010"),
    ] {
        let service: Service = written.parse().unwrap();
        assert_eq!(service.to_string(), shortest);
        assert_eq!(shortest.parse(), Ok(service));
    }
}

#[test]
fn invalid_rules_are_refused() {
    let to_self = |destination| Rule::new(RuleId(1), NET, A, destination, Service::Ping);
    let error = Err(RuleError::SourceIsDestination(A));
    assert_eq!(to_self(Destination::Device(A)), error);
    assert_eq!(to_self(behind_a("192.168.10.0/24")), error);

    let mut firewall = firewall(10);
    let good = rule(1, B, Destination::Device(A), "ping");
    assert_eq!(firewall.add_rule(good), Ok(()));
    assert_eq!(
        firewall.add_rule(rule(1, C, Destination::Device(A), "ping")),
        Err(RuleRejected::DuplicateId(RuleId(1)))
    );
    let stranger = DeviceId(9);
    assert_eq!(
        firewall.add_rule(rule(2, stranger, Destination::Device(A), "ping")),
        Err(RuleRejected::NotAMember(stranger))
    );
    assert_eq!(
        firewall.add_member(NET, B, address(stranger)),
        Err(MemberError::AlreadyMember(B))
    );
    assert_eq!(
        firewall.add_member(NET, stranger, address(B)),
        Err(MemberError::AddressInUse(address(B)))
    );
}

/// The example of the PRD, section 5.1: B may use TCP 443 on E. C may not.
#[test]
fn site_access_scenario() {
    let mut firewall = firewall(10);
    let now = Instant::now();
    let request = packet(address(B), E, tcp(50000, 443));
    let denied = |reason| Decision::Deny(reason);
    assert_eq!(
        firewall.check(now, peers(B, A), &request),
        denied(DenyReason::NoRuleForDestination),
        "default deny"
    );

    firewall
        .add_rule(rule(1, B, behind_a("192.168.10.50/32"), "tcp/443"))
        .unwrap();
    assert_eq!(firewall.check(now, peers(B, A), &request), allow(1));
    let answer = packet(E, address(B), tcp(443, 50000));
    assert_eq!(firewall.check(now, peers(A, B), &answer), reply(1));

    let mut check = |peers, packet| firewall.check(now, peers, &packet);
    assert_eq!(
        check(peers(B, A), packet(address(B), E, tcp(50000, 22))),
        denied(DenyReason::ServiceNotAllowed)
    );
    assert_eq!(
        check(peers(B, A), packet(address(B), E, udp(50000, 443))),
        denied(DenyReason::ServiceNotAllowed)
    );
    let neighbour = Ipv4Addr::new(192, 168, 10, 51);
    assert_eq!(
        check(peers(B, A), packet(address(B), neighbour, tcp(50000, 443))),
        denied(DenyReason::NoRuleForDestination)
    );
    assert_eq!(
        check(peers(C, A), packet(address(C), E, tcp(50000, 443))),
        denied(DenyReason::NoRuleForDestination)
    );
    // C pretends to be B. The tunnel knows better.
    assert_eq!(
        check(peers(C, A), request),
        denied(DenyReason::WrongSourceAddress {
            claimed: address(B),
            expected: address(C),
        })
    );
    // The same subnet behind another gateway is another place.
    assert_eq!(
        check(peers(B, C), request),
        denied(DenyReason::NoRuleForDestination)
    );
    // Same devices, same addresses, other network.
    let elsewhere = Peers {
        network: OTHER_NET,
        ..peers(B, A)
    };
    assert_eq!(
        check(elsewhere, request),
        denied(DenyReason::NoRuleForDestination)
    );
    let elsewhere_reply = Peers {
        network: OTHER_NET,
        ..peers(A, B)
    };
    assert!(matches!(check(elsewhere_reply, answer), Decision::Deny(_)));
}

#[test]
fn replies_must_match_an_open_flow_exactly() {
    let mut firewall = firewall(10);
    let start = Instant::now();
    firewall
        .add_rule(rule(1, B, behind_a("192.168.10.50/32"), "tcp/443"))
        .unwrap();
    firewall
        .add_rule(rule(2, B, Destination::Device(A), "ping"))
        .unwrap();
    let answer = packet(E, address(B), tcp(443, 50000));
    assert!(matches!(
        firewall.check(start, peers(A, B), &answer),
        Decision::Deny(DenyReason::WrongSourceAddress { .. })
    ));

    firewall.check(start, peers(B, A), &packet(address(B), E, tcp(50000, 443)));
    let ping = Transport::PingRequest { id: 7 };
    let to_a = packet(address(B), address(A), ping);
    assert_eq!(firewall.check(start, peers(B, A), &to_a), allow(2));

    let pong = |id| packet(address(A), address(B), Transport::PingReply { id });
    let mut check = |peers, packet| firewall.check(start, peers, &packet);
    assert_eq!(check(peers(A, B), answer), reply(1));
    assert_eq!(check(peers(A, B), pong(7)), reply(2));
    for (peers, wrong) in [
        (peers(A, B), pong(8)),
        (peers(A, B), packet(E, address(B), tcp(443, 50001))),
        (peers(A, B), packet(E, address(B), tcp(80, 50000))),
        (peers(A, B), packet(E, address(B), udp(443, 50000))),
        (peers(C, B), answer),
        (peers(A, C), answer),
        // A may answer B's ping, but not start one.
        (peers(A, B), packet(address(A), address(B), ping)),
    ] {
        assert!(matches!(check(peers, wrong), Decision::Deny(_)), "{wrong}");
    }
}

/// A server with modified software keeps its answers coming, and one day connects back to
/// whatever listens on the client's old port by then.
#[test]
fn a_segment_that_opens_a_connection_is_never_an_answer() {
    let mut firewall = firewall(10);
    let start = Instant::now();
    let at = |seconds| start + Duration::from_secs(seconds);
    firewall
        .add_rule(rule(1, B, Destination::Device(A), "tcp/443"))
        .unwrap();
    let to_a = |transport| packet(address(B), address(A), transport);
    let to_b = |transport| packet(address(A), address(B), transport);
    let no_rule = Decision::Deny(DenyReason::NoRuleForDestination);

    // B may ask, and ask again if nobody answers. It is all one conversation.
    for transport in [syn(50000, 443), syn(50000, 443), tcp(50000, 443)] {
        assert_eq!(
            firewall.check(at(0), peers(B, A), &to_a(transport)),
            allow(1)
        );
    }
    assert_eq!(firewall.flow_count(), 1);
    for second in (0..600).step_by(50) {
        let mut check = |transport| firewall.check(at(second), peers(A, B), &to_b(transport));
        assert_eq!(check(syn(443, 50000)), no_rule);
        assert_eq!(check(tcp(443, 50000)), reply(1), "after {second} s");
    }
    // The refused attempts did not keep the flow open, only the answers did.
    let late = at(550 + 59);
    assert_eq!(
        firewall.check(late, peers(A, B), &to_b(syn(443, 50000))),
        no_rule
    );
    assert_eq!(
        firewall.check(late + TIMEOUT, peers(A, B), &to_b(tcp(443, 50000))),
        no_rule
    );

    // With a rule of its own, A may, also in the middle of B's conversation. The two then
    // are two flows.
    firewall
        .add_rule(rule(2, A, Destination::Device(B), "tcp"))
        .unwrap();
    firewall.check(late, peers(B, A), &to_a(syn(50000, 443)));
    let decision = firewall.check(late, peers(A, B), &to_b(syn(443, 50000)));
    assert_eq!(decision, allow(2));
    assert_eq!(firewall.flow_count(), 2);
}

#[test]
fn flows_expire_and_traffic_keeps_them_open() {
    let mut firewall = firewall(10);
    let start = Instant::now();
    let at = |seconds| start + Duration::from_secs(seconds);
    firewall
        .add_rule(rule(1, B, behind_a("192.168.10.50/32"), "tcp/443"))
        .unwrap();
    let request = packet(address(B), E, tcp(50000, 443));
    let answer = packet(E, address(B), tcp(443, 50000));
    firewall.check(at(0), peers(B, A), &request);
    assert_eq!(firewall.check(at(59), peers(A, B), &answer), reply(1));
    assert_eq!(firewall.check(at(118), peers(A, B), &answer), reply(1));
    assert!(matches!(
        firewall.check(at(178), peers(A, B), &answer),
        Decision::Deny(_)
    ));
    // B is still permitted and can simply start again.
    assert_eq!(firewall.check(at(179), peers(B, A), &request), allow(1));
    assert_eq!(firewall.check(at(180), peers(A, B), &answer), reply(1));
}

#[test]
fn a_full_table_refuses_only_new_flows() {
    let mut firewall = firewall(2);
    let start = Instant::now();
    let at = |seconds| start + Duration::from_secs(seconds);
    firewall
        .add_rule(rule(1, B, behind_a("192.168.10.50/32"), "tcp/443"))
        .unwrap();
    let mut open = |second, port| {
        let request = packet(address(B), E, tcp(port, 443));
        let decision = firewall.check(at(second), peers(B, A), &request);
        assert!(firewall.flow_count() <= 2);
        decision
    };
    let full = Decision::Deny(DenyReason::FlowTableFull);
    assert_eq!(open(0, 1), allow(1));
    assert_eq!(open(10, 2), allow(1));
    assert_eq!(open(10, 3), full);
    assert_eq!(open(30, 1), allow(1), "an open flow continues");
    assert_eq!(open(69, 3), full);
    assert_eq!(open(70, 3), allow(1), "port 2 expired at 70");
    assert_eq!(open(89, 4), full);
    assert_eq!(open(90, 4), allow(1), "port 1 expired at 90");
}

#[test]
fn revoking_a_rule_closes_only_its_own_flows() {
    let mut firewall = firewall(10);
    let now = Instant::now();
    let lan = behind_a("192.168.10.0/24");
    firewall.add_rule(rule(1, B, lan, "tcp")).unwrap();
    firewall
        .add_rule(rule(2, B, behind_a("192.168.10.50/32"), "tcp/443"))
        .unwrap();
    firewall.add_rule(rule(3, C, lan, "tcp/443")).unwrap();
    for (from, port) in [(B, 443), (B, 22), (C, 443)] {
        let request = packet(address(from), E, tcp(50000, port));
        assert!(matches!(
            firewall.check(now, peers(from, A), &request),
            Decision::Allow(_)
        ));
    }
    let answer = |to, port| (peers(A, to), packet(E, address(to), tcp(port, 50000)));
    let replies = |firewall: &mut Firewall| {
        [answer(B, 443), answer(B, 22), answer(C, 443)]
            .map(|(peers, packet)| firewall.check(now, peers, &packet))
            .map(|decision| match decision {
                Decision::AllowReply(rule) => rule.0,
                _ => 0,
            })
    };
    assert_eq!(replies(&mut firewall), [1, 1, 3]);
    firewall.remove(NET, &[], &[RuleId(1)]);
    assert_eq!(replies(&mut firewall), [2, 0, 3]);
    assert_eq!(firewall.flow_count(), 2);
    firewall.remove(NET, &[], &[RuleId(1), RuleId(99)]);
    assert_eq!(replies(&mut firewall), [2, 0, 3], "already gone");
    firewall.remove(NET, &[], &[RuleId(2)]);
    assert_eq!(replies(&mut firewall), [0, 0, 3]);
}

/// Every removal looks at all open flows, so what goes at the same time goes in one call.
#[test]
fn members_and_rules_go_together_in_one_call() {
    let mut firewall = firewall(10);
    let now = Instant::now();
    let to_b = Destination::Device(B);
    for (id, source, destination, service) in [
        (1, A, to_b, "tcp/1"),
        (2, A, to_b, "tcp/2"),
        (3, A, to_b, "tcp/2-3"),
        (4, C, to_b, "tcp"),
        (5, B, Destination::Device(C), "tcp"),
    ] {
        firewall
            .add_rule(rule(id, source, destination, service))
            .unwrap();
    }
    let elsewhere = Peers {
        network: OTHER_NET,
        ..peers(C, B)
    };
    let service = "tcp".parse().unwrap();
    firewall
        .add_rule(Rule::new(RuleId(6), OTHER_NET, C, to_b, service).unwrap())
        .unwrap();
    let request = |from, to, port| packet(address(from), address(to), tcp(50000, port));
    let flows = [
        (peers(A, B), request(A, B, 1)),
        (peers(A, B), request(A, B, 2)),
        (peers(A, B), request(A, B, 3)),
        (peers(C, B), request(C, B, 4)),
        (peers(B, C), request(B, C, 5)),
        (elsewhere, request(C, B, 6)),
    ];
    for (peers, request) in &flows {
        assert!(matches!(
            firewall.check(now, *peers, request),
            Decision::Allow(_)
        ));
    }

    firewall.remove(NET, &[C], &[RuleId(1), RuleId(2)]);
    let left = flows.map(|(peers, request)| {
        let answers = Peers {
            from: peers.to,
            to: peers.from,
            ..peers
        };
        let Transport::Tcp {
            source,
            destination,
            ..
        } = request.transport
        else {
            unreachable!()
        };
        let answer = packet(
            request.destination,
            request.source,
            tcp(destination, source),
        );
        matches!(
            firewall.check(now, answers, &answer),
            Decision::AllowReply(_)
        )
    });
    // C is gone from this network only, and rule 3 still permits port 2.
    assert_eq!(left, [false, true, true, false, false, true]);
    assert_eq!(firewall.flow_count(), 3);
    // C's rules do not come back with it.
    firewall.add_member(NET, C, address(C)).unwrap();
    assert_eq!(
        firewall.check(now, peers(C, B), &request(C, B, 4)),
        Decision::Deny(DenyReason::NoRuleForDestination)
    );
}

#[test]
fn a_reused_address_does_not_inherit_access() {
    let mut firewall = firewall(10);
    let now = Instant::now();
    let lan = behind_a("192.168.10.0/24");
    firewall.add_rule(rule(1, B, lan, "tcp/443")).unwrap();
    let request = packet(address(B), E, tcp(50000, 443));
    assert_eq!(firewall.check(now, peers(B, A), &request), allow(1));

    firewall.remove(NET, &[B], &[]);
    assert_eq!(firewall.flow_count(), 0);
    assert_eq!(
        firewall.check(now, peers(B, A), &request),
        Decision::Deny(DenyReason::NotAMember(B))
    );
    let newcomer = DeviceId(9);
    firewall.add_member(NET, newcomer, address(B)).unwrap();
    let no_rule = Decision::Deny(DenyReason::NoRuleForDestination);
    assert_eq!(firewall.check(now, peers(newcomer, A), &request), no_rule);
    // B comes back with another address, and also starts from nothing.
    firewall
        .add_member(NET, B, Ipv4Addr::new(10, 10, 0, 99))
        .unwrap();
    let request = packet(Ipv4Addr::new(10, 10, 0, 99), E, tcp(50000, 443));
    assert_eq!(firewall.check(now, peers(B, A), &request), no_rule);
}

#[test]
fn fragments_pass_only_when_ports_do_not_matter() {
    let now = Instant::now();
    let fragment = |protocol| packet(address(B), E, Transport::LaterFragment { protocol });
    for (service, protocol, expected) in [
        ("tcp/443", 6, Decision::Deny(DenyReason::PortsUnknown)),
        ("tcp/1-65535", 6, Decision::Deny(DenyReason::PortsUnknown)),
        ("ping", 1, Decision::Deny(DenyReason::PortsUnknown)),
        ("tcp", 17, Decision::Deny(DenyReason::ServiceNotAllowed)),
        ("tcp", 6, allow(1)),
        ("udp", 17, allow(1)),
    ] {
        let mut firewall = firewall(10);
        firewall
            .add_rule(rule(1, B, behind_a("192.168.10.0/24"), service))
            .unwrap();
        let decision = firewall.check(now, peers(B, A), &fragment(protocol));
        assert_eq!(decision, expected, "{service} / protocol {protocol}");
        assert_eq!(firewall.flow_count(), 0);
    }
}

/// Random rules, revocations, requests and answers, compared with a model that
/// is too slow and simple to get wrong.
#[test]
fn random_use_matches_a_simple_model() {
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let mut pick = |choices: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 20) % choices
    };
    let devices = [A, B, C];
    let start = Instant::now();
    let mut firewall = firewall(usize::MAX);
    // (id, network, source, destination, first port, last port)
    let mut rules: Vec<(u64, u64, DeviceId, DeviceId, u16, u16)> = Vec::new();
    let mut flows: HashMap<(u64, DeviceId, DeviceId, u16, u16), Instant> = HashMap::new();
    let (mut allowed, mut replied, mut denied) = (0, 0, 0);
    for step in 0..100_000_u64 {
        let now = start + Duration::from_millis(step * 100);
        let network = 1 + pick(2);
        let from = devices[pick(3) as usize];
        let to = devices[pick(3) as usize];
        if from == to {
            continue;
        }
        let peers = Peers {
            network: NetworkId(network),
            from,
            to,
        };
        let (client, server) = (100 + pick(2) as u16, 1 + pick(4) as u16);
        match pick(20) {
            0 | 19 if rules.len() < 20 => {
                let last = server + pick(3) as u16;
                let service = format!("tcp/{server}-{last}").parse().unwrap();
                let destination = Destination::Device(to);
                let id = RuleId(step);
                let rule = Rule::new(id, peers.network, from, destination, service).unwrap();
                firewall.add_rule(rule).unwrap();
                rules.push((step, network, from, to, server, last));
            }
            1 if !rules.is_empty() => {
                let mut gone = Vec::new();
                while gone.is_empty() || (!rules.is_empty() && pick(2) == 0) {
                    let (id, ..) = rules.swap_remove(pick(rules.len() as u64) as usize);
                    gone.push(RuleId(id));
                }
                firewall.remove(peers.network, &[], &gone);
                flows.retain(|&(network, from, to, _, port), _| {
                    rules.iter().any(|&(_, n, f, t, first, last)| {
                        (n, f, t) == (network, from, to) && first <= port && port <= last
                    })
                });
            }
            2..=10 => {
                let kind = [syn, tcp][pick(2) as usize];
                let request = packet(address(from), address(to), kind(client, server));
                let expected = rules.iter().any(|&(_, n, f, t, first, last)| {
                    (n, f, t) == (network, from, to) && first <= server && server <= last
                });
                let decision = firewall.check(now, peers, &request);
                assert_eq!(matches!(decision, Decision::Allow(_)), expected);
                if expected {
                    flows.insert((network, from, to, client, server), now);
                    allowed += 1;
                } else {
                    denied += 1;
                }
            }
            _ => {
                let opens = pick(4) == 0;
                let kind = if opens { syn } else { tcp };
                let answer = packet(address(from), address(to), kind(server, client));
                let flow = flows.get_mut(&(network, to, from, client, server));
                let expected = flow.is_some_and(|last_seen| {
                    let open = now - *last_seen < TIMEOUT;
                    if open && !opens {
                        *last_seen = now;
                    }
                    open && !opens
                });
                let decision = firewall.check(now, peers, &answer);
                assert_eq!(matches!(decision, Decision::AllowReply(_)), expected);
                replied += u32::from(expected);
            }
        }
    }
    assert!(
        allowed > 1000 && replied > 1000 && denied > 1000,
        "{allowed} {replied} {denied}"
    );
}
