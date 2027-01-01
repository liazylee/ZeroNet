//! A device that reaches others without a system card, for the trials of the installers: there
//! the only card of the computer belongs to the MeshNet that is being tried.
//!
//! ```text
//! visitor <config> <address> <port>
//! ```
//!
//! It pings the address and opens a TCP connection to it, both by hand, and prints one line of
//! JSON: whether there was a session, whether the ping was answered, and what became of the
//! connection: `silence`, `refused`, or `open` with the first words that came back.
//!
//! It keeps no rules but those in its own config file. If that allows everything, it is a member
//! that ignores what the admin has said, and the other side has to stop it.

use std::{
    error::Error,
    fs, io,
    net::Ipv4Addr,
    path::Path,
    process::ExitCode,
    sync::Arc,
    time::{Duration, Instant},
};

use meshnet_agent::{
    agent::{self, IfRefused, Parts},
    card::Card,
    lans::Found,
    status::{Publisher, Sources},
};
use meshnet_connectivity::{Endpoint, EndpointConfig, PathConfig, RelayConfig};
use meshnet_engine::{Config, Engine};
use meshnet_telemetry::Session;
use serde_json::json;
use tokio::{
    sync::{Mutex, mpsc, watch},
    time::{interval, sleep},
};

/// For the way there, a session and both answers.
const PATIENCE: Duration = Duration::from_secs(20);
/// Once something came back, the rest would have come, too.
const AFTER_THE_FIRST: Duration = Duration::from_secs(4);
const ICMP: u8 = 1;
const TCP: u8 = 6;
/// The number of our first byte.
const FIRST: u32 = 1_000_000;
const SYN: u8 = 0x02;
const RST: u8 = 0x04;
const ACK: u8 = 0x10;

