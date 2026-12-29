//! One end of a tunnel: a TUN network card on one side, a UDP socket on the other.
//! Run by `lab/demo.sh`, which starts two of these in separate network namespaces.

#[cfg(target_os = "linux")]
fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    linux::main()
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("this demo needs Linux; see docs/features/01-encrypted-tunnel.md");
}

#[cfg(target_os = "linux")]
mod linux {
    use std::{
        env, fs,
        net::{Ipv4Addr, SocketAddr, UdpSocket},
        sync::Mutex,
        thread,
    };

    use meshnet_tunnel::{PeerConfig, PrivateKey, TICK_INTERVAL, TUN_MTU, Tunnel};

    type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

    const USAGE: &str = "usage:
  tunnel_demo genkey <private-key-file>      (prints the public key)
  tunnel_demo run <tun-name> <own-tunnel-ip> <private-key-file> <udp-listen> \\
                  <peer-public-key> <peer-tunnel-ip> <peer-udp-address>";

    pub fn main() -> Result<()> {
        let args: Vec<String> = env::args().skip(1).collect();
        match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
            ["genkey", file] => {
                let key = PrivateKey::generate();
                fs::write(file, key.expose_base64())?;
                println!("{}", key.public_key());
                Ok(())
            }
            [
                "run",
                name,
                own_ip,
                key_file,
                listen,
                peer_key,
                peer_ip,
                peer_address,
            ] => {
                let mut tunnel = Tunnel::new(fs::read_to_string(key_file)?.trim().parse()?);
                tunnel.add_peer(PeerConfig {
                    public_key: peer_key.parse()?,
                    allowed_ips: vec![peer_ip.parse::<std::net::IpAddr>()?.into()],
                    keepalive_secs: None,
                })?;
                let mut config = tun::Configuration::default();
                config
                    .tun_name(name)
                    .address(own_ip.parse::<Ipv4Addr>()?)
                    .netmask((255, 255, 255, 0))
                    .mtu(TUN_MTU)
                    .up();
                let card = tun::create(&config)?;
                forward(
                    tunnel,
                    card,
                    UdpSocket::bind(listen)?,
                    peer_address.parse()?,
                )
            }
            _ => Err(USAGE.into()),
        }
    }

    /// Three loops share one tunnel: card to network, network to card, and the clock.
    fn forward(tunnel: Tunnel, card: tun::Device, udp: UdpSocket, peer: SocketAddr) -> Result<()> {
        let tunnel = &Mutex::new(tunnel);
        let (card, udp) = (&card, &udp);
        let transmit = move |bytes: &[u8], to: SocketAddr| {
            if let Err(error) = udp.send_to(bytes, to) {
                println!("udp send failed: {error}");
            }
        };
        println!("ready");

        thread::scope(|scope| {
            scope.spawn(move || -> ! {
                let mut buffer = [0; 65536];
                loop {
                    let n = card.recv(&mut buffer).expect("read from TUN");
                    let result = tunnel.lock().unwrap().send(&buffer[..n]);
                    match result {
                        Ok(Some(datagram)) => transmit(&datagram.bytes, peer),
                        Ok(None) => {} // waiting for the handshake
                        Err(error) => println!("outgoing packet dropped: {error}"),
                    }
                }
            });
            scope.spawn(move || -> ! {
                let mut buffer = [0; 65536];
                loop {
                    let (n, from) = udp.recv_from(&mut buffer).expect("read from UDP");
                    let result = tunnel
                        .lock()
                        .unwrap()
                        .receive(&buffer[..n], Some(from.ip()));
                    match result {
                        Ok(received) => {
                            for reply in received.replies {
                                transmit(&reply, from);
                            }
                            if let Some(packet) = received.packet
                                && let Err(error) = card.send(&packet)
                            {
                                println!("TUN write failed: {error}");
                            }
                        }
                        Err(error) => println!("datagram from {from} dropped: {error}"),
                    }
                }
            });
            loop {
                thread::sleep(TICK_INTERVAL);
                let datagrams = tunnel.lock().unwrap().tick();
                for datagram in datagrams {
                    transmit(&datagram.bytes, peer);
                }
            }
        })
    }
}
