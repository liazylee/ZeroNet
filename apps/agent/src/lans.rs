//! LANs behind gateways: the routes to those of others, and the way into our own. And
//! whether packets for the virtual network still get into the virtual card, and whether one
//! of this computer's networks uses the same addresses.
//!
//! This has a thread of its own, because asking the system can take a while and the loop
//! that carries packets must not wait. The loop hands over each new config *after* the
//! engine has it. So access is taken away there first, and what happens here only decides
//! whether permitted packets find their way.
//!
//! Every few seconds everything is compared with the networks this computer is in at that
//! moment. A laptop changes its Wi-Fi, a cable is pulled, another program changes rules.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    net::IpAddr,
    ops::RangeInclusive,
    sync::mpsc::{self, RecvTimeoutError},
    thread::{self, JoinHandle},
    time::Duration,
};

use meshnet_connectivity::Excluder;
use meshnet_engine::{Config, DeviceId, Prefix};
use meshnet_gateway::{Gateway, Lan, Mesh, Report, Settings, SystemNft};
use meshnet_ipam::{Claim, NetworkId, User, conflicts};
use meshnet_telemetry::{self as telemetry, Clash, LanState};
#[cfg(not(target_os = "macos"))]
use route_manager::{Route, RouteManager};
use tokio::sync::{oneshot, watch};

use crate::{
    card, clashes,
    local_networks::{LocalNetwork, Reach, local_networks, routes_into},
};

pub const LOOK_EVERY: Duration = Duration::from_secs(5);

/// The operating system, small enough to fake in a test.
pub trait System: Send + 'static {
    /// Gives the virtual card this device's address back if it has lost it, or if another one
    /// comes first. Returns whether that was so.
    fn restore_address(&mut self) -> io::Result<bool>;
    /// Sends packets for the virtual network into the virtual card, as the system did by
    /// itself when the card got its address.
    fn restore_way_in(&mut self) -> io::Result<()>;
    /// Without those behind the virtual card.
    fn local_networks(&mut self) -> io::Result<Vec<LocalNetwork>>;
    /// Everything that is sent into the virtual card at the moment.
    fn own_routes(&mut self) -> io::Result<BTreeSet<Prefix>>;
    /// Sends packets for these addresses into the virtual card.
    fn add_route(&mut self, to: Prefix) -> io::Result<()>;
    fn remove_route(&mut self, to: Prefix) -> io::Result<()>;
    /// Encrypted packets never go to these addresses. In force when this returns.
    fn exclude(&mut self, addresses: Vec<RangeInclusive<IpAddr>>);
    /// Passes packets on between the virtual card and exactly these LANs.
    fn forward(&mut self, lans: &[Lan]) -> Result<Report, String>;
    /// Puts everything back that `forward` changed.
    fn stop(&mut self) -> Result<(), String>;
}

/// A running thread. Dropping this ends it too, but does not wait for it.
pub struct Lans {
    orders: mpsc::Sender<Order>,
    found: watch::Receiver<Found>,
    thread: JoinHandle<()>,
}

/// What the last look found, for whoever asks how things are.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Found {
    /// `None` if the system did not say which networks this computer is in.
    pub clashes: Option<Vec<Clash>>,
    pub lans: Vec<telemetry::Lan>,
}

enum Order {
    Use(Box<Config>),
    Stop,
}

