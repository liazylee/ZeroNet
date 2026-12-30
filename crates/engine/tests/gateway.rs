//! Machines without MeshNet, behind a gateway. The test also plays the gateway's operating
//! system, which passes packets on to its LAN and brings the answers back.

mod common;
#[path = "common/net.rs"]
mod net;

use std::{net::Ipv4Addr, time::Instant};

use common::{Device, Rule};
use meshnet_engine::{ConfigError, DenyReason, DropReason, ReceiveError};
use net::{ACK, NO_RULE, Net, SYN, WRONG_SERVICE, ip_packet, ping, pong, with_flags};

const LAN: &str = "192.168.10.0/24";
const CAMERA: Ipv4Addr = Ipv4Addr::new(192, 168, 10, 50);
const PRINTER: Ipv4Addr = Ipv4Addr::new(192, 168, 10, 51);
const WEB: Rule = ("laptop", "192.168.10.50", "tcp/443");

fn laptop_gateway_guest() -> [Device; 3] {
    [
        Device::new("laptop", 1),
        Device::new("gateway", 2).publishing(&[LAN]),
        Device::new("guest", 3),
    ]
}

fn tcp(from: (Ipv4Addr, u16), to: (Ipv4Addr, u16)) -> Vec<u8> {
    let mut body = [0; 20];
    body[..2].copy_from_slice(&from.1.to_be_bytes());
    body[2..4].copy_from_slice(&to.1.to_be_bytes());
    ip_packet(6, from.0, to.0, &body)
}

fn claims(claimed: Ipv4Addr, sender: &Device) -> DropReason {
    DropReason::Denied(DenyReason::WrongSourceAddress {
        claimed,
        expected: sender.ip,
    })
}

#[test]
fn a_rule_opens_one_service_on_one_machine_and_its_answers_come_back() {
    let [laptop, gateway, guest] = laptop_gateway_guest();
    // Everybody but the gateway wrote a rule for the whole network, and more.
    let greedy = [
        WEB,
        ("laptop", LAN, "tcp"),
        ("laptop", LAN, "ping"),
        ("guest", LAN, "tcp"),
    ];
    let mut net = Net {
        now: Instant::now(),
        nodes: Vec::new(),
    };
    net.join(&laptop, laptop.config(&[&gateway, &guest], &greedy));
    net.join(&guest, guest.config(&[&laptop, &gateway], &greedy));
    net.join(&gateway, gateway.config(&[&laptop, &guest], &[WEB]));

    net.delivers(&laptop, tcp((laptop.ip, 5000), (CAMERA, 443)));
    net.delivers(&gateway, tcp((CAMERA, 443), (laptop.ip, 5000)));

    for (who, packet, why) in [
        (&laptop, tcp((laptop.ip, 5000), (CAMERA, 22)), WRONG_SERVICE),
        (&laptop, tcp((laptop.ip, 5000), (PRINTER, 443)), NO_RULE),
        (
            &laptop,
            ip_packet(1, laptop.ip, CAMERA, &[8, 0, 0, 0, 0, 1, 0, 0]),
            WRONG_SERVICE,
        ),
        (&guest, tcp((guest.ip, 5000), (CAMERA, 443)), NO_RULE),
    ] {
        assert_eq!(net.send(who, &packet), Err(why));
    }
    let counters = net.engine(&gateway).counters();
    assert_eq!(counters.incoming.passed, 1);
    assert_eq!(counters.incoming.denied.no_rule_for_destination, 2);
    assert_eq!(counters.incoming.denied.service_not_allowed, 2);
}

#[test]
fn publishing_alone_permits_nothing() {
    let [laptop, gateway, _] = laptop_gateway_guest();
    let on_gateway = ("laptop", "gateway", "tcp");
    let mut net = Net::new(&[&laptop, &gateway], &[on_gateway]);
    let packet = tcp((laptop.ip, 5000), (CAMERA, 443));
    assert_eq!(net.send(&laptop, &packet), Err(NO_RULE));
    // A laptop that sends it anyway.
    let now = net.now;
    let rules = [on_gateway, ("laptop", LAN, "tcp")];
    let config = laptop.config(&[&gateway], &rules);
    let _ = net.engine(&laptop).apply(now, config).unwrap();
    assert_eq!(net.send(&laptop, &packet), Err(NO_RULE));
    assert_eq!(net.engine(&gateway).counters().incoming.passed, 0);
}

