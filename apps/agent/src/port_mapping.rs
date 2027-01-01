//! Asks the router to pass on one UDP port to this device, if somebody has switched that on.
//! Then a peer can reach us directly even if its own router uses another port towards everybody.
//! Otherwise nothing is sent to the router at all.
//!
//! ```text
//!             the switch    another network
//!                 v               v
//!  off ------> asking ------------------> rests, and asks again later
//!   ^             |    no, or no answer      ^
//!   |             v                          | of no use, or the time is over
//!   +--------- open: peers are told ---------+
//! ```
//!
//! What the router says is only believed as far as it fits to what the STUN server sees, and
//! peers only try the address. All this has a task of its own, which packets never wait for.

mod messages;
#[cfg(test)]
mod tests;

use std::{
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4},
    pin::pin,
    sync::Arc,
    time::Duration,
};

use meshnet_agent::local_networks::default_router;
use meshnet_connectivity::{Endpoint, Forwarded};
use meshnet_control_domain::Nonce;
use meshnet_telemetry::{MappingProtocol as Protocol, PortMapping};
use tokio::{
    net::UdpSocket,
    sync::{oneshot, watch},
    task::{JoinHandle, spawn_blocking},
    time::{sleep, timeout},
};

// It goes on during sleep, as the router does.
use crate::control::managed::now;
use messages::{ADDRESS_REQUEST, Granted, LONGEST, PORT, Refused, Wish, read_address};

/// In seconds, as NAT-PMP recommends. If we vanish without a word, the router has its port back
/// after this.
const LIFETIME: u32 = 7200;
/// A router may say a longer one. Then it is asked again all the same.
const LONGEST_LIFETIME: Duration = Duration::from_secs(24 * 60 * 60);
/// For one question. Each time the wait is twice as long.
const TRIES: u32 = 4;

const NO_ROUTER: &str = "there is no router on the way to the internet";
const SILENT: &str =
    "the router does not answer. It knows neither PCP nor NAT-PMP, or they are switched off";

/// How long things take. Tests are in a hurry.
#[derive(Debug, Clone, Copy)]
struct Times {
    /// For the first try of a question.
    answer: Duration,
    /// After it has come to nothing. And never longer without a question, because a router that
    /// starts anew and forgets us does not say so.
    rest: Duration,
    /// Between two looks whether this computer is on another network.
    look: Duration,
    /// Between two questions about a mapping that is there. The RFC wants four seconds.
    gap: Duration,
    /// For taking leave. Somebody waits for that.
    farewell: Duration,
    /// A router that says less is not asked more often for that.
    shortest_lifetime: Duration,
}

const TIMES: Times = Times {
    answer: Duration::from_millis(250),
    rest: Duration::from_secs(10 * 60),
    look: Duration::from_secs(30),
    gap: Duration::from_secs(4),
    farewell: Duration::from_secs(1),
    shortest_lifetime: Duration::from_secs(60),
};

/// Belongs to one endpoint. When it is dropped, the router is still told, but nobody waits.
pub(crate) struct Mapper {
    end: oneshot::Sender<()>,
    task: JoinHandle<()>,
    found: watch::Receiver<Option<PortMapping>>,
}

impl Mapper {
    /// Asks as long as `wanted` is true. Does not keep the endpoint alive.
    pub(crate) fn start(
        endpoint: &Endpoint,
        wanted: watch::Receiver<bool>,
        say: impl Fn(String) + Send + Sync + 'static,
    ) -> Self {
        let bound = match endpoint.local_address().ip() {
            IpAddr::V4(ip) => ip,
            IpAddr::V6(_) => Ipv4Addr::UNSPECIFIED,
        };
        Self::run(Worker {
            forwarded: endpoint.forwarded(),
            bound,
            find_router: Arc::new(|| {
                Ok(default_router()?.map(|router| SocketAddrV4::new(router, PORT)))
            }),
            public_address: endpoint.public_address(),
            wanted,
            report: Report {
                found: watch::Sender::new(None),
                say: Box::new(say),
            },
            times: TIMES,
        })
    }

