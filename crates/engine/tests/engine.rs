//! Whole devices in memory. The test plays the internet: it carries bytes between engines
//! and can deliver them late, twice, damaged, or under the wrong name.

mod common;

use std::{
    net::Ipv4Addr,
    thread::sleep,
    time::{Duration, Instant},
};

use common::{Device, Rule};
use meshnet_engine::{
    Config, ConfigError, DenyReason, DropReason, Engine, Output, PeerChanges, PeerId, ReceiveError,
    TICK_INTERVAL,
};

/// The bytes of a minimal IPv4 packet.
fn ip_packet(protocol: u8, from: Ipv4Addr, to: Ipv4Addr, body: &[u8]) -> Vec<u8> {
    let mut packet = vec![0; 20];
    packet[0] = 0x45;
    packet[2..4].copy_from_slice(&(20 + body.len() as u16).to_be_bytes());
    packet[8] = 64;
    packet[9] = protocol;
    packet[12..16].copy_from_slice(&from.octets());
    packet[16..20].copy_from_slice(&to.octets());
    packet.extend(body);
    packet
}

fn tcp(from: (&Device, u16), to: (&Device, u16)) -> Vec<u8> {
    let mut body = [0; 20];
    body[..2].copy_from_slice(&from.1.to_be_bytes());
    body[2..4].copy_from_slice(&to.1.to_be_bytes());
    ip_packet(6, from.0.ip, to.0.ip, &body)
}

fn ping(from: &Device, to: &Device) -> Vec<u8> {
    ip_packet(1, from.ip, to.ip, &[8, 0, 0, 0, 0, 1, 0, 0])
}

fn pong(from: &Device, to: &Device) -> Vec<u8> {
    ip_packet(1, from.ip, to.ip, &[0, 0, 0, 0, 0, 1, 0, 0])
}

struct Net {
    now: Instant,
    nodes: Vec<(Device, Engine)>,
}

impl Net {
    /// Everybody knows everybody and has the same rules.
    fn new(devices: &[&Device], rules: &[Rule]) -> Self {
        let mut net = Self {
            now: Instant::now(),
            nodes: Vec::new(),
        };
        for device in devices {
            let peers: Vec<_> = devices
                .iter()
                .copied()
                .filter(|d| d.id != device.id)
                .collect();
            net.join(device, device.config(&peers, rules));
        }
        net
    }

    fn join(&mut self, device: &Device, config: Config) {
        let (engine, changes) =
            Engine::new(config, device.tunnel.clone(), device.path_id(), self.now).unwrap();
        assert!(changes.removed.is_empty());
        self.nodes.push((device.clone(), engine));
    }

    fn engine(&mut self, device: &Device) -> &mut Engine {
        self.at(device.path_id()).unwrap()
    }

    fn at(&mut self, path_id: PeerId) -> Option<&mut Engine> {
        self.nodes
            .iter_mut()
            .find(|(d, _)| d.path_id() == path_id)
            .map(|(_, engine)| engine)
    }

    /// Carries datagrams, and whatever they cause, until everybody is quiet. Returns what
    /// happened to each inner packet: delivered, or dropped and why.
    fn carry(
        &mut self,
        from: &Device,
        sent: Vec<(PeerId, Vec<u8>)>,
    ) -> Vec<Result<Vec<u8>, DropReason>> {
        let now = self.now;
        let mut waiting: Vec<_> = sent
            .into_iter()
            .map(|(to, bytes)| (from.path_id(), to, bytes))
            .collect();
        let mut results = Vec::new();
        while !waiting.is_empty() {
            let (from, to, bytes) = waiting.remove(0);
            let Some(engine) = self.at(to) else { continue };
            let Output {
                to_tun,
                to_network,
                dropped,
            } = engine.from_network(now, from, &bytes);
            results.extend(to_tun.map(Ok));
            results.extend(dropped.map(Err));
            waiting.extend(
                to_network
                    .into_iter()
                    .map(|(next, bytes)| (to, next, bytes)),
            );
        }
        results
    }

    /// One packet from a program on `from`, all the way.
    fn send(&mut self, from: &Device, packet: &[u8]) -> Result<Vec<u8>, DropReason> {
        let now = self.now;
        let sent = self.engine(from).from_tun(now, packet)?;
        self.carry(from, sent.into_iter().collect())
            .pop()
            .expect("a fate for the packet")
    }

