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
    server::Server,
};
use meshnet_control_domain::{ClientTls, DeviceName, DeviceState, Prefix};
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
    let arguments: Vec<_> = std::env::args().skip(1).collect();
    let arguments: Vec<_> = arguments.iter().map(String::as_str).collect();
    let result = match arguments[..] {
        ["init", folder, name, prefix] => init(Path::new(folder), name, prefix),
        ["run", folder] => run(Path::new(folder), false),
        ["run", folder, NO_ENCRYPTION] => run(Path::new(folder), true),
        ["new-admin-token", folder] => new_admin_token(Path::new(folder)),
        ["restored", folder] => restored(Path::new(folder)),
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

/// Nobody may be reading what we print. That is no reason to stop.
fn say(line: &str) {
    let _ = writeln!(io::stdout(), "{line}");
}

fn init(path: &Path, name: &str, prefix: &str) -> Result<(), String> {
    let name: DeviceName = name.parse().map_err(|error| format!("{name:?}: {error}"))?;
    let prefix: Prefix = prefix.parse().map_err(|error| format!("{error}"))?;
    let token = Folder::new(path).init(&name, prefix)?;
    show(&token);
    eprintln!(
        "Network {name} with {prefix} created in {}. Settings are in control.toml there.",
        path.display()
    );
    warn_about_permissions();
    Ok(())
}

/// The token alone goes to standard output, so that it can go straight to a file.
fn show(token: &AdminToken) {
    eprintln!("The admin token. It is shown only now, so keep it safe:");
    say(token.expose());
}

fn warn_about_permissions() {
    if !cfg!(unix) {
        eprintln!(
            "NOT PROTECTED: whoever may read this folder may read the server's secret key. Windows\n\
             gives new files the folder's permissions, and this program does not change them."
        );
    }
}

#[tokio::main]
async fn run(path: &Path, without_encryption: bool) -> Result<(), String> {
    let folder = Folder::new(path);
    let (_lock, mut store) = folder.open()?;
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
        say("settings changed: every device will be told");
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
    say(&format!(
        "ready: network {} with {}, version {version}, on {scheme}://{address}",
        overview.name, overview.prefix
    ));
    say(&format!(
        "devices join with {}",
        join(address, key.id(), tls)
    ));
    let acceptor = match certificate {
        None => {
            if !file.is_private() {
                say(
                    "warning: no encryption. Anyone on the way can read the admin token, and take\n\
                     over the network",
                );
            }
            Acceptor::plain()
        }
        Some(certificate) => {
            if certificate.has_issuer() {
                say(
                    "This certificate comes with its issuer's. If that is a public authority, leave out the\n\
                     comma and everything after it, and write the name in the certificate as the address:\n\
                     the fingerprint changes with every renewal.",
                );
            }
            let acceptor = Acceptor::tls(&certificate);
            tokio::spawn(async move { certificate.watch(LOOK_EVERY, |line| say(&line)).await });
            acceptor
        }
    };
    tokio::select! {
        never = server.serve(listener, acceptor) => never,
        // No need to wait for open requests: whatever was confirmed is on the disk.
        () = stop => {
            say("stopped");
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
    show(&token);
    eprintln!("The old one does not work any more.");
    Ok(())
}

fn restored(path: &Path) -> Result<(), String> {
    let (_lock, mut store) = Folder::new(path).open()?;
    let token = AdminToken::generate();
    store
        .declare_restored(token.hash(), SystemTime::now())
        .map_err(|error| error.to_string())?;
    show(&token);
    eprintln!("No earlier one works any more, also not the one from the time of the backup.\n");
    let members = store
        .devices(Some(DeviceState::Approved))
        .map_err(|error| error.to_string())?;
    eprintln!(
        "Devices will accept this older state. Whoever was removed after the backup was made is a\n\
         member again. Start the server where no device can reach it, and remove those first:"
    );
    for device in members {
        eprintln!("  {} {}", device.id, device.name);
    }
    Ok(())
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
