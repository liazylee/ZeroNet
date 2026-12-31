//! Device-to-device sessions. Keep the system card while replacing a policy, but
//! never keep a previous engine alive if its successor cannot be installed.
use std::{
    cell::Cell,
    collections::HashMap,
    future::{Future, pending},
    io,
    net::IpAddr,
    sync::Arc,
    time::{Duration, Instant},
};

use meshnet_agent::{
    agent::{self, Failure, Parts},
    card::{self, Card as _},
    clashes,
    lans::Found,
    local_networks::local_networks,
    probe_card::ProbeCard,
    status::{Publisher, Sources},
};
use meshnet_control_domain::{ClientTls, Destination, DeviceId, DeviceName, Position, Snapshot};
use meshnet_engine::{Config, Device, Engine, PeerChanges, PrivateKey};
use meshnet_telemetry::{Lines, Listener, Location, serve};
use serde_json::json;
use tokio::{
    net::lookup_host,
    sync::{mpsc, watch},
    time::{sleep, timeout},
};

use super::{Client, Error, Grant, Mode, PATIENCE, Refused};

pub(super) const ASK_EVERY: Duration = Duration::from_secs(5);

// These clocks include sleep. A lease is measured from before the request,
// independently of the wall clock and the answer's issued_at.
#[cfg(unix)]
pub(super) fn now() -> Duration {
    use rustix::time::{ClockId, clock_gettime};
    #[cfg(target_os = "linux")]
    let clock = ClockId::Boottime;
    #[cfg(not(target_os = "linux"))]
    let clock = ClockId::Monotonic;
    clock_gettime(clock).try_into().expect("nonnegative uptime")
}

#[cfg(windows)]
#[allow(unsafe_code)]
pub(super) fn now() -> Duration {
    // SAFETY: this reads the system tick counter and has no pointer arguments.
    Duration::from_millis(unsafe {
        windows_sys::Win32::System::SystemInformation::GetTickCount64()
    })
}

/// A config file refuses a name in which somebody may have pasted a key. Here a name of that
/// length is just a name, and one device may not lock out the others with it. No device can
/// have the name that it gets instead: there is a space in it.
fn readable(id: DeviceId, name: &DeviceName) -> String {
    let name = name.as_str();
    if name.split('-').any(|part| part.len() == 43) {
        format!("number {}", id.0)
    } else {
        name.to_owned()
    }
}

/// Pass the same checks as a file, with no interpolation of server-controlled strings.
/// A subnet rule must never turn into permission on the gateway itself.
fn config(snapshot: &Snapshot) -> Result<Config, Error> {
    let network = snapshot.network.prefix;
    if !network.is_private() {
        return Err("managed networks must use a private IPv4 prefix".into());
    }
    let own = &snapshot.device;
    let mut names = HashMap::from([(own.id, readable(own.id, &own.name))]);
    let peers: Vec<_> = snapshot
        .peers
        .iter()
        .map(|peer| {
            let name = readable(peer.id, &peer.name);
            names.insert(peer.id, name.clone());
            json!({"id": peer.id.0, "name": name, "address": peer.address,
               "tunnel_key": peer.tunnel_key.to_string(), "path_id": peer.path_id.to_string()})
        })
        .collect();
    let name = |id| {
        names
            .get(&id)
            .map(String::as_str)
            .ok_or("unknown device in rule")
    };
    let mut rules = Vec::new();
    for rule in &snapshot.rules {
        if let Destination::Device(id) = rule.destination {
            rules.push(
                json!({"source": name(rule.source)?, "destination": name(id)?,
                "service": rule.service.to_string()}),
            );
        }
    }
    let mut connection = json!({});
    if let Some(relay) = &snapshot.relay {
        if relay.tls == ClientTls::None {
            return Err("managed connections require a TLS relay".into());
        }
        connection["relay"] = serde_json::to_value(relay)?;
    }
    if let Some(stun) = snapshot.stun_server {
        connection["stun_server"] = json!(stun);
    }
    let document = json!({
        "device": {"id": own.id.0, "name": name(own.id)?, "address": own.address,
            "network": network.to_string(), "path_key_file": "path.key", "tunnel_key_file": "tunnel.key"},
        "connection": connection, "peers": peers, "rules": rules
    });
    Ok(toml::to_string(&document)?.parse()?)
}

