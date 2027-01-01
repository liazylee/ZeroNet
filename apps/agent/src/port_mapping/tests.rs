//! With a pretend router on this computer. It makes its answers byte by byte, as the RFCs draw
//! them, and not with our own code.

use std::{
    ops::Range,
    sync::{Mutex, MutexGuard, PoisonError},
    time::Instant,
};

use meshnet_connectivity::{EndpointConfig, Identity, PathConfig};

use super::*;

/// For anything that a slow computer may delay.
const PATIENCE: Duration = Duration::from_secs(20);
/// Long enough for a question that should not come.
const QUIET: Duration = Duration::from_millis(300);
const OUTSIDE: Ipv4Addr = Ipv4Addr::new(203, 0, 113, 2);
const ELSEWHERE: Ipv4Addr = Ipv4Addr::new(198, 51, 100, 7);
const OUTSIDE_PORT: u16 = 45_001;
const OPEN: SocketAddr = SocketAddr::V4(SocketAddrV4::new(OUTSIDE, OUTSIDE_PORT));

const HURRY: Times = Times {
    answer: Duration::from_millis(50),
    rest: Duration::from_secs(600),
    look: Duration::from_millis(50),
    gap: Duration::from_millis(20),
    // Less than all tries of a question together.
    farewell: Duration::from_millis(200),
    shortest_lifetime: Duration::ZERO,
};

const LIFETIME_IN_PCP: Range<usize> = 4..8;
const NONCE: Range<usize> = 24..36;
const ENDS: [u8; 4] = [0; 4];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Speaks {
    Nothing,
    Pcp,
    /// It understands, and answers with this code.
    PcpOnlyToSay(u8),
    /// And says so when it is asked in another way.
    NatPmp,
    /// And keeps quiet then.
    NatPmpSilently,
}

/// What the router is like, and what it has been asked.
struct Inside {
    speaks: Speaks,
    address: Ipv4Addr,
    lifetime: u32,
    /// Is added to the nonce in an answer.
    spoils_nonce: u8,
    epoch: u32,
    counts_since: Instant,
    asked: Vec<(Instant, Vec<u8>)>,
    asked_from: Option<SocketAddr>,
}

#[derive(Clone)]
struct FakeRouter {
    socket: Arc<UdpSocket>,
    inside: Arc<Mutex<Inside>>,
}

impl FakeRouter {
    async fn start(speaks: Speaks) -> Self {
        let inside = Inside {
            speaks,
            address: OUTSIDE,
            lifetime: 7200,
            spoils_nonce: 0,
            epoch: 5000,
            counts_since: Instant::now(),
            asked: Vec::new(),
            asked_from: None,
        };
        let router = Self {
            socket: Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap()),
            inside: Arc::new(Mutex::new(inside)),
        };
        tokio::spawn(router.clone().serve());
        router
    }

    async fn serve(self) {
        let mut buffer = [0; 2000];
        loop {
            // Windows says here that somebody has gone.
            let Ok((length, from)) = self.socket.recv_from(&mut buffer).await else {
                continue;
            };
            let question = &buffer[..length];
            let answer = {
                let mut inside = self.inside();
                inside.asked.push((Instant::now(), question.to_vec()));
                inside.asked_from = Some(from);
                inside.answer(question)
            };
            if let Some(answer) = answer {
                self.socket.send_to(&answer, from).await.unwrap();
            }
        }
    }

    fn inside(&self) -> MutexGuard<'_, Inside> {
        self.inside.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn address(&self) -> SocketAddrV4 {
        match self.socket.local_addr().unwrap() {
            SocketAddr::V4(address) => address,
            SocketAddr::V6(_) => unreachable!(),
        }
    }

    fn asked(&self) -> Vec<Vec<u8>> {
        let inside = self.inside();
        let asked = inside.asked.iter().map(|(_, question)| question.clone());
        asked.collect()
    }

    fn asked_by_pcp(&self) -> usize {
        self.asked().iter().filter(|q| q.len() == 60).count()
    }

    fn forget(&self) {
        self.inside().asked.clear();
    }

    /// Repeats its last answer, as it would be now, without a question.
    async fn says_by_itself(&self) {
        let (answer, to) = {
            let inside = self.inside();
            let (_, question) = inside.asked.last().unwrap();
            (inside.answer(question).unwrap(), inside.asked_from.unwrap())
        };
        self.socket.send_to(&answer, to).await.unwrap();
    }
}