#[test]
fn a_gateway_accepts_only_packets_for_the_networks_it_publishes() {
    let [laptop, gateway, _] = laptop_gateway_guest();
    let mut net = Net::new(&[&gateway], &[]);
    let now = net.now;
    // The laptop believes that the gateway leads to a second network, and has permission.
    let believed = gateway.publishing(&[LAN, "172.30.0.0/24"]);
    let rules = [("laptop", "172.30.0.0/24", "tcp"), WEB];
    net.join(&laptop, laptop.config(&[&believed], &rules));
    let config = gateway.config(&[&laptop], &[WEB]);
    let _ = net.engine(&gateway).apply(now, config).unwrap();

    let elsewhere = Ipv4Addr::new(172, 30, 0, 2);
    let packet = tcp((laptop.ip, 5000), (elsewhere, 443));
    let refused = Err(DropReason::WrongDestination(elsewhere));
    assert_eq!(net.send(&laptop, &packet), refused);
    let packet = tcp((laptop.ip, 5000), (CAMERA, 443));
    net.delivers(&laptop, packet);
}

/// Neither the gateway's own engine nor the laptop's lets a LAN machine begin.
#[test]
fn a_machine_behind_the_gateway_cannot_start_a_conversation() {
    let [laptop, gateway, _] = laptop_gateway_guest();
    let rules = [
        WEB,
        ("laptop", "gateway", "tcp"),
        ("gateway", "laptop", "tcp"),
    ];
    let mut net = Net::new(&[&laptop, &gateway], &rules);
    net.delivers(&laptop, tcp((laptop.ip, 5000), (CAMERA, 443)));
    let started_by_camera = [
        tcp((CAMERA, 40000), (laptop.ip, 22)),
        tcp((CAMERA, 443), (laptop.ip, 5001)),
        // Exactly where an answer would be let in, but it asks for a new connection.
        with_flags(tcp((CAMERA, 443), (laptop.ip, 5000)), SYN),
        ip_packet(1, CAMERA, laptop.ip, &[8, 0, 0, 0, 0, 1, 0, 0]),
    ];
    for packet in &started_by_camera {
        let refused = Err(claims(CAMERA, &gateway));
        assert_eq!(net.send(&gateway, packet), refused);
    }
    let answer = with_flags(tcp((CAMERA, 443), (laptop.ip, 5000)), SYN | ACK);
    net.delivers(&gateway, answer);

    // A gateway without any checks. It is a new device to the laptop: no open flows.
    let mut net = Net::new(&[&laptop], &[]);
    let now = net.now;
    let config = laptop.config(&[&gateway], &rules);
    let _ = net.engine(&laptop).apply(now, config).unwrap();
    let mut evil = net.intruder(&gateway, &laptop);
    let engine = net.engine(&laptop);
    for packet in &started_by_camera {
        let bytes = evil.send(packet).unwrap().unwrap().bytes;
        let output = engine.from_network(now, gateway.path_id(), &bytes);
        assert_eq!(output.dropped, Some(claims(CAMERA, &gateway)));
        assert_eq!(output.to_tun, None);
    }
}

/// The laptop has asked the camera. Only the camera's gateway may bring the answer.
#[test]
fn an_answer_from_the_lan_counts_only_if_its_own_gateway_sends_it() {
    let [laptop, gateway, guest] = laptop_gateway_guest();
    let rules = [WEB, ("laptop", "guest", "tcp"), ("guest", "laptop", "tcp")];
    let mut net = Net::new(&[&laptop, &gateway, &guest], &rules);
    net.delivers(&laptop, tcp((laptop.ip, 5000), (CAMERA, 443)));

    let now = net.now;
    let answer = tcp((CAMERA, 443), (laptop.ip, 5000));
    let mut evil = net.intruder(&guest, &laptop);
    let engine = net.engine(&laptop);
    // Under its own name, and under the gateway's.
    for under in [&guest, &gateway] {
        let bytes = evil.send(&answer).unwrap().unwrap().bytes;
        let output = engine.from_network(now, under.path_id(), &bytes);
        let not_yours = ReceiveError::SourceNotAllowed {
            peer: guest.tunnel.public_key(),
            source_ip: CAMERA.into(),
        };
        assert_eq!(output.dropped, Some(DropReason::Decrypt(not_yours)));
        assert_eq!(output.to_tun, None);
    }
    net.delivers(&gateway, answer);
    // The gateway itself has no more say than its network does.
    let other = tcp((Ipv4Addr::new(192, 168, 11, 50), 443), (laptop.ip, 5000));
    assert!(net.send(&gateway, &other).is_err());
}