    fn run(worker: Worker) -> Self {
        let (end, ended) = oneshot::channel();
        let found = worker.report.found.subscribe();
        let task = tokio::spawn(worker.work(ended));
        Self { end, task, found }
    }

    /// For the status document.
    pub(crate) fn found(&self) -> watch::Receiver<Option<PortMapping>> {
        self.found.clone()
    }

    /// Takes a second at most, if the router passes on a port and does not answer any more.
    pub(crate) async fn stop(self) {
        drop(self.end);
        let _ = self.task.await;
    }
}

/// Where the router takes questions. `None` without a router.
type FindRouter = Arc<dyn Fn() -> io::Result<Option<SocketAddrV4>> + Send + Sync>;

struct Worker {
    /// `None` if the endpoint has no IPv4.
    forwarded: Option<Forwarded>,
    /// The address of the endpoint, mostly "any". The router passes on to whoever asks, so we ask
    /// from there.
    bound: Ipv4Addr,
    find_router: FindRouter,
    public_address: watch::Receiver<Option<SocketAddr>>,
    wanted: watch::Receiver<bool>,
    report: Report,
    times: Times,
}

/// If this changes, whatever a router has promised is worth nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Place {
    router: SocketAddrV4,
    own: Ipv4Addr,
}

impl Worker {
    async fn work(self, end: oneshot::Receiver<()>) {
        // Nobody sends: it is over when the other side is gone.
        let mut end = pin!(async { drop(end.await) });
        loop {
            tokio::select! {
                () = &mut end => return,
                () = becomes(&self.wanted, true) => {}
            }
            self.report.tell(Some(PortMapping::Asking));
            let mut session = None;
            let over = tokio::select! {
                () = &mut end => true,
                () = becomes(&self.wanted, false) => false,
                () = self.stay(&mut session) => false,
            };
            if let Some(session) = &mut session {
                session.let_go().await;
            }
            self.report.tell(None);
            if over {
                return;
            }
        }
    }

    /// Returns when this computer has come to another place.
    async fn stay<'a>(&'a self, session: &mut Option<Session<'a>>) {
        let found = self.look().await.ok().flatten();
        let moved = self.moved(found.as_ref().map(|(place, _)| *place));
        let (Some(forwarded), Some((place, socket))) = (&self.forwarded, found) else {
            self.report.failed(NO_ROUTER);
            return moved.await;
        };
        let session = session.insert(Session {
            forwarded,
            public_address: &self.public_address,
            report: &self.report,
            router: Router {
                socket,
                times: self.times,
            },
            wish: Wish {
                own: place.own,
                port: forwarded.port(),
                nonce: *Nonce::random().to_bytes().first_chunk().expect("longer"),
                outside: SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, forwarded.port()),
            },
            asked: None,
            protocol: None,
            epoch: None,
        });
        tokio::select! {
            () = moved => {}
            never = session.keep() => never,
        }
    }

    async fn moved(&self, here: Option<Place>) {
        let mut public_address = self.public_address.clone();
        loop {
            tokio::select! {
                () = sleep(self.times.look) => {}
                // The endpoint notices another network sooner.
                Ok(()) = public_address.changed() => {}
            }
            // If the system does not say, nothing is known to have changed.
            if let Ok(now) = self.look().await
                && now.map(|(place, _)| place) != here
            {
                return;
            }
        }
    }

    /// The router, and a socket that hears nobody else. Sends nothing.
    async fn look(&self) -> io::Result<Option<(Place, UdpSocket)>> {
        // Listing the routes takes milliseconds.
        let find = Arc::clone(&self.find_router);
        let Some(router) = spawn_blocking(move || find()).await?? else {
            return Ok(None);
        };
        let connect = async {
            let socket = UdpSocket::bind((self.bound, 0)).await?;
            socket.connect(router).await?;
            let own = socket.local_addr()?.ip();
            io::Result::Ok((socket, own))
        };
        // An error says that there is no way to it from here.
        Ok(match connect.await {
            Ok((socket, IpAddr::V4(own))) => Some((Place { router, own }, socket)),
            _ => None,
        })
    }
}

/// With whoever switches, this may be for ever.
async fn becomes(wanted: &watch::Receiver<bool>, on: bool) {
    let mut wanted = wanted.clone();
    if wanted.wait_for(|now| *now == on).await.is_err() {
        std::future::pending().await
    }
}

