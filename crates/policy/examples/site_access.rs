//! The example of the PRD, section 5.1: reach one machine at a site through a gateway.

use meshnet_ipam::{Claim, Pool, User, conflicts};
use meshnet_policy::{
    Destination, DeviceId, Firewall, NetworkId, Packet, Peers, Prefix, Rule, RuleId,
};
use std::{
    error::Error,
    net::Ipv4Addr,
    time::{Duration, Instant, SystemTime},
};

const SITE: NetworkId = NetworkId(1);
const A: DeviceId = DeviceId(1); // gateway at the site
const B: DeviceId = DeviceId(2); // remote laptop with permission
const C: DeviceId = DeviceId(3); // another member without permission
const D: DeviceId = DeviceId(4); // a second gateway
const E: Ipv4Addr = Ipv4Addr::new(192, 168, 10, 50); // no MeshNet installed

fn main() -> Result<(), Box<dyn Error>> {
    println!("1. Every device gets a virtual address");
    let site_lan: Prefix = "192.168.10.0/24".parse()?;
    let mut pool = Pool::new("10.10.0.0/24".parse()?)?;
    let mut firewall = Firewall::new(Duration::from_secs(60), 10_000);
    for (name, device) in [("A", A), ("B", B), ("C", C)] {
        let address = pool.allocate(device, SystemTime::now())?;
        firewall.add_member(SITE, device, address)?;
        println!("   {name} = {device} = {address}");
    }
    let b = pool.address_of(B).ok_or("B has no address")?;
    let c = pool.address_of(C).ok_or("C has no address")?;

    println!("\n2. Gateway A asks to publish its LAN, {site_lan}");
    let route = |gateway, prefix| Claim {
        prefix,
        user: User::PublishedRoute {
            network: SITE,
            gateway,
        },
    };
    let mut in_use = vec![
        Claim {
            prefix: pool.prefix(),
            user: User::VirtualPool(SITE),
        },
        Claim {
            prefix: site_lan,
            user: User::LocalLan(A),
        },
    ];
    let published = route(A, site_lan);
    report(&published, &in_use);
    in_use.push(published);

    println!("\n3. Who may talk to E ({E})? Packets as gateway A sees them:");
    let start = Instant::now();
    let show = |firewall: &mut Firewall, seconds, from, to, bytes: &[u8]| {
        let packet = Packet::parse(bytes).expect("built below");
        let peers = Peers {
            network: SITE,
            from,
            to,
        };
        let decision = firewall.check(start + Duration::from_secs(seconds), peers, &packet);
        println!("   {:<46} {decision}", packet.to_string());
    };
    let request = tcp(b, 50000, E, 443);
    let answer = tcp(E, 443, b, 50000);

    println!("   -- no rules yet");
    show(&mut firewall, 0, B, A, &request);
    let only_e = Destination::Subnet {
        gateway: A,
        prefix: format!("{E}/32").parse()?,
    };
    firewall.add_rule(Rule::new(RuleId(1), SITE, B, only_e, "tcp/443".parse()?)?)?;
    println!("   -- rule 1 added: B may use tcp/443 on E");
    show(&mut firewall, 1, B, A, &request);
    show(&mut firewall, 1, A, B, &answer);
    println!("   -- B tries another port, then another machine");
    show(&mut firewall, 2, B, A, &tcp(b, 50001, E, 22));
    let neighbour = Ipv4Addr::new(192, 168, 10, 51);
    show(&mut firewall, 2, B, A, &tcp(b, 50002, neighbour, 443));
    println!("   -- C tries, then C pretends to be B");
    show(&mut firewall, 3, C, A, &tcp(c, 50000, E, 443));
    show(&mut firewall, 3, C, A, &request);
    println!("   -- E tries to start a conversation with B");
    show(&mut firewall, 4, A, B, &tcp(E, 40000, b, 22));
    println!("   -- rule 1 revoked: the open conversation stops too");
    firewall.remove(SITE, &[], &[RuleId(1)]);
    show(&mut firewall, 5, A, B, &answer);
    show(&mut firewall, 5, B, A, &request);

    println!("\n4. Address conflicts");
    let conflicting = [
        ("Gateway D publishes the same LAN", route(D, site_lan)),
        (
            "Gateway D publishes half of it",
            route(D, "192.168.10.128/25".parse()?),
        ),
        (
            "B joins a cafe Wi-Fi",
            Claim {
                prefix: site_lan,
                user: User::LocalLan(B),
            },
        ),
    ];
    for (story, claim) in conflicting {
        println!("   {story}");
        report(&claim, &in_use);
    }
    for refused in ["0.0.0.0/0", "0.0.0.0/1", "192.168.10.7/24"] {
        if let Err(error) = refused.parse::<Prefix>() {
            println!("   Publishing {refused}\n   REFUSED  {error}");
        }
    }
    Ok(())
}

fn report(candidate: &Claim, existing: &[Claim]) {
    let found = conflicts(candidate, existing);
    if found.is_empty() {
        println!("   OK  {candidate}");
    }
    for conflict in found {
        println!("   CONFLICT  {} {conflict}", candidate.prefix);
    }
}

/// The bytes of a minimal TCP packet, as a network card would deliver them.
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