#[test]
fn one_devices_answers_do_not_go_to_another() {
    let [laptop, gateway, guest] = laptop_gateway_guest();
    let rules = [WEB, ("guest", "192.168.10.50", "tcp/443")];
    let mut net = Net::new(&[&laptop, &gateway, &guest], &rules);
    net.delivers(&laptop, tcp((laptop.ip, 5000), (CAMERA, 443)));
    let refused = Err(claims(CAMERA, &gateway));
    let for_guest = tcp((CAMERA, 443), (guest.ip, 5000));
    assert_eq!(net.send(&gateway, &for_guest), refused);
    // The same port numbers are two conversations.
    net.delivers(&guest, tcp((guest.ip, 5000), (CAMERA, 443)));
    net.delivers(&gateway, for_guest);
    net.delivers(&gateway, tcp((CAMERA, 443), (laptop.ip, 5000)));
}

/// Only the gateway hears of it. Its system still remembers the connection.
#[test]
fn revoking_a_rule_stops_an_open_connection_both_ways() {
    let [laptop, gateway, _] = laptop_gateway_guest();
    let rules = [WEB, ("laptop", "192.168.10.51", "tcp/443")];
    let mut net = Net::new(&[&laptop, &gateway], &rules);
    let request = tcp((laptop.ip, 5000), (CAMERA, 443));
    let answer = tcp((CAMERA, 443), (laptop.ip, 5000));
    let (other, other_answer) = (
        tcp((laptop.ip, 5001), (PRINTER, 443)),
        tcp((PRINTER, 443), (laptop.ip, 5001)),
    );
    net.delivers(&laptop, request.clone());
    net.delivers(&gateway, answer.clone());
    net.delivers(&laptop, other.clone());
    let in_flight = net.seal(&laptop, &request);

    let now = net.now;
    let config = gateway.config(&[&laptop], &rules[1..]);
    let changes = net.engine(&gateway).apply(now, config).unwrap();
    assert!(changes.added.is_empty() && changes.removed.is_empty());
    let output = net
        .engine(&gateway)
        .from_network(now, laptop.path_id(), &in_flight);
    assert_eq!((output.to_tun, output.dropped), (None, Some(NO_RULE)));
    assert_eq!(net.send(&laptop, &request), Err(NO_RULE));
    assert_eq!(
        net.send(&gateway, &answer),
        Err(claims(CAMERA, &gateway)),
        "nor does an answer leave"
    );
    net.delivers(&gateway, other_answer);
    net.delivers(&laptop, other);
}

/// The gateway's own list and the laptop's copy of it change by reload, and conversations
/// that have nothing to do with the change go on without a new handshake.
#[test]
fn a_network_can_be_published_and_withdrawn_while_running() {
    let [laptop, gateway, _] = laptop_gateway_guest();
    let plain = Device {
        publishes: Vec::new(),
        ..gateway.clone()
    };
    let ping_rule = ("laptop", "gateway", "ping");
    let mut net = Net::new(&[&laptop, &plain], &[ping_rule]);
    let now = net.now;
    net.delivers(&laptop, ping(&laptop, &gateway));
    let request = tcp((laptop.ip, 5000), (CAMERA, 443));
    let nowhere = Err(DropReason::WrongDestination(CAMERA));
    assert_eq!(net.send(&laptop, &request), nowhere);

    let rules = [ping_rule, WEB];
    let with_lan = laptop.config(&[&gateway], &rules);
    let changes = net.engine(&laptop).apply(now, with_lan).unwrap();
    assert!(changes.added.is_empty() && changes.removed.is_empty());
    assert_eq!(net.send(&laptop, &request), nowhere, "the gateway's list");
    let config = gateway.config(&[&laptop], &rules);
    let _ = net.engine(&gateway).apply(now, config).unwrap();
    net.delivers(&laptop, request.clone());
    net.delivers(&gateway, tcp((CAMERA, 443), (laptop.ip, 5000)));
    // The ping from before is still open, so nobody had to start again.
    net.delivers(&gateway, pong(&gateway, &laptop));

    let in_flight = net.seal(&laptop, &request);
    let config = plain.config(&[&laptop], &[ping_rule]);
    let _ = net.engine(&gateway).apply(now, config).unwrap();
    let output = net
        .engine(&gateway)
        .from_network(now, laptop.path_id(), &in_flight);
    assert_eq!(output.dropped, Some(DropReason::WrongDestination(CAMERA)));
    let config = laptop.config(&[&plain], &[ping_rule]);
    let _ = net.engine(&laptop).apply(now, config).unwrap();
    assert_eq!(net.send(&laptop, &request), nowhere);
    // The laptop now refuses the source address itself.
    let mut evil = net.intruder(&gateway, &laptop);
    let engine = net.engine(&laptop);
    let answer = tcp((CAMERA, 443), (laptop.ip, 5000));
    let bytes = evil.send(&answer).unwrap().unwrap().bytes;
    assert!(matches!(
        engine
            .from_network(now, gateway.path_id(), &bytes)
            .dropped
            .unwrap(),
        DropReason::Decrypt(ReceiveError::SourceNotAllowed { .. })
    ));
}