/// What came of it, for the status document and the log.
struct Report {
    found: watch::Sender<Option<PortMapping>>,
    say: Box<dyn Fn(String) + Send + Sync>,
}

impl Report {
    /// Only news are a line in the log.
    fn tell(&self, now: Option<PortMapping>) {
        let line = match &now {
            None | Some(PortMapping::Asking) => None,
            Some(PortMapping::Open { address, protocol }) => Some(format!(
                "port mapping: the router passes on {address} to this device ({protocol})"
            )),
            Some(PortMapping::Failed { why }) => Some(format!("port mapping: {why}")),
        };
        let is_news = self.found.send_if_modified(|last| {
            let is_news = *last != now;
            *last = now;
            is_news
        });
        if let Some(line) = line.filter(|_| is_news) {
            (self.say)(line);
        }
    }

    fn failed(&self, why: impl Into<String>) {
        let why = why.into().into();
        self.tell(Some(PortMapping::Failed { why }));
    }
}

/// The socket is connected, so the system drops what does not come from the router's address.
struct Router {
    socket: UdpSocket,
    times: Times,
}

impl Router {
    /// `None` without an answer that `read` understands.
    async fn ask<T>(&self, question: &[u8], read: impl Fn(&[u8]) -> Option<T>) -> Option<T> {
        // What came too late is no answer to this question. Whoever sends without end does not
        // keep us here.
        for _ in 0..100 {
            if self.socket.try_recv(&mut [0; LONGEST]).is_err() {
                break;
            }
        }
        let mut patience = self.times.answer;
        for _ in 0..TRIES {
            let answer = timeout(patience, async {
                // If it cannot be sent, the network may be back at the next try.
                let _ = self.socket.send(question).await;
                self.hear(&read).await
            });
            if let Ok(answer) = answer.await {
                return Some(answer);
            }
            patience *= 2;
        }
        None
    }

    /// Waits until something comes that `read` understands.
    async fn hear<T>(&self, read: impl Fn(&[u8]) -> Option<T>) -> T {
        // One more, so that what is too long is not taken for something shorter.
        let mut buffer = [0; LONGEST + 1];
        loop {
            match self.socket.recv(&mut buffer).await {
                Ok(length) => {
                    if let Some(answer) = read(&buffer[..length]) {
                        return answer;
                    }
                }
                // Such as "nobody listens there". It may be only starting.
                Err(_) => sleep(self.times.answer).await,
            }
        }
    }
}

/// What the router has promised.
#[derive(Debug, Clone, Copy)]
struct Mapping {
    protocol: Protocol,
    outside: SocketAddrV4,
    /// From before the question.
    since: Duration,
    lifetime: Duration,
}

impl Mapping {
    fn after(&self, eighths: u32) -> Duration {
        self.since + self.lifetime * eighths / 8
    }
}

/// With one router, as long as this computer stays at the same place.
struct Session<'a> {
    forwarded: &'a Forwarded,
    public_address: &'a watch::Receiver<Option<SocketAddr>>,
    report: &'a Report,
    router: Router,
    wish: Wish,
    /// How the router was asked for a mapping that it may have.
    asked: Option<Protocol>,
    /// The one that has worked.
    protocol: Option<Protocol>,
    /// The router's count of seconds at the last answer, and when that was.
    epoch: Option<(u32, Duration)>,
}