/// Returns after the first look. It is an error if this device publishes something and
/// cannot forward at all; a LAN that is not there right now is not.
pub async fn start<S: System>(
    system: S,
    config: Config,
    every: Duration,
    say: impl Fn(String) + Send + 'static,
) -> Result<Lans, String> {
    let (orders, queue) = mpsc::channel();
    let (ready, first_look) = oneshot::channel();
    let (publish, found) = watch::channel(Found::default());
    let work = move || {
        let mut lookout = Lookout {
            system,
            say,
            config,
            routes: BTreeSet::new(),
            excluded: BTreeSet::new(),
            said: BTreeMap::new(),
            found: publish,
        };
        let first = lookout.look();
        if first.is_err() {
            lookout.stop();
            // The caller gives the virtual card away, so nothing may be going on here.
            drop(lookout);
            let _ = ready.send(first);
            return;
        }
        let _ = ready.send(first);
        loop {
            match queue.recv_timeout(every) {
                Ok(Order::Use(config)) => lookout.config = *config,
                Err(RecvTimeoutError::Timeout) => {}
                Ok(Order::Stop) | Err(RecvTimeoutError::Disconnected) => break,
            }
            // An error has been said, and the next look tries again.
            let _ = lookout.look();
        }
        lookout.stop();
    };
    let thread = thread::Builder::new()
        .name("lans".into())
        .spawn(work)
        .map_err(|error| error.to_string())?;
    first_look
        .await
        .map_err(|_| "the thread for LANs ended unexpectedly")??;
    Ok(Lans {
        orders,
        found,
        thread,
    })
}

impl Lans {
    /// Call this once the engine uses `config`.
    pub fn config_changed(&self) -> impl Fn(&Config) + Send + 'static {
        let orders = self.orders.clone();
        // If the thread is gone, there is nothing left to tell.
        move |config| drop(orders.send(Order::Use(Box::new(config.clone()))))
    }

    pub fn found(&self) -> watch::Receiver<Found> {
        self.found.clone()
    }

    /// Returns when everything on this computer is as it was, except for the routes. They go
    /// away with the virtual card. Keep the card until then, but do not use it any more:
    /// see [`card::create`].
    pub async fn stop(self) {
        let _ = self.orders.send(Order::Stop);
        let _ = tokio::task::spawn_blocking(move || self.thread.join()).await;
    }
}

/// What a line of the log is about. Each is said again only when it changes.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Topic {
    Networks,
    /// Into the virtual network.
    WayIn,
    /// With another network, named by [`Clash::place`].
    Clash(String),
    Route(Prefix),
    Published(Prefix),
    Forwarding,
    OtherFirewalls,
}

struct Lookout<S, F> {
    system: S,
    say: F,
    config: Config,
    /// Installed by us.
    routes: BTreeSet<Prefix>,
    /// Told to the path finder, besides the virtual network.
    excluded: BTreeSet<Prefix>,
    said: BTreeMap<Topic, String>,
    found: watch::Sender<Found>,
}

impl<S: System, F: Fn(String)> Lookout<S, F> {
    fn look(&mut self) -> Result<(), String> {
        let mut now = BTreeMap::new();
        // Before the routes are read: the one to the virtual network comes with the address.
        let address = self.system.restore_address();
        let system = &mut self.system;
        let networks = system.local_networks();
        let seen = networks.and_then(|networks| Ok((networks, system.own_routes()?)));
        let result = match seen {
            Ok((networks, own_routes)) => {
                self.look_at_way_in(address, &own_routes, &mut now);
                let clashes = clashes::find(self.config.device().network, &networks);
                for clash in &clashes {
                    let advice = clash.advice();
                    let line = format!("address clash: {clash}. What to do: {advice}");
                    now.insert(Topic::Clash(clash.place()), line);
                }
                let mut lans = self.look_at_routes(&networks, &own_routes, &mut now);
                let (own, result) = self.look_at_forwarding(&networks, &mut now);
                lans.extend(own);
                self.found.send_replace(Found {
                    clashes: Some(clashes),
                    lans,
                });
                result
            }
            Err(error) => {
                self.found.send_modify(|found| found.clashes = None);
                // Everything stays as it is until we know more.
                now = self.said.clone();
                let line = format!("cannot find out which networks this computer is in: {error}");
                now.insert(Topic::Networks, line);
                Ok(())
            }
        };
        for (topic, line) in &now {
            if self.said.get(topic) != Some(line) {
                (self.say)(line.clone());
            }
        }
        for topic in self.said.keys().filter(|topic| !now.contains_key(topic)) {
            if let Topic::Clash(place) = topic {
                (self.say)(format!("address clash with {place} is over"));
            }
        }
        self.said = now;
        result
    }