/// The rule reads the same before and after, but it means another device.
#[test]
fn a_network_that_moves_to_another_gateway_takes_its_conversations_along() {
    let laptop = Device::new("laptop", 1);
    let (old, new) = (Device::new("old", 2), Device::new("new", 3));
    let cellar = "172.20.0.0/24";
    let old_with = old.publishing(&[LAN, cellar]);
    let (old_without, new_with) = (old.publishing(&[cellar]), new.publishing(&[LAN]));
    let stays = ("laptop", "172.20.0.7", "tcp/443");
    let mut net = Net::new(&[&laptop, &old_with, &new], &[WEB]);
    let now = net.now;
    let request = tcp((laptop.ip, 5000), (CAMERA, 443));
    let answer = tcp((CAMERA, 443), (laptop.ip, 5000));
    net.delivers(&laptop, request.clone());

    // The new owner comes first, while the old one still has it.
    let peers = [&new_with, &old_without];
    let config = laptop.config(&peers, &[WEB, stays]);
    let _ = net.engine(&laptop).apply(now, config).unwrap();
    let config = new_with.config(&[&laptop, &old_without], &[WEB]);
    let _ = net.engine(&new).apply(now, config).unwrap();
    // The old gateway has not heard of it. Its answers do not count any more.
    assert!(matches!(
        net.send(&old, &answer),
        Err(DropReason::Decrypt(ReceiveError::SourceNotAllowed { .. }))
    ));
    let before = net.engine(&new).counters().incoming.passed;
    net.delivers(&laptop, request);
    assert_eq!(net.engine(&new).counters().incoming.passed, before + 1);
    net.delivers(&new, answer);
}

/// The new rule is wider and counts before the old one goes. That must not keep a
/// conversation with the old gateway open.
#[test]
fn the_old_gateway_keeps_no_conversation_of_a_network_that_moved() {
    let laptop = Device::new("laptop", 1);
    let (old, new) = (Device::new("old", 2), Device::new("new", 3));
    let (old_with, new_with) = (old.publishing(&[LAN]), new.publishing(&[LAN]));
    let mut net = Net::new(&[&laptop, &old_with, &new], &[WEB]);
    let now = net.now;
    net.delivers(&laptop, tcp((laptop.ip, 5000), (CAMERA, 443)));
    let answer = tcp((CAMERA, 443), (laptop.ip, 5000));
    net.delivers(&old, answer.clone());

    let rules = [("laptop", LAN, "tcp")];
    let config = old.config(&[&laptop, &new_with], &rules);
    let _ = net.engine(&old).apply(now, config).unwrap();
    assert_eq!(net.send(&old, &answer), Err(claims(CAMERA, &old)));
    // Nor does the new one get the answers to what the laptop asked the old one.
    let config = laptop.config(&[&old, &new_with], &rules);
    let _ = net.engine(&laptop).apply(now, config).unwrap();
    let mut evil = net.intruder(&new, &laptop);
    let bytes = evil.send(&answer).unwrap().unwrap().bytes;
    let output = net.engine(&laptop).from_network(now, new.path_id(), &bytes);
    assert_eq!(output.dropped, Some(claims(CAMERA, &new)));

    // It moves back. The old question was closed in between, and is not open again.
    for (device, peers) in [(&laptop, [&old_with, &new]), (&old_with, [&laptop, &new])] {
        let config = device.config(&peers, &rules);
        let _ = net.engine(device).apply(now, config).unwrap();
    }
    let mut evil = net.intruder(&old, &laptop);
    let bytes = evil.send(&answer).unwrap().unwrap().bytes;
    let output = net.engine(&laptop).from_network(now, old.path_id(), &bytes);
    assert_eq!(output.dropped, Some(claims(CAMERA, &old)));
}