impl Session<'_> {
    async fn keep(&mut self) -> ! {
        loop {
            let why = match self.map().await {
                Ok(mapping) => self.hold(mapping).await,
                Err(why) => {
                    // There is nothing to take back.
                    self.asked = None;
                    why
                }
            };
            let (mut address, mut expected) = (self.watch_address(), None);
            self.report.failed(why);
            self.let_go().await;
            self.protocol = None;
            tokio::select! {
                () = until(now() + self.router.times.rest) => {}
                () = is_named(&mut address, &mut expected) => {}
            }
        }
    }

    /// Peers are told for as long as it is of use. Returns why it no longer is.
    async fn hold(&mut self, mut mapping: Mapping) -> String {
        'renewed: loop {
            let (ip, seen) = (*mapping.outside.ip(), self.seen());
            if let Some(why) = useless(ip, seen) {
                return why;
            }
            let mut address = self.watch_address();
            let mut expected = seen.is_none().then_some(ip);
            let outside = mapping.outside.into();
            let _ = self.forwarded.set(Some(outside)).await;
            self.report.tell(Some(PortMapping::Open {
                address: outside,
                protocol: mapping.protocol,
            }));
            // Asked for again after 4, 6 and 7 eighths of its time, or sooner.
            let mut eighths = 4;
            let mut due = mapping.after(eighths).min(now() + self.router.times.rest);
            let mut why = String::new();
            loop {
                let asked = now();
                tokio::select! {
                    () = until(due) => {}
                    // The router may have been off, and has forgotten us.
                    () = is_named(&mut address, &mut expected) => {}
                    () = self.hear_news(&mapping), if mapping.protocol == Protocol::Pcp => {}
                }
                if useless(ip, self.seen()).is_some() {
                    // Perhaps the router has a new address too, and says so in a moment.
                    let _ = self.forwarded.set(None).await;
                }
                until(asked + self.router.times.gap).await;
                let is_time = now() >= mapping.after(eighths);
                if is_time && eighths == 8 {
                    return why;
                }
                match self.map().await {
                    Ok(new) => {
                        mapping = new;
                        continue 'renewed;
                    }
                    Err(error) => why = error,
                }
                if let Some(why) = useless(ip, self.seen()) {
                    return why;
                }
                if is_time {
                    eighths += (8 - eighths).div_ceil(2);
                }
                due = mapping.after(eighths);
                if !is_time {
                    // It may be only starting.
                    due = due.min(now() + self.router.times.rest);
                }
            }
        }
    }

    /// Asks for the port, or to keep it. An error says why there is none.
    async fn map(&mut self) -> Result<Mapping, String> {
        let mut since = now();
        let (mut protocol, mut granted) = self.negotiate().await?;
        if self.has_restarted(granted.epoch) {
            // What it has said may be from before that.
            since = now();
            (protocol, granted) = self.negotiate().await?;
            self.has_restarted(granted.epoch);
        }
        if granted.lifetime == 0 || granted.outside.port() == 0 {
            return Err("the router agrees, but gives no port".into());
        }
        self.protocol = Some(protocol);
        self.wish.outside = granted.outside;
        let lifetime = Duration::from_secs(granted.lifetime.into());
        Ok(Mapping {
            protocol,
            outside: granted.outside,
            since,
            lifetime: lifetime.clamp(self.router.times.shortest_lifetime, LONGEST_LIFETIME),
        })
    }

    /// PCP first. Who does not know it may know what was there before it.
    async fn negotiate(&mut self) -> Result<(Protocol, Granted), String> {
        let in_words = |refused: Refused| refused.to_string();
        if self.protocol != Some(Protocol::NatPmp) {
            self.asked = Some(Protocol::Pcp);
            let question = self.wish.pcp(LIFETIME);
            let answer = self
                .router
                .ask(&question, |packet| self.wish.read_pcp(packet));
            match answer.await {
                Some(Ok(granted)) => return Ok((Protocol::Pcp, granted)),
                None | Some(Err(Refused::Version)) if self.protocol.is_none() => {}
                None => return Err(SILENT.into()),
                Some(Err(refused)) => return Err(refused.to_string()),
            }
            self.asked = None;
        }
        let answer = self.router.ask(&ADDRESS_REQUEST, read_address).await;
        let (epoch, address) = answer.ok_or(SILENT)?.map_err(in_words)?;
        // If it has, the next question comes at once anyway.
        self.has_restarted(epoch);
        self.asked = Some(Protocol::NatPmp);
        let question = self.wish.nat_pmp(LIFETIME);
        let read = |packet: &[u8]| self.wish.read_nat_pmp(packet, address);
        let answer = self.router.ask(&question, read).await;
        let granted = answer.ok_or(SILENT)?.map_err(in_words)?;
        Ok((Protocol::NatPmp, granted))
    }

    /// With PCP, a router may say by itself that something has changed.
    async fn hear_news(&mut self, mapping: &Mapping) {
        loop {
            let answer = self.router.hear(|packet| self.wish.read_pcp(packet)).await;
            let is_known = answer.is_ok_and(|granted| {
                !self.has_restarted(granted.epoch)
                    && granted.outside == mapping.outside
                    && granted.lifetime > 0
            });
            if !is_known {
                return;
            }
        }
    }

    /// Whether the router has forgotten what it had promised before: then it counts from zero
    /// again. Both RFCs allow for rounding and for a slow clock, this is the more patient one.
    fn has_restarted(&mut self, epoch: u32) -> bool {
        let now = now();
        let last = self.epoch.replace((epoch, now));
        last.is_some_and(|(last, at)| {
            let least = u64::from(last) + (now - at).as_secs() * 7 / 8;
            u64::from(epoch) + 2 < least
        })
    }

    /// Our address, as the STUN server sees it.
    fn seen(&self) -> Option<Ipv4Addr> {
        ipv4(&self.public_address.borrow())
    }

    /// Changes from now on.
    fn watch_address(&self) -> watch::Receiver<Option<SocketAddr>> {
        let mut address = self.public_address.clone();
        address.mark_unchanged();
        address
    }

    /// Peers are no longer told, and the router neither has to keep the port.
    async fn let_go(&mut self) {
        let _ = self.forwarded.set(None).await;
        let Some(protocol) = self.asked else {
            return;
        };
        let (wish, nowhere) = (&self.wish, Ipv4Addr::UNSPECIFIED);
        let question = match protocol {
            Protocol::Pcp => wish.pcp(0),
            Protocol::NatPmp => wish.nat_pmp(0),
        };
        // Whatever it says. If it refuses, the lifetime ends it.
        let answer = self.router.ask(&question, |packet| match protocol {
            Protocol::Pcp => wish.read_pcp(packet),
            Protocol::NatPmp => wish.read_nat_pmp(packet, nowhere),
        });
        let _ = timeout(self.router.times.farewell, answer).await;
        self.asked = None;
    }
}