    fn delivers(&mut self, from: &Device, packet: Vec<u8>) {
        assert_eq!(self.send(from, &packet), Ok(packet));
    }

    /// `from` encrypts `packet` as if its own rules allowed it, and it is not carried yet.
    fn seal(&mut self, from: &Device, packet: &[u8]) -> Vec<u8> {
        let now = self.now;
        self.engine(from).from_tun(now, packet).unwrap().unwrap().1
    }
}

const NO_RULE: DropReason = DropReason::Denied(DenyReason::NoRuleForDestination);
const WRONG_SERVICE: DropReason = DropReason::Denied(DenyReason::ServiceNotAllowed);

fn devices() -> [Device; 3] {
    [
        Device::new("a", 1),
        Device::new("b", 2),
        Device::new("c", 3),
    ]
}

#[test]
fn allowed_traffic_and_its_replies_pass_and_nothing_else_does() {
    let [a, b, _] = devices();
    let mut net = Net::new(&[&a, &b], &[("a", "b", "ping"), ("a", "b", "tcp/443")]);
    net.delivers(&a, ping(&a, &b));
    net.delivers(&b, pong(&b, &a));
    for _ in 0..3 {
        net.delivers(&a, tcp((&a, 5000), (&b, 443)));
        net.delivers(&b, tcp((&b, 443), (&a, 5000)));
    }
    assert_eq!(net.send(&a, &tcp((&a, 5000), (&b, 22))), Err(WRONG_SERVICE));
    // The reverse direction needs its own permission.
    assert_eq!(net.send(&b, &tcp((&b, 5000), (&a, 443))), Err(NO_RULE));
    assert_eq!(net.send(&b, &tcp((&b, 443), (&a, 5001))), Err(NO_RULE));
    assert_eq!(net.send(&b, &ping(&b, &a)), Err(NO_RULE));

    let counters = net.engine(&b).counters();
    assert_eq!((counters.incoming.passed, counters.outgoing.passed), (4, 4));
    assert_eq!(counters.outgoing.denied.no_rule_for_destination, 3);
    assert_eq!(
        net.engine(&a)
            .counters()
            .outgoing
            .denied
            .service_not_allowed,
        1
    );
}

/// The test this whole crate exists for.
#[test]
fn the_receiver_denies_what_a_permissive_sender_lets_out() {
    let [a, b, _] = devices();
    let mut net = Net {
        now: Instant::now(),
        nodes: Vec::new(),
    };
    net.join(
        &a,
        a.config(
            &[&b],
            &[("a", "b", "tcp"), ("a", "b", "ping"), ("b", "a", "tcp")],
        ),
    );
    net.join(&b, b.config(&[&a], &[("a", "b", "tcp/443")]));

    assert_eq!(net.send(&a, &tcp((&a, 5000), (&b, 22))), Err(WRONG_SERVICE));
    assert_eq!(net.send(&a, &ping(&a, &b)), Err(WRONG_SERVICE));
    // A "reply" to a conversation that B never started.
    assert_eq!(
        net.send(&a, &tcp((&a, 443), (&b, 5000))),
        Err(WRONG_SERVICE)
    );
    net.delivers(&a, tcp((&a, 5000), (&b, 443)));
    assert_eq!(
        net.engine(&b)
            .counters()
            .incoming
            .denied
            .service_not_allowed,
        3
    );
}

/// A device whose software was modified: it does no checks and encrypts anything.
fn rogue(device: &Device, target: &Device, target_ips: &str) -> meshnet_tunnel::Tunnel {
    let mut tunnel = meshnet_tunnel::Tunnel::new(device.tunnel.clone());
    tunnel
        .add_peer(meshnet_tunnel::PeerConfig {
            public_key: target.tunnel.public_key(),
            allowed_ips: vec![target_ips.parse().unwrap()],
            keepalive_secs: None,
        })
        .unwrap();
    tunnel
}

