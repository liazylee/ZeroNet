//! Whole devices in memory.

mod common;
#[path = "common/net.rs"]
mod net;

use std::{
    net::Ipv4Addr,
    thread::sleep,
    time::{Duration, Instant},
};

use common::Device;
use meshnet_engine::{
    ConfigError, DropReason, Engine, Output, PeerChanges, PeerId, ReceiveError, TICK_INTERVAL,
};
use net::{
    ACK, NO_RULE, Net, RST, SYN, WRONG_SERVICE, devices, ip_packet, ping, pong, rogue, tcp,
    with_flags,
};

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

#[test]
fn a_modified_device_cannot_pose_as_another_or_use_us_as_a_router() {
    let [a, b, c] = devices();
    // C may do nothing at all. A may use everything on B.
    let mut net = Net::new(&[&a, &b, &c], &[("a", "b", "tcp"), ("a", "b", "ping")]);
    let now = net.now;
    let mut evil = net.intruder(&c, &b);
    let b_engine = net.engine(&b);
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

/// B is in the middle of a long answer and A only listens, so nobody would open the
/// conversation again.
#[test]
fn a_conversation_that_both_configs_allow_goes_on() {
    let [a, b, _] = devices();
    let (web, answer) = (tcp((&a, 5000), (&b, 443)), tcp((&b, 443), (&a, 5000)));
    for (old, new, goes_on) in [
        ("tcp/443", "tcp/443-444", true),
        ("tcp/443-444", "tcp/443", true),
        ("tcp", "tcp/443", true),
        ("tcp/443", "tcp/444", false),
        ("tcp/443", "udp", false),
    ] {
        let mut net = Net::new(&[&a, &b], &[("a", "b", old)]);
        net.delivers(&a, web.clone());
        net.delivers(&b, answer.clone());
        let now = net.now;
        for (device, peer) in [(&a, &b), (&b, &a)] {
            let config = device.config(&[peer], &[("a", "b", new)]);
            let _ = net.engine(device).apply(now, config).unwrap();
        }
        let expected = if goes_on {
            Ok(answer.clone())
        } else {
            Err(NO_RULE)
        };
        assert_eq!(net.send(&b, &answer), expected, "{old} -> {new}");
    }
}

/// New rules count before the old ones go, but not for whoever takes over an id or an
/// address in the same moment.
#[test]
fn a_device_that_replaces_another_inherits_no_conversation() {
    let [a, b, c] = devices();
    let fresh = Device::new("", 0);
    let (new_key, new_path) = (fresh.tunnel.clone(), fresh.path.clone());
    let replaced = [
        Device {
            tunnel: new_key,
            ..a.clone()
        },
        Device {
            path: new_path,
            ..a.clone()
        },
        Device {
            ip: c.ip,
            ..a.clone()
        },
        // Another device with the old address.
        Device {
            ip: a.ip,
            ..c.clone()
        },
    ];
    for new_a in replaced {
        let mut net = Net::new(&[&a, &b], &[("a", "b", "tcp/443")]);
        net.delivers(&a, tcp((&a, 5000), (&b, 443)));
        let now = net.now;
        let wider = [(new_a.name, "b", "tcp/443-444")];
        let config = b.config(&[&new_a], &wider);
        let _ = net.engine(&b).apply(now, config).unwrap();
        for (whose, to) in [("old", &a), ("new", &new_a)] {
            let answer = tcp((&b, 443), (to, 5000));
            assert!(net.engine(&b).from_tun(now, &answer).is_err(), "{whose}");
        }
        // The newcomer has the new rights, and starts for itself.
        net.nodes.retain(|(device, _)| device.id == b.id);
        net.join(&new_a, new_a.config(&[&b], &wider));
        net.delivers(&new_a, tcp((&new_a, 5000), (&b, 444)));
        net.delivers(&b, tcp((&b, 444), (&new_a, 5000)));
    }
}

/// B may start nothing. It keeps an old conversation alive for a week, and then connects
/// back to whatever listens on that port of A by now.
#[test]
fn the_side_that_answers_can_never_connect_back() {
    let [a, b, _] = devices();
    let mut net = Net::new(&[&a, &b], &[("a", "b", "tcp/443")]);
    let request = |flags| with_flags(tcp((&a, 40_000), (&b, 443)), flags);
    let answer = |flags| with_flags(tcp((&b, 443), (&a, 40_000)), flags);
    // A asks twice, as if the first SYN had been lost.
    net.delivers(&a, request(SYN));
    net.delivers(&a, request(SYN));
    net.delivers(&b, answer(SYN | ACK));
    net.delivers(&a, request(RST | ACK));
    let start = net.now;
    for minutes in (9..=7 * 24 * 60).step_by(9) {
        net.now = start + Duration::from_secs(minutes * 60);
        net.delivers(&b, answer(ACK));
    }
    // A sender without any checks, so A alone must stop it.
    let mut evil = net.intruder(&b, &a);
    let now = net.now;
    let engine = net.engine(&a);
    for company in [0, RST, 0x01, 0x08, 0xC0, !ACK] {
        let bytes = evil.send(&answer(SYN | company)).unwrap().unwrap().bytes;
        let output = engine.from_network(now, b.path_id(), &bytes);
        assert_eq!((output.to_tun, output.dropped), (None, Some(NO_RULE)));
    }
    assert_eq!(net.send(&b, &answer(SYN)), Err(NO_RULE));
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

/// The library may count a session from our answer to a call on, while our packets still wait
/// for the caller's next message. How many calls were lost before decides whether it does.
#[test]
fn packets_that_wait_next_to_a_session_go_with_their_rule_too() {
    let [a, b, _] = devices();
    let rules = [("a", "b", "tcp/443"), ("a", "b", "ping")];
    let mut with_session = 0;
    for lost in 0..8 {
        let mut net = Net::new(&[&a, &b], &rules);
        for _ in 0..lost {
            net.now += Duration::from_secs(2);
            let now = net.now;
            assert!(net.engine(&a).path_restored(now, b.path_id()).is_some());
        }
        net.now += Duration::from_secs(10);
        let now = net.now;
        let web = tcp((&a, 5000), (&b, 443));
        let _lost = net.engine(&a).from_tun(now, &web).unwrap();
        // B calls. Before it can confirm A's answer, A's rule goes.
        let call = net.engine(&b).tick(now);
        let answer = net.engine(&a).from_network(now, b.path_id(), &call[0].1);
        let stats = net.engine(&a).peer_stats(b.path_id()).unwrap();
        with_session += u32::from(stats.handshake_age.is_some());
        let config = a.config(&[&b], &rules[1..]);
        let _ = net.engine(&a).apply(now, config).unwrap();
        let fates = net.carry(&a, answer.to_network);
        assert!(!fates.contains(&Ok(web)), "after {lost} lost calls");
        let retry = net.engine(&a).tick(now);
        net.carry(&a, retry);
        net.delivers(&a, ping(&a, &b));
    }
    assert!(with_session > 0, "the case this is about did not come up");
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