/// Only the first piece of a split packet says which conversation it belongs to.
#[test]
fn later_pieces_of_a_large_answer_are_refused_and_counted() {
    let [laptop, gateway, _] = laptop_gateway_guest();
    let mut net = Net::new(
        &[&laptop, &gateway],
        &[("laptop", "192.168.10.50", "udp/53")],
    );
    let mut ports = [0; 8];
    ports[..4].copy_from_slice(&[0x13, 0x88, 0, 53]);
    net.delivers(&laptop, ip_packet(17, laptop.ip, CAMERA, &ports));
    ports[..4].copy_from_slice(&[0, 53, 0x13, 0x88]);
    let mut first = ip_packet(17, CAMERA, laptop.ip, &ports);
    first[6] = 0x20; // more follow
    net.delivers(&gateway, first);
    let mut later = ip_packet(17, CAMERA, laptop.ip, &[7; 8]);
    later[7] = 1;
    assert_eq!(net.send(&gateway, &later), Err(claims(CAMERA, &gateway)));
    let denied = net.engine(&gateway).counters().outgoing.denied;
    assert_eq!(denied.wrong_source_address, 1);
}

/// Random packets from a laptop without any checks, against a simple model of what may
/// reach the gateway's system.
#[test]
fn nothing_but_the_permitted_service_ever_reaches_the_gateways_system() {
    let [laptop, gateway, _] = laptop_gateway_guest();
    let mut net = Net::new(&[&gateway], &[]);
    let now = net.now;
    let config = gateway.config(&[&laptop], &[WEB]);
    let _ = net.engine(&gateway).apply(now, config).unwrap();
    let mut evil = net.intruder(&laptop, &gateway);
    let engine = net.engine(&gateway);

    let addresses = [
        laptop.ip,
        gateway.ip,
        CAMERA,
        PRINTER,
        Ipv4Addr::new(172, 30, 0, 2),
        Ipv4Addr::new(8, 8, 8, 8),
    ];
    let mut state = 0x2545_F491_4F6C_DD1D_u64;
    let mut random = |below: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state as usize % below
    };
    let (mut passed, mut refused) = (0, 0);
    for _ in 0..20_000 {
        let from = addresses[random(3)];
        let to = addresses[random(addresses.len())];
        let port = [22, 443, 444][random(3)];
        let mut packet = tcp((from, random(3) as u16 + 1), (to, port));
        packet[9] = [6, 6, 6, 1, 17][random(5)];
        packet[7] = [0, 0, 0, 1][random(4)];
        let allowed =
            from == laptop.ip && to == CAMERA && port == 443 && packet[9] == 6 && packet[7] == 0;
        let bytes = evil.send(&packet).unwrap().unwrap().bytes;
        let output = engine.from_network(now, laptop.path_id(), &bytes);
        assert_eq!(output.to_tun, allowed.then_some(packet));
        *if allowed { &mut passed } else { &mut refused } += 1;
    }
    assert!(passed > 100 && refused > 10_000, "{passed} {refused}");
}