#[test]
fn a_modified_device_cannot_pose_as_another_or_use_us_as_a_router() {
    let [a, b, c] = devices();
    // C may do nothing at all. A may use everything on B.
    let mut net = Net::new(&[&a, &b, &c], &[("a", "b", "tcp"), ("a", "b", "ping")]);
    let now = net.now;
    let mut evil = rogue(&c, &b, "0.0.0.0/0");
    let b_engine = net.engine(&b);
    let start = evil.connect(&b.tunnel.public_key()).unwrap().bytes;
    let answer = b_engine
        .from_network(now, c.path_id(), &start)
        .to_network
        .remove(0)
        .1;
    for confirm in evil.receive(&answer, None).unwrap().replies {
        let _ = b_engine.from_network(now, c.path_id(), &confirm);
    }
    let mut attack = |arrived_from: &Device, packet: Vec<u8>| {
        let bytes = evil.send(&packet).unwrap().unwrap().bytes;
        let output = b_engine.from_network(now, arrived_from.path_id(), &bytes);
        assert_eq!(output.to_tun, None);
        output.dropped.unwrap()
    };

    // C writes A's address on its packet.
    let spoofed = ping(&a, &b);
    let not_allowed = DropReason::Decrypt(ReceiveError::SourceNotAllowed {
        peer: c.tunnel.public_key(),
        source_ip: a.ip.into(),
    });
    assert_eq!(attack(&c, spoofed.clone()), not_allowed);
    // Even arriving under A's path identity does not help.
    assert_eq!(attack(&a, spoofed), not_allowed);
    assert_eq!(attack(&a, ping(&c, &b)), NO_RULE);
    // Packets that are not for B.
    assert_eq!(attack(&c, ping(&c, &a)), DropReason::WrongDestination(a.ip));
    let elsewhere = Ipv4Addr::new(192, 168, 1, 1);
    let packet = ip_packet(1, c.ip, elsewhere, &[8, 0, 0, 0, 0, 1, 0, 0]);
    assert_eq!(attack(&c, packet), DropReason::WrongDestination(elsewhere));

    let counters = b_engine.counters();
    assert_eq!(counters.tunnel.source_not_allowed, 2);
    assert_eq!(counters.incoming.wrong_destination, 2);
    assert_eq!(counters.incoming.denied.no_rule_for_destination, 1);
    assert_eq!(counters.arrived_under_other_peer, 1);
    assert_eq!(counters.incoming.passed, 0);
}

/// A genuine datagram is judged by who made it, wherever it came in, and answers go to
/// its maker's own path identity.
#[test]
fn a_datagram_under_the_wrong_path_identity_is_judged_by_its_real_sender() {
    let [a, b, c] = devices();
    let mut net = Net::new(&[&a, &b, &c], &[("a", "b", "tcp/443")]);
    let now = net.now;
    // A's handshake start reaches B under C's name. The answer goes to A.
    let start = net.seal(&a, &tcp((&a, 5000), (&b, 443)));
    let output = net.engine(&b).from_network(now, c.path_id(), &start);
    assert_eq!(output.to_network.len(), 1);
    assert_eq!(output.to_network[0].0, a.path_id());
    assert_eq!(
        net.carry(&b, output.to_network),
        [Ok(tcp((&a, 5000), (&b, 443)))]
    );

    // So does a stranger's name.
    let packet = tcp((&a, 5001), (&b, 443));
    let bytes = net.seal(&a, &packet);
    let output = net.engine(&b).from_network(now, PeerId([7; 32]), &bytes);
    assert_eq!(output.to_tun, Some(packet));

    // C's own packet under A's name gets C's rights, which are none.
    let permissive = c.config(&[&a, &b], &[("c", "b", "tcp")]);
    let _ = net.engine(&c).apply(now, permissive).unwrap();
    assert_eq!(net.send(&c, &tcp((&c, 5000), (&b, 443))), Err(NO_RULE));
    let bytes = net.seal(&c, &tcp((&c, 5000), (&b, 443)));
    let output = net.engine(&b).from_network(now, a.path_id(), &bytes);
    assert_eq!((output.to_tun, output.dropped), (None, Some(NO_RULE)));
    assert_eq!(net.engine(&b).counters().arrived_under_other_peer, 3);
}

