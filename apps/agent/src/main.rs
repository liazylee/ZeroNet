//! Commands for a device, both before and after it has a config file.

mod control;

use std::{
    fs, io,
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
    lans::{self, ThisComputer},
    local_networks::local_networks,
    status::{Publisher, Sources},
};
use meshnet_connectivity::{ClientTls, Endpoint, EndpointConfig, PathConfig, RelayConfig};
use meshnet_engine::{Config, Engine, Keys, PeerChanges};
use meshnet_telemetry::{Lines, Listener, Location, printable, serve};
use tokio::{runtime::Runtime, sync::mpsc};

const USAGE: &str = "usage:
  meshnet-agent keygen <folder>    create this device's two secret keys
  meshnet-agent join <folder> <join-line> <name>
                                   request approval and preview the signed snapshot
  meshnet-agent connect <folder> <join-line> <name> [--probe]
                                   ask to join, wait for the admin's approval, and run until
                                   Ctrl-C. Makes the keys in the folder if there are none
                                   --probe sends and answers pings without a system card
  meshnet-agent check <config>     look for mistakes, change nothing
  meshnet-agent run <config>       join the virtual network until Ctrl-C

  run <config> --socket <place>    answer `meshnet --socket <place>` there, instead of at
                                   the usual place";

fn main() -> ExitCode {
    match execute() {
        Ok(code) => code,
        Err(error) => {
            // `eprintln!` would wait for whoever has stopped reading.
            let errors = Lines::new(io::stderr());
            errors.say(format!("error: {error}"));
            errors.flush();
            ExitCode::FAILURE
        }
    }
}

fn execute() -> Result<ExitCode, String> {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    match &arguments[..] {
        [command, folder] if command == "keygen" => keygen(Path::new(folder)),
        [command, folder, line, name, options @ ..]
            if (command == "join" && options.is_empty())
                || (command == "connect" && (options.is_empty() || options == ["--probe"])) =>
        {
            let mode = if command == "join" {
                control::Mode::Preview
            } else if options.is_empty() {
                control::Mode::Card
            } else {
                control::Mode::Probe
            };
            return control::join(Path::new(folder), line, name, mode)
                .map_err(|error| printable(&error.to_string()).into_owned());
        }
        [command, config] if command == "check" => check(Path::new(config)),
        [command, config] if command == "run" => run(Path::new(config), &Location::default()),
        [command, config, option, place] if command == "run" && option == "--socket" => {
            Location::try_from(place.clone()).and_then(|place| run(Path::new(config), &place))
        }
        _ => {
            eprintln!("{USAGE}");
            return Ok(ExitCode::from(2));
        }
    }?;
    Ok(ExitCode::SUCCESS)
}

fn keygen(folder: &Path) -> Result<(), String> {
    let (tunnel, path) = keygen::keygen(folder)?;
    println!("{}", keygen::peer_entry(tunnel, path));
    say_where_keys_are(folder);
    Ok(())
}