    fn stop(&mut self) {
        if let Err(error) = self.system.stop() {
            (self.say)(format!("could not put forwarding back as it was: {error}"));
        }
    }

    /// Without the address or the route, packets for the virtual network take the way of all
    /// others, out into the local network, and nobody encrypts them.
    fn look_at_way_in(
        &mut self,
        address: io::Result<bool>,
        own_routes: &BTreeSet<Prefix>,
        now: &mut BTreeMap<Topic, String>,
    ) {
        let device = self.config.device();
        let network = device.network;
        let problem = match address {
            Err(error) => format!("cannot give the card its address back: {error}"),
            Ok(restored) => {
                if restored {
                    (self.say)(format!(
                        "{network}: another program had changed the address of the card {}. It is {} again",
                        card::NAME,
                        device.address
                    ));
                }
                if own_routes.contains(&network) {
                    if !restored && self.said.contains_key(&Topic::WayIn) {
                        (self.say)(format!("{network}: the way into the card is open again"));
                    }
                    return;
                }
                match self.system.restore_way_in() {
                    Ok(()) => {
                        (self.say)(format!(
                            "{network}: another program had deleted the route. It is back"
                        ));
                        return;
                    }
                    Err(error) => format!("cannot add the route: {error}"),
                }
            }
        };
        let line = format!(
            "{network}: {problem}. As long as this lasts, packets for other devices may leave this computer UNENCRYPTED"
        );
        now.insert(Topic::WayIn, line);
    }

    fn look_at_routes(
        &mut self,
        networks: &[LocalNetwork],
        own_routes: &BTreeSet<Prefix>,
        now: &mut BTreeMap<Topic, String>,
    ) -> Vec<telemetry::Lan> {
        let me = self.config.device().id;
        let mut wanted = BTreeMap::new();
        let mut lans = Vec::new();
        let lan = |prefix: Prefix, gateway: &str, state| telemetry::Lan {
            network: prefix.to_string().into(),
            gateway: Some(gateway.into()),
            state,
        };
        for peer in self.config.peers() {
            for &prefix in &peer.publishes {
                match clash(prefix, peer.id, me, networks) {
                    None => {
                        wanted.insert(prefix, &peer.name);
                    }
                    Some(own) => {
                        let why = match own.reach {
                            Reach::Attached | Reach::Router => format!(
                                "this computer is itself in {}. Its own network goes first",
                                own.prefix
                            ),
                            Reach::Nowhere { .. } => format!(
                                "a route of this computer throws away what goes to {}. Its own routes go first",
                                own.prefix
                            ),
                        };
                        let gateway = &peer.name;
                        let line =
                            format!("{prefix}: not reachable through {gateway}, because {why}");
                        now.insert(Topic::Route(prefix), line);
                        let behind = own.prefix.to_string().into();
                        lans.push(lan(prefix, &peer.name, LanState::Hidden { behind }));
                    }
                }
            }
        }

        let (there, deleted) = std::mem::take(&mut self.routes)
            .into_iter()
            .partition(|route| own_routes.contains(route));
        self.routes = there;
        let deleted: BTreeSet<_> = deleted;
        // Take away the route, and only then let encrypted packets go there.
        let system = &mut self.system;
        self.routes.retain(|&prefix| {
            wanted.contains_key(&prefix)
                || system.remove_route(prefix).is_err_and(|error| {
                    let line = format!("{prefix}: cannot remove the route: {error}");
                    now.insert(Topic::Route(prefix), line);
                    true
                })
        });
        // The other way round for new ones, or the tunnel would run inside itself.
        let excluded: BTreeSet<_> = wanted.keys().chain(&self.routes).copied().collect();
        if excluded != self.excluded {
            let network = [self.config.device().network];
            let ranges = network.iter().chain(&excluded).copied().map(range);
            system.exclude(ranges.collect());
            self.excluded = excluded;
        }
        for (prefix, gateway) in wanted {
            let result = if self.routes.contains(&prefix) {
                Ok(())
            } else {
                system.add_route(prefix)
            };
            let (line, state) = match result {
                Ok(()) => {
                    self.routes.insert(prefix);
                    if deleted.contains(&prefix) {
                        (self.say)(format!(
                            "{prefix}: another program had deleted the route. It is back"
                        ));
                    }
                    let line = format!("{prefix}: the way there is through {gateway}");
                    (line, LanState::Open)
                }
                Err(error) => {
                    let why = format!("cannot add the route: {error}");
                    let line = format!("{prefix}: {why}");
                    (line, LanState::Failed { why: why.into() })
                }
            };
            now.insert(Topic::Route(prefix), line);
            lans.push(lan(prefix, gateway, state));
        }
        lans
    }