impl Inside {
    fn answer(&self, question: &[u8]) -> Option<Vec<u8>> {
        let epoch = self.epoch + self.counts_since.elapsed().as_secs() as u32;
        let epoch = epoch.to_be_bytes();
        let address = self.address.octets();
        let given = |question: &[u8]| match question == ENDS {
            true => (0_u32.to_be_bytes(), 0_u16.to_be_bytes()),
            false => (self.lifetime.to_be_bytes(), OUTSIDE_PORT.to_be_bytes()),
        };
        Some(match (question[0], self.speaks) {
            (2, Speaks::Pcp | Speaks::PcpOnlyToSay(_)) => {
                let result = match self.speaks {
                    Speaks::PcpOnlyToSay(result) => result,
                    _ => 0,
                };
                let (lifetime, port) = given(&question[LIFETIME_IN_PCP]);
                let mut nonce = question[NONCE].to_vec();
                nonce[11] = nonce[11].wrapping_add(self.spoils_nonce);
                [
                    &[2, 129, 0, result][..],
                    &lifetime,
                    &epoch,
                    &[0; 12],
                    &nonce,
                    &question[36..42],
                    &port,
                    &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255],
                    &address,
                ]
                .concat()
            }
            (2, Speaks::NatPmp) => [&[0, 0, 0, 1][..], &epoch].concat(),
            (0, Speaks::NatPmp | Speaks::NatPmpSilently) if question == [0, 0] => {
                [&[0, 128, 0, 0][..], &epoch, &address].concat()
            }
            (0, Speaks::NatPmp | Speaks::NatPmpSilently) => {
                let (lifetime, port) = given(&question[8..12]);
                [
                    &[0, 129, 0, 0][..],
                    &epoch,
                    &question[4..6],
                    &port,
                    &lifetime,
                ]
                .concat()
            }
            _ => return None,
        })
    }
}

fn is_a_farewell(question: &[u8]) -> bool {
    match question.len() {
        60 => question[LIFETIME_IN_PCP] == ENDS,
        12 => question[8..] == ENDS,
        _ => false,
    }
}

struct Device {
    endpoint: Endpoint,
    mapper: Mapper,
    wanted: watch::Sender<bool>,
    stun: watch::Sender<Option<SocketAddr>>,
    lines: Arc<Mutex<Vec<String>>>,
    /// Where the system says that the router is, and how often it was asked for that.
    way: Arc<Mutex<(Option<SocketAddrV4>, u32)>>,
}

impl Device {
    async fn start(wanted: bool, router: &FakeRouter) -> Self {
        Self::start_with(wanted, router, HURRY).await
    }

    async fn start_with(wanted: bool, router: &FakeRouter, times: Times) -> Self {
        // It sends nothing: it has no peers, no relay and no STUN server.
        let endpoint = Endpoint::bind(EndpointConfig {
            bind: "0.0.0.0:0".parse().unwrap(),
            identity: Identity::generate(),
            stun_server: None,
            relay: None,
            path: PathConfig::default(),
            exclude: Vec::new(),
        })
        .await
        .unwrap();
        let wanted = watch::Sender::new(wanted);
        let stun = watch::Sender::new(None);
        let lines = Arc::<Mutex<Vec<String>>>::default();
        let way = Arc::new(Mutex::new((Some(router.address()), 0)));
        let (log, system) = (Arc::clone(&lines), Arc::clone(&way));
        let mapper = Mapper::run(Worker {
            forwarded: endpoint.forwarded(),
            bound: Ipv4Addr::UNSPECIFIED,
            find_router: Arc::new(move || {
                let mut way = system.lock().unwrap();
                way.1 += 1;
                Ok(way.0)
            }),
            public_address: stun.subscribe(),
            wanted: wanted.subscribe(),
            report: Report {
                found: watch::Sender::new(None),
                say: Box::new(move |line| log.lock().unwrap().push(line)),
            },
            times,
        });
        Self {
            endpoint,
            mapper,
            wanted,
            stun,
            lines,
            way,
        }
    }

    fn found(&self) -> Option<PortMapping> {
        self.mapper.found.borrow().clone()
    }