/// Under a flood, the tunnel answers without knowing whom. Only then does the path
/// identity decide where the answer goes.
#[test]
fn a_challenge_during_a_flood_goes_back_where_the_datagram_came_from() {
    let [a, b, c] = devices();
    let mut net = Net::new(&[&a, &b], &[("a", "b", "ping")]);
    let now = net.now;
    let junk = rogue(&c, &b, "0.0.0.0/0")
        .connect(&b.tunnel.public_key())
        .unwrap()
        .bytes;
    let start = net.seal(&a, &ping(&a, &b));
    let b_engine = net.engine(&b);
    let mut challenged = None;
    for _ in 0..300 {
        let output = b_engine.from_network(now, c.path_id(), &junk);
        if let Some((to, _)) = output.to_network.first() {
            challenged = Some(*to);
        }
    }
    assert_eq!(challenged, Some(c.path_id()));
    let output = b_engine.from_network(now, a.path_id(), &start);
    assert_eq!(output.to_network[0].0, a.path_id());
}

#[test]
fn revoking_a_rule_stops_its_open_flow_and_no_other() {
    let [a, b, c] = devices();
    let rules = [
        ("a", "b", "tcp/443"),
        ("a", "b", "tcp/22"),
        ("c", "b", "tcp/443"),
    ];
    let mut net = Net::new(&[&a, &b, &c], &rules);
    let (web, web_reply) = (tcp((&a, 5000), (&b, 443)), tcp((&b, 443), (&a, 5000)));
    let (ssh, ssh_reply) = (tcp((&a, 5001), (&b, 22)), tcp((&b, 22), (&a, 5001)));
    for (from, packet) in [(&a, &web), (&b, &web_reply), (&a, &ssh), (&b, &ssh_reply)] {
        net.delivers(from, packet.clone());
    }
    net.delivers(&c, tcp((&c, 5000), (&b, 443)));
    let in_flight = net.seal(&a, &web);

    let now = net.now;
    let changes = net
        .engine(&b)
        .apply(now, b.config(&[&a, &c], &rules[1..]))
        .unwrap();
    assert!(changes.added.is_empty() && changes.removed.is_empty());
    // A has not heard the news, so B alone must stop it.
    let output = net.engine(&b).from_network(now, a.path_id(), &in_flight);
    assert_eq!((output.to_tun, output.dropped), (None, Some(WRONG_SERVICE)));
    assert_eq!(net.send(&a, &web), Err(WRONG_SERVICE));
    assert_eq!(net.send(&b, &web_reply), Err(NO_RULE));
    // No new handshakes, no lost flows for the rest.
    net.delivers(&b, ssh_reply);
    net.delivers(&a, ssh);
    net.delivers(&b, tcp((&b, 443), (&c, 5000)));
}

#[test]
fn revoking_a_rule_also_stops_packets_still_waiting_for_a_handshake() {
    let [a, b, _] = devices();
    let rules = [("a", "b", "tcp/443"), ("a", "b", "ping")];
    let mut net = Net::new(&[&a, &b], &rules);
    let now = net.now;
    let start = net
        .engine(&a)
        .from_tun(now, &tcp((&a, 5000), (&b, 443)))
        .unwrap();
    let _ = net
        .engine(&a)
        .apply(now, a.config(&[&b], &rules[1..]))
        .unwrap();
    // B still allows it. The old handshake comes to nothing, the next one works.
    assert!(
        !net.carry(&a, start.into_iter().collect())
            .iter()
            .any(Result::is_ok)
    );
    let retry = net.engine(&a).tick(now);
    assert_eq!(retry.len(), 1);
    assert_eq!(net.carry(&a, retry), []);
    net.delivers(&a, ping(&a, &b));
}

#[test]
fn a_removed_peer_is_gone_at_once_and_does_not_disturb_others() {
    let [a, b, c] = devices();
    let rules = [("a", "b", "ping"), ("c", "b", "tcp")];
    let mut net = Net::new(&[&a, &b, &c], &rules);
    net.delivers(&a, ping(&a, &b));
    net.delivers(&c, tcp((&c, 1), (&b, 2)));
    let in_flight = net.seal(&a, &ping(&a, &b));

    let now = net.now;
    let changes = net
        .engine(&b)
        .apply(now, b.config(&[&c], &rules[1..]))
        .unwrap();
    assert_eq!(changes.removed, [a.path_id()]);
    assert!(changes.added.is_empty());
    let output = net.engine(&b).from_network(now, a.path_id(), &in_flight);
    assert_eq!(
        output.dropped,
        Some(DropReason::Decrypt(ReceiveError::NoSession))
    );
    let start = rogue(&a, &b, "0.0.0.0/0")
        .connect(&b.tunnel.public_key())
        .unwrap();
    let output = net.engine(&b).from_network(now, a.path_id(), &start.bytes);
    let unknown = ReceiveError::UnknownPeer(a.tunnel.public_key());
    assert_eq!(
        output,
        Output {
            dropped: Some(DropReason::Decrypt(unknown)),
            ..Output::default()
        }
    );
    assert_eq!(
        net.send(&b, &pong(&b, &a)),
        Err(DropReason::WrongDestination(a.ip))
    );
    net.delivers(&b, tcp((&b, 2), (&c, 1)));
}

