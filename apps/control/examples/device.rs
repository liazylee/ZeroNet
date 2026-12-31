//! A device for trying out the control server. The real agent does not talk to it yet.
//!
//! ```text
//! device <folder> fingerprint              make keys if there are none, show the fingerprint
//! device <folder> register <join> <name>   ask to join
//! device <folder> watch <join>             follow the network until it is told to stop
//! device <folder> header <join>            one signed request, for use with curl
//! ```
//!
//! `<join>` is the key of a space, or the line that the server prints.
//! The last accepted snapshot is kept in the folder, with its signature beside it.

#[path = "../tests/common/client.rs"]
#[allow(dead_code)] // the tests need more of it
mod client;

use std::{
    fs,
    path::Path,
    process::ExitCode,
    time::{Duration, Instant},
};

use client::{Device, Error, News};
use meshnet_control_domain::{Destination, Fingerprint, Identity, PeerId, Snapshot, SpaceKey};
use meshnet_engine::PrivateKey;
use tokio::time::sleep;

const USAGE: &str =
    "usage: device <folder> fingerprint | register <join> <name> | watch <join> | header <join>";

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), Error> {
    let arguments: Vec<_> = std::env::args().skip(1).collect();
    let arguments: Vec<_> = arguments.iter().map(String::as_str).collect();
    let [folder, command @ ..] = &arguments[..] else {
        return Err(USAGE.into());
    };
    let folder = Path::new(folder);
    match command {
        ["fingerprint"] => {
            let (path, tunnel) = keys(folder)?;
            // Computed here, not asked from the server: it is there to check the server.
            println!("{}", Fingerprint::of(path.id(), tunnel.public_key()));
            Ok(())
        }
        ["register", join, name] => {
            let key: SpaceKey = join.parse()?;
            let answer = device(folder, join)?
                .register_with(name, key.secret)
                .await?;
            println!("{} is {}", answer.device, answer.state);
            Ok(())
        }
        ["watch", join] => watch(folder, device(folder, join)?).await,
        ["header", join] => {
            let mut device = device(folder, join)?;
            // The answer does not matter. But now we know the server's time.
            device.news(None).await?;
            let (_, header) = device.authorization("GET", "/v1/device/snapshot", "");
            println!("authorization: {header}");
            Ok(())
        }
        _ => Err(USAGE.into()),
    }
}

async fn watch(folder: &Path, mut device: Device) -> Result<(), Error> {
    let started = Instant::now();
    let say = |line: String| println!("[{:6.2}s] {line}", started.elapsed().as_secs_f64());
    let mut held = None;
    let mut last_problem = String::new();
    loop {
        // Every problem is said once, not at every attempt.
        let problem = match device.news(held).await {
            Ok(News::Snapshot(snapshot, signed)) => {
                say(describe(&snapshot));
                fs::write(folder.join("snapshot.json"), &signed.document)?;
                fs::write(folder.join("snapshot.sig"), signed.signature.to_string())?;
                held = Some(snapshot.position());
                String::new()
            }
            Ok(News::Nothing) => String::new(),
            Ok(News::Refused(word, message)) => format!("refused, {word}: {message}"),
            Err(error) => format!("no answer to use: {error}"),
        };
        if !problem.is_empty() {
            if problem != last_problem {
                say(problem.clone());
            }
            sleep(Duration::from_millis(250)).await;
        }
        last_problem = problem;
    }
}

fn describe(snapshot: &Snapshot) -> String {
    let own = &snapshot.device;
    let name = |id| {
        let mut peers = snapshot.peers.iter();
        match peers.find(|peer| peer.id == id) {
            Some(peer) => peer.name.as_str(),
            None => own.name.as_str(),
        }
    };
    let peers = snapshot
        .peers
        .iter()
        .map(|peer| format!("{} {}", peer.name, peer.address));
    let rules = snapshot.rules.iter().map(|rule| {
        let machines = match rule.destination {
            Destination::Device(_) => String::new(),
            Destination::Subnet { prefix, .. } => format!("{prefix} behind "),
        };
        let (source, receiver) = (name(rule.source), name(rule.destination.device()));
        format!("{source} -> {machines}{receiver} {}", rule.service)
    });
    let publishes: Vec<_> = own.publishes.iter().map(ToString::to_string).collect();
    let gateway = match &publishes[..] {
        [] => String::new(),
        networks => format!(", gateway to {}", networks.join(" and ")),
    };
    format!(
        "version {}: I am {} {}{gateway}; peers: [{}]; rules: [{}]",
        snapshot.version,
        own.name,
        own.address,
        peers.collect::<Vec<_>>().join(", "),
        rules.collect::<Vec<_>>().join(", ")
    )
}

fn device(folder: &Path, join: &str) -> Result<Device, Error> {
    let (path, tunnel) = keys(folder)?;
    let key: SpaceKey = join.parse()?;
    Ok(Device {
        server: key.join,
        path,
        tunnel_key: tunnel.public_key(),
        clock_difference: 0,
    })
}

/// The same two files that `meshnet-agent keygen` writes. Made here if they are missing;
/// this is an example, so nothing protects them.
fn keys(folder: &Path) -> Result<(Identity, PrivateKey), Error> {
    let (tunnel_file, path_file) = (folder.join("tunnel.key"), folder.join("path.key"));
    if !path_file.exists() {
        fs::create_dir_all(folder)?;
        fs::write(&tunnel_file, PrivateKey::generate().expose_base64())?;
        // PeerId is what prints 32 bytes as hexadecimal digits.
        fs::write(
            &path_file,
            PeerId(Identity::generate().to_bytes()).to_string(),
        )?;
    }
    let secret: PeerId = fs::read_to_string(&path_file)?.parse()?;
    let tunnel = fs::read_to_string(&tunnel_file)?.trim().parse()?;
    Ok((Identity::from_bytes(secret.0), tunnel))
}
