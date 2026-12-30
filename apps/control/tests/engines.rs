//! Is a snapshot enough to run a device? Two engines are built from nothing but their
//! snapshots and their own secret keys, and a packet travels from one to the other.

mod common;

use std::{fmt::Write, net::Ipv4Addr, time::Instant};

use common::{TestDevice, TestServer};
use meshnet_control_domain::{DeviceId, Snapshot, snapshot::Relay};
use meshnet_engine::{Config, DenyReason, DropReason, Engine, PeerId};
use meshnet_storage::Settings;

/// The config file that a device would write from its snapshot.
fn config(snapshot: &Snapshot) -> Config {
    let mut text = format!(
        "[device]\nname = \"{}\"\nid = {}\naddress = \"{}\"\nnetwork = \"{}\"\n\
         tunnel_key_file = \"tunnel.key\"\npath_key_file = \"path.key\"\n\
         [connection]\nstun_server = \"{}\"\n",
        snapshot.device.name,
        snapshot.device.id.0,
        snapshot.device.address,
        snapshot.network.prefix,
        snapshot.stun_server.unwrap(),
    );
    let name = |id: DeviceId| {
        let peers = snapshot.peers.iter().map(|peer| (peer.id, &peer.name));
        std::iter::once((snapshot.device.id, &snapshot.device.name))
            .chain(peers)
            .find(|(other, _)| *other == id)
            .expect("every device in a rule is in the snapshot")
            .1
    };
    for peer in &snapshot.peers {
        write!(
            text,
            "[[peers]]\nname = \"{}\"\nid = {}\ntunnel_key = \"{}\"\npath_id = \"{}\"\naddress = \"{}\"\n",
            peer.name, peer.id.0, peer.tunnel_key, peer.path_id, peer.address
        )
        .unwrap();
    }
    for rule in &snapshot.rules {
        write!(
            text,
            "[[rules]]\nsource = \"{}\"\ndestination = \"{}\"\nservice = \"{}\"\n",
            name(rule.source),
            name(rule.destination),
            rule.service
        )
        .unwrap();
    }
    text.parse().unwrap()
}

struct Node {
    path_id: PeerId,
    address: Ipv4Addr,
    engine: Engine,
}

impl Node {
    async fn new(device: &mut TestDevice) -> Self {
        let snapshot = device.snapshot().await;
        let path_id = device.client.path.id();
        let tunnel = device.tunnel.clone();
        let (engine, _) = Engine::new(config(&snapshot), tunnel, path_id, Instant::now()).unwrap();
        Self {
            path_id,
            address: snapshot.device.address,
            engine,
        }
    }
}

fn tcp(from: &Node, to: &Node, port: u16) -> Vec<u8> {
    let mut packet = vec![0; 40];
    packet[0] = 0x45;
    packet[3] = 40;
    packet[8] = 64;
    packet[9] = 6;
    packet[12..16].copy_from_slice(&from.address.octets());
    packet[16..20].copy_from_slice(&to.address.octets());
    packet[20..22].copy_from_slice(&50_000u16.to_be_bytes());
    packet[22..24].copy_from_slice(&port.to_be_bytes());
    packet
}

/// Carries a packet and the handshake it causes. Returns what comes out at the other end.
fn send(from: &mut Node, to: &mut Node, packet: &[u8]) -> Result<Vec<u8>, DropReason> {
    let now = Instant::now();
    let mut waiting: Vec<_> = from.engine.from_tun(now, packet)?.into_iter().collect();
    let mut result = None;
    while !waiting.is_empty() {
        let (destination, bytes) = waiting.remove(0);
        let (receiver, sender) = if destination == to.path_id {
            (&mut *to, from.path_id)
        } else {
            (&mut *from, to.path_id)
        };
        let output = receiver.engine.from_network(now, sender, &bytes);
        waiting.extend(output.to_network);
        result = output.to_tun.map(Ok).or(output.dropped.map(Err)).or(result);
    }
    result.expect("a fate for the packet")
}

#[tokio::test]
async fn two_snapshots_make_two_engines_that_talk() {
    let settings = Settings {
        stun_server: Some("203.0.113.1:3478".parse().unwrap()),
        relay: Some(Relay {
            address: "203.0.113.1:8080".into(),
            name: "lab-relay".into(),
            tls: vec!["sha256:00".into(), "sha256:11".into()],
        }),
        ..Settings::default()
    };
    let server = TestServer::start_with("engines", "10.77.0.0/24", &settings);
    let (mut laptop, mut desk) = (server.join("laptop").await, server.join("desk").await);
    server.allow(&laptop, &desk, "tcp/443").await;
    assert_eq!(laptop.snapshot().await.relay, settings.relay);

    let (mut a, mut b) = (Node::new(&mut laptop).await, Node::new(&mut desk).await);
    let packet = tcp(&a, &b, 443);
    assert_eq!(send(&mut a, &mut b, &packet), Ok(packet));
    let other_port = tcp(&a, &b, 22);
    assert_eq!(
        send(&mut a, &mut b, &other_port),
        Err(DropReason::Denied(DenyReason::ServiceNotAllowed))
    );

    // The laptop is removed. The desk applies its new snapshot, the laptop does not.
    let target = format!("/v1/admin/devices/{}", laptop.id);
    server
        .admin("DELETE", &target, serde_json::Value::Null)
        .await;
    let changes = b
        .engine
        .apply(Instant::now(), config(&desk.snapshot().await))
        .unwrap();
    assert_eq!(changes.removed, [a.path_id]);
    let packet = tcp(&a, &b, 443);
    let sent = a.engine.from_tun(Instant::now(), &packet).unwrap().unwrap();
    let output = b.engine.from_network(Instant::now(), a.path_id, &sent.1);
    assert_eq!(output.to_tun, None);
}