#[test]
fn a_replaced_key_ends_the_old_device_and_admits_the_new_one() {
    let [a, b, _] = devices();
    let rules = [("a", "b", "ping")];
    let mut net = Net::new(&[&a, &b], &rules);
    net.delivers(&a, ping(&a, &b));
    let in_flight = net.seal(&a, &ping(&a, &b));

    let new_a = Device {
        tunnel: Device::new("", 0).tunnel,
        ..a.clone()
    };
    let now = net.now;
    let changes = net
        .engine(&b)
        .apply(now, b.config(&[&new_a], &rules))
        .unwrap();
    assert_eq!(changes.removed, [a.path_id()]);
    assert_eq!(changes.added[0].path_id, a.path_id());
    // The flow the old key opened is closed too.
    assert_eq!(net.send(&b, &pong(&b, &a)), Err(NO_RULE));
    assert!(
        net.engine(&b)
            .from_network(now, a.path_id(), &in_flight)
            .to_tun
            .is_none()
    );

    net.nodes.remove(0);
    net.join(&new_a, new_a.config(&[&b], &rules));
    net.delivers(&new_a, ping(&new_a, &b));
}

/// Everything about a peer can move at once, including two peers swapping addresses.
#[test]
fn swapped_addresses_and_changed_paths() {
    let [a, b, c] = devices();
    let rules = [("a", "b", "ping"), ("c", "b", "tcp")];
    let mut net = Net::new(&[&a, &b, &c], &rules);
    net.delivers(&a, ping(&a, &b));
    let now = net.now;

    // Only a new way to reach A: the session and its flow survive.
    let text = b.config_text(&[&a, &c], &rules);
    let own_line = format!("address = \"{}\"\n", a.ip);
    let config = text.replace(
        &own_line,
        &format!("{own_line}static_addresses = [\"192.0.2.1:9\"]\n"),
    );
    let changes = net.engine(&b).apply(now, config.parse().unwrap()).unwrap();
    assert_eq!(
        (changes.removed, changes.added.len()),
        (vec![a.path_id()], 1)
    );
    assert_eq!(
        changes.added[0].static_addresses,
        ["192.0.2.1:9".parse().unwrap()]
    );
    net.delivers(&b, pong(&b, &a));

    let (a2, c2) = (
        Device {
            ip: c.ip,
            ..a.clone()
        },
        Device {
            ip: a.ip,
            ..c.clone()
        },
    );
    let changes = net
        .engine(&b)
        .apply(now, b.config(&[&a2, &c2], &rules))
        .unwrap();
    assert_eq!((changes.removed.len(), changes.added.len()), (2, 2));
    net.nodes.retain(|(device, _)| device.id == b.id);
    net.join(&a2, a2.config(&[&b, &c2], &rules));
    net.join(&c2, c2.config(&[&b, &a2], &rules));
    net.delivers(&a2, ping(&a2, &b));
    assert_eq!(
        net.send(&c2, &tcp((&c2, 1), (&b, 2))),
        Ok(tcp((&c2, 1), (&b, 2)))
    );
}

