//! Networks that move between gateways, shrink and vanish in random
//! order, while packets are under way, lost, or waiting for a handshake. Whatever arrives must
//! be permitted by the config of both ends as it is at that moment, and at the right gateway.

mod common;
#[path = "common/net.rs"]
mod net;

use std::{
    collections::HashMap,
    net::Ipv4Addr,
    time::{Duration, Instant},
};

use common::{Device, Rule};
use meshnet_engine::{Config, Destination, DropReason, PeerId, PublicKey, ReceiveError};
use net::{Net, ip_packet, rogue};

struct Random(u64);
impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % limit as u64) as usize
    }
    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }
}

const PREFIXES: [&str; 6] = [
    "192.168.10.0/24",
    "192.168.10.0/25",
    "192.168.10.128/25",
    "192.168.10.48/29",
    "192.168.10.50/32",
    "192.168.20.0/24",
];
const HOSTS: [Ipv4Addr; 5] = [
    Ipv4Addr::new(192, 168, 10, 50),
    Ipv4Addr::new(192, 168, 10, 51),
    Ipv4Addr::new(192, 168, 10, 200),
    Ipv4Addr::new(192, 168, 20, 7),
    Ipv4Addr::new(192, 168, 30, 7),
];

/// What the people who write the configs have agreed on. Not everybody has heard of it yet.
#[derive(Clone)]
struct World {
    publishes: [Vec<&'static str>; 4],
    rules: Vec<Rule<'static>>,
}

const NAMES: [&str; 4] = ["laptop", "g1", "g2", "guest"];

fn random_world(random: &mut Random) -> World {
    let mut publishes: [Vec<&'static str>; 4] = Default::default();
    // Only blocks that do not overlap can be in one config.
    let layout: &[&'static str] = [
        &PREFIXES[..1],
        &PREFIXES[1..3],
        &PREFIXES[3..4],
        &PREFIXES[4..5],
    ][random.below(4)];
    for prefix in layout.iter().copied().chain([PREFIXES[5]]) {
        if !random.one_in(6) {
            publishes[1 + random.below(2)].push(prefix);
        }
    }
    let targets: Vec<&'static str> = NAMES
        .into_iter()
        .chain(PREFIXES)
        .chain(["192.168.10.51"])
        .collect();
    let mut rules: Vec<Rule> = Vec::new();
    for _ in 0..12 {
        let rule = (
            ["laptop", "laptop", "guest", "g1"][random.below(4)],
            targets[random.below(targets.len())],
            ["tcp/80", "tcp", "ping"][random.below(3)],
        );
        if !rules.contains(&rule) {
            rules.push(rule);
        }
    }
    World { publishes, rules }
}

fn config_for(random: &mut Random, me: &Device, all: &[Device], world: &World) -> Config {
    let view = |device: &Device| device.publishing(&world.publishes[device.id as usize - 1]);
    let others: Vec<_> = all
        .iter()
        .filter(|d| d.id != me.id && !random.one_in(12))
        .map(view)
        .collect();
    let others: Vec<_> = others.iter().collect();
    let own = view(me);
    let mut rules: Vec<Rule> = Vec::new();
    for rule in &world.rules {
        rules.push(*rule);
        // Rules about networks that nobody publishes, or devices left out above.
        if own.config_text(&others, &rules).parse::<Config>().is_err() {
            rules.pop();
        }
    }
    own.config(&others, &rules)
}

/// An own reading of what a config permits: may `from` use tcp `port` at `to`, and who has `to`?
fn permits(config: &Config, from: u64, to: Ipv4Addr, port: u16) -> Option<u64> {
    let device = config.device();
    let owner = [(device.id.0, device.address, &device.publishes)]
        .into_iter()
        .chain(
            config
                .peers()
                .iter()
                .map(|p| (p.id.0, p.address, &p.publishes)),
        )
        .find(|(_, address, publishes)| {
            *address == to || publishes.iter().any(|p| p.contains(to))
        })?;
    let known = from == device.id.0 || config.peers().iter().any(|p| p.id.0 == from);
    let fits = config.rules().iter().any(|rule| {
        let there = match rule.destination {
            Destination::Device(id) => id.0 == owner.0 && owner.1 == to,
            Destination::Subnet { gateway, prefix } => gateway.0 == owner.0 && prefix.contains(to),
        };
        let is = |text: &str| rule.service == text.parse().unwrap();
        rule.source.0 == from && there && (is("tcp") || is(&format!("tcp/{port}")))
    });
    (known && fits).then_some(owner.0)
}

fn tcp(from: (Ipv4Addr, u16), to: (Ipv4Addr, u16)) -> Vec<u8> {
    let mut body = [0; 20];
    body[..2].copy_from_slice(&from.1.to_be_bytes());
    body[2..4].copy_from_slice(&to.1.to_be_bytes());
    ip_packet(6, from.0, to.0, &body)
}

#[derive(Clone, Copy, Debug)]
struct Request {
    from: u64,
    source: Ipv4Addr,
    port: u16,
    to: Ipv4Addr,
    service: u16,
}

#[test]
fn whatever_moves_nothing_arrives_that_is_not_permitted_right_now() {
    let seed = std::env::var("SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0x5DEE_CE66_D123_4567);
    let steps = std::env::var("STEPS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(4000);
    let mut random = Random(seed);
    let all = [
        Device::new("laptop", 1),
        Device::new("g1", 2),
        Device::new("g2", 3),
        Device::new("guest", 4),
    ];
    let mut net = Net {
        now: Instant::now(),
        nodes: Vec::new(),
    };
    for device in &all {
        net.join(device, device.config(&[], &[]));
    }
    let mut requests: HashMap<Vec<u8>, Request> = HashMap::new();
    let mut opened: Vec<Request> = Vec::new();
    let (mut delivered, mut answered, mut applied, mut waited) = (0, 0, 0, 0);
    let mut port = 10_000;
    let mut world = random_world(&mut random);
    for step in 0..steps {
        net.now += Duration::from_millis(400);
        if random.one_in(12) {
            world = random_world(&mut random);
        }
        if random.one_in(4) {
            let me = &all[random.below(4)];
            let private = random_world(&mut random);
            let known = if random.one_in(6) { &private } else { &world };
            let config = config_for(&mut random, me, &all, known);
            let now = net.now;
            let _ = net.engine(me).apply(now, config).unwrap();
            applied += 1;
        }
        // (from, to, bytes, step in which the packet inside was handed over)
        let mut sending: Vec<(PeerId, PeerId, Vec<u8>)> = Vec::new();
        for device in &all {
            let now = net.now;
            let sent = net.engine(device).tick(now);
            sending.extend(
                sent.into_iter()
                    .map(|(to, bytes)| (device.path_id(), to, bytes)),
            );
        }
        for _ in 0..3 {
            let sender = &all[random.below(4)];
            let packet = if random.one_in(3) && !opened.is_empty() {
                // The answer to something that got through earlier.
                let Request {
                    source,
                    port,
                    to,
                    service,
                    ..
                } = opened[random.below(opened.len())];
                tcp((to, service), (source, port))
            } else {
                port = if port > 60_000 { 10_000 } else { port + 1 };
                let hosts: Vec<_> = HOSTS.into_iter().chain(all.iter().map(|d| d.ip)).collect();
                let request = Request {
                    from: sender.id,
                    source: sender.ip,
                    port,
                    to: hosts[random.below(hosts.len())],
                    service: [80, 22][random.below(2)],
                };
                let packet = tcp(
                    (request.source, request.port),
                    (request.to, request.service),
                );
                requests.insert(packet.clone(), request);
                packet
            };
            let now = net.now;
            match net.engine(sender).from_tun(now, &packet) {
                Ok(Some((to, bytes))) => sending.push((sender.path_id(), to, bytes)),
                Ok(None) => waited += 1,
                Err(_) => {}
            }
        }
        while !sending.is_empty() {
            let (from, to, bytes) = sending.remove(0);
            if random.one_in(6) {
                continue; // lost
            }
            let now = net.now;
            let output = net.at(to).unwrap().from_network(now, from, &bytes);
            sending.extend(
                output
                    .to_network
                    .into_iter()
                    .map(|(next, bytes)| (to, next, bytes)),
            );
            let Some(packet) = output.to_tun else {
                continue;
            };
            let receiver = all.iter().find(|d| d.path_id() == to).unwrap();
            let sender = all.iter().find(|d| d.path_id() == from).unwrap();
            let mut config_of = |device: &Device| net.engine(device).config().clone();
            let (theirs, ours) = (config_of(sender), config_of(receiver));
            if let Some(&request) = requests.get(&packet) {
                let Request {
                    from, to, service, ..
                } = request;
                assert_eq!(
                    permits(&ours, from, to, service),
                    Some(receiver.id),
                    "step {step}, seed {seed}: {request:?} at {}",
                    receiver.name
                );
                assert_eq!(
                    permits(&theirs, from, to, service),
                    Some(receiver.id),
                    "step {step}, seed {seed}: {request:?} sent under an old config"
                );
                delivered += 1;
                opened.push(request);
            } else {
                let answered_one = opened
                    .iter()
                    .find(|r| tcp((r.to, r.service), (r.source, r.port)) == packet);
                let request = *answered_one.expect("an answer to nothing");
                assert_eq!(receiver.id, request.from);
                for (whose, config) in [("receiver", &ours), ("sender", &theirs)] {
                    let Request {
                        from,
                        source,
                        port,
                        to,
                        service,
                    } = request;
                    // Or it counts as a request of its own, by a rule in the other direction.
                    let by_itself =
                        to == sender.ip && permits(config, sender.id, source, port) == Some(from);
                    assert!(
                        by_itself || permits(config, from, to, service) == Some(sender.id),
                        "step {step}, seed {seed}: answer to {request:?} from {}, not permitted by the {whose}",
                        sender.name
                    );
                }
                answered += 1;
            }
        }
        if opened.len() > 40 {
            opened.remove(0);
        }
    }
    println!(
        "{applied} configs, {delivered} delivered, {answered} answered, {waited} waited for a handshake"
    );
    assert!(delivered > steps / 200 && answered > 5 && waited > 5);
}

type Identity = (PublicKey, PeerId, Ipv4Addr);

/// Which keys and address a config gives to the device `id`.
fn identity(config: &Config, id: u64) -> Option<Identity> {
    let peer = config.peers().iter().find(|peer| peer.id.0 == id)?;
    Some((peer.tunnel_key, peer.path_id, peer.address))
}

/// The laptop asks, and its config changes at random. An answer must get in exactly if every
/// config since the question permits the question, and still means the same device by it.
#[test]
fn a_conversation_survives_exactly_the_reloads_that_permit_it() {
    let mut random = Random(0x5DEE_CE66_D123_4567);
    let mut all = [
        Device::new("laptop", 1),
        Device::new("g1", 2),
        Device::new("g2", 3),
        Device::new("guest", 4),
    ];
    let mut net = Net {
        now: Instant::now(),
        nodes: Vec::new(),
    };
    let laptop = all[0].clone();
    net.join(&laptop, laptop.config(&[], &[]));
    let now = net.now;
    // The others run software that sends anything.
    let mut others: HashMap<u64, meshnet_tunnel::Tunnel> = HashMap::new();
    // Each question, whom it went to, and who that was. `None` once it was closed.
    let mut asked: Vec<(Request, u64, Option<Identity>)> = Vec::new();
    let (mut survived, mut closed, mut port) = (0, 0, 10_000);
    let mut world = random_world(&mut random);
    for step in 0..600 {
        match random.below(12) {
            0 => {
                let id = 1 + random.below(3);
                let fresh = Device::new("", 0);
                match random.below(3) {
                    0 => all[id].tunnel = fresh.tunnel,
                    1 => all[id].path = fresh.path,
                    _ => {
                        let other = 1 + random.below(3);
                        (all[id].ip, all[other].ip) = (all[other].ip, all[id].ip);
                    }
                }
                others.remove(&all[id].id);
            }
            1..4 => world = random_world(&mut random),
            _ => {}
        }
        // Else an answer could count as a request of its own.
        world
            .rules
            .retain(|(_, destination, _)| *destination != "laptop");
        // Mostly the same rules for the same places, a little wider or narrower.
        for rule in &mut world.rules {
            if rule.2 != "ping" && random.one_in(3) {
                rule.2 = ["tcp/80", "tcp"][random.below(2)];
            }
        }
        let mut seen: Vec<Rule> = Vec::new();
        world.rules.retain(|rule| {
            !seen.contains(rule) && {
                seen.push(*rule);
                true
            }
        });
        let config = config_for(&mut random, &laptop, &all, &world);
        let _ = net.engine(&laptop).apply(now, config.clone()).unwrap();
        for (request, peer, who) in &mut asked {
            let permitted = permits(&config, 1, request.to, request.service) == Some(*peer);
            if !permitted || *who != identity(&config, *peer) {
                *who = None;
            }
        }

        for _ in 0..3 {
            port += 1;
            let hosts: Vec<_> = HOSTS
                .into_iter()
                .chain(all[1..].iter().map(|d| d.ip))
                .collect();
            let request = Request {
                from: 1,
                source: laptop.ip,
                port,
                to: hosts[random.below(hosts.len())],
                service: [80, 22][random.below(2)],
            };
            let packet = tcp((laptop.ip, port), (request.to, request.service));
            let peer = permits(&config, 1, request.to, request.service);
            let sent = net.engine(&laptop).from_tun(now, &packet);
            assert_eq!(sent.is_ok(), peer.is_some(), "step {step}: {request:?}");
            if let Some(peer) = peer {
                asked.push((request, peer, identity(&config, peer)));
            }
        }
        asked.drain(..asked.len().saturating_sub(30));

        for (request, peer, who) in &asked {
            if identity(&config, *peer).is_none() {
                assert_eq!(*who, None);
                continue; // It cannot even send.
            }
            let device = &all[*peer as usize - 1];
            let answer = tcp((request.to, request.service), (laptop.ip, request.port));
            // A new session where the laptop has forgotten the old one.
            let output = loop {
                let other = others
                    .entry(*peer)
                    .or_insert_with(|| rogue(device, &laptop, "0.0.0.0/0"));
                let key = laptop.tunnel.public_key();
                let connected = other.peer_stats(&key).unwrap().handshake_age.is_some();
                if connected {
                    let bytes = other.send(&answer).unwrap().unwrap().bytes;
                    let output = net
                        .engine(&laptop)
                        .from_network(now, device.path_id(), &bytes);
                    let forgotten = DropReason::Decrypt(ReceiveError::NoSession);
                    if output.dropped != Some(forgotten) {
                        break output;
                    }
                }
                *other = net.intruder(device, &laptop);
                if other.peer_stats(&key).unwrap().handshake_age.is_none() {
                    // Too many handshakes in this second.
                    std::thread::sleep(Duration::from_millis(200));
                    let _ = net.engine(&laptop).tick(now);
                }
            };
            assert_eq!(
                output.to_tun.is_some(),
                who.is_some(),
                "step {step}: the answer to {request:?} from {}: {:?}",
                device.name,
                output.dropped
            );
            *if who.is_some() {
                &mut survived
            } else {
                &mut closed
            } += 1;
        }
    }
    println!("{survived} answers got in, {closed} did not");
    assert!(survived > 500 && closed > 500, "{survived} {closed}");
}
