//! Three devices in memory, a few packets, and who stops each one. No network involved.
//! Explained in docs/features/04-engine.md.

use std::{error::Error, net::Ipv4Addr, time::Instant};

use meshnet_engine::{Engine, Identity, Output, PeerId, PrivateKey};

struct Device {
    name: &'static str,
    ip: Ipv4Addr,
    path_id: PeerId,
    engine: Engine,
}

/// (name, id, last number of the address)
const DEVICES: [(&str, u64, u8); 3] = [("laptop", 1, 2), ("server", 2, 3), ("guest", 3, 4)];

const RULES: &str = r#"
[[rules]]
source = "laptop"
destination = "server"
service = "tcp/443"
"#;

/// The guest edited its own copy of the rules. The other two did not.
const GUESTS_OWN_RULES: &str = r#"
[[rules]]
source = "guest"
destination = "server"
service = "tcp"
"#;

fn main() -> Result<(), Box<dyn Error>> {
    let (mut devices, public) = start_devices()?;
    let [laptop, server, guest] = [0, 1, 2];

    println!("Rule everywhere:       laptop may use tcp/443 on server");
    println!("Rule only on guest:    guest may use tcp on server (it wrote that itself)\n");

    println!("1. laptop opens a web page on server");
    send(&mut devices, laptop, 50000, server, 443);
    println!("2. server answers");
    send(&mut devices, server, 443, laptop, 50000);
    println!("3. laptop tries remote login instead");
    send(&mut devices, laptop, 50001, server, 22);
    println!("4. server tries to start a conversation with laptop");
    send(&mut devices, server, 50000, laptop, 443);
    println!("5. guest opens the same web page; its own rules say yes");
    send(&mut devices, guest, 50000, server, 443);

    println!("6. server's config is replaced by one without the rule; laptop is not told");
    let now = Instant::now();
    let text = config_text(server, &public, "");
    let _ = devices[server].engine.apply(now, text.parse()?)?;
    send(&mut devices, laptop, 50000, server, 443);

    let counters = devices[server].engine.counters();
    println!(
        "\nserver counted, for packets coming in: {:#?}",
        counters.incoming
    );
    Ok(())
}

/// Sends one packet and carries every datagram until nothing more happens.
fn send(devices: &mut [Device], from: usize, from_port: u16, to: usize, to_port: u16) {
    let now = Instant::now();
    let packet = tcp(devices[from].ip, from_port, devices[to].ip, to_port);
    let sender = devices[from].name;
    let first = match devices[from].engine.from_tun(now, &packet) {
        Ok(datagram) => {
            println!("   {sender:<6} out  ALLOW");
            datagram
        }
        Err(reason) => return println!("   {sender:<6} out  DENY   {reason}"),
    };

    // (from, to, bytes), as if by post.
    let mut on_the_way: Vec<_> = first
        .into_iter()
        .map(|(to, bytes)| (devices[from].path_id, to, bytes))
        .collect();
    while let Some((from, to, bytes)) = on_the_way.pop() {
        let Some(device) = devices.iter_mut().find(|device| device.path_id == to) else {
            continue;
        };
        let Output {
            to_tun,
            to_network,
            dropped,
        } = device.engine.from_network(now, from, &bytes);
        if to_tun.is_some() {
            println!("   {:<6} in   ALLOW", device.name);
        }
        if let Some(reason) = dropped {
            println!("   {:<6} in   DENY   {reason}", device.name);
        }
        // Last in, first out: keep the order in which they must arrive.
        on_the_way.extend(to_network.into_iter().rev().map(|(next, b)| (to, next, b)));
    }
}

/// What everybody may know about a device: the `[[peers]]` block about it.
fn public_block(index: usize, tunnel_key: &str, path_id: PeerId) -> String {
    let (name, id, last) = DEVICES[index];
    format!(
        r#"
[[peers]]
name = "{name}"
id = {id}
tunnel_key = "{tunnel_key}"
path_id = "{path_id}"
address = "10.77.0.{last}"
"#
    )
}

fn config_text(own: usize, public: &[String], rules: &str) -> String {
    let (name, id, last) = DEVICES[own];
    let peers: String = (0..DEVICES.len())
        .filter(|&index| index != own)
        .map(|index| public[index].as_str())
        .collect();
    format!(
        r#"
[device]
name = "{name}"
id = {id}
address = "10.77.0.{last}"
network = "10.77.0.0/24"
tunnel_key_file = "unused here"
path_key_file = "unused here"
{peers}{rules}"#
    )
}

/// The devices, and the public block of each.
fn start_devices() -> Result<(Vec<Device>, Vec<String>), Box<dyn Error>> {
    let keys = DEVICES.map(|_| (PrivateKey::generate(), Identity::generate().id()));
    let public: Vec<String> = keys
        .iter()
        .enumerate()
        .map(|(index, (tunnel, path))| public_block(index, &tunnel.public_key().to_string(), *path))
        .collect();
    let mut devices = Vec::new();
    for (index, (tunnel_key, path_id)) in keys.into_iter().enumerate() {
        let (name, _, _) = DEVICES[index];
        let rules = if name == "guest" {
            GUESTS_OWN_RULES
        } else {
            RULES
        };
        let config = config_text(index, &public, rules).parse()?;
        let (engine, _changes) = Engine::new(config, tunnel_key, path_id, Instant::now())?;
        devices.push(Device {
            name,
            ip: engine.config().device().address,
            path_id,
            engine,
        });
    }
    Ok((devices, public))
}

/// The bytes of a minimal TCP packet, as a virtual card would deliver them.
fn tcp(from: Ipv4Addr, from_port: u16, to: Ipv4Addr, to_port: u16) -> [u8; 40] {
    let mut bytes = [0; 40];
    bytes[0] = 0x45; // version 4, header of 5 * 4 bytes
    bytes[3] = 40; // total length
    bytes[8] = 64; // hops left
    bytes[9] = 6; // TCP
    bytes[12..16].copy_from_slice(&from.octets());
    bytes[16..20].copy_from_slice(&to.octets());
    bytes[20..22].copy_from_slice(&from_port.to_be_bytes());
    bytes[22..24].copy_from_slice(&to_port.to_be_bytes());
    bytes[32] = 0x50; // TCP header of 5 * 4 bytes
    bytes
}
