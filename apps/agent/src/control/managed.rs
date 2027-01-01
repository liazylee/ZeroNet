//! One device in one network: from the first question to the control server until somebody
//! stops it. Keep the system card while replacing a policy, but never keep a previous engine
//! alive if its successor cannot be installed.
//!
//! `connect` and the service both use it. They differ in what they do about a problem, and
//! that is for their [`Owner`] to say.
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    future::{Future, pending},
    io,
    net::{IpAddr, Ipv4Addr},
    pin::{Pin, pin},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use meshnet_agent::{
    agent::{self, Failure, IfRefused, Parts},
    card::{self, Card as _},
    clashes,
    lans::{Found, LOOK_EVERY},
    local_networks::networks_of_others,
    probe_card::ProbeCard,
    status::{Publisher, Sources},
};
use meshnet_control_domain::{
    ClientTls, Destination, DeviceId, DeviceName, Position, Prefix, Registration, Snapshot,
};
use meshnet_engine::{Config, Device, Engine, PeerChanges, PrivateKey};
use meshnet_telemetry::{Document, Listener, Location, serve};
use serde_json::json;
use tokio::{
    net::lookup_host,
    sync::{mpsc, watch},
    task::spawn_blocking,
    time::{sleep, timeout},
};

use super::{Client, Error, Grant, PATIENCE, Refused};
use crate::port_mapping::Mapper;

pub(crate) const ASK_EVERY: Duration = Duration::from_secs(5);
/// After this, whoever waits wants to know why nothing happens.
const SLOW: Duration = Duration::from_secs(5);
/// The admin may change their mind, but that takes a while.
const ASK_AFTER_A_REFUSAL: Duration = Duration::from_secs(60);

// These clocks include sleep. A lease is measured from before the request,
// independently of the wall clock and the answer's issued_at.
#[cfg(unix)]
pub(crate) fn now() -> Duration {
    use rustix::time::{ClockId, clock_gettime};
    #[cfg(target_os = "linux")]
    let clock = ClockId::Boottime;
    #[cfg(not(target_os = "linux"))]
    let clock = ClockId::Monotonic;
    clock_gettime(clock).try_into().expect("nonnegative uptime")
}