#[test]
fn a_refused_config_changes_nothing() {
    let [a, b, c] = devices();
    let rules = [("a", "b", "ping")];
    let mut net = Net::new(&[&a, &b], &rules);
    net.delivers(&a, ping(&a, &b));
    let now = net.now;
    let before = net.engine(&b).config().clone();

    // Each also drops the rule and adds C, which must not happen half-way.
    let good = b.config_text(&[&a, &c], &[]);
    let same_key = Device {
        tunnel: b.tunnel.clone(),
        ..c.clone()
    };
    let zero_key = good.replace(
        &c.tunnel.public_key().to_string(),
        &format!("{}=", "A".repeat(43)),
    );
    let cases = [
        (
            b.config_text(&[&a, &same_key], &[]),
            "peer \"c\": the tunnel key is already used by this device",
        ),
        (
            zero_key,
            "peer \"c\": tunnel_key is one of a few values that give no secrecy",
        ),
        (
            good.replacen("id = 2", "id = 9", 1),
            "changing this device's id needs a restart",
        ),
        (
            good.replacen("10.77.0.12", "10.77.0.99", 1),
            "changing this device's address needs a restart",
        ),
        (
            good.replacen("0/24", "0/25", 1),
            "changing the network needs a restart",
        ),
        (
            good.replacen("tunnel.key", "other.key", 1),
            "changing this device's key files needs a restart",
        ),
        (
            good.replacen(
                "[[peers]]",
                "[connection]\nlisten = \"0.0.0.0:1\"\n[[peers]]",
                1,
            ),
            "changing the [connection] settings needs a restart",
        ),
    ];
    for (text, expected) in cases {
        let error: ConfigError = net
            .engine(&b)
            .apply(now, text.parse().unwrap())
            .unwrap_err();
        assert_eq!(error.to_string(), expected);
        assert_eq!(net.engine(&b).config(), &before);
        net.delivers(&b, pong(&b, &a));
        net.delivers(&a, ping(&a, &b));
        assert!(net.engine(&b).peer_stats(c.path_id()).is_none());
    }
}

#[test]
fn unusable_packets_from_the_card_are_counted_by_reason() {
    let [a, b, _] = devices();
    let mut net = Net::new(&[&a, &b], &[("a", "b", "ping")]);
    let now = net.now;
    let engine = net.engine(&a);
    let mut ipv6 = [0; 40];
    ipv6[0] = 0x60;
    assert_eq!(engine.from_tun(now, &ipv6), Err(DropReason::Ipv6));
    assert!(matches!(
        engine.from_tun(now, &[]),
        Err(DropReason::Unparseable(_))
    ));
    assert!(matches!(
        engine.from_tun(now, &[0x45; 10]),
        Err(DropReason::Unparseable(_))
    ));
    let nobody = Ipv4Addr::new(224, 0, 0, 251);
    let multicast = ip_packet(17, a.ip, nobody, &[0; 8]);
    assert_eq!(
        engine.from_tun(now, &multicast),
        Err(DropReason::WrongDestination(nobody))
    );
    // Another program on this computer uses an address that is not the virtual one.
    let foreign = ip_packet(
        1,
        Ipv4Addr::new(192, 168, 1, 5),
        b.ip,
        &[8, 0, 0, 0, 0, 1, 0, 0],
    );
    assert!(matches!(
        engine.from_tun(now, &foreign),
        Err(DropReason::Denied(_))
    ));

    let outgoing = engine.counters().outgoing;
    assert_eq!(
        (
            outgoing.ipv6,
            outgoing.unparseable,
            outgoing.wrong_destination
        ),
        (1, 2, 1)
    );
    assert_eq!(
        (outgoing.denied.wrong_source_address, outgoing.passed),
        (1, 0)
    );
}

#[test]
fn tick_connects_every_peer_and_keeps_checking() {
    let [a, b, _] = devices();
    let mut net = Net::new(&[&a, &b], &[("a", "b", "ping")]);
    net.now += Duration::from_secs(3);
    let now = net.now;
    let start = net.engine(&a).tick(now);
    assert_eq!(
        start.iter().map(|(to, _)| *to).collect::<Vec<_>>(),
        [b.path_id()]
    );
    assert_eq!(net.engine(&a).tick(now), []);
    // The start was lost. The path comes back: no waiting.
    let now = now + Duration::from_secs(1);
    let again = net.engine(&a).path_restored(now, b.path_id()).unwrap();
    assert_eq!(net.engine(&a).tick(now), []);
    // Lost too. The next check is 30 to 60 seconds away.
    let early = net.engine(&a).tick(now + Duration::from_secs(29));
    assert_eq!(early, []);
    let later = net.engine(&a).tick(now + Duration::from_secs(60));
    assert_eq!(later.len(), 1);
    assert_ne!(later[0], again);
    net.carry(&a, later);
    assert!(
        net.engine(&a)
            .peer_stats(b.path_id())
            .unwrap()
            .handshake_age
            .is_some()
    );
    // With a session there is nothing to do.
    assert_eq!(net.engine(&a).path_restored(now, b.path_id()), None);
    assert_eq!(net.engine(&a).tick(now + Duration::from_secs(120)), []);
    assert_eq!(net.engine(&a).path_restored(now, PeerId([0; 32])), None);
}

