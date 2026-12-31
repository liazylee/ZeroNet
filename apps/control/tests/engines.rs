//! Is a snapshot enough to run a device? Two engines are built from nothing but their
//! snapshots and their own secret keys, and a packet travels from one to the other.

mod common;

use std::{fmt::Write, net::Ipv4Addr, time::Instant};

use common::{TestDevice, TestServer};
use meshnet_control::folder::ControlFile;
use meshnet_control_domain::{Destination, DeviceId, Snapshot};
use meshnet_engine::{Config, DenyReason, DropReason, Engine, PeerId};
use meshnet_storage::Settings;

const PIN: &str = "sha256:80fdbee8fdaafb5ed877aeb72720910ce411e50d63af59e355f82a2b07492b20";

/// What an admin writes into `control.toml`, or into the config of an agent.
fn relay(tls: &str) -> String {
    format!("relay = {{ address = \"203.0.113.1:8080\", name = \"lab-relay\", tls = {tls} }}")
}

/// The settings of a server with this line in its `control.toml`.
fn settings(relay: &str) -> Settings {
    let text = format!(
        "listen = \"127.0.0.1:0\"\nlease_minutes = 60\nstun_server = \"203.0.113.1:3478\"\n{relay}\n"
    );
    ControlFile::parse(&text, "10.77.0.0/24".parse().unwrap())
        .unwrap()
        .settings
}