fn ipv4(address: &Option<SocketAddr>) -> Option<Ipv4Addr> {
    match address.as_ref()?.ip() {
        IpAddr::V4(ip) => Some(ip),
        IpAddr::V6(_) => None,
    }
}

/// Completes when the STUN server names our address after another one, or after it was silent.
/// Only if it is the one in `expected`, that is no news the first time.
async fn is_named(
    address: &mut watch::Receiver<Option<SocketAddr>>,
    expected: &mut Option<Ipv4Addr>,
) {
    loop {
        if address.changed().await.is_err() {
            std::future::pending().await
        }
        let named = ipv4(&address.borrow());
        if named.is_some() && named != expected.take() {
            return;
        }
    }
}

/// Sleeping alone would not count the time in which the computer sleeps.
async fn until(time: Duration) {
    while let Some(left) = time.checked_sub(now()).filter(|left| !left.is_zero()) {
        sleep(left.min(TIMES.look)).await;
    }
}

/// Why no peer can reach us there. `seen` is our address from the outside, if known.
fn useless(outside: Ipv4Addr, seen: Option<Ipv4Addr>) -> Option<String> {
    if outside.is_unspecified() {
        return Some("the router itself has no internet".into());
    }
    if !is_public(outside) {
        return Some(format!(
            "the router is itself behind another one: its address outside is only {outside}"
        ));
    }
    let seen = seen.filter(|seen| *seen != outside)?;
    Some(format!(
        "the address of the router outside is {outside}, but the internet sees this device as \
         {seen}: there is another router or a VPN on the way"
    ))
}

/// Whether everybody on the internet could have a way there. Those that are only for examples
/// count too, for the lab.
fn is_public(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    let is_reserved = match (a, b, c) {
        // "This network", multicast and everything above it.
        (0 | 224.., ..) => true,
        // Shared by the customers of a provider.
        (100, 64..128, _) => true,
        (192, 0, 0) | (198, 18 | 19, _) => true,
        _ => false,
    };
    !(is_reserved || ip.is_private() || ip.is_loopback() || ip.is_link_local())
}