/// Found by running real agents: both sides find the path at the same moment as their
/// first routine attempt. Two crossing pairs of handshakes used to cancel each other out,
/// which left both sides without a session for up to a minute.
#[test]
fn both_sides_starting_at_once_and_twice_still_get_a_session() {
    let [a, b, _] = devices();
    let mut net = Net::new(&[&a, &b], &[("a", "b", "ping")]);
    net.now += Duration::from_secs(3);
    let now = net.now;
    let mut starts = Vec::new();
    for (from, to) in [(&a, &b), (&b, &a)] {
        let mut sent = net.engine(from).tick(now);
        sent.extend(net.engine(from).path_restored(now, to.path_id()));
        assert_eq!(sent.len(), 1, "the second start would undo the first");
        starts.push((from, sent));
    }
    // Every start is on its way before any arrives.
    let mut answers = Vec::new();
    for (from, sent) in starts {
        for (to, bytes) in sent {
            let output = net
                .at(to)
                .unwrap()
                .from_network(now, from.path_id(), &bytes);
            answers.push((if to == a.path_id() { &a } else { &b }, output.to_network));
        }
    }
    for (from, sent) in answers {
        net.carry(from, sent);
    }
    for (from, to) in [(&a, &b), (&b, &a)] {
        let stats = net.engine(from).peer_stats(to.path_id()).unwrap();
        assert!(stats.handshake_age.is_some());
    }
    // The second start was not forgotten, only put off, and is now unnecessary.
    let later = now + Duration::from_secs(1);
    assert_eq!(net.engine(&a).tick(later), []);
    net.delivers(&a, ping(&a, &b));
}

/// boringtun reads the real clock, so this takes real minutes. Run it with `--ignored`.
#[test]
#[ignore = "takes up to 160 seconds"]
fn a_peer_given_up_on_is_found_again() {
    let [a, b, _] = devices();
    let mut net = Net::new(&[&a, &b], &[("a", "b", "ping")]);
    let begin = Instant::now();
    let stats = |net: &mut Net| net.engine(&a).peer_stats(b.path_id()).unwrap();
    // B is unreachable: everything A sends is lost.
    // That takes 90 seconds. Now and then the engine's own next attempt falls into the very
    // same tick. Then we do not see that the library gave up, and it takes a second round.
    while !stats(&mut net).gave_up {
        assert!(begin.elapsed() < Duration::from_secs(200));
        sleep(TICK_INTERVAL);
        let _ = net.engine(&a).tick(Instant::now());
    }
    println!("gave up after {:?}", begin.elapsed());
    // B is back, and nobody tells A.
    let back = Instant::now();
    while stats(&mut net).handshake_age.is_none() {
        assert!(back.elapsed() < Duration::from_secs(65));
        sleep(TICK_INTERVAL);
        net.now = Instant::now();
        let now = net.now;
        let sent = net.engine(&a).tick(now);
        net.carry(&a, sent);
    }
    println!("connected after {:?}", begin.elapsed());
    net.delivers(&a, ping(&a, &b));
}