    fn lines(&self) -> Vec<String> {
        self.lines.lock().unwrap().clone()
    }

    /// Whether peers are told.
    fn offers(&self, address: SocketAddr) -> bool {
        let offered = self.endpoint.offered_addresses();
        offered.borrow().contains(&address)
    }

    async fn is_open(&self, address: SocketAddr, protocol: Protocol) {
        let open = Some(PortMapping::Open { address, protocol });
        until_true("open", || self.found() == open && self.offers(address)).await;
    }

    /// Returns why.
    async fn fails(&self) -> String {
        let failed = || match self.found() {
            Some(PortMapping::Failed { why }) => Some(why.to_string()),
            _ => None,
        };
        until_true("failed", || failed().is_some()).await;
        failed().unwrap()
    }

    async fn withdraws(&self, address: SocketAddr) {
        until_true("withdrawn", || !self.offers(address)).await;
    }

    fn is_seen_as(&self, address: Option<Ipv4Addr>) {
        let address = address.map(|ip| SocketAddr::from((ip, 1)));
        self.stun.send_replace(address);
    }

    fn port(&self) -> [u8; 2] {
        self.endpoint.local_address().port().to_be_bytes()
    }
}

/// Returns how long that took.
async fn stop(mapper: Mapper) -> Duration {
    let start = Instant::now();
    mapper.stop().await;
    start.elapsed()
}