    fn look_at_forwarding(
        &mut self,
        networks: &[LocalNetwork],
        now: &mut BTreeMap<Topic, String>,
    ) -> (Vec<telemetry::Lan>, Result<(), String>) {
        let mut lans = Vec::new();
        let mut own = Vec::new();
        for (prefix, way) in ways(&self.config, networks) {
            let (line, state) = match way {
                Ok(way) => {
                    let cards: Vec<_> = way.iter().map(|lan| lan.card.to_string()).collect();
                    lans.extend(way);
                    let cards = cards.join(" and ");
                    let line = format!("{prefix}: published, on the card {cards}");
                    (line, LanState::Open)
                }
                Err(why) => {
                    let line = format!("{prefix}: NOT published: {why}");
                    (line, LanState::Failed { why: why.into() })
                }
            };
            now.insert(Topic::Published(prefix), line);
            own.push(telemetry::Lan {
                network: prefix.to_string().into(),
                gateway: None,
                state,
            });
        }
        let result = self.forward(&lans, now);
        // Whatever stops forwarding stops it for all of them.
        if let Ok(Some(why)) | Err(why) = &result {
            for lan in own.iter_mut().filter(|lan| lan.state == LanState::Open) {
                let why = why.as_str().into();
                lan.state = LanState::Failed { why };
            }
        }
        (own, result.map(drop))
    }

    /// Returns why nothing gets through although we do forward, if that is so.
    fn forward(
        &mut self,
        lans: &[Lan],
        now: &mut BTreeMap<Topic, String>,
    ) -> Result<Option<String>, String> {
        let report = match self.system.forward(lans) {
            Ok(report) => report,
            Err(error) => {
                let line = format!("cannot forward into the published networks: {error}");
                now.insert(Topic::Forwarding, line.clone());
                return Err(line);
            }
        };
        if report.restored {
            (self.say)("another program had removed the forwarding rules. They are back".into());
        }
        let mesh = card::NAME.parse().expect("an ordinary name");
        let mut blocked = None;
        let line = match report.blockers {
            Ok(blockers) if blockers.is_empty() => {
                if !lans.is_empty() && self.said.contains_key(&Topic::OtherFirewalls) {
                    (self.say)("no other firewall stops what we forward any more".into());
                }
                return Ok(None);
            }
            Ok(blockers) => {
                let names: Vec<_> = blockers.iter().map(ToString::to_string).collect();
                blocked = Some(format!(
                    "{} drops everything we forward. The agent's log has the commands that let \
                     it through",
                    names.join(" and ")
                ));
                let describe = |blocker: &meshnet_gateway::Blocker| {
                    let commands = blocker.fix(&mesh, lans).join("\n    ");
                    format!(
                        "{blocker} drops everything we forward. To let it through, run as root:\n    {commands}"
                    )
                };
                let all: Vec<_> = blockers.iter().map(describe).collect();
                all.join("\n")
            }
            Err(error) => format!("cannot tell whether other firewalls block us: {error}"),
        };
        now.insert(Topic::OtherFirewalls, line);
        Ok(blocked)
    }
}

