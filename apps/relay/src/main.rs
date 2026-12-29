//! `meshnet-relay --listen ADDR --stun ADDR --name NAME --allow ID:ID ...`
//!
//! Runs the relay and a STUN server, the two services a device needs on the
//! public internet. Prints traffic totals whenever they change.

use std::{error::Error, net::SocketAddr, time::Duration};

use meshnet_connectivity::{PeerId, stun};
use meshnet_relay::{Config, Relay};
use tokio::net::{TcpListener, UdpSocket};

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let mut listen: SocketAddr = "0.0.0.0:8080".parse()?;
    let mut stun_address: SocketAddr = "0.0.0.0:3478".parse()?;
    let mut name = String::from("relay");
    let mut pairs = Vec::new();
    let mut arguments = std::env::args().skip(1);
    while let Some(flag) = arguments.next() {
        let value = arguments
            .next()
            .ok_or_else(|| format!("{flag} needs a value"))?;
        match flag.as_str() {
            "--listen" => listen = value.parse()?,
            "--stun" => stun_address = value.parse()?,
            "--name" => name = value,
            "--allow" => {
                let (a, b) = value.split_once(':').ok_or("--allow takes two ids: A:B")?;
                pairs.push((a.parse()?, b.parse()?));
            }
            _ => return Err(format!("unknown option {flag}").into()),
        }
    }

    let listener = TcpListener::bind(listen).await?;
    let stun_socket = UdpSocket::bind(stun_address).await?;
    println!("relay \"{name}\" on ws://{listen} (no TLS), STUN on udp {stun_address}");

    let relay = Relay::new(Config::new(name, pairs.clone()));
    tokio::spawn(report(relay.clone(), pairs));
    tokio::spawn(stun::serve(stun_socket));
    relay.serve(listener).await
}

async fn report(relay: Relay, pairs: Vec<(PeerId, PeerId)>) {
    let mut last = String::new();
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        let mut report = format!(
            "{} connected, {} logins refused, {} frames refused",
            relay.connected(),
            relay.refused_logins(),
            relay.refused_frames()
        );
        for (from, to) in pairs.iter().flat_map(|&(a, b)| [(a, b), (b, a)]) {
            let traffic = relay.traffic(from, to).unwrap_or_default();
            report += &format!(
                "\n  {from:?} -> {to:?}: {} frames, {} bytes, {} dropped",
                traffic.frames, traffic.bytes, traffic.dropped
            );
        }
        if report != last {
            println!("{report}");
            last = report;
        }
    }
}
