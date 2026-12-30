//! `meshnet-control init | run | new-admin-token | restored`

use std::{
    io::{self, Write},
    path::Path,
    process::ExitCode,
    time::SystemTime,
};

use meshnet_control::{
    admin::AdminToken,
    connections::Limits,
    folder::{Folder, join},
    server::{COMPLAINTS, Server},
};
use meshnet_control_domain::{ClientTls, DeviceName, DeviceState, Prefix};
use meshnet_telemetry::Lines;
use meshnet_tls::{Acceptor, LOOK_EVERY};
use tokio::net::TcpListener;

const USAGE: &str = "usage:
  meshnet-control init <folder> <network name> <addresses>
                                   create a network, for example: init ~/control home 10.77.0.0/24
  meshnet-control run <folder> [--listen-without-encryption]
                                   serve it until Ctrl-C. Uses TLS, unless you say otherwise:
                                   for a proxy on this computer, or for experiments
  meshnet-control new-admin-token <folder>
                                   the old token stops working at once
  meshnet-control restored <folder>
                                   after putting a backup back: devices will accept it, and
                                   there is a new admin token";

/// The dangerous option names the danger.
const NO_ENCRYPTION: &str = "--listen-without-encryption";

fn main() -> ExitCode {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    // A folder may have any name. In the others, what is not text becomes a sign that no
    // command, name or prefix contains, so each is refused in the usual way.
    let folder = arguments.get(1).map_or(Path::new(""), Path::new);
    let words: Vec<_> = arguments
        .iter()
        .map(|word| word.to_string_lossy())
        .collect();
    let words: Vec<_> = words.iter().map(AsRef::as_ref).collect();
    let result = match words[..] {
        ["init", _, name, prefix] => init(folder, name, prefix),
        ["run", _] => run(folder, false),
        ["run", _, NO_ENCRYPTION] => run(folder, true),
        ["new-admin-token", _] => new_admin_token(folder),
        ["restored", _] => restored(folder),
        _ => {
            note(USAGE);
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            note(&format!("error: {error}"));
            ExitCode::FAILURE
        }
    }
}

/// For words around the result. Nobody may be reading them, and `eprintln!` would panic then.
fn note(line: &str) {
    let _ = writeln!(io::stderr(), "{line}");
}

fn init(path: &Path, name: &str, prefix: &str) -> Result<(), String> {
    let name: DeviceName = name.parse().map_err(|error| format!("{name:?}: {error}"))?;
    let prefix: Prefix = prefix.parse().map_err(|error| format!("{error}"))?;
    let token = Folder::new(path).init(&name, prefix)?;
    note(&format!(
        "Network {name} with {prefix} created in {}. Settings are in control.toml there.",
        path.display()
    ));
    warn_about_permissions();
    show(&token, path)
}

/// The token alone goes to standard output, so that it can go straight to a file. It exists
/// nowhere else, so if it could not be written, the command has failed.
fn show(token: &AdminToken, folder: &Path) -> Result<(), String> {
    note("The admin token. It is shown only now, so keep it safe:");
    let mut output = io::stdout();
    writeln!(output, "{}", token.expose())
        .and_then(|()| output.flush())
        .map_err(|error| {
            format!(
                "the new admin token could not be written to standard output: {error}.\n\
                 It is lost, and no other one works. Everything else is done. Get another one with:\n  \
                 meshnet-control new-admin-token {}",
                folder.display()
            )
        })
}

fn warn_about_permissions() {
    if !cfg!(unix) {
        note(
            "NOT PROTECTED: whoever may read this folder may read the server's secret key. Windows\n\
             gives new files the folder's permissions, and this program does not change them.",
        );
    }
}

/// While this runs, nothing is printed directly: whoever reads it may have stopped, and the
/// devices must not wait for that.
fn run(path: &Path, without_encryption: bool) -> Result<(), String> {
    let log = Lines::new(io::stdout());
    let result = serve(path, without_encryption, &log);
    log.flush();
    COMPLAINTS.flush();
    result
}