#[tokio::main]
async fn main() -> ExitCode {
    let arguments: Vec<_> = std::env::args().skip(1).collect();
    let [config, address, port] = &arguments[..] else {
        eprintln!("usage: visitor <config> <address> <port>");
        return ExitCode::from(2);
    };
    match visit(Path::new(config), address, port).await {
        Ok(found) => {
            println!("{found}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn visit(
    file: &Path,
    address: &str,
    port: &str,
) -> Result<serde_json::Value, Box<dyn Error>> {
    let (there, port): (Ipv4Addr, u16) = (address.parse()?, port.parse()?);
    let config: Config = fs::read_to_string(file)?.parse()?;
    let keys = config.load_keys(file.parent().unwrap_or(Path::new("")))?;
    let started = Instant::now();
    let (engine, first_peers) = Engine::new(config.clone(), keys.tunnel, keys.path.id(), started)?;
    let connection = config.connection();
    let relay = connection.relay.as_ref().map(|relay| RelayConfig {
        address: relay.address.clone(),
        name: relay.name.clone(),
        tls: relay.tls.clone(),
    });
    let endpoint = Endpoint::bind(EndpointConfig {
        bind: connection.listen,
        identity: keys.path,
        stun_server: connection.stun_server,
        relay,
        path: PathConfig::default(),
        exclude: Vec::new(),
    })
    .await?;
    let (_nothing_found, networks) = watch::channel(Found::default());
    let (status, document) = Publisher::new(Sources {
        started,
        listening: endpoint.local_address(),
        public_address: endpoint.public_address(),
        offered_addresses: endpoint.offered_addresses(),
        port_mapping: watch::channel(None).1,
        networks,
    });
    let (send, from_us) = mpsc::unbounded_channel();
    let (to_us, mut arrived) = mpsc::unbounded_channel();
    let (_reloads, reloads) = mpsc::channel(1);
    let parts = Parts {
        card: Arc::new(Wire {
            from_us: Mutex::new(from_us),
            to_us,
        }),
        engine,
        first_peers,
        endpoint,
        reloads,
        if_refused: IfRefused::KeepOld,
        config_changed: Box::new(|_| {}),
        status,
    };

    let here = config.device().address;
    // Another one each time, so that nobody takes this connection for the one before.
    let own_port = 40_000 + (std::process::id() % 20_000) as u16;
    let line = Line {
        here,
        there,
        own_port,
        port,
    };
    let mut found = Outcome::default();
    let mut first: Option<Instant> = None;
    let knock = async {
        let mut again = interval(Duration::from_secs(1));
        let mut number: u16 = 0;
        loop {
            tokio::select! {
                _ = again.tick() => {
                    number += 1;
                    let _ = send.send(line.echo(number));
                    if found.tcp.is_none() {
                        let _ = send.send(line.segment(FIRST, 0, SYN));
                    }
                }
                Some(packet) = arrived.recv() => {
                    let Some((kind, body)) = from(&packet, there) else { continue };
                    if kind == ICMP && body.first() == Some(&0) {
                        found.ping = true;
                    } else if kind == TCP
                        && let Some(answer) = found.hear(body, &line) {
                            let _ = send.send(answer);
                        }
                    first.get_or_insert_with(Instant::now);
                }
            }
            let enough = first.is_some_and(|first| first.elapsed() > AFTER_THE_FIRST);
            if enough || started.elapsed() > PATIENCE || (found.ping && found.is_told()) {
                return;
            }
        }
    };
    let say = |line: String| eprintln!("[{:6.2}s] {line}", started.elapsed().as_secs_f64());
    let (_, result) = agent::run(parts, say, knock).await;
    result?;
    // So that the last packet, which closes the connection, has left.
    sleep(Duration::from_millis(100)).await;
    let session = document.borrow().as_deref().is_some_and(|text| {
        meshnet_telemetry::Status::from_json(text).is_ok_and(|status| {
            let mut peers = status.peers.iter();
            peers.any(|peer| peer.address == there && matches!(peer.session, Session::Ready { .. }))
        })
    });
    // The document is up to a second old, and without a session nothing would have come back.
    let session = session || found.ping || found.tcp.is_some();
    Ok(json!({
        "session": session,
        "ping": found.ping,
        "tcp": found.tcp.unwrap_or("silence"),
        "words": found.words,
    }))
}

/// In place of a system card.
struct Wire {
    from_us: Mutex<mpsc::UnboundedReceiver<Vec<u8>>>,
    to_us: mpsc::UnboundedSender<Vec<u8>>,
}

impl Card for Wire {
    async fn recv(&self, buffer: &mut [u8]) -> io::Result<usize> {
        let packet = self.from_us.lock().await.recv().await;
        let packet = packet.ok_or(io::ErrorKind::BrokenPipe)?;
        buffer[..packet.len()].copy_from_slice(&packet);
        Ok(packet.len())
    }

    fn try_send(&self, packet: &[u8]) -> io::Result<()> {
        let _ = self.to_us.send(packet.to_vec());
        Ok(())
    }
}

#[derive(Default)]
struct Outcome {
    ping: bool,
    tcp: Option<&'static str>,
    words: String,
}

impl Outcome {
    /// An open connection is told only with its first words: they come from the program there.
    fn is_told(&self) -> bool {
        self.tcp == Some("refused") || !self.words.is_empty()
    }

    /// Returns what we answer.
    fn hear(&mut self, segment: &[u8], line: &Line) -> Option<Vec<u8>> {
        let ports = [line.port.to_be_bytes(), line.own_port.to_be_bytes()].concat();
        if segment.len() < 20 || segment[..4] != ports {
            return None;
        }
        let number = |at: usize| u32::from_be_bytes(segment[at..at + 4].try_into().unwrap());
        let (theirs, seen, flags) = (number(4), number(8), segment[13]);
        if seen != FIRST + 1 {
            return None;
        }
        if flags & RST != 0 {
            self.tcp.get_or_insert("refused");
            return None;
        }
        self.tcp = Some("open");
        if flags & SYN != 0 {
            return Some(line.segment(FIRST + 1, theirs + 1, ACK));
        }
        let words = segment.get(usize::from(segment[12] >> 4) * 4..)?;
        if words.is_empty() {
            return None;
        }
        self.words = String::from_utf8_lossy(words).trim().to_owned();
        let next = theirs + words.len() as u32;
        Some(line.segment(FIRST + 1, next, RST | ACK))
    }
}

/// The protocol and the contents of a packet from there.
fn from(packet: &[u8], there: Ipv4Addr) -> Option<(u8, &[u8])> {
    let header = usize::from(packet.first()? & 0x0f) * 4;
    let is_from_there = packet.get(12..16)? == there.octets();
    is_from_there.then_some((packet[9], packet.get(header..)?))
}

/// From where to where.
struct Line {
    here: Ipv4Addr,
    there: Ipv4Addr,
    own_port: u16,
    port: u16,
}

impl Line {
    fn echo(&self, number: u16) -> Vec<u8> {
        let mut body = vec![8, 0, 0, 0, b'M', b'N'];
        body.extend(number.to_be_bytes());
        let sum = checksum([&body[..]]);
        body[2..4].copy_from_slice(&sum);
        self.packet(ICMP, &body)
    }

    fn segment(&self, own: u32, other: u32, flags: u8) -> Vec<u8> {
        let mut body = [self.own_port.to_be_bytes(), self.port.to_be_bytes()].concat();
        body.extend(own.to_be_bytes());
        body.extend(other.to_be_bytes());
        // A header of 20 bytes, a window of 64 KiB, and no urgent data.
        body.extend([0x50, flags, 0xff, 0xff, 0, 0, 0, 0]);
        let addresses = [self.here.octets(), self.there.octets()].concat();
        let sum = checksum([&addresses[..], &[0, TCP, 0, body.len() as u8], &body]);
        body[16..18].copy_from_slice(&sum);
        self.packet(TCP, &body)
    }

    fn packet(&self, kind: u8, body: &[u8]) -> Vec<u8> {
        let mut packet = vec![0x45, 0];
        packet.extend((20 + body.len() as u16).to_be_bytes());
        // No number, "do not fragment", 64 steps, and the checksum comes later.
        packet.extend([0, 0, 0x40, 0, 64, kind, 0, 0]);
        packet.extend(self.here.octets());
        packet.extend(self.there.octets());
        let sum = checksum([&packet[..]]);
        packet[10..12].copy_from_slice(&sum);
        packet.extend(body);
        packet
    }
}

/// Of parts that each have an even length.
fn checksum<const N: usize>(parts: [&[u8]; N]) -> [u8; 2] {
    let words = parts.iter().flat_map(|part| part.as_chunks::<2>().0);
    let mut sum: u32 = words.map(|word| u32::from(u16::from_be_bytes(*word))).sum();
    while sum > 0xffff {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    (!(sum as u16)).to_be_bytes()
}