/// The tunnel refuses a handshake with an earlier time than the last one. So a device that
/// restarted with an earlier clock cannot call, and must be called.
#[test]
fn a_device_that_restarts_with_an_earlier_clock_gets_a_session_again() {
    let [a, b, c] = devices();
    let rules = [("a", "b", "ping")];
    let mut net = Net::new(&[&a, &b], &rules);
    let first_call = |net: &mut Net| {
        net.now += Duration::from_secs(3);
        let now = net.now;
        net.engine(&a).tick(now)
    };
    // What the restarted A will say: made before the first A calls, so its time is earlier.
    let mut restarted = Net::new(&[&a, &b], &rules);
    let early = first_call(&mut restarted);
    assert_eq!(early.len(), 1);
    sleep(Duration::from_millis(20));
    net.delivers(&a, ping(&a, &b));

    // B still has its half of the session with the first A, and nobody asks B to send.
    let place = net.nodes.iter().position(|(d, _)| d.id == a.id).unwrap();
    net.nodes[place] = restarted.nodes.remove(place);
    net.now += Duration::from_secs(10);
    let old = DropReason::Decrypt(ReceiveError::OldHandshake(a.tunnel.public_key()));
    assert_eq!(net.carry(&a, early.clone()), [Err(old.clone())]);
    net.delivers(&a, ping(&a, &b));

    // Somebody who plays the recording again and again gets one call in five seconds, and
    // what is said in the session goes on.
    let mut calls = 0;
    for _ in 0..8 {
        net.now += Duration::from_millis(2_500);
        let (now, somewhere_else) = (net.now, c.path_id());
        let output = net
            .engine(&b)
            .from_network(now, somewhere_else, &early[0].1);
        assert_eq!(output.dropped, Some(old.clone()));
        assert!(output.to_network.iter().all(|(to, _)| *to == a.path_id()));
        calls += output.to_network.len();
        net.carry(&b, output.to_network);
        net.delivers(&a, ping(&a, &b));
    }
    assert_eq!(calls, 4);
}

/// Damaged, repeated and misdirected bytes, and random packets, against a simple model:
/// whatever B delivers must be a TCP packet from A to B on port 443, sent by A.
#[test]
fn random_input_never_panics_or_gets_past_the_rules() {
    let [a, b, c] = devices();
    let mut net = Net {
        now: Instant::now(),
        nodes: Vec::new(),
    };
    net.join(
        &a,
        a.config(
            &[&b, &c],
            &[("a", "b", "tcp"), ("a", "b", "udp"), ("a", "b", "ping")],
        ),
    );
    net.join(&b, b.config(&[&a, &c], &[("a", "b", "tcp/443")]));
    net.delivers(&a, tcp((&a, 1), (&b, 443)));
    let now = net.now;
    let mut state = 0x2545_F491_4F6C_DD1D_u64;
    let mut random = |below: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state as usize % below
    };
    let (mut delivered, mut denied) = (0, 0);
    for _ in 0..20_000 {
        let ports = (random(3) as u16 + 1, [22, 443, 444][random(3)]);
        let mut packet = match random(4) {
            0 => ping(&a, &b),
            1 => ip_packet(17, a.ip, b.ip, &[0; 8]),
            _ => tcp((&a, ports.0), (&b, ports.1)),
        };
        if random(4) == 0 {
            let at = random(packet.len());
            packet[at] = random(256) as u8;
        }
        let Ok(Some((_, mut bytes))) = net.engine(&a).from_tun(now, &packet) else {
            continue;
        };
        let damaged = random(3) == 0;
        if damaged {
            let at = random(bytes.len());
            bytes[at] ^= 1 << random(8);
            bytes.truncate(random(bytes.len()) + 1);
        }
        let under = [a.path_id(), c.path_id(), PeerId([random(256) as u8; 32])][random(3)];
        let engine = net.engine(&b);
        let output = engine.from_network(now, under, &bytes);
        match output.to_tun {
            Some(packet) => {
                assert!(!damaged);
                assert_eq!(
                    (packet[9], &packet[22..24]),
                    (6, &443_u16.to_be_bytes()[..])
                );
                assert_eq!(
                    (&packet[12..16], &packet[16..20]),
                    (&a.ip.octets()[..], &b.ip.octets()[..])
                );
                delivered += 1;
            }
            None => denied += 1,
        }
        assert_eq!(
            engine.from_network(now, under, &bytes).to_tun,
            None,
            "a repeat"
        );
        let noise: Vec<u8> = (0..random(200)).map(|_| random(256) as u8).collect();
        assert_eq!(engine.from_network(now, under, &noise).to_tun, None);
        let _ = engine.from_tun(now, &noise);
    }
    assert!(delivered > 1000 && denied > 1000, "{delivered} {denied}");
}

#[test]
fn debug_output_holds_no_secrets() {
    let [a, b, _] = devices();
    let config = a.config(&[&b], &[]);
    let (engine, changes): (Engine, PeerChanges) =
        Engine::new(config, a.tunnel.clone(), a.path_id(), Instant::now()).unwrap();
    let shown = format!("{engine:?} {changes:?} {:?}", engine.config());
    assert!(!shown.contains(&a.tunnel.expose_base64()));
    assert!(shown.contains("ProbeKey(secret)"));
}
