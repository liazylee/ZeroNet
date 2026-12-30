//! `meshnet-relay --tls FOLDER --listen ADDR --stun ADDR --name NAME --allow ID:ID ...`
//!
//! Runs the relay and a STUN server, the two services a device needs on the
//! public internet. Prints the traffic totals of each pair whose totals have changed.

use std::{
    error::Error,
    io::{self, Write},
    net::SocketAddr,
    path::Path,
    process::ExitCode,
    sync::LazyLock,
    time::Duration,
};

use meshnet_connectivity::{PeerId, stun};
use meshnet_relay::{Config, Relay, Traffic};
use meshnet_telemetry::Lines;
use meshnet_tls::{Acceptor, Certificate, Fingerprint, LOOK_EVERY};
use tokio::net::{TcpListener, UdpSocket};

const USAGE: &str = "usage:
  meshnet-relay --tls <folder> | --no-tls    one of these two is needed
      [--listen <address:port>]              for the relay, 0.0.0.0:8080 if left out
      [--stun <address:port>]                0.0.0.0:3478 if left out
      [--name <name>]                        \"relay\" if left out
      [--allow <path_id>:<path_id>] ...      two devices that may talk to each other
  meshnet-relay new-certificate <folder>     make a certificate, but start nothing

--tls takes the certificate from the folder, and makes one there the first time.";

#[tokio::main]
async fn main() -> ExitCode {
    let arguments: Vec<_> = std::env::args().skip(1).collect();
    let result = match &arguments[..] {
        [command, folder] if command == "new-certificate" => new_certificate(Path::new(folder)),
        _ => run(arguments).await,
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

/// For changing certificates: devices must know the new one before the relay shows it.
fn new_certificate(folder: &Path) -> Result<(), Box<dyn Error>> {
    let certificate = Certificate::make(folder)?;
    println!("{}", tls_entry(certificate.fingerprint()));
    // Not on standard output, so that the line above can go straight to a file.
    eprintln!(
        "Certificate and secret key written to {}. The line above is public, the key is not.",
        folder.display()
    );
    Ok(())
}

fn tls_entry(fingerprint: Fingerprint) -> String {
    format!("tls = [\"{fingerprint}\"]")
}

async fn run(arguments: Vec<String>) -> Result<(), Box<dyn Error>> {
    let mut listen: SocketAddr = "0.0.0.0:8080".parse()?;
    let mut stun_address: SocketAddr = "0.0.0.0:3478".parse()?;
    let mut name = String::from("relay");
    let mut pairs = Vec::new();
    let mut tls_folder = None;
    let mut no_tls = false;
    let mut arguments = arguments.into_iter();
    while let Some(flag) = arguments.next() {
        if flag == "--no-tls" {
            no_tls = true;
            continue;
        }
        let mut value = || {
            let value = arguments.next();
            value.ok_or_else(|| format!("{flag} needs a value\n{USAGE}"))
        };
        match flag.as_str() {
            "--tls" => tls_folder = Some(value()?),
            "--listen" => listen = value()?.parse()?,
            "--stun" => stun_address = value()?.parse()?,
            "--name" => name = value()?,
            "--allow" => {
                let value = value()?;
                let (a, b) = value.split_once(':').ok_or("--allow takes two ids: A:B")?;
                pairs.push((a.parse()?, b.parse()?));
            }
            _ => return Err(format!("unknown option {flag}\n{USAGE}").into()),
        }
    }
    let certificate = match (tls_folder, no_tls) {
        (Some(folder), false) => Some(Certificate::load_or_make(Path::new(&folder))?),
        (None, true) => None,
        _ => return Err(format!("say either --tls <folder> or --no-tls\n{USAGE}").into()),
    };

    let listener = TcpListener::bind(listen).await?;
    let stun_socket = UdpSocket::bind(stun_address).await?;
    // Asked for port 0, the system chose one.
    let (listen, stun_address) = (listener.local_addr()?, stun_socket.local_addr()?);
    announce(&name, listen, stun_address, certificate.as_ref());

    let relay = Relay::new(Config::new(name, pairs.clone()));
    tokio::spawn(report(relay.clone(), pairs));
    tokio::spawn(stun::serve(stun_socket));
    let acceptor = match certificate {
        None => Acceptor::plain(),
        Some(certificate) => {
            let acceptor = Acceptor::tls(&certificate);
            tokio::spawn(async move {
                certificate.watch(LOOK_EVERY, say).await;
            });
            acceptor
        }
    };
    relay.serve(listener, acceptor).await
}

/// Once the relay runs, everything but [`report`] goes this way. Whoever reads it may stop
/// reading, or be gone. `println!` would wait or panic then, and the relay would stop for
/// everybody.
fn say(line: String) {
    static OUTPUT: LazyLock<Lines> = LazyLock::new(|| Lines::new(io::stdout()));
    OUTPUT.say(line);
}

/// Says what is running, and the line that every device needs in its config.
fn announce(
    name: &str,
    listen: SocketAddr,
    stun_address: SocketAddr,
    certificate: Option<&Certificate>,
) {
    let (how, tls) = match certificate {
        Some(certificate) => ("with TLS", tls_entry(certificate.fingerprint())),
        None => ("WITHOUT TLS", "tls = \"none\"".into()),
    };
    say(format!(
        "relay \"{name}\" on tcp {listen} {how}, STUN on udp {stun_address}"
    ));
    let address = if listen.ip().is_unspecified() {
        format!("PUBLIC-ADDRESS-OF-THIS-COMPUTER:{}", listen.port())
    } else {
        listen.to_string()
    };
    say("the line for every device's config, below [connection]:".into());
    say(format!(
        "relay = {{ address = \"{address}\", name = {name:?}, {tls} }}"
    ));
    match certificate {
        None => say(
            "Anyone on the way sees which devices talk and when, and can take over a connection."
                .into(),
        ),
        Some(certificate) if certificate.has_issuer() => say(
            "This certificate comes with its issuer's. If that is a public authority, write\n\
             tls = \"public-ca\" instead: the fingerprint changes with every renewal."
                .into(),
        ),
        Some(_) => {}
    }
}

/// Every two seconds, says what has changed since it last did. The numbers are totals, so the
/// last line about a pair says everything about it.
async fn report(relay: Relay, pairs: Vec<(PeerId, PeerId)>) {
    let ways = pairs.iter().flat_map(|&(a, b)| [(a, b), (b, a)]);
    let mut said: Vec<_> = ways.map(|way| (way, Traffic::default())).collect();
    let mut said_of_all = (0, 0, 0);
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        let of_all = (
            relay.connected(),
            relay.refused_logins(),
            relay.refused_frames(),
        );
        let mut news = String::new();
        for ((from, to), said) in &mut said {
            let traffic = relay.traffic(*from, *to).unwrap_or_default();
            if traffic != *said {
                *said = traffic;
                news += &format!(
                    "  {from:?} -> {to:?}: {} frames, {} bytes, {} dropped\n",
                    traffic.frames, traffic.bytes, traffic.dropped
                );
            }
        }
        if news.is_empty() && of_all == said_of_all {
            continue;
        }
        said_of_all = of_all;
        let (connected, logins, frames) = of_all;
        let report = format!(
            "{connected} connected, {logins} logins refused, {frames} frames refused\n{news}"
        );
        // A report can be long, so there is never more than one. Until somebody reads it, the
        // next has to wait, on a thread that is there for waiting.
        let write = move || io::stdout().write_all(report.as_bytes());
        let _ = tokio::task::spawn_blocking(write).await;
    }
}