const NETWORK: NetworkId = NetworkId(1);

/// Of our routes to networks behind a gateway. If this computer joins a network with the same
/// addresses, the system prefers the one with the lower number at once, and we take ours away
/// at the next look. macOS has no such number.
pub const METRIC: u32 = 5000;

/// The own network that a route to `prefix` behind `gateway` would hide, or be hidden by.
fn clash(
    prefix: Prefix,
    gateway: DeviceId,
    me: DeviceId,
    networks: &[LocalNetwork],
) -> Option<&LocalNetwork> {
    let user = User::PublishedRoute {
        network: NETWORK,
        gateway,
    };
    networks.iter().find(|network| {
        let own = Claim {
            prefix: network.prefix,
            user: User::LocalLan(me),
        };
        network.competes_with(prefix, METRIC)
            && !conflicts(&Claim { prefix, user }, &[own]).is_empty()
    })
}

/// The cards that lead to each network this device publishes, or why there is none.
pub fn ways(config: &Config, networks: &[LocalNetwork]) -> Vec<(Prefix, Result<Vec<Lan>, String>)> {
    let me = config.device().id;
    // Behind a router of ours it would be somebody else's network.
    let mut attached = networks.to_vec();
    attached.retain(|network| network.reach == Reach::Attached);
    let way = |prefix: Prefix| {
        let cards: BTreeSet<_> = attached
            .iter()
            .filter(|network| network.prefix.net().contains(&prefix.net()))
            .filter_map(|network| network.interface.as_deref())
            .collect();
        if cards.is_empty() {
            return Err(match clash(prefix, me, me, &attached) {
                Some(lan) => format!(
                    "this computer is only in {}. A gateway can publish its own network or a part of it, not more",
                    lan.prefix
                ),
                None => "this computer is not in that network right now".into(),
            });
        }
        cards
            .into_iter()
            .map(|card| {
                let card = card.parse().map_err(|error| format!("{error}"))?;
                Ok(Lan { card, prefix })
            })
            .collect()
    };
    let publishes = &config.device().publishes;
    publishes.iter().map(|&p| (p, way(p))).collect()
}

/// From the first to the last address.
pub fn range(prefix: Prefix) -> RangeInclusive<IpAddr> {
    let net = prefix.net();
    net.network().into()..=net.broadcast().into()
}

/// The computer this program runs on.
pub struct ThisComputer {
    restore_address: Box<dyn Fn() -> io::Result<bool> + Send>,
    #[cfg(not(target_os = "macos"))]
    way_in: Route,
    #[cfg(target_os = "macos")]
    way_in: (Prefix, std::net::Ipv4Addr),
    excluder: Excluder,
    gateway: Option<Gateway<SystemNft>>,
}

impl ThisComputer {
    /// Puts back what a killed agent left behind. Own the virtual card first, see
    /// [`card::create`]: what another agent has changed must stay while that one runs.
    /// `restore_address` is what the card can do.
    pub fn new(
        config: &Config,
        excluder: Excluder,
        restore_address: impl Fn() -> io::Result<bool> + Send + 'static,
        say: impl Fn(String),
    ) -> Result<Self, meshnet_gateway::Error> {
        // With the best number of all, like the one that the system makes. If several
        // addresses are on the card by now, ours goes on the packets.
        #[cfg(not(target_os = "macos"))]
        let way_in = into_card(config.device().network);
        #[cfg(target_os = "macos")]
        let way_in = (config.device().network, config.device().address);
        #[cfg(target_os = "linux")]
        let way_in = way_in.with_pref_source(config.device().address.into());
        let mut gateway = None;
        if cfg!(target_os = "linux") {
            let mesh = Mesh {
                card: card::NAME.parse().expect("an ordinary name"),
                network: config.device().network,
                address: config.device().address,
            };
            let (opened, leftovers) = Gateway::open(SystemNft, Settings::system(), mesh)?;
            if leftovers {
                say("the last run was killed. What it had changed is put back".into());
            }
            gateway = Some(opened);
        }
        Ok(Self {
            restore_address: Box::new(restore_address),
            way_in,
            excluder,
            gateway,
        })
    }
}

