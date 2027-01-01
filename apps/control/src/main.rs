//! `meshnet-control init | run | new-admin-token | restored`

use std::{
    io::{self, Write},
    net::SocketAddr,
    path::Path,
    process::ExitCode,
    time::SystemTime,
};

use meshnet_control::{
    admin::AdminToken,
    connections::{Limits, Listener},
    folder::{Entrance, Folder, check_prefix, is_private, nobody},
    relay_pairs,
    server::{COMPLAINTS, Server},
    stun,
};
use meshnet_control_domain::{ClientTls, DeviceName, DeviceState, PeerId, Prefix};
use meshnet_storage::{Role, Store};
use meshnet_telemetry::Lines;
use meshnet_tls::{Acceptor, Certificate, LOOK_EVERY};
use tokio::net::TcpListener;

const USAGE: &str = "usage:
  meshnet-control init <folder> <network name> <addresses>
                                   create a network, for example: init ~/control home 10.77.0.0/24
  meshnet-control run <folder> [--listen-without-encryption]
                                   serve it until Ctrl-C. Uses TLS, unless you say otherwise:
                                   for a proxy on this computer, or for experiments
  meshnet-control new-admin-token <folder>
                                   the old token stops working at once, and open invitations
  meshnet-control restored <folder>
                                   after putting a backup back: devices will accept it, and
                                   there is a new admin token and a new key for each space,
                                   and each account needs an invitation for a new password";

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
            // Not directly: if nobody reads this, the program must end all the same.
            COMPLAINTS.say(format!("error: {error}"));
            COMPLAINTS.flush();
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
    let locked = folder.lock_all()?;
    let (mut stores, left_out) = locked.usable_networks()?;
    for why in &left_out {
        COMPLAINTS.say(format!(
            "WARNING: one network is left out, and its devices get no answer. {why}"
        ));
    }
    let mut networks: Vec<(DeviceName, Prefix, PeerId)> = Vec::new();
    let mut last_settings = Vec::new();
    for store in &stores {
        let overview = store
            .overview(SystemTime::now())
            .map_err(|error| error.to_string())?;
        let key = store.server_key().map_err(|error| error.to_string())?;
        networks.push((overview.name, overview.prefix, key.id()));
        last_settings.push(overview.settings);
    }
    let file = folder.read_settings(networks[0].1)?;
    for (name, prefix, _) in &networks[1..] {
        check_prefix(*prefix, &file.settings)
            .map_err(|error| format!("control.toml does not fit to the network {name}: {error}"))?;
    }
    let certificate = if without_encryption {
        None
    } else {
        Some(folder.certificate().map_err(|error| error.to_string())?)
    };
    let mut is_changed = false;
    for ((store, last), (name, ..)) in stores.iter_mut().zip(&last_settings).zip(&networks) {
        is_changed |= store
            .apply_settings(&file.settings_after(last), SystemTime::now())
            .map_err(|error| error.to_string())?;
        // Not a reason to stay away: after a power failure, nobody may be there to read why.
        let hiding = store
            .rules_that_hide_a_server()
            .map_err(|error| error.to_string())?;
        for (rule, server) in hiding {
            log.say(format!(
                "warning: rule {} in the network {name} is about addresses that include {server}, which control.toml names. Devices\n\
                 need that address to build the tunnel, so they leave this rule out",
                rule.id
            ));
        }
    }
    if is_changed {
        log.say("settings changed: every device will be told");
    }

    let stop = stop_signal().map_err(|error| format!("cannot listen for Ctrl-C: {error}"))?;
    let (listener, address) = listen(file.listen).await?;
    let page = match file.admin_listen {
        Some(address) => Some(listen(address).await?),
        None => None,
    };
    // Refused before, where there are none.
    #[cfg(unix)]
    let socket = match &file.admin_socket {
        Some(path) => Some((meshnet_control::socket::listen(path)?, path.display())),
        None => None,
    };
    let version = stores[0].version().map_err(|error| error.to_string())?;
    let entrance = {
        let (certificate, join) = (certificate.clone(), file.join.clone());
        move || match (&join, &certificate) {
            (Some(join), _) => join.clone(),
            (None, Some(certificate)) => {
                Entrance::direct(address, ClientTls::Pinned(vec![certificate.fingerprint()]))
            }
            (None, None) => Entrance::direct(address, ClientTls::None),
        }
    };
    let public = file.join.clone();
    let server = Server::new(locked, stores, left_out, Limits::default(), entrance)
        .map_err(|error| error.to_string())?;
    let scheme = if certificate.is_some() {
        "https"
    } else {
        "http"
    };
    let (name, prefix, key) = networks.remove(0);
    log.say(format!(
        "ready: network {name} with {prefix}, version {version}, on {scheme}://{address}"
    ));
    for line in announcement(address, key, certificate.as_ref()) {
        log.say(line);
    }
    if let Some(public) = public {
        log.say(format!("and from elsewhere with {}", public.to(key)));
    }
    for (name, prefix, _) in networks {
        log.say(format!("also network {name} with {prefix}"));
    }
    if let Some((listener, address)) = page {
        log.say(format!("the admin's page is http://{address}"));
        let listener = Listener::Tcp(listener, Acceptor::plain());
        tokio::spawn(server.clone().serve_page(listener));
    }
    #[cfg(unix)]
    if let Some((listener, path)) = socket {
        log.say(format!("a proxy finds the admin's page at {path}"));
        tokio::spawn(server.clone().serve_page(Listener::Socket(listener)));
    }
    if let Some(name) = file.stun_name {
        tokio::spawn(stun::keep(server.clone(), name));
    }
    if let Some(file) = file.relay_pairs {
        tokio::spawn(relay_pairs::keep(server.clone(), file));
    }
    let acceptor = match certificate {
        None => Acceptor::plain(),
        Some(certificate) => {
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

async fn listen(address: SocketAddr) -> Result<(TcpListener, SocketAddr), String> {
    let listener = TcpListener::bind(address)
        .await
        .map_err(|error| format!("cannot use tcp {address}: {error}"))?;
    // Asked for port 0, the system chose one.
    let address = listener.local_addr().map_err(|error| error.to_string())?;
    Ok((listener, address))
}

/// How devices get here, and what the admin must know about that.
fn announcement(
    address: SocketAddr,
    server: PeerId,
    certificate: Option<&Certificate>,
) -> Vec<String> {
    let line = |tls| {
        let join = Entrance::direct(address, tls).to(server);
        format!("devices join with {join}")
    };
    let with_public_name = Entrance {
        address: format!("<name in the certificate>:{}", address.port()),
        tls: ClientTls::PublicCa,
    }
    .to(server);
    match certificate {
        Some(certificate) => {
            let mut lines = vec![line(ClientTls::Pinned(vec![certificate.fingerprint()]))];
            if certificate.has_issuer() {
                lines.push(format!(
                    "This certificate comes with its issuer's. If that is a public authority, the\n\
                     fingerprint changes with every renewal. Then devices should join with\n  \
                     {with_public_name}"
                ));
            }
            lines
        }
        None if is_private(address) => vec![
            line(ClientTls::None),
            format!(
                "That is only for this computer. Behind a proxy that has a certificate from a public\n\
                 authority, devices join with the proxy's port, and never with http:\n  \
                 {with_public_name}"
            ),
        ],
        None => vec![
            line(ClientTls::None),
            "warning: no encryption. Anyone on the way can read the admin token, and take\n\
             over the network"
                .into(),
        ],
    }
}

fn new_admin_token(path: &Path) -> Result<(), String> {
    let mut store = Folder::new(path).open_beside()?;
    let token = AdminToken::generate();
    store
        .replace_admin_token(token.hash(), SystemTime::now())
        .map_err(|error| error.to_string())?;
    note("The old admin token does not work any more, nor does any invitation that is still open.");
    let accounts = store.accounts().map_err(|error| error.to_string())?;
    let admins = accounts
        .iter()
        .filter(|account| account.role == Role::Admin);
    let admins: Vec<_> = admins.map(|account| account.name.as_str()).collect();
    if !admins.is_empty() {
        note(&format!(
            "If somebody had stolen it, look at these accounts. They can do everything too, and stay:\n  {}",
            admins.join(", ")
        ));
    }
    show(&token, path)
}

fn restored(path: &Path) -> Result<(), String> {
    let mut stores = Folder::new(path).open_restored()?;
    let token = AdminToken::generate();
    let accounts = stores[0].accounts().map_err(|error| error.to_string())?;
    for (n, store) in stores.iter_mut().enumerate().rev() {
        // Only the first network knows the admin. It comes last: if we do not get that far,
        // the old token still works, and all of this can be repeated.
        let token = if n == 0 { token.hash() } else { nobody() };
        describe_restored(store).map_err(|error| error.to_string())?;
        store
            .declare_restored(token, SystemTime::now())
            .map_err(|error| error.to_string())?;
    }
    note(
        "Each space has a new key. Whoever has an old one can only ask to join.\n\
         No earlier admin token works any more, also not the one from the time of the backup.",
    );
    if !accounts.is_empty() {
        note(
            "No account can sign in before you give it an invitation for a new password. Remove those that\n\
             you had removed since the backup:",
        );
    }
    for account in accounts {
        note(&format!("  {} ({})", account.name, account.role));
    }
    show(&token, path)
}

fn describe_restored(store: &Store) -> Result<(), meshnet_storage::Error> {
    // A mixture that `check` cannot tell from a backup shows here, as another last change.
    let overview = store.overview(SystemTime::now())?;
    note(&format!(
        "The backup is the network {} at version {}. The last entry in its log:\n  \
         {}\n\
         That must be the last change before you made the backup. If it is a later or an older\n\
         one, the backup was mixed with what another server left in the folder. Then put the\n\
         backup into an empty folder, and run this again there.\n\n\
         Devices will accept this state. Whoever joined after the backup was made is unknown, and\n\
         their numbers and addresses will be given out again. Whoever was removed since is a\n\
         member again. Start the server where no device can reach it, and remove those first:",
        overview.name,
        overview.position.version,
        store.last_entry()?,
    ));
    for device in store.devices(Some(DeviceState::Approved))? {
        note(&format!("  {} {}", device.id, device.name));
    }
    let published = store.published()?;
    if !published.is_empty() {
        note("\nThese networks are published again, with the rules about them:");
    }
    for network in published {
        note(&format!("  {} behind {}", network.prefix, network.gateway));
    }
    note("");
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

#[cfg(test)]
mod tests {
    use std::fs;

    use meshnet_control_domain::{Identity, Join};
    use meshnet_tls::CERTIFICATE_FILE;

    use super::*;

    /// Whatever the server prints for devices is a line that they can use, or one with a gap
    /// that a person must fill. It never leads to less protection than there is.
    #[test]
    fn what_it_says_fits_to_how_it_can_be_reached() {
        let path = std::env::temp_dir().join(format!("ct10-announce-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        let certificate = Certificate::make(&path).unwrap();
        let key = Identity::generate().id();
        let say = |address: &str, certificate| {
            let lines = announcement(address.parse().unwrap(), key, certificate);
            let join = lines[0].strip_prefix("devices join with ").unwrap();
            (
                join.parse::<Join>().map(|join| join.tls),
                lines[1..].join("\n"),
            )
        };
        let (here, everywhere) = ("127.0.0.1:8070", "0.0.0.0:8070");
        let pinned = Ok(ClientTls::Pinned(vec![certificate.fingerprint()]));

        assert_eq!(
            say(here, Some(&certificate)),
            (pinned.clone(), String::new())
        );
        // Nobody can connect to 0.0.0.0, so the line has a gap, and no device takes it as it is.
        assert!(say(everywhere, Some(&certificate)).0.is_err());
        let line = &announcement(everywhere.parse().unwrap(), key, Some(&certificate))[0];
        assert!(
            line.contains("https://<address of this computer>:8070#"),
            "{line}"
        );

        let (tls, more) = say(here, None);
        assert_eq!(tls, Ok(ClientTls::None));
        assert!(more.contains("https://<name in the certificate>") && more.contains(",public-ca"));
        let (tls, more) = say("192.0.2.1:8070", None);
        assert_eq!(tls, Ok(ClientTls::None));
        assert!(more.contains("can read the admin token"), "{more}");

        // An authority's certificate comes with others behind it.
        let file = path.join(CERTIFICATE_FILE);
        let text = fs::read_to_string(&file).unwrap();
        fs::write(&file, text.repeat(2)).unwrap();
        let (tls, more) = say(here, Some(&Certificate::load(&path).unwrap()));
        assert_eq!(tls, pinned);
        assert!(more.contains(",public-ca"), "{more}");
        fs::remove_dir_all(&path).unwrap();
    }
}