/// The config file that a device would write from its snapshot.
fn config(snapshot: &Snapshot) -> Config {
    // A list of texts looks the same in Rust and in TOML.
    let list = |networks: &[_]| {
        let networks = networks.iter().map(ToString::to_string);
        format!("{:?}", networks.collect::<Vec<String>>())
    };
    let mut text = format!(
        "[device]\nname = \"{}\"\nid = {}\naddress = \"{}\"\nnetwork = \"{}\"\npublishes = {}\n\
         tunnel_key_file = \"tunnel.key\"\npath_key_file = \"path.key\"\n\
         [connection]\nstun_server = \"{}\"\nrelay = {}\n",
        snapshot.device.name,
        snapshot.device.id.0,
        snapshot.device.address,
        snapshot.network.prefix,
        list(&snapshot.device.publishes),
        snapshot.stun_server.unwrap(),
        toml::Value::try_from(snapshot.relay.as_ref().unwrap()).unwrap(),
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
            "[[peers]]\nname = \"{}\"\nid = {}\ntunnel_key = \"{}\"\npath_id = \"{}\"\naddress = \"{}\"\n\
             publishes = {}\n",
            peer.name,
            peer.id.0,
            peer.tunnel_key,
            peer.path_id,
            peer.address,
            list(&snapshot.networks_behind(peer.id))
        )
        .unwrap();
    }
    for rule in &snapshot.rules {
        let destination = match rule.destination {
            Destination::Device(id) => name(id).to_string(),
            Destination::Subnet { prefix, .. } => prefix.to_string(),
        };
        write!(
            text,
            "[[rules]]\nsource = \"{}\"\ndestination = \"{}\"\nservice = \"{}\"\n",
            name(rule.source),
            destination,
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
    tcp_between(from.address, to.address, port)
}

fn tcp_between(from: Ipv4Addr, to: Ipv4Addr, port: u16) -> Vec<u8> {
    let mut packet = vec![0; 40];
    packet[0] = 0x45;
    packet[3] = 40;
    packet[8] = 64;
    packet[9] = 6;
    packet[12..16].copy_from_slice(&from.octets());
    packet[16..20].copy_from_slice(&to.octets());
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
    let settings = settings(&relay(&format!("[\"{PIN}\"]")));
    let server = TestServer::start_with("engines", "10.77.0.0/24", &settings);
    let (mut laptop, mut desk) = (server.join("laptop").await, server.join("desk").await);
    server.allow(&laptop, &desk, "tcp/443").await;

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

/// The admin opens one camera at the factory. What two engines make of that is exactly this
/// camera: not its neighbour, not another port, and above all not the gateway itself.
#[tokio::test]
async fn a_rule_for_one_camera_opens_nothing_else() {
    let settings = settings(&relay(&format!("[\"{PIN}\"]")));
    let server = TestServer::start_with("camera-engines", "10.77.0.0/24", &settings);
    let (mut laptop, mut factory) = (server.join("laptop").await, server.join("factory").await);
    let post = async |page: &str, body| {
        let (status, answer) = server.admin("POST", page, body).await;
        assert_eq!(status, 201, "{answer}");
        answer["id"].as_u64().unwrap()
    };
    let lan = serde_json::json!({"gateway": factory.id, "prefix": "192.168.10.0/24"});
    let lan = post("/v1/admin/published", lan).await;
    // They know each other for another reason too.
    server.allow(&laptop, &factory, "ping").await;
    let rule = serde_json::json!({"source": laptop.id, "service": "tcp/443",
        "destination": {"gateway": factory.id, "prefix": "192.168.10.50"}});
    post("/v1/admin/rules", rule).await;

    let (mut a, mut b) = (Node::new(&mut laptop).await, Node::new(&mut factory).await);
    let to = |address: &str, port| tcp_between(a.address, address.parse().unwrap(), port);
    let camera = to("192.168.10.50", 443);
    let (other_port, neighbour, itself) = (
        to("192.168.10.50", 22),
        to("192.168.10.51", 443),
        to("10.77.0.3", 443),
    );
    let answer = tcp_between("192.168.10.50".parse().unwrap(), a.address, 50_000);
    assert_eq!(send(&mut a, &mut b, &camera), Ok(camera.clone()));
    let not_allowed = Err(DropReason::Denied(DenyReason::ServiceNotAllowed));
    assert_eq!(send(&mut a, &mut b, &other_port), not_allowed);
    assert_eq!(send(&mut a, &mut b, &itself), not_allowed);
    // The laptop was not even told that the neighbour is there.
    let unknown = DropReason::WrongDestination("192.168.10.51".parse().unwrap());
    assert_eq!(send(&mut a, &mut b, &neighbour), Err(unknown));
    // Nor can the camera begin a conversation. (This is no answer: it has another port.)
    assert!(matches!(
        send(&mut b, &mut a, &answer),
        Err(DropReason::Denied(_))
    ));

    // A laptop that gives itself more rights finds the gateway with its own copy.
    let mut greedy = laptop.snapshot().await;
    greedy.rules[1].destination = Destination::Subnet {
        gateway: DeviceId(factory.id),
        prefix: "192.168.10.0/24".parse().unwrap(),
    };
    let _ = a.engine.apply(Instant::now(), config(&greedy)).unwrap();
    let packet = a.engine.from_tun(Instant::now(), &neighbour).unwrap();
    let output = b
        .engine
        .from_network(Instant::now(), a.path_id, &packet.unwrap().1);
    assert!(
        matches!(output.dropped, Some(DropReason::Denied(_))),
        "{:?}",
        output.dropped
    );

    // Withdrawn: the gateway applies its new snapshot, the laptop does not.
    let page = format!("/v1/admin/published/{lan}");
    server.admin("DELETE", &page, serde_json::Value::Null).await;
    let news = config(&factory.snapshot().await);
    let _ = b.engine.apply(Instant::now(), news).unwrap();
    let packet = a.engine.from_tun(Instant::now(), &camera).unwrap();
    let output = b
        .engine
        .from_network(Instant::now(), a.path_id, &packet.unwrap().1);
    assert_eq!(output.to_tun, None);
    assert!(output.dropped.is_some());
}

/// Whatever the admin may write about the relay, the agent reads the same from its snapshot
/// as it would from its own config file.
#[tokio::test]
async fn every_way_to_protect_the_relay_reaches_the_agent_unchanged() {
    let two_pins = format!("[\"{PIN}\", \"{}\"]", PIN.replace("80fd", "91fe"));
    for (name, tls) in [
        ("pins", two_pins.as_str()),
        ("public-ca", "\"public-ca\""),
        ("none", "\"none\""),
    ] {
        let line = relay(tls);
        let server = TestServer::start_with(name, "10.77.0.0/24", &settings(&line));
        let snapshot = server.join("laptop").await.snapshot().await;
        let own_file = format!(
            "[device]\nname = \"laptop\"\nid = 1\naddress = \"10.77.0.2\"\nnetwork = \"10.77.0.0/24\"\n\
             tunnel_key_file = \"tunnel.key\"\npath_key_file = \"path.key\"\n\
             [connection]\nstun_server = \"203.0.113.1:3478\"\n{line}\n"
        );
        assert_eq!(config(&snapshot), own_file.parse().unwrap(), "{tls}");
    }
}

/// The admin once made rules by hand, and now also says what all members may do. An agent
/// refuses a snapshot in which a rule is there twice, and installed ones cannot be changed from
/// here. `config` reads it as they do.
#[tokio::test]
async fn an_agent_accepts_what_is_allowed_in_two_ways() {
    let settings = settings(&relay(&format!("[\"{PIN}\"]")));
    let server = TestServer::start_with("two-ways", "10.77.0.0/24", &settings);
    let mut devices = [
        server.join("laptop").await,
        server.join("desk").await,
        server.join("phone").await,
    ];
    for (source, destination, service) in [
        (0, 1, "ping"),
        (1, 0, "ping"),
        (1, 0, "tcp"),
        (0, 1, "tcp/443"),
        (2, 0, "udp"),
    ] {
        let (source, destination) = (&devices[source], &devices[destination]);
        server.allow(source, destination, service).await;
    }
    let target = "/v1/admin/networks/home";
    for (members_may, rules, may_ssh) in [
        // Of the three devices, the first has five rules by hand, and four or twelve by default.
        (serde_json::json!(["ping"]), 4 + 3, false),
        (serde_json::json!(["ping", "tcp", "udp"]), 12 + 1, true),
        (serde_json::json!([]), 5, false),
    ] {
        let body = serde_json::json!({"members_may": members_may});
        assert_eq!(server.admin("PATCH", target, body).await.0, 200);
        for device in &mut devices {
            // It would panic if the agent refused it.
            config(&device.snapshot().await);
        }
        let first = devices[0].snapshot().await;
        assert_eq!(config(&first).rules().len(), rules, "{members_may}");
        let mut a = Node::new(&mut devices[0]).await;
        let mut b = Node::new(&mut devices[1]).await;
        let ssh = tcp(&a, &b, 22);
        assert_eq!(send(&mut a, &mut b, &ssh).is_ok(), may_ssh, "{members_may}");
    }
}