async fn until_true(what: &str, is_true: impl Fn() -> bool) {
    let start = Instant::now();
    while !is_true() {
        assert!(start.elapsed() < PATIENCE, "never {what}");
        sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn nothing_is_asked_until_somebody_switches_it_on() {
    let router = FakeRouter::start(Speaks::Pcp).await;
    let device = Device::start(false, &router).await;
    device.is_seen_as(Some(OUTSIDE));
    sleep(QUIET).await;
    assert_eq!((router.asked().len(), device.found()), (0, None));
    assert_eq!(device.way.lock().unwrap().1, 0, "not even the system");
    assert!(stop(device.mapper).await < QUIET);
    assert_eq!(router.asked().len(), 0);
}

#[tokio::test]
async fn by_pcp_until_it_is_switched_off() {
    let router = FakeRouter::start(Speaks::Pcp).await;
    let device = Device::start(false, &router).await;
    device.is_seen_as(Some(OUTSIDE));
    device.wanted.send_replace(true);
    device.is_open(OPEN, Protocol::Pcp).await;
    let first = router.asked()[0].clone();
    let port = device.port();
    assert_eq!(first[LIFETIME_IN_PCP], 7200_u32.to_be_bytes());
    assert_eq!(first[20..24], [127, 0, 0, 1], "our address, as it sees us");
    assert_eq!([&first[40..42], &first[42..44]], [port, port]);

    router.forget();
    device.wanted.send_replace(false);
    until_true("off", || device.found().is_none()).await;
    device.withdraws(OPEN).await;
    let last = router.asked()[0].clone();
    assert!(is_a_farewell(&last));
    assert_eq!((&last[NONCE], &last[40..42]), (&first[NONCE], &port[..]));
    router.forget();
    sleep(QUIET).await;
    assert_eq!(router.asked().len(), 0, "it is off");

    device.wanted.send_replace(true);
    device.is_open(OPEN, Protocol::Pcp).await;
    assert_ne!(router.asked()[0][NONCE], first[NONCE]);
    let line = "port mapping: the router passes on 203.0.113.2:45001 to this device (PCP)";
    assert_eq!(device.lines(), [line, line]);
}

#[tokio::test]
async fn by_nat_pmp_with_a_router_that_knows_nothing_newer() {
    for speaks in [Speaks::NatPmp, Speaks::NatPmpSilently] {
        let router = FakeRouter::start(speaks).await;
        let device = Device::start(true, &router).await;
        device.is_open(OPEN, Protocol::NatPmp).await;
        if speaks == Speaks::NatPmpSilently {
            assert_eq!(router.asked_by_pcp(), TRIES as usize);
        }
        router.forget();
        device.wanted.send_replace(false);
        device.withdraws(OPEN).await;
        until_true("taken back", || !router.asked().is_empty()).await;
        let [high, low] = device.port();
        let farewell = [0, 1, 0, 0, high, low, 0, 0, 0, 0, 0, 0];
        assert_eq!(router.asked()[0], farewell);
    }
}

#[tokio::test]
async fn a_router_that_says_nothing_is_left_alone_for_a_while() {
    let router = FakeRouter::start(Speaks::Nothing).await;
    let device = Device::start(true, &router).await;
    until_true("asking", || device.found() == Some(PortMapping::Asking)).await;
    assert_eq!(device.fails().await, SILENT);
    let (tries, asked) = (TRIES as usize, router.asked());
    assert_eq!((router.asked_by_pcp(), asked.len()), (tries, 2 * tries));
    assert!(asked[tries..].iter().all(|question| *question == [0, 0]));
    // Each wait is twice as long as the one before.
    let times: Vec<_> = router.inside().asked.iter().map(|(at, _)| *at).collect();
    for (at, wait) in [(0, 50), (1, 100), (2, 200), (3, 400)] {
        assert!(times[at + 1] - times[at] >= Duration::from_millis(wait * 3 / 4));
    }
    sleep(QUIET).await;
    assert_eq!(router.asked().len(), 2 * tries, "it rests");

    // Another address outside is another router, or the same one after a change.
    router.inside().speaks = Speaks::Pcp;
    device.is_seen_as(Some(OUTSIDE));
    device.is_open(OPEN, Protocol::Pcp).await;
    assert_eq!(device.lines().len(), 2);
}

#[tokio::test]
async fn after_the_rest_it_asks_again_and_says_nothing_new() {
    let router = FakeRouter::start(Speaks::PcpOnlyToSay(2)).await;
    let times = Times {
        rest: Duration::from_millis(100),
        ..HURRY
    };
    let device = Device::start_with(true, &router, times).await;
    let why = "the router does not allow it (PCP 2)";
    assert_eq!(device.fails().await, why);
    until_true("asked again", || router.asked().len() > 3).await;
    assert_eq!(device.lines(), [format!("port mapping: {why}")]);
    router.inside().speaks = Speaks::Pcp;
    device.is_open(OPEN, Protocol::Pcp).await;
}

#[tokio::test]
async fn only_the_router_that_was_asked_can_answer() {
    let router = FakeRouter::start(Speaks::Pcp).await;
    router.inside().spoils_nonce = 1;
    let device = Device::start(true, &router).await;
    until_true("asked", || !router.asked().is_empty()).await;
    // This one would be right, but it comes from somebody else.
    let (answer, to) = {
        let mut inside = router.inside();
        inside.spoils_nonce = 0;
        let answer = inside.answer(&inside.asked[0].1).unwrap();
        inside.spoils_nonce = 1;
        (answer, inside.asked_from.unwrap())
    };
    let stranger = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    stranger.send_to(&answer, to).await.unwrap();
    assert_eq!(device.fails().await, SILENT);
    assert_eq!(router.asked_by_pcp(), TRIES as usize);
}

#[tokio::test]
async fn an_address_that_nobody_can_reach_is_not_offered() {
    for (speaks, address, why) in [
        (Speaks::Pcp, [10, 0, 0, 7], "behind another one"),
        (Speaks::NatPmp, [100, 64, 0, 9], "behind another one"),
        (Speaks::NatPmp, [0, 0, 0, 0], "no internet"),
    ] {
        let router = FakeRouter::start(speaks).await;
        router.inside().address = address.into();
        let device = Device::start(true, &router).await;
        let found = device.fails().await;
        assert!(found.contains(why), "{found}");
        let taken_back = || router.asked().last().is_some_and(|q| is_a_farewell(q));
        until_true("taken back", taken_back).await;
        assert!(!device.offers((address, OUTSIDE_PORT).into()));
        assert_eq!(device.lines().len(), 1);
    }
}

#[tokio::test]
async fn the_stun_server_has_the_last_word() {
    let router = FakeRouter::start(Speaks::Pcp).await;
    let device = Device::start(true, &router).await;
    // As long as it says nothing, the router is believed.
    device.is_open(OPEN, Protocol::Pcp).await;
    router.forget();
    device.is_seen_as(Some(OUTSIDE));
    sleep(QUIET).await;
    assert_eq!(router.asked().len(), 0, "that was no news");

    device.is_seen_as(Some(ELSEWHERE));
    let why = device.fails().await;
    assert!(
        why.contains("outside is 203.0.113.2") && why.contains("as 198.51.100.7"),
        "{why}"
    );
    device.withdraws(OPEN).await;
    let taken_back = || router.asked().last().is_some_and(|q| is_a_farewell(q));
    until_true("taken back", taken_back).await;

    // The router was off, and has another address now.
    router.forget();
    device.is_seen_as(None);
    sleep(QUIET).await;
    assert_eq!(router.asked().len(), 0, "silence is no address");
    router.inside().address = ELSEWHERE;
    device.is_seen_as(Some(ELSEWHERE));
    let outside = (ELSEWHERE, OUTSIDE_PORT).into();
    device.is_open(outside, Protocol::Pcp).await;

    // The same again, with the same address. It may have forgotten us.
    router.forget();
    device.is_seen_as(None);
    sleep(QUIET).await;
    assert!(device.offers(outside), "silence takes nothing away");
    device.is_seen_as(Some(ELSEWHERE));
    until_true("asked again", || !router.asked().is_empty()).await;
    device.is_open(outside, Protocol::Pcp).await;
}

/// The router may say what has changed, but peers must not be sent astray until it does.
#[tokio::test]
async fn an_address_that_is_no_longer_ours_is_withdrawn_before_the_router_answers() {
    let router = FakeRouter::start(Speaks::Pcp).await;
    let device = Device::start(true, &router).await;
    device.is_open(OPEN, Protocol::Pcp).await;
    router.inside().speaks = Speaks::Nothing;
    device.is_seen_as(Some(ELSEWHERE));
    device.withdraws(OPEN).await;
    assert!(matches!(device.found(), Some(PortMapping::Open { .. })));
    assert!(device.fails().await.contains("as 198.51.100.7"));
}

#[tokio::test]
async fn it_is_renewed_at_half_time_and_withdrawn_at_the_end() {
    for (speaks, protocol) in [
        (Speaks::Pcp, Protocol::Pcp),
        (Speaks::NatPmp, Protocol::NatPmp),
    ] {
        let router = FakeRouter::start(speaks).await;
        router.inside().lifetime = 2;
        let device = Device::start(true, &router).await;
        device.is_open(OPEN, protocol).await;
        // Without the first round, in which a slow computer may ask twice.
        router.forget();
        let (length, wish) = match protocol {
            Protocol::Pcp => (60, 42..44),
            Protocol::NatPmp => (12, 6..8),
        };
        let renewals = || {
            let asked = router.inside().asked.clone();
            let for_the_port = asked.into_iter().filter(|(_, q)| q.len() == length);
            for_the_port.collect::<Vec<_>>()
        };
        until_true("renewed twice", || renewals().len() >= 2).await;
        let renewals = renewals();
        let wait = renewals[1].0 - renewals[0].0;
        let half = Duration::from_millis(900)..Duration::from_millis(1900);
        assert!(half.contains(&wait), "{wait:?}");
        let wished_for = &renewals[0].1[wish];
        assert_eq!(wished_for, OUTSIDE_PORT.to_be_bytes(), "what it has");
        assert_eq!(device.lines().len(), 1, "no news");
        assert!(device.offers(OPEN));

        router.inside().speaks = Speaks::Nothing;
        let silent = Instant::now();
        assert_eq!(device.fails().await, SILENT);
        let lasted = silent.elapsed();
        assert!(lasted >= Duration::from_millis(900), "{lasted:?}");
        device.withdraws(OPEN).await;
    }
}

#[tokio::test]
async fn a_router_that_has_started_anew_is_asked_again_at_once() {
    let router = FakeRouter::start(Speaks::Pcp).await;
    let device = Device::start(true, &router).await;
    device.is_open(OPEN, Protocol::Pcp).await;
    sleep(QUIET).await;
    let before = router.asked().len();
    router.says_by_itself().await;
    sleep(QUIET).await;
    assert_eq!(router.asked().len(), before, "that was no news");

    router.inside().epoch = 1;
    router.says_by_itself().await;
    until_true("asked again", || router.asked().len() > before).await;
    sleep(QUIET).await;
    let after = router.asked().len();
    sleep(QUIET).await;
    assert_eq!(router.asked().len(), after, "it is enough");
    device.is_open(OPEN, Protocol::Pcp).await;
    assert_eq!(device.lines().len(), 1);
}

/// It was away too shortly for anybody to notice. Half of the lifetime would be an hour.
#[tokio::test]
async fn a_router_that_forgets_without_a_word_is_asked_again_before_long() {
    let router = FakeRouter::start(Speaks::Pcp).await;
    let times = Times {
        rest: Duration::from_millis(200),
        ..HURRY
    };
    let device = Device::start_with(true, &router, times).await;
    device.is_open(OPEN, Protocol::Pcp).await;
    router.forget();
    until_true("asked again twice", || router.asked().len() >= 2).await;
    let asked = router.inside().asked.clone();
    assert!(asked[1].0 - asked[0].0 >= times.rest * 3 / 4);
    assert!(device.offers(OPEN));
    assert_eq!(device.lines().len(), 1, "no news");
}

#[tokio::test]
async fn an_answer_from_after_a_restart_is_asked_for_twice() {
    let router = FakeRouter::start(Speaks::Pcp).await;
    router.inside().lifetime = 2;
    let device = Device::start(true, &router).await;
    device.is_open(OPEN, Protocol::Pcp).await;
    router.forget();
    router.inside().epoch = 1;
    until_true("asked again", || router.asked().len() >= 2).await;
    let asked = router.inside().asked.clone();
    assert!(asked[1].0 - asked[0].0 < Duration::from_millis(500));
}

#[tokio::test]
async fn nobody_waits_long_for_a_router_that_is_gone() {
    let router = FakeRouter::start(Speaks::Pcp).await;
    let device = Device::start(true, &router).await;
    device.is_open(OPEN, Protocol::Pcp).await;
    router.forget();
    router.inside().speaks = Speaks::Nothing;
    let took = stop(device.mapper).await;
    let about_right = HURRY.farewell * 3 / 4..HURRY.farewell * 3;
    assert!(about_right.contains(&took), "{took:?}");
    let asked = router.asked();
    assert!(asked.len() > 1, "the first one may have been lost");
    assert!(asked.iter().all(|question| is_a_farewell(question)));
}

/// Also if the endpoint has gone first.
#[tokio::test]
async fn the_router_is_told_if_everything_is_just_dropped() {
    let router = FakeRouter::start(Speaks::Pcp).await;
    let device = Device::start(true, &router).await;
    device.is_open(OPEN, Protocol::Pcp).await;
    router.forget();
    drop(device);
    until_true("taken back", || !router.asked().is_empty()).await;
    assert!(is_a_farewell(&router.asked()[0]));
}

#[tokio::test]
async fn on_another_network_it_asks_the_router_there() {
    let here = FakeRouter::start(Speaks::Pcp).await;
    let there = FakeRouter::start(Speaks::NatPmp).await;
    there.inside().address = ELSEWHERE;
    let device = Device::start(true, &here).await;
    device.is_open(OPEN, Protocol::Pcp).await;

    device.way.lock().unwrap().0 = None;
    assert_eq!(device.fails().await, NO_ROUTER);
    device.withdraws(OPEN).await;
    device.way.lock().unwrap().0 = Some(there.address());
    let outside = (ELSEWHERE, OUTSIDE_PORT).into();
    device.is_open(outside, Protocol::NatPmp).await;
    assert!(!device.offers(OPEN));
}

#[test]
fn only_addresses_of_the_internet_are_public() {
    for (ip, expected) in [
        ("0.0.0.0", false),
        ("0.1.2.3", false),
        ("10.1.2.3", false),
        ("100.63.255.255", true),
        ("100.64.0.0", false),
        ("100.127.255.255", false),
        ("100.128.0.0", true),
        ("127.0.0.1", false),
        ("169.254.1.1", false),
        ("172.15.0.1", true),
        ("172.16.0.1", false),
        ("172.31.0.1", false),
        ("192.0.0.1", false),
        ("192.0.1.1", true),
        ("192.168.0.1", false),
        ("198.17.0.1", true),
        ("198.18.0.1", false),
        ("198.19.255.255", false),
        ("203.0.113.2", true),
        ("223.255.255.255", true),
        ("224.0.0.1", false),
        ("240.0.0.1", false),
        ("255.255.255.255", false),
    ] {
        assert_eq!(is_public(ip.parse().unwrap()), expected, "{ip}");
    }
}