impl System for ThisComputer {
    fn restore_address(&mut self) -> io::Result<bool> {
        (self.restore_address)()
    }

    fn restore_way_in(&mut self) -> io::Result<()> {
        #[cfg(target_os = "macos")]
        return crate::local_networks::utun::ensure_route(self.way_in.0, self.way_in.1);
        #[cfg(not(target_os = "macos"))]
        RouteManager::new()?.add(&self.way_in)
    }

    fn local_networks(&mut self) -> io::Result<Vec<LocalNetwork>> {
        #[cfg(target_os = "macos")]
        {
            let mut networks = local_networks(card::NAME)?;
            crate::local_networks::utun::without_self(&mut networks, self.way_in.1);
            Ok(networks)
        }
        #[cfg(not(target_os = "macos"))]
        local_networks(card::NAME)
    }

    fn own_routes(&mut self) -> io::Result<BTreeSet<Prefix>> {
        routes_into(card::NAME)
    }

    // Darwin cannot delete by prefix and interface together. Don't add a
    // gateway route that cannot be withdrawn safely while the card stays up.
    #[cfg(target_os = "macos")]
    fn add_route(&mut self, _: Prefix) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "routes behind a gateway are not supported on macOS",
        ))
    }

    #[cfg(target_os = "macos")]
    fn remove_route(&mut self, to: Prefix) -> io::Result<()> {
        self.add_route(to)
    }

    #[cfg(not(target_os = "macos"))]
    fn add_route(&mut self, to: Prefix) -> io::Result<()> {
        RouteManager::new()?.add(&route(to))
    }

    #[cfg(not(target_os = "macos"))]
    fn remove_route(&mut self, to: Prefix) -> io::Result<()> {
        // What the systems say when there is no such route.
        const GONE: i32 = if cfg!(windows) { 1168 } else { 3 };
        match RouteManager::new()?.delete(&route(to)) {
            Err(error) if error.raw_os_error() == Some(GONE) => Ok(()),
            result => result,
        }
    }

    fn exclude(&mut self, addresses: Vec<RangeInclusive<IpAddr>>) {
        // An error means that the path finder has stopped, and we are about to.
        let _ = self.excluder.set(addresses);
    }

    fn forward(&mut self, lans: &[Lan]) -> Result<Report, String> {
        match &mut self.gateway {
            Some(gateway) => gateway.publish(lans).map_err(|error| error.to_string()),
            None if lans.is_empty() => Ok(Report {
                restored: false,
                blockers: Ok(Vec::new()),
            }),
            None => Err("a gateway needs Linux so far. Remove `publishes` from [device]".into()),
        }
    }

    fn stop(&mut self) -> Result<(), String> {
        match &mut self.gateway {
            Some(gateway) => match gateway.withdraw() {
                Ok(_) => Ok(()),
                Err(error) => Err(error.to_string()),
            },
            None => Ok(()),
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn into_card(to: Prefix) -> Route {
    let net = to.net();
    Route::new(net.network().into(), net.prefix_len()).with_if_name(card::NAME.into())
}

#[cfg(not(target_os = "macos"))]
fn route(to: Prefix) -> Route {
    let route = into_card(to);
    #[cfg(any(target_os = "linux", windows))]
    let route = route.with_metric(METRIC);
    route
}

#[cfg(test)]
mod tests;
