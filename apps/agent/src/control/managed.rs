//! Device-to-device sessions. Keep the system card while replacing a policy, but
//! never keep a previous engine alive if its successor cannot be installed.
use std::{
    cell::Cell,
    collections::HashMap,
    io,
    net::IpAddr,
    sync::Arc,
    time::{Duration, Instant},
};

use meshnet_agent::{
    agent::{self, Failure, Parts},
    card, clashes,
    lans::Found,
    local_networks::local_networks,
    probe_card::ProbeCard,
    status::{Publisher, Sources},
};
use meshnet_control_domain::{ClientTls, Destination, DeviceId, Position, Snapshot};
use meshnet_engine::{Config, Engine, PrivateKey};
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

/// Pass the same checks as a file, with no interpolation of server-controlled strings.
/// A subnet rule must never turn into permission on the gateway itself.
fn config(snapshot: &Snapshot) -> Result<Config, Error> {
    let network = snapshot.network.prefix;
    if !network.is_private() {
        return Err("managed networks must use a private IPv4 prefix".into());
    }
    let own = &snapshot.device;
    let mut names = HashMap::from([(own.id, &own.name)]);
    let peers: Vec<_> = snapshot
        .peers
        .iter()
        .map(|peer| {
            names.insert(peer.id, &peer.name);
            json!({"id": peer.id.0, "name": peer.name.as_str(), "address": peer.address,
               "tunnel_key": peer.tunnel_key.to_string(), "path_id": peer.path_id.to_string()})
        })
        .collect();
    let name = |id| {
        names
            .get(&id)
            .map(|name| name.as_str())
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
        "device": {"id": own.id.0, "name": own.name.as_str(), "address": own.address,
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
    let initial = config(&grant.snapshot)?;
    let (device, held) = (
        grant.snapshot.device.id,
        Cell::new(grant.snapshot.position()),
    );
    let own = initial.device();
    let system = if mode == Mode::Card {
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
        Some(Arc::new(card::create(own, &say).await?))
    } else {
        say("probe mode, no system network card".into());
        None
    };
    loop {
        let config = config(&grant.snapshot)?;
        if config.device().address != own.address || config.device().network != own.network {
            return Err("the network or address changed, reconnect".into());
        }
        if !grant.snapshot.device.publishes.is_empty()
            || config.rules().len() != grant.snapshot.rules.len()
        {
            say("gateway networks and their rules were left out".into());
        }
        let (engine, first_peers) = Engine::new(
            config.clone(),
            tunnel.clone(),
            client.path.id(),
            Instant::now(),
        )?;
        let endpoint = crate::endpoint(&config, client.path.clone()).await?;
        let (status, latest_status) = Publisher::new(Sources {
            started,
            listening: endpoint.local_address(),
            public_address: endpoint.public_address(),
            networks: watch::channel(Found::default()).1,
        });
        let expires = Cell::new(grant.expires);
        let valid = || now() < expires.get();
        if !valid() {
            return Err("lease ended during setup".into());
        }
        let mut next = None;
        let until_change = async {
            tokio::select! {
                _ = &mut stop => {},
                update = follow(client, &config, (device, &held), &expires, &say) => next = Some(update),
            }
        };
        say(format!(
            "using signed snapshot {}: {}",
            grant.snapshot.position(),
            crate::summary(&config)
        ));
        let card = if let Some(card) = &system {
            ManagedCard::System(card.clone())
        } else {
            let peers = config.peers().iter().map(|p| p.address).collect();
            ManagedCard::Probe(ProbeCard::new(own.address, peers, say.clone()))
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
        let server = match system
            .as_ref()
            .map(|_| Listener::bind(&Location::default()))
        {
            Some(Ok(listener)) => Some(tokio::spawn(serve(listener, latest_status))),
            Some(Err(error)) => {
                say(format!("`meshnet status` will not work: {error}"));
                None
            }
            None => None,
        };
        let (_, result) = agent::run_while(parts, &say, until_change, valid).await;
        if let Some(server) = server {
            server.abort();
            // The place is free when this returns, so before the next round needs it.
            let _ = server.await;
        }
        grant = match (next, result) {
            (Some(update), _) => update?,
            (None, Ok(())) => break,
            // The engine is gone, and with it every permission. The card stays: without it,
            // programs would send packets for the virtual network out unencrypted.
            (None, Err(Failure::Expired)) => {
                say("the lease ended. Nothing passes until the control server answers".into());
                tokio::select! {
                    _ = &mut stop => break,
                    update = renew(client, device, &held, &say) => update?,
                }
            }
            (None, Err(failure)) => return Err(failure.into()),
        };
    }
    drop(system);
    log.flush();
    Ok(())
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
        if config(&next.snapshot)? != *current {
            return Ok(next);
        }
        expires.set(next.expires);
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