#[tokio::main]
async fn serve(path: &Path, without_encryption: bool, log: &Lines) -> Result<(), String> {
    let folder = Folder::new(path);
    let mut store = folder.open()?;
    let overview = store
        .overview(SystemTime::now())
        .map_err(|error| error.to_string())?;
    let file = folder.read_settings(overview.prefix)?;
    let certificate = if without_encryption {
        None
    } else {
        Some(folder.certificate().map_err(|error| error.to_string())?)
    };
    if store
        .apply_settings(&file.settings, SystemTime::now())
        .map_err(|error| error.to_string())?
    {
        log.say("settings changed: every device will be told");
    }

    let stop = stop_signal().map_err(|error| format!("cannot listen for Ctrl-C: {error}"))?;
    let listener = TcpListener::bind(file.listen)
        .await
        .map_err(|error| format!("cannot use tcp {}: {error}", file.listen))?;
    let address = listener.local_addr().map_err(|error| error.to_string())?;
    let key = store.server_key().map_err(|error| error.to_string())?;
    let version = store.version().map_err(|error| error.to_string())?;
    let server = Server::new(store, Limits::default()).map_err(|error| error.to_string())?;
    let (scheme, tls) = match &certificate {
        Some(certificate) => ("https", ClientTls::Pinned(vec![certificate.fingerprint()])),
        None => ("http", ClientTls::None),
    };
    log.say(format!(
        "ready: network {} with {}, version {version}, on {scheme}://{address}",
        overview.name, overview.prefix
    ));
    log.say(format!(
        "devices join with {}",
        join(address, key.id(), tls)
    ));
    let acceptor = match certificate {
        None => {
            if !file.is_private() {
                log.say(
                    "warning: no encryption. Anyone on the way can read the admin token, and take\n\
                     over the network",
                );
            }
            Acceptor::plain()
        }
        Some(certificate) => {
            if certificate.has_issuer() {
                log.say(
                    "This certificate comes with its issuer's. If that is a public authority, leave out the\n\
                     comma and everything after it, and write the name in the certificate as the address:\n\
                     the fingerprint changes with every renewal.",
                );
            }
            let acceptor = Acceptor::tls(&certificate);
            let log = log.clone();
            tokio::spawn(async move { certificate.watch(LOOK_EVERY, |line| log.say(line)).await });
            acceptor
        }
    };
    tokio::select! {
        never = server.serve(listener, acceptor) => never,
        // No need to wait for open requests: whatever was confirmed is on the disk.
        () = stop => {
            log.say("stopped");
            Ok(())
        }
    }
}

fn new_admin_token(path: &Path) -> Result<(), String> {
    let mut store = Folder::new(path).open_beside()?;
    let token = AdminToken::generate();
    store
        .replace_admin_token(token.hash(), SystemTime::now())
        .map_err(|error| error.to_string())?;
    note("The old admin token does not work any more.");
    show(&token, path)
}

fn restored(path: &Path) -> Result<(), String> {
    let mut store = Folder::new(path).open_restored()?;
    // A mixture that `check` cannot tell from a backup shows here, as a later time.
    let version = store.version().map_err(|error| error.to_string())?;
    let last_entry = store.last_entry().map_err(|error| error.to_string())?;
    let members = store
        .devices(Some(DeviceState::Approved))
        .map_err(|error| error.to_string())?;
    let token = AdminToken::generate();
    store
        .declare_restored(token.hash(), SystemTime::now())
        .map_err(|error| error.to_string())?;
    note(&format!(
        "The backup is the network at version {version}. The last entry in its log:\n  \
         {last_entry}\n\
         If you made the backup before that, it was mixed with what a later server left in the\n\
         folder. Then put the backup into an empty folder, and run this again there.\n\n\
         Devices will accept this state. Whoever joined after the backup was made is unknown, and\n\
         their numbers and addresses will be given out again. Whoever was removed since is a\n\
         member again. Start the server where no device can reach it, and remove those first:"
    ));
    for device in members {
        note(&format!("  {} {}", device.id, device.name));
    }
    note("\nNo earlier admin token works any more, also not the one from the time of the backup.");
    show(&token, path)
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