#[test]
fn what_can_be_wrong_with_published_networks() {
    let [laptop, gateway, _] = laptop_gateway_guest();
    let other = Device::new("other", 4);
    let good = laptop.config_text(&[&gateway, &other], &[WEB]);
    good.parse::<meshnet_engine::Config>().unwrap();
    let refusal = |from: &str, to: &str| -> String {
        assert!(good.contains(from), "{from}");
        let bad = good.replacen(from, to, 1);
        let error: ConfigError = bad.parse::<meshnet_engine::Config>().unwrap_err();
        error.to_string()
    };
    let lan = "[\"192.168.10.0/24\"]";
    let other_line = "address = \"10.77.0.14\"";
    let on_other = |line: &str| refusal(other_line, &format!("{other_line}\n{line}"));
    let connection = |line: &str| refusal("[[rules]]", &format!("[connection]\n{line}\n[[rules]]"));
    let to = |destination: &str| refusal("\"192.168.10.50\"", &format!("{destination:?}"));

    let cases = [
        (
            on_other("publishes = [\"192.168.10.128/25\"]"),
            r#"peer "other": 192.168.10.128/25 overlaps 192.168.10.0/24, which peer "gateway" publishes"#,
        ),
        (
            refusal(lan, "[\"192.168.10.0/24\", \"192.168.0.0/16\"]"),
            r#"peer "gateway": 192.168.0.0/16 overlaps 192.168.10.0/24, which peer "gateway" publishes"#,
        ),
        (
            refusal("id = 1\n", "id = 1\npublishes = [\"192.168.10.0/24\"]\n"),
            r#"peer "gateway": 192.168.10.0/24 overlaps 192.168.10.0/24, which this device publishes"#,
        ),
        (
            refusal(lan, "[\"10.0.0.0/8\"]"),
            r#"peer "gateway": 10.0.0.0/8 overlaps the virtual network 10.77.0.0/24, so it cannot be published"#,
        ),
        (
            refusal(lan, "[\"0.0.0.0/0\"]"),
            r#"peer "gateway": 0.0.0.0/0 is broader than /8, the largest private network"#,
        ),
        (
            refusal(lan, "[\"127.0.0.0/8\"]"),
            r#"peer "gateway": 127.0.0.0/8 is not a network of real machines, so it cannot be published"#,
        ),
        (
            refusal(lan, "[\"169.0.0.0/8\"]"),
            r#"peer "gateway": 169.0.0.0/8 is not a network of real machines, so it cannot be published"#,
        ),
        (
            refusal(lan, "[\"224.0.0.0/24\"]"),
            r#"peer "gateway": 224.0.0.0/24 is not a network of real machines, so it cannot be published"#,
        ),
        (
            refusal(lan, "[\"192.168.10.50/24\"]"),
            r#"peer "gateway": 192.168.10.50/24 is an address inside a block, did you mean 192.168.10.0/24?"#,
        ),
        (
            refusal(lan, "[\"my secret\"]"),
            r#"peer "gateway": publishes must be a list of networks, for example ["192.168.10.0/24"]"#,
        ),
        // Ways to build the tunnel that would lead through the tunnel.
        (
            connection("stun_server = \"192.168.10.10:3478\""),
            "[connection]: 192.168.10.10:3478 lies inside 192.168.10.0/24, which is reached through the tunnel, so it cannot be the way to build the tunnel",
        ),
        (
            connection("relay = { address = \"192.168.10.10:80\", name = \"r\", tls = \"none\" }"),
            "[connection]: 192.168.10.10:80 lies inside 192.168.10.0/24, which is reached through the tunnel, so it cannot be the way to build the tunnel",
        ),
        (
            on_other("static_addresses = [\"[::ffff:192.168.10.10]:9\"]"),
            r#"peer "other": [::ffff:192.168.10.10]:9 lies inside 192.168.10.0/24, which is reached through the tunnel, so it cannot be the way to build the tunnel"#,
        ),
        (
            to("192.168.11.50"),
            "rule 1: 192.168.11.50/32 is neither a device nor inside a network that a device publishes",
        ),
        (
            to("192.168.0.0/16"),
            "rule 1: 192.168.0.0/16 is neither a device nor inside a network that a device publishes",
        ),
        (
            to("192.168.10.50/24"),
            "rule 1: 192.168.10.50/24 is an address inside a block, did you mean 192.168.10.0/24?",
        ),
        (
            refusal("source = \"laptop\"", "source = \"192.168.10.50\""),
            r#"rule 1: "192.168.10.50" cannot be a source: only a device can prove who it is"#,
        ),
        (
            refusal("source = \"laptop\"", "source = \"gateway\""),
            "rule 1: source and destination are the same device",
        ),
        (
            refusal("name = \"other\"", "name = \"192.168.10.50\""),
            r#"peer "192.168.10.50": a name must not look like an address"#,
        ),
    ];
    for (error, expected) in cases {
        assert_eq!(error, expected);
    }

    // On the gateway, its own network is not reached through the tunnel.
    let text = gateway.config_text(&[&other], &[])
        + "static_addresses = [\"192.168.10.77:9\"]\n[connection]\nstun_server = \"192.168.10.10:3478\"\n";
    text.parse::<meshnet_engine::Config>().unwrap();
}
