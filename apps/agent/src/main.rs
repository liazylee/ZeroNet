//! `meshnet-agent keygen <folder> | check <config> | run <config> [--socket <place>]`

use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Arc,
    time::{Duration, Instant},
};

use meshnet_agent::{
    agent::{self, Parts},
    card, clashes,
    config_file::{self, LOOK_EVERY},
    keygen,
    local_networks::local_networks,
    status::{Publisher, Sources},
};
use meshnet_connectivity::{Endpoint, EndpointConfig, PathConfig, RelayConfig};
use meshnet_engine::{Config, Engine, Keys, PeerChanges};
use meshnet_telemetry::{Listener, Location, printable, serve};
use tokio::sync::mpsc;

const USAGE: &str = "usage:
  meshnet-agent keygen <folder>    create this device's two secret keys
  meshnet-agent check <config>     look for mistakes, change nothing
  meshnet-agent run <config>       join the virtual network until Ctrl-C

  run <config> --socket <place>    answer `meshnet --socket <place>` there, instead of at
                                   the usual place";

fn main() -> ExitCode {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    let result = match &arguments[..] {
        [command, folder] if command == "keygen" => keygen(Path::new(folder)),
        [command, config] if command == "check" => check(Path::new(config)),
        [command, config] if command == "run" => run(Path::new(config), &Location::default()),
        [command, config, option, place] if command == "run" && option == "--socket" => {
            Location::try_from(place.clone()).and_then(|place| run(Path::new(config), &place))
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn keygen(folder: &Path) -> Result<(), String> {
    let (tunnel, path) = keygen::keygen(folder)?;
    println!("{}", keygen::peer_entry(tunnel, path));
    // Not on standard output, so that the lines above can go straight to a file.
    eprintln!(
        "Secret keys written to {}. Never share those files; the lines above are public.",
        folder.display()
    );
    if !cfg!(unix) {
        eprintln!(
            "NOT PROTECTED: whoever may read this folder may read the keys. Windows gives new files\n\
             the folder's permissions, and this program does not change them. Keep the folder inside\n\
             your own user folder. Administrators can always read it."
        );
    }
    Ok(())
}

/// A config that passed every check, with what was built from it.
struct Loaded {
    file: PathBuf,
    text: String,
    config: Config,
    keys: Keys,
    engine: Engine,
    first_peers: PeerChanges,
}

fn load(file: &Path) -> Result<Loaded, String> {
    let name = file.display();
    let text = fs::read_to_string(file).map_err(|error| format!("cannot read {name}: {error}"))?;
    let config: Config = text.parse().map_err(|error| format!("{name}: {error}"))?;
    let folder = file.parent().unwrap_or(Path::new(""));
    let keys = config
        .load_keys(folder)
        .map_err(|error| error.to_string())?;
    // Only the engine can tell whether a peer was given our own keys.
    let (engine, first_peers) = Engine::new(
        config.clone(),
        keys.tunnel.clone(),
        keys.path.id(),
        Instant::now(),
    )
    .map_err(|error| format!("{name}: {error}"))?;
    for exposed in keygen::exposed_key_files(&config, folder) {
        let file = exposed.display();
        eprintln!("warning: other users can read {file}. Fix it with: chmod 600 {file}");
    }
    Ok(Loaded {
        file: file.to_owned(),
        text,
        config,
        keys,
        engine,
        first_peers,
    })
}

fn check(file: &Path) -> Result<(), String> {
    let Loaded { config, keys, .. } = load(file)?;
    println!(
        "{} is valid: {}. This device's public keys:\n{}",
        file.display(),
        summary(&config),
        keygen::peer_entry(keys.tunnel.public_key(), keys.path.id())
    );
    Ok(())
}

fn summary(config: &Config) -> String {
    let device = config.device();
    format!(
        "{} is {} in {}, peers: {}, rules: {}",
        printable(&device.name),
        device.address,
        device.network,
        config.peers().len(),
        config.rules().len()
    )
}

#[tokio::main]
async fn run(file: &Path, place: &Location) -> Result<(), String> {
    let started = Instant::now();
    // Nobody may be reading what we print. That is no reason to stop.
    let say = move |line: String| {
        let _ = writeln!(io::stdout(), "{}", log_line(started.elapsed(), &line));
    };
    let Loaded {
        file,
        text,
        config,
        keys,
        engine,
        first_peers,
    } = load(file)?;
    // Before anything is created, so that an early Ctrl-C cleans up as well.
    let stop = stop_signal().map_err(|error| format!("cannot listen for Ctrl-C: {error}"))?;

    // If any step below fails, returning drops what the earlier ones made.
    let connection = config.connection();
    let network = config.device().network.net();
    let endpoint = Endpoint::bind(EndpointConfig {
        bind: connection.listen,
        identity: keys.path,
        stun_server: connection.stun_server,
        relay: connection.relay.as_ref().map(|relay| RelayConfig {
            address: relay.address.clone(),
            name: relay.name.clone(),
        }),
        path: PathConfig::default(),
        // A path to a peer that leads through the tunnel would lead nowhere.
        exclude: vec![network.network().into()..=network.broadcast().into()],
    })
    .await
    .map_err(|error| format!("cannot use udp {}: {error}", connection.listen))?;
    let listening = endpoint.local_address();
    // Before the card brings a route of its own. Another agent's card has the same name.
    let look = || local_networks(card::NAME);
    let (mut clash_watch, clashes) = clashes::Watch::new(config.device().network);
    clash_watch.compare(look()).into_iter().for_each(say);
    let card = Arc::new(card::create(config.device())?);
    say(format!(
        "ready: {}; card {}, udp {listening}",
        summary(&config),
        card::NAME
    ));

    let (reloads, reload_queue) = mpsc::channel(1);
    let watcher = tokio::spawn(config_file::watch(file, text, LOOK_EVERY, reloads));
    let clash_watcher = tokio::spawn(clash_watch.run(look, clashes::LOOK_EVERY, say));
    let (status, latest_status) = Publisher::new(Sources {
        started,
        listening,
        public_address: endpoint.public_address(),
        clashes,
    });
    // Carrying traffic matters more than being asked about it.
    let server = match Listener::bind(place) {
        Ok(listener) => Some(tokio::spawn(serve(listener, latest_status))),
        Err(error) => {
            say(format!("`meshnet status` will not work: {error}"));
            None
        }
    };
    let parts = Parts {
        card,
        engine,
        first_peers,
        endpoint,
        reloads: reload_queue,
        status,
    };
    let (totals, result) = agent::run(parts, say, stop).await;
    watcher.abort();
    clash_watcher.abort();
    if let Some(server) = server {
        server.abort();
        // The socket is removed by the time this returns.
        let _ = server.await;
    }
    say(format!("total {totals}"));
    say(format!("stopped, card {} removed", card::NAME));
    result.map_err(|failure| failure.to_string())
}

/// Names in a config may come from somebody else, and a terminal obeys what is in them.
fn log_line(uptime: Duration, line: &str) -> String {
    format!("[{:8.2}s] {}", uptime.as_secs_f64(), printable(line))
}

/// Completes when somebody wants us to end: Ctrl-C, or `kill` and service managers.
#[cfg(unix)]
fn stop_signal() -> io::Result<impl Future<Output = ()>> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    Ok(async move {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
    })
}

/// Completes on Ctrl-C or Ctrl-Break. Windows has no other polite way to ask.
#[cfg(windows)]
fn stop_signal() -> io::Result<impl Future<Output = ()>> {
    use tokio::signal::windows::{ctrl_break, ctrl_c};
    let (mut interrupt, mut terminate) = (ctrl_c()?, ctrl_break()?);
    Ok(async move {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_name_can_control_the_terminal() {
        let line = log_line(
            Duration::from_millis(1500),
            "ser\x1b[2Jver\n: path is relay",
        );
        assert_eq!(line, r"[    1.50s] ser\u{1b}[2Jver\u{a}: path is relay");
    }
}
