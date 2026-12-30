//! Devices with fresh keys, and the config each of them would have.
#![allow(dead_code)] // each test program uses a part of this

use std::net::Ipv4Addr;

use meshnet_engine::{Config, Identity, PeerId, PrivateKey};

#[derive(Clone)]
pub struct Device {
    pub name: &'static str,
    pub id: u64,
    pub ip: Ipv4Addr,
    pub tunnel: PrivateKey,
    pub path: Identity,
    /// Networks it is the gateway to.
    pub publishes: Vec<&'static str>,
}

pub type Rule<'a> = (&'a str, &'a str, &'a str);

impl Device {
    pub fn new(name: &'static str, id: u8) -> Self {
        Self {
            name,
            id: id.into(),
            ip: Ipv4Addr::new(10, 77, 0, 10 + id),
            tunnel: PrivateKey::generate(),
            path: Identity::generate(),
            publishes: Vec::new(),
        }
    }

    /// The same device as a gateway.
    pub fn publishing(&self, publishes: &[&'static str]) -> Self {
        Self {
            publishes: publishes.to_vec(),
            ..self.clone()
        }
    }

    pub fn path_id(&self) -> PeerId {
        self.path.id()
    }

    pub fn as_peer(&self) -> String {
        format!(
            "[[peers]]\nname = {:?}\nid = {}\ntunnel_key = \"{}\"\npath_id = \"{}\"\naddress = \"{}\"\n{}",
            self.name,
            self.id,
            self.tunnel.public_key(),
            self.path_id(),
            self.ip,
            self.publishes_line()
        )
    }

    fn publishes_line(&self) -> String {
        match &self.publishes[..] {
            [] => String::new(),
            publishes => format!("publishes = {publishes:?}\n"),
        }
    }

    pub fn config_text(&self, peers: &[&Device], rules: &[Rule]) -> String {
        let mut text = format!(
            "[device]\nname = {:?}\nid = {}\naddress = \"{}\"\nnetwork = \"10.77.0.0/24\"\n\
             tunnel_key_file = \"tunnel.key\"\npath_key_file = \"path.key\"\n{}",
            self.name,
            self.id,
            self.ip,
            self.publishes_line()
        );
        for peer in peers {
            text += &peer.as_peer();
        }
        for (source, destination, service) in rules {
            text += &format!(
                "[[rules]]\nsource = {source:?}\ndestination = {destination:?}\nservice = {service:?}\n"
            );
        }
        text
    }

    pub fn config(&self, peers: &[&Device], rules: &[Rule]) -> Config {
        self.config_text(peers, rules).parse().unwrap()
    }
}
