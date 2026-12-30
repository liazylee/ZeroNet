//! The internet and its packets, played by the test. It carries bytes between engines and
//! can deliver them late, twice, damaged, or under the wrong name.
#![allow(dead_code)] // each test program uses a part of this

use std::{net::Ipv4Addr, time::Instant};

use meshnet_engine::{Config, DenyReason, DropReason, Engine, Output, PeerId};

use crate::common::{Device, Rule};

/// The bytes of a minimal IPv4 packet.
pub fn ip_packet(protocol: u8, from: Ipv4Addr, to: Ipv4Addr, body: &[u8]) -> Vec<u8> {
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

pub fn tcp(from: (&Device, u16), to: (&Device, u16)) -> Vec<u8> {
    let mut body = [0; 20];
    body[..2].copy_from_slice(&from.1.to_be_bytes());
    body[2..4].copy_from_slice(&to.1.to_be_bytes());
    ip_packet(6, from.0.ip, to.0.ip, &body)
}

pub const SYN: u8 = 0x02;
pub const RST: u8 = 0x04;
pub const ACK: u8 = 0x10;

pub fn with_flags(mut tcp: Vec<u8>, flags: u8) -> Vec<u8> {
    tcp[20 + 13] = flags;
    tcp
}

pub fn ping(from: &Device, to: &Device) -> Vec<u8> {
    ip_packet(1, from.ip, to.ip, &[8, 0, 0, 0, 0, 1, 0, 0])
}

pub fn pong(from: &Device, to: &Device) -> Vec<u8> {
    ip_packet(1, from.ip, to.ip, &[0, 0, 0, 0, 0, 1, 0, 0])
}

pub struct Net {
    pub now: Instant,
    pub nodes: Vec<(Device, Engine)>,
}

impl Net {
    /// Everybody knows everybody and has the same rules.
    pub fn new(devices: &[&Device], rules: &[Rule]) -> Self {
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

    pub fn join(&mut self, device: &Device, config: Config) {
        let (engine, changes) =
            Engine::new(config, device.tunnel.clone(), device.path_id(), self.now).unwrap();
        assert!(changes.removed.is_empty());
        self.nodes.push((device.clone(), engine));
    }

    pub fn engine(&mut self, device: &Device) -> &mut Engine {
        self.at(device.path_id()).unwrap()
    }

    pub fn at(&mut self, path_id: PeerId) -> Option<&mut Engine> {
        self.nodes
            .iter_mut()
            .find(|(d, _)| d.path_id() == path_id)
            .map(|(_, engine)| engine)
    }

    /// Carries datagrams, and whatever they cause, until everybody is quiet. Returns what
    /// happened to each inner packet: delivered, or dropped and why.
    pub fn carry(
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
    pub fn send(&mut self, from: &Device, packet: &[u8]) -> Result<Vec<u8>, DropReason> {
        let now = self.now;
        let sent = self.engine(from).from_tun(now, packet)?;
        self.carry(from, sent.into_iter().collect())
            .pop()
            .expect("a fate for the packet")
    }

    pub fn delivers(&mut self, from: &Device, packet: Vec<u8>) {
        assert_eq!(self.send(from, &packet), Ok(packet));
    }

    /// A device whose software was modified, in a session with `target`: it does no checks
    /// and encrypts anything.
    pub fn intruder(&mut self, device: &Device, target: &Device) -> meshnet_tunnel::Tunnel {
        let mut evil = rogue(device, target, "0.0.0.0/0");
        let start = evil.connect(&target.tunnel.public_key()).unwrap().bytes;
        let now = self.now;
        let engine = self.engine(target);
        let output = engine.from_network(now, device.path_id(), &start);
        for confirm in evil.receive(&output.to_network[0].1, None).unwrap().replies {
            let _ = engine.from_network(now, device.path_id(), &confirm);
        }
        evil
    }

    /// `from` encrypts `packet` as if its own rules allowed it, and it is not carried yet.
    pub fn seal(&mut self, from: &Device, packet: &[u8]) -> Vec<u8> {
        let now = self.now;
        self.engine(from).from_tun(now, packet).unwrap().unwrap().1
    }
}

pub const NO_RULE: DropReason = DropReason::Denied(DenyReason::NoRuleForDestination);
pub const WRONG_SERVICE: DropReason = DropReason::Denied(DenyReason::ServiceNotAllowed);

pub fn devices() -> [Device; 3] {
    [
        Device::new("a", 1),
        Device::new("b", 2),
        Device::new("c", 3),
    ]
}

/// A device whose software was modified: it does no checks and encrypts anything.
pub fn rogue(device: &Device, target: &Device, target_ips: &str) -> meshnet_tunnel::Tunnel {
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