pub(super) async fn connect(
    client: &Client,
    tunnel: PrivateKey,
    mut grant: Grant,
    mode: Mode,
) -> Result<(), Error> {
    let started = Instant::now();
    let log = Lines::new(io::stdout());
    let say = {
        let log = log.clone();
        move |line: String| log.say(crate::log_line(started.elapsed(), &line))
    };
    let stop = crate::stop_signal()?;
    tokio::pin!(stop);
    let device = grant.snapshot.device.id;
    let held = Cell::new(grant.snapshot.position());
    let mut card: Option<(Device, Option<Arc<card::SystemCard>>)> = None;
    let mut said = String::new();
    loop {
        // The card stays while nothing may pass. Without it, programs would send packets for
        // the virtual network out unencrypted.
        let why = match prepare(client, &tunnel, &grant.snapshot) {
            Err(error) => {
                format!(
                    "this device cannot use what the control server says, so nothing passes: {error}"
                )
            }
            Ok(ready) => {
                let own = ready.config.device();
                if card.is_none() {
                    card = Some((own.clone(), system_card(client, own, mode, &say).await?));
                }
                let (first, system) = card.as_ref().expect("made above");
                if (own.address, own.network) != (first.address, first.network) {
                    return Err("the network or address changed, reconnect".into());
                }
                if !grant.snapshot.device.publishes.is_empty()
                    || ready.config.rules().len() != grant.snapshot.rules.len()
                {
                    say("gateway networks and their rules were left out".into());
                }
                say(format!(
                    "using signed snapshot {}: {}",
                    grant.snapshot.position(),
                    crate::summary(&ready.config)
                ));
                said.clear();
                let expires = Cell::new(grant.expires);
                let current = ready.config.clone();
                let mut next = None;
                let until_change = async {
                    tokio::select! {
                        _ = &mut stop => {},
                        update = follow(client, &current, (device, &held), &expires, &say) => next = Some(update),
                    }
                };
                let valid = || now() < expires.get();
                let result = session(
                    client,
                    ready,
                    system.as_ref(),
                    started,
                    &say,
                    until_change,
                    valid,
                )
                .await?;
                match (next, result) {
                    (Some(update), _) => {
                        grant = update?;
                        continue;
                    }
                    (None, Ok(())) => break,
                    (None, Err(Failure::Expired)) => {
                        "the lease ended. Nothing passes until the control server answers".into()
                    }
                    (None, Err(failure)) => return Err(failure.into()),
                }
            }
        };
        if why != said {
            say(why.clone());
            said = why;
        }
        let system = card.as_ref().and_then(|(_, system)| system.as_deref());
        grant = tokio::select! {
            _ = &mut stop => break,
            update = renew(client, device, &held, &say) => update?,
            error = discard(system) => return Err(error.into()),
        };
    }
    drop(card);
    log.flush();
    Ok(())
}

/// What a snapshot allows this device, ready to run.
struct Ready {
    config: Config,
    engine: Engine,
    first_peers: PeerChanges,
}

fn prepare(client: &Client, tunnel: &PrivateKey, snapshot: &Snapshot) -> Result<Ready, Error> {
    let config = config(snapshot)?;
    let (engine, first_peers) = Engine::new(
        config.clone(),
        tunnel.clone(),
        client.path.id(),
        Instant::now(),
    )?;
    Ok(Ready {
        config,
        engine,
        first_peers,
    })
}

async fn system_card(
    client: &Client,
    own: &Device,
    mode: Mode,
    say: &impl Fn(String),
) -> Result<Option<Arc<card::SystemCard>>, Error> {
    if mode != Mode::Card {
        say("probe mode, no system network card".into());
        return Ok(None);
    }
    let networks = local_networks(card::NAME)?;
    if let Some(clash) = clashes::find(own.network, &networks).first() {
        return Err(format!("virtual network conflicts with {clash}").into());
    }
    let servers = timeout(PATIENCE, lookup_host(&client.server.address)).await??;
    if servers
        .into_iter()
        .any(|a| matches!(a.ip(), IpAddr::V4(ip) if own.network.contains(ip)))
    {
        return Err("control server inside the virtual network".into());
    }
    Ok(Some(Arc::new(card::create(own, say).await?)))
}