#[cfg(windows)]
#[allow(unsafe_code)]
pub(crate) fn now() -> Duration {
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

/// What happened between this device and its network.
pub(crate) enum News<'a> {
    /// Waits for the admin.
    Pending(DeviceId),
    /// Would be allowed what this snapshot says.
    Approved(DeviceId, &'a Snapshot),
    /// The control server has not answered yet, and we go on waiting.
    Silent,
    /// The control server could not be asked, or gave no valid answer.
    Unreachable(&'a Error),
    /// The admin has rejected or removed this device, or its keys do not fit together.
    Refused(Error),
    /// Packets can pass, as this snapshot says.
    Connected(&'a Snapshot),
    /// The same network with other members or rules. Nothing was interrupted.
    Changed(&'a Snapshot),
    /// Nothing passes until the control server answers.
    LeaseEnded,
    /// The control server says something that this device cannot use, so nothing passes.
    Unusable(Error),
    /// Something on this computer is in the way, so nothing passes.
    InTheWay(Error),
}

/// Whoever wants this device in a network.
pub(crate) trait Owner {
    /// With an error, it ends here. Otherwise it is tried again after a while.
    fn hears(&self, news: News) -> Result<(), Error>;

    /// How this device introduces itself. Asked for each time, because somebody may bring a
    /// new key.
    fn wish(&self) -> Registration;

    /// Completes when there is a reason not to wait any longer.
    async fn hurry(&self);
}

/// Where the document for `meshnet status` goes.
pub(crate) enum StatusPlace {
    Nowhere,
    /// The usual place, and only while packets can pass.
    WhileConnected,
    /// Somebody else always answers. The document is empty while nothing passes.
    Always(watch::Sender<Option<Document>>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CardKind {
    System,
    /// The same, and the Windows firewall lets in what the virtual network sends to it.
    SystemWithOpenDoor,
    /// Pings by itself, and changes nothing on this computer.
    Probe,
}

/// To one question whether this device may join: its number, and what it may do as a member.
type Answer = Result<(DeviceId, Option<Grant>), Error>;

/// A place in the network, as far as we know.
pub(crate) struct Member {
    device: DeviceId,
    grant: Grant,
}

pub(crate) struct Membership<'a, O, S> {
    pub(crate) client: Client,
    pub(crate) tunnel: PrivateKey,
    pub(crate) owner: &'a O,
    pub(crate) card: CardKind,
    pub(crate) status: StatusPlace,
    pub(crate) started: Instant,
    pub(crate) say: S,
    /// The newest snapshot seen of this network, also by whoever was here before. The server
    /// must never go back behind it.
    pub(crate) held: Rc<Cell<Option<Position>>>,
    /// Of the last card that this program has made, for whatever network. It is no obstacle
    /// for the next one.
    pub(crate) our_address: &'a Cell<Option<Ipv4Addr>>,
    /// Whether the router should be asked to pass on our port. That is for whoever sits at this
    /// computer to say, and never for the control server.
    pub(crate) map_port: watch::Receiver<bool>,
}

/// Why nothing passes any more.
enum Over {
    Stopped,
    Refused(Error),
    /// The running engine could not take this one. A new engine may.
    Replaced(Box<Grant>),
    Expired,
    Failed(Failure),
}

/// Everything goes when this is dropped: first the door, then the card.
struct Held {
    #[cfg(windows)]
    _door: Option<crate::windows::firewall::Door>,
    own: (Ipv4Addr, Prefix),
    system: Arc<card::SystemCard>,
}

impl<O: Owner, S: Fn(String) + Clone + Send + Sync + 'static> Membership<'_, O, S> {
    /// Runs until `stop` completes, or until the owner has had enough. Then everything is put
    /// back.
    ///
    /// The card stays while nothing may pass. Without it, programs would send packets for the
    /// virtual network out unencrypted.
    pub(crate) async fn keep(
        &self,
        mut member: Option<Member>,
        stop: impl Future<Output = ()>,
    ) -> Result<(), Error> {
        let mut stop = pin!(stop);
        let mut card = None;
        loop {
            let member = match member.take() {
                Some(member) => member,
                None => tokio::select! {
                    () = &mut stop => return Ok(()),
                    member = self.ask_to_join() => member?,
                    never = discard(&mut card) => never,
                },
            };
            match self.stay(member, &mut card, stop.as_mut()).await? {
                None => return Ok(()),
                // It may be only a server that has lost its memory. So ask again at once.
                Some(refused) => self.owner.hears(News::Refused(refused))?,
            }
        }
    }

    /// Asks until the control server lets this device in.
    pub(crate) async fn ask_to_join(&self) -> Result<Member, Error> {
        loop {
            let answer = tokio::select! {
                answer = self.sign_in() => answer?,
                // With another key, that question is no longer worth waiting for.
                () = self.owner.hurry() => continue,
            };
            let wait = match answer {
                Ok((device, Some(grant))) => {
                    self.remember(&grant.snapshot);
                    self.owner.hears(News::Approved(device, &grant.snapshot))?;
                    return Ok(Member { device, grant });
                }
                Ok((device, None)) => {
                    self.owner.hears(News::Pending(device))?;
                    ASK_EVERY
                }
                Err(error) if error.is::<Refused>() => {
                    self.owner.hears(News::Refused(error))?;
                    ASK_AFTER_A_REFUSAL
                }
                Err(error) => {
                    self.owner.hears(News::Unreachable(&error))?;
                    ASK_EVERY
                }
            };
            tokio::select! {
                () = sleep(wait) => {}
                () = self.owner.hurry() => {}
            }
        }
    }

    /// One question. Whoever waits hears about it before we give up, which takes much longer.
    async fn sign_in(&self) -> Result<Answer, Error> {
        let wish = self.owner.wish();
        let mut asking = pin!(self.client.sign_in(&wish, self.held.get()));
        tokio::select! {
            answer = &mut asking => return Ok(answer),
            () = sleep(SLOW) => self.owner.hears(News::Silent)?,
        }
        Ok(asking.await)
    }

    /// Two may ask at the same time, one in the old way and one in the new. So this never goes
    /// back.
    fn remember(&self, snapshot: &Snapshot) {
        let new = snapshot.position();
        let is_older =
            |held: Position| held.generation == new.generation && held.version > new.version;
        if !self.held.get().is_some_and(is_older) {
            self.held.set(Some(new));
        }
    }

    /// Whether this membership would work on this computer. Changes nothing.
    pub(crate) async fn try_on(&self, member: &Member) -> Result<(), Error> {
        let ready = self.prepare(&member.grant.snapshot)?;
        if self.card != CardKind::Probe {
            self.look_for_obstacles(ready.config.device()).await?;
        }
        Ok(())
    }

    /// Returns when `stop` completes, or with the refusal that has ended the membership.
    async fn stay(
        &self,
        Member { device, mut grant }: Member,
        card: &mut Option<Held>,
        mut stop: Pin<&mut impl Future<Output = ()>>,
    ) -> Result<Option<Error>, Error> {
        loop {
            match self.prepare(&grant.snapshot) {
                Err(error) => self.owner.hears(News::Unusable(error))?,
                Ok(ready) => {
                    let fitted = tokio::select! {
                        () = &mut stop => return Ok(None),
                        fitted = self.fit_card(card, ready.config.device()) => fitted,
                    };
                    if let Err(error) = fitted {
                        self.owner.hears(News::InTheWay(error))?;
                    } else {
                        let system = card.as_ref().map(|held| &held.system);
                        let over = self
                            .connected(ready, &grant, device, system, stop.as_mut())
                            .await;
                        match over {
                            Ok(Over::Stopped) => return Ok(None),
                            Ok(Over::Refused(error)) => return Ok(Some(error)),
                            Ok(Over::Replaced(next)) => {
                                grant = *next;
                                continue;
                            }
                            Ok(Over::Expired) => self.owner.hears(News::LeaseEnded)?,
                            Ok(Over::Failed(failure)) => {
                                if matches!(failure, Failure::Card(_)) {
                                    *card = None;
                                }
                                self.owner.hears(News::InTheWay(failure.into()))?;
                            }
                            Err(error) => self.owner.hears(News::InTheWay(error))?,
                        }
                    }
                }
            }
            grant = tokio::select! {
                () = &mut stop => return Ok(None),
                next = self.renew(device) => match next {
                    Ok(next) => next,
                    Err(refused) => return Ok(Some(refused)),
                },
                never = discard(card) => never,
            };
        }
    }

    fn prepare(&self, snapshot: &Snapshot) -> Result<Ready, Error> {
        let config = config(snapshot)?;
        let (engine, first_peers) = Engine::new(
            config.clone(),
            self.tunnel.clone(),
            self.client.path.id(),
            Instant::now(),
        )?;
        Ok(Ready {
            config,
            engine,
            first_peers,
        })
    }

    /// The card that is there already, or a new one if there is none or it has another address.
    async fn fit_card(&self, card: &mut Option<Held>, own: &Device) -> Result<(), Error> {
        let place = (own.address, own.network);
        if self.card == CardKind::Probe || card.as_ref().is_some_and(|held| held.own == place) {
            return Ok(());
        }
        // There cannot be two with the same name.
        *card = None;
        self.look_for_obstacles(own).await?;
        let system = Arc::new(card::create(own, &self.say).await?);
        self.our_address.set(Some(own.address));
        #[cfg(windows)]
        let _door = (self.card == CardKind::SystemWithOpenDoor)
            .then(|| crate::windows::firewall::Door::open(own, &self.say))
            .flatten();
        *card = Some(Held {
            #[cfg(windows)]
            _door,
            own: place,
            system,
        });
        Ok(())
    }

    async fn look_for_obstacles(&self, own: &Device) -> Result<(), Error> {
        let networks = networks_of_others(self.our_address.get())?;
        if let Some(clash) = clashes::find(own.network, &networks).first() {
            return Err(format!("another network is in the way: {clash}").into());
        }
        let servers = timeout(PATIENCE, lookup_host(&self.client.server.address)).await??;
        if servers
            .into_iter()
            .any(|a| matches!(a.ip(), IpAddr::V4(ip) if own.network.contains(ip)))
        {
            return Err("control server inside the virtual network".into());
        }
        Ok(())
    }

    /// Runs one engine until `stop` completes, the lease ends or something breaks.
    async fn connected(
        &self,
        ready: Ready,
        grant: &Grant,
        device: DeviceId,
        system: Option<&Arc<card::SystemCard>>,
        stop: Pin<&mut impl Future<Output = ()>>,
    ) -> Result<Over, Error> {
        let Ready {
            config,
            engine,
            first_peers,
        } = ready;
        let endpoint = crate::endpoint(&config, self.client.path.clone()).await?;
        self.describe(&grant.snapshot, &config);
        self.owner.hears(News::Connected(&grant.snapshot))?;
        let mapper = Mapper::start(&endpoint, self.map_port.clone(), self.say.clone());
        let (found, networks) = watch::channel(Found::default());
        let own = config.device().clone();
        let sources = Sources {
            started: self.started,
            listening: endpoint.local_address(),
            public_address: endpoint.public_address(),
            offered_addresses: endpoint.offered_addresses(),
            port_mapping: mapper.found(),
            networks,
        };
        let mut server = None;
        let status = match &self.status {
            StatusPlace::Always(latest) => Publisher::to(sources, latest.clone()),
            StatusPlace::Nowhere => Publisher::new(sources).0,
            StatusPlace::WhileConnected => {
                let (status, latest) = Publisher::new(sources);
                match Listener::bind(&Location::default()) {
                    Ok(listener) => server = Some(tokio::spawn(serve(listener, latest))),
                    Err(error) => (self.say)(format!("`meshnet status` will not work: {error}")),
                }
                status
            }
        };
        let card = Arc::new(if let Some(card) = system {
            ManagedCard::System(card.clone())
        } else {
            let peers = config.peers().iter().map(|p| p.address).collect();
            ManagedCard::Probe(ProbeCard::new(
                config.device().address,
                peers,
                self.say.clone(),
            ))
        });
        let (reloads, reload_queue) = mpsc::channel(1);
        let (tell, mut in_force) = mpsc::unbounded_channel();
        let same_card = Arc::clone(&card);
        let parts = Parts {
            card,
            engine,
            first_peers,
            endpoint,
            reloads: reload_queue,
            // Here an old config must not outlive a new one.
            if_refused: IfRefused::Stop,
            config_changed: Box::new(move |config| {
                same_card.config_changed(config);
                let _ = tell.send(());
            }),
            status,
        };

        let expires = Cell::new(grant.expires);
        let next = RefCell::new(None);
        let refused = RefCell::new(None);
        let until_the_end = async {
            tokio::select! {
                () = stop => {}
                never = self.look_around(&own, &found) => never,
                never = self.keep_path_door() => never,
                error = self.follow(config, device, &expires, &next, reloads, &mut in_force) => {
                    *refused.borrow_mut() = Some(error);
                }
            }
        };
        let valid = || now() < expires.get();
        let (_, result) = agent::run_while(parts, &self.say, until_the_end, valid).await;
        if let StatusPlace::Always(latest) = &self.status {
            latest.send_replace(Some(Arc::from("")));
        }
        if let Some(server) = server {
            server.abort();
            // The place is free when this returns, so before the next round needs it.
            let _ = server.await;
        }
        mapper.stop().await;
        Ok(match (refused.into_inner(), next.into_inner(), result) {
            (Some(error), ..) => Over::Refused(error),
            (None, _, Ok(())) => Over::Stopped,
            (None, Some(next), Err(_)) => Over::Replaced(Box::new(next)),
            (None, None, Err(Failure::Expired)) => Over::Expired,
            (None, None, Err(failure)) => Over::Failed(failure),
        })
    }

    /// Asks every five seconds, and hands what is new for this device to the running engine.
    /// Every change in the network gives everybody a new version. If ours says the same as
    /// before, it only renews the lease. Ends with a refusal.
    ///
    /// If the engine cannot take it, or nobody can read it, the session ends and `next` stays
    /// for whoever comes after.
    async fn follow(
        &self,
        mut current: Config,
        device: DeviceId,
        expires: &Cell<Duration>,
        next: &RefCell<Option<Grant>>,
        reloads: mpsc::Sender<Result<Config, String>>,
        in_force: &mut mpsc::UnboundedReceiver<()>,
    ) -> Error {
        loop {
            let grant = match self.renew(device).await {
                Ok(grant) => grant,
                Err(refused) => return refused,
            };
            let new = config(&grant.snapshot);
            if new.as_ref().is_ok_and(|new| *new == current) {
                expires.set(grant.expires);
                continue;
            }
            let new = new.map_err(|error| error.to_string());
            let Some(grant) =
                put_in_force(grant, new.clone(), expires, next, &reloads, in_force).await
            else {
                return pending().await; // The session is over, and says why itself.
            };
            current = new.expect("the engine has taken it");
            self.describe(&grant.snapshot, &current);
            // Nothing about this can be a reason to end.
            let _ = self.owner.hears(News::Changed(&grant.snapshot));
        }
    }

    /// Asks until there is a valid answer. A server that restarts or a lost connection takes
    /// nothing away: that is what the lease is for. Only a refusal ends this.
    async fn renew(&self, device: DeviceId) -> Result<Grant, Error> {
        let mut failing = false;
        loop {
            sleep(ASK_EVERY).await;
            match self.client.snapshot(device, self.held.get()).await {
                Ok(grant) => {
                    if failing {
                        (self.say)("the control server answers again".into());
                    }
                    self.remember(&grant.snapshot);
                    return Ok(grant);
                }
                Err(error) if error.is::<Refused>() => return Err(error),
                Err(error) => {
                    if !failing {
                        (self.say)(format!(
                            "no valid answer from the control server, asking again: {error}"
                        ));
                    }
                    failing = true;
                }
            }
        }
    }

    /// The Windows firewall is open for direct paths only while somebody wants to be reached.
    #[cfg(windows)]
    async fn keep_path_door(&self) -> ! {
        use crate::windows::firewall::PathDoor;
        // Only then is the other door open either.
        if self.card != CardKind::SystemWithOpenDoor {
            pending().await
        }
        let mut wanted = self.map_port.clone();
        loop {
            if wanted.wait_for(|wanted| *wanted).await.is_err() {
                pending().await
            }
            let door = spawn_blocking(PathDoor::open).await;
            let door = door.unwrap_or_else(|error| Err(error.to_string()));
            if let Err(why) = &door {
                (self.say)(format!(
                    "port mapping: the Windows firewall may still keep peers out: {why}"
                ));
            }
            if wanted.wait_for(|wanted| !*wanted).await.is_err() {
                pending().await
            }
        }
    }

    #[cfg(not(windows))]
    async fn keep_path_door(&self) -> ! {
        pending().await
    }

    /// For the status document: this computer may come into another network at any time, and
    /// that one can have the addresses of ours.
    async fn look_around(&self, own: &Device, found: &watch::Sender<Found>) -> ! {
        let (network, address) = (own.network, own.address);
        loop {
            let look = move || networks_of_others(Some(address));
            let networks = spawn_blocking(look)
                .await
                .unwrap_or_else(|e| Err(io::Error::other(e)));
            let clashes = networks
                .ok()
                .map(|networks| clashes::find(network, &networks));
            found.send_if_modified(|last| {
                let news = last.clashes != clashes;
                for clash in clashes.iter().flatten().filter(|_| news) {
                    (self.say)(format!(
                        "address clash: {clash}. What to do: {}",
                        clash.advice_in_a_space()
                    ));
                }
                last.clashes = clashes;
                news
            });
            sleep(LOOK_EVERY).await;
        }
    }

    fn describe(&self, snapshot: &Snapshot, config: &Config) {
        if !snapshot.device.publishes.is_empty() || config.rules().len() != snapshot.rules.len() {
            (self.say)("gateway networks and their rules were left out".into());
        }
        (self.say)(format!(
            "using signed snapshot {}: {}",
            snapshot.position(),
            crate::summary(config)
        ));
    }
}

/// Hands a snapshot to the running engine. Only when its rules are in force, its lease counts:
/// the old rules must not live on under the new lease. Until then `next` has it, and keeps it
/// if the session ends in the meantime. That is the answer `None`.
async fn put_in_force(
    grant: Grant,
    new: Result<Config, String>,
    expires: &Cell<Duration>,
    next: &RefCell<Option<Grant>>,
    reloads: &mpsc::Sender<Result<Config, String>>,
    in_force: &mut mpsc::UnboundedReceiver<()>,
) -> Option<Grant> {
    *next.borrow_mut() = Some(grant);
    reloads.send(new).await.ok()?;
    in_force.recv().await?;
    let grant = next.borrow_mut().take()?;
    expires.set(grant.expires);
    Some(grant)
}

/// What a snapshot allows this device, ready to run.
struct Ready {
    config: Config,
    engine: Engine,
    first_peers: PeerChanges,
}

/// Takes what programs send while nothing may pass. It must not go out later, when nobody
/// expects it any more. Never ends: a card that has gone is forgotten.
async fn discard(card: &mut Option<Held>) -> ! {
    if let Some(held) = card {
        let mut buffer = vec![0; 65_536];
        while held.system.recv(&mut buffer).await.is_ok() {}
        *card = None;
    }
    pending().await
}

enum ManagedCard {
    System(Arc<card::SystemCard>),
    Probe(ProbeCard),
}

impl ManagedCard {
    fn config_changed(&self, config: &Config) {
        if let Self::Probe(card) = self {
            card.set_peers(config.peers().iter().map(|peer| peer.address));
        }
    }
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

    /// Whoever runs a space has no say in what the router at home lets in.
    #[test]
    fn no_snapshot_has_the_router_asked() {
        let snapshot = example(&client(&Identity::generate()));
        assert!(!config(&snapshot).unwrap().connection().map_port);
        for place in ["", "/network", "/device"] {
            let mut document = serde_json::to_value(&snapshot).unwrap();
            document.pointer_mut(place).unwrap()["map_port"] = json!(true);
            assert!(serde_json::from_value::<Snapshot>(document).is_err());
        }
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

    /// Otherwise a right that was taken away would live on for as long as the new lease says,
    /// if the engine is slow or cannot take the change.
    #[tokio::test]
    async fn a_new_lease_counts_only_when_the_new_rules_are_in_force() {
        let device = client(&Identity::generate());
        let old = Duration::from_secs(10);
        let grant = || Grant {
            snapshot: example(&device),
            expires: Duration::from_secs(99),
        };
        let new = config(&grant().snapshot).unwrap();
        let (expires, next) = (Cell::new(old), RefCell::new(None));
        let (reloads, mut engine) = mpsc::channel(1);
        let (tell, mut in_force) = mpsc::unbounded_channel();
        {
            let taken = Ok(new.clone());
            let putting = put_in_force(grant(), taken, &expires, &next, &reloads, &mut in_force);
            let mut putting = pin!(putting);
            let patience = Duration::from_millis(50);
            assert!(timeout(patience, &mut putting).await.is_err());
            assert_eq!(engine.try_recv().unwrap(), Ok(new.clone()));
            assert!(timeout(patience, &mut putting).await.is_err());
            assert_eq!(expires.get(), old, "the engine has not taken it yet");
            tell.send(()).unwrap();
            assert!(putting.await.is_some());
            assert_eq!(expires.get(), Duration::from_secs(99));
        }
        // The engine could not take it. The old lease is all there is, and nothing is lost.
        expires.set(old);
        drop(tell);
        let refused = put_in_force(grant(), Ok(new), &expires, &next, &reloads, &mut in_force);
        assert!(refused.await.is_none());
        assert_eq!(expires.get(), old);
        assert!(next.borrow().is_some());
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