/// Not on standard output, so that what `keygen` prints can go straight to a file.
fn say_where_keys_are(folder: &Path) {
    eprintln!(
        "Secret keys written to {}. Never share those files.",
        folder.display()
    );
    if !cfg!(unix) {
        eprintln!(
            "NOT PROTECTED: whoever may read this folder may read the keys. Windows gives new files\n\
             the folder's permissions, and this program does not change them. Keep the folder inside\n\
             your own user folder. Administrators can always read it."
        );
    }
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
    warn_exposed(keygen::exposed_key_files(&config, folder));
    let relay = config.connection().relay.as_ref();
    if relay.is_some_and(|relay| relay.tls == ClientTls::None) {
        eprintln!(
            "warning: the relay is used without TLS, as the config says. Anyone on the way sees\n\
             which devices talk and when, and can take over the connection."
        );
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

fn warn_exposed(files: Vec<PathBuf>) {
    for exposed in files {
        let file = printable(&exposed.to_string_lossy()).into_owned();
        eprintln!("warning: other users can read {file}. Fix it with: chmod 600 {file}");
    }
}

fn check(file: &Path) -> Result<(), String> {
    let Loaded { config, keys, .. } = load(file)?;
    println!(
        "{} is valid: {}. This device's public keys:\n{}",
        file.display(),
        summary(&config),
        keygen::peer_entry(keys.tunnel.public_key(), keys.path.id())
    );
    // Only hints: the file may be meant for another computer, or for another day.
    let networks = local_networks(card::NAME).unwrap_or_default();
    for clash in clashes::find(config.device().network, &networks) {
        eprintln!("warning: address clash: {clash}");
    }
    for (prefix, way) in lans::ways(&config, &networks) {
        if let Err(why) = way {
            eprintln!("warning: {prefix} would not be published: {why}");
        }
    }
    Ok(())
}

fn summary(config: &Config) -> String {
    let device = config.device();
    let mut text = format!(
        "{} is {} in {}, peers: {}, rules: {}",
        printable(&device.name),
        device.address,
        device.network,
        config.peers().len(),
        config.rules().len()
    );
    for prefix in &device.publishes {
        text += &format!(", gateway to {prefix}");
    }
    text
}

fn run(file: &Path, place: &Location) -> Result<(), String> {
    let log = Lines::new(io::stdout());
    let runtime = Runtime::new().map_err(|error| format!("cannot start: {error}"))?;
    let result = runtime.block_on(join(file, place, log.clone()));
    // Everything is put back. Just dropping the runtime would wait for the name of the relay
    // to be looked up, which takes long if no name server answers.
    runtime.shutdown_background();
    log.flush();
    result
}

async fn endpoint(config: &Config, identity: meshnet_engine::Identity) -> Result<Endpoint, String> {
    let connection = config.connection();
    Endpoint::bind(EndpointConfig {
        bind: connection.listen,
        identity,
        stun_server: connection.stun_server,
        relay: connection.relay.as_ref().map(|relay| RelayConfig {
            address: relay.address.clone(),
            name: relay.name.clone(),
            tls: relay.tls.clone(),
        }),
        path: PathConfig::default(),
        // A path to a peer that leads through the tunnel would lead nowhere.
        exclude: vec![lans::range(config.device().network)],
    })
    .await
    .map_err(|error| format!("cannot use udp {}: {error}", connection.listen))
}

/// Whatever must be put back is put back when this returns, also after an error.
async fn join(file: &Path, place: &Location, log: Lines) -> Result<(), String> {
    let started = Instant::now();
    let say = move |line: String| log.say(log_line(started.elapsed(), &line));
    let Loaded {
        file,
        text,
        config,
        keys,
        engine,
        first_peers,
    } = load(file)?;
    let stop = stop_signal().map_err(|error| format!("cannot listen for Ctrl-C: {error}"))?;
    let endpoint = endpoint(&config, keys.path).await?;
    let listening = endpoint.local_address();
    // We keep it until everything is put back, so that the next agent waits for that.
    let card = Arc::new(card::create(config.device(), &say).await?);
    let same_card = Arc::clone(&card);
    let restore_address = move || same_card.restore_address();
    let computer = ThisComputer::new(&config, endpoint.excluder(), restore_address, &say)
        .map_err(|error| format!("cannot put back what a killed run left behind: {error}"))?;
    let lans = lans::start(computer, config.clone(), lans::LOOK_EVERY, say.clone()).await?;
    say(format!(
        "ready: {}; card {}, udp {listening}",
        summary(&config),
        card::NAME
    ));

    let (reloads, reload_queue) = mpsc::channel(1);
    let watcher = tokio::spawn(config_file::watch(file, text, LOOK_EVERY, reloads));
    let (status, latest_status) = Publisher::new(Sources {
        started,
        listening,
        public_address: endpoint.public_address(),
        networks: lans.found(),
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
        card: Arc::clone(&card),
        engine,
        first_peers,
        endpoint,
        reloads: reload_queue,
        config_changed: Box::new(lans.config_changed()),
        status,
    };
    let (totals, result) = agent::run(parts, &say, stop).await;
    watcher.abort();
    if let Some(server) = server {
        server.abort();
        // The socket is gone when this returns, so before the next agent can have the card.
        let _ = server.await;
    }
    lans.stop().await;
    drop(card);
    say(format!("total {totals}"));
    say(format!("stopped, card {} removed", card::NAME));
    result.map_err(|failure| failure.to_string())
}

/// Some words in a message come from others, such as the reason why the relay failed, and a
/// terminal obeys what is in them. A few messages have several lines, on purpose.
fn log_line(uptime: Duration, message: &str) -> String {
    let lines: Vec<_> = message.split('\n').map(printable).collect();
    format!("[{:8.2}s] {}", uptime.as_secs_f64(), lines.join("\n"))
}

/// Completes when somebody wants us to end: Ctrl-C, `kill` and service managers, or a
/// terminal that was closed.
#[cfg(unix)]
fn stop_signal() -> io::Result<impl Future<Output = ()>> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    // Listening would undo what `nohup` does.
    let mut hang_up = match ignores_hang_up() {
        true => None,
        false => Some(signal(SignalKind::hangup())?),
    };
    Ok(async move {
        let hung_up = async {
            match &mut hang_up {
                Some(signal) => signal.recv().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
            _ = hung_up => {}
        }
    })
}

/// Whether we were started with this signal ignored. Only Linux says so in a file.
#[cfg(unix)]
fn ignores_hang_up() -> bool {
    let status = fs::read_to_string("/proc/self/status").unwrap_or_default();
    let ignored = status.lines().find_map(|line| line.strip_prefix("SigIgn:"));
    // One bit for each signal, and this one is number 1.
    ignored
        .and_then(|bits| u64::from_str_radix(bits.trim(), 16).ok())
        .is_some_and(|bits| bits & 1 != 0)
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
    fn no_message_can_control_the_terminal() {
        let message = "relay: \x1b[2J\r. Run:\n    nft \u{9b}1m";
        assert_eq!(
            log_line(Duration::from_millis(1500), message),
            "[    1.50s] relay: \\u{1b}[2J\\u{d}. Run:\n    nft \\u{9b}1m"
        );
    }
}