/// Runs one engine until `until_change` completes or the lease ends.
async fn session(
    client: &Client,
    ready: Ready,
    system: Option<&Arc<card::SystemCard>>,
    started: Instant,
    say: &(impl Fn(String) + Clone + Send + Sync + 'static),
    until_change: impl Future<Output = ()>,
    valid: impl Fn() -> bool,
) -> Result<Result<(), Failure>, Error> {
    let Ready {
        config,
        engine,
        first_peers,
    } = ready;
    let endpoint = crate::endpoint(&config, client.path.clone()).await?;
    let (status, latest_status) = Publisher::new(Sources {
        started,
        listening: endpoint.local_address(),
        public_address: endpoint.public_address(),
        networks: watch::channel(Found::default()).1,
    });
    let card = if let Some(card) = system {
        ManagedCard::System(card.clone())
    } else {
        let peers = config.peers().iter().map(|p| p.address).collect();
        ManagedCard::Probe(ProbeCard::new(config.device().address, peers, say.clone()))
    };
    let parts = Parts {
        card: Arc::new(card),
        engine,
        first_peers,
        endpoint,
        reloads: mpsc::channel(1).1,
        config_changed: Box::new(|_| {}),
        status,
    };
    // `meshnet status` asks here. A probe is no agent that others can use.
    let server = match system.map(|_| Listener::bind(&Location::default())) {
        Some(Ok(listener)) => Some(tokio::spawn(serve(listener, latest_status))),
        Some(Err(error)) => {
            say(format!("`meshnet status` will not work: {error}"));
            None
        }
        None => None,
    };
    let (_, result) = agent::run_while(parts, say, until_change, valid).await;
    if let Some(server) = server {
        server.abort();
        // The place is free when this returns, so before the next round needs it.
        let _ = server.await;
    }
    Ok(result)
}

/// Takes what programs send while nothing may pass. It must not go out later, when nobody
/// expects it any more. Ends only if the card is gone.
async fn discard(card: Option<&card::SystemCard>) -> io::Error {
    let Some(card) = card else {
        return pending().await;
    };
    let mut buffer = vec![0; 65_536];
    loop {
        if let Err(error) = card.recv(&mut buffer).await {
            return error;
        }
    }
}

/// Asks every five seconds, and returns when something changes for this device. Every change
/// in the network gives everybody a new version. If ours says the same as before, it only
/// renews the lease, because a new engine would interrupt every open connection.
async fn follow(
    client: &Client,
    current: &Config,
    (device, held): (DeviceId, &Cell<Position>),
    expires: &Cell<Duration>,
    say: &impl Fn(String),
) -> Result<Grant, Error> {
    loop {
        let next = renew(client, device, held, say).await?;
        match config(&next.snapshot) {
            Ok(same) if same == *current => expires.set(next.expires),
            // Also one that we cannot use: what it replaces is no longer allowed.
            _ => return Ok(next),
        }
    }
}

/// Asks until there is a valid answer. A server that restarts or a lost connection takes
/// nothing away: that is what the lease is for. Only a refusal ends this.
///
/// `held` is the newest position seen. The server must never go back behind it.
async fn renew(
    client: &Client,
    device: DeviceId,
    held: &Cell<Position>,
    say: &impl Fn(String),
) -> Result<Grant, Error> {
    let mut failing = false;
    loop {
        sleep(ASK_EVERY).await;
        match client.snapshot(device, Some(held.get())).await {
            Ok(grant) => {
                if failing {
                    say("the control server answers again".into());
                }
                held.set(grant.snapshot.position());
                return Ok(grant);
            }
            Err(error) if error.is::<Refused>() => return Err(error),
            Err(error) => {
                if !failing {
                    say(format!(
                        "no valid answer from the control server, asking again: {error}"
                    ));
                }
                failing = true;
            }
        }
    }
}

enum ManagedCard {
    System(Arc<card::SystemCard>),
    Probe(ProbeCard),
}

impl card::Card for ManagedCard {
    async fn recv(&self, buffer: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::System(card) => card.recv(buffer).await,
            Self::Probe(card) => card.recv(buffer).await,
        }
    }

    fn try_send(&self, packet: &[u8]) -> io::Result<()> {
        match self {
            Self::System(card) => card.try_send(packet),
            Self::Probe(card) => card.try_send(packet),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::Identity;
    use meshnet_control_domain::{Nonce, snapshot::FORMAT};

    fn example(client: &Client) -> Snapshot {
        serde_json::from_value(json!({
            "format": FORMAT, "generation": "9f3c5a0b7d21e846", "version": 5,
            "request": Nonce::random().to_string(), "issued_at": 1, "lease_seconds": 300,
            "network": {"name": "home", "prefix": "10.77.0.0/24"},
            "device": {"name": "desk", "address": "10.77.0.2", "id": 1,
                "path_id": client.path.id().to_string(), "publishes": ["192.168.10.0/24"]},
            "peers": [{"name": "laptop", "address": "10.77.0.3", "id": 2,
                "path_id": Identity::generate().id().to_string(),
                "tunnel_key": PrivateKey::generate().public_key().to_string()}],
            "rules": [
                {"source": 2, "destination": {"gateway": 1, "prefix": "192.168.10.3/32"}, "service": "tcp/22"},
                {"source": 1, "destination": 2, "service": "ping"}
            ]
        })).unwrap()
    }

    fn client(server: &Identity) -> Client {
        Client {
            server: format!("https://localhost:8070#{},public-ca", server.id())
                .parse()
                .unwrap(),
            path: Identity::generate(),
        }
    }

    #[test]
    fn only_the_private_device_rule_survives() {
        let mut snapshot = example(&client(&Identity::generate()));
        let accepted = config(&snapshot).unwrap();
        assert!(accepted.device().publishes.is_empty());
        assert_eq!(accepted.rules().len(), 1);
        assert_eq!(accepted.rules()[0].service.to_string(), "ping");
        snapshot.network.prefix = "11.0.0.0/24".parse().unwrap();
        snapshot.device.address = "11.0.0.2".parse().unwrap();
        snapshot.peers[0].address = "11.0.0.3".parse().unwrap();
        assert!(
            config(&snapshot)
                .unwrap_err()
                .to_string()
                .contains("private")
        );
    }

    /// 43 letters are also what a key looks like without its "=".
    #[test]
    fn no_name_makes_a_snapshot_useless() {
        let mut snapshot = example(&client(&Identity::generate()));
        for name in ["arketing0department0laptop0number0fourteenw", "device-2"] {
            snapshot.peers[0].name = name.parse().unwrap();
            assert_eq!(config(&snapshot).unwrap().rules().len(), 1, "{name}");
        }
    }

    #[test]
    fn a_relay_without_encryption_is_refused() {
        let mut snapshot = example(&client(&Identity::generate()));
        for (tls, accepted) in [(json!("public-ca"), true), (json!("none"), false)] {
            let relay = json!({"address": "203.0.113.1:8080", "name": "relay", "tls": tls});
            snapshot.relay = Some(serde_json::from_value(relay).unwrap());
            assert_eq!(config(&snapshot).is_ok(), accepted);
        }
    }

    #[test]
    fn renewal_requires_one_signature_the_right_nonce_and_no_rollback() {
        let server = Identity::generate();
        let device = client(&server);
        let snapshot = example(&device);
        let signed = snapshot.sign(&server);
        let answer = || {
            hyper::Response::builder()
                .header("meshnet-signature", signed.signature.to_string())
                .body(signed.document.clone())
                .unwrap()
        };
        let held = Some(snapshot.position());
        let request = snapshot.request;
        assert_eq!(device.verify(request, answer(), held).unwrap(), snapshot);
        let mut changed = answer();
        changed.body_mut().push(b' ');
        assert!(device.verify(request, changed, held).is_err());
        let mut duplicate = answer();
        duplicate.headers_mut().append(
            "meshnet-signature",
            signed.signature.to_string().parse().unwrap(),
        );
        assert!(device.verify(request, duplicate, held).is_err());
        assert!(device.verify(Nonce::random(), answer(), held).is_err());
        assert!(client(&server).verify(request, answer(), held).is_err());
        let newer = Position {
            version: 6,
            ..snapshot.position()
        };
        assert!(device.verify(request, answer(), Some(newer)).is_err());
    }
}
