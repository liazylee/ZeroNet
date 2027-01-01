//! Whole agents in one process: the real loop, engine and path finder, joined
//! over real UDP on this computer. Only the virtual cards are pretend.

#[path = "../../../crates/engine/tests/common/mod.rs"]
mod common;

use std::{
    fs, io,
    net::SocketAddr,
    path::PathBuf,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use common::{Device, Rule};
use meshnet_agent::{
    agent::{Failure, IfRefused, Parts, run_while},
    card::Card,
    config_file::{Reload, watch},
    lans::Found,
    report::Totals,
    status::{Publisher, Sources},
};
use meshnet_connectivity::{Endpoint, EndpointConfig, PathConfig};
use meshnet_engine::{Config, Engine};
use meshnet_telemetry::{Clash, Document, Overlap, Path, Session, Status};
use tokio::{
    sync::{Mutex, mpsc, oneshot, watch as latest},
    task::JoinHandle,
    time::timeout,
};

const PATIENCE: Duration = Duration::from_secs(10);

/// The test plays the operating system on the other side of this card.
struct FakeCard {
    outgoing: Mutex<mpsc::Receiver<Vec<u8>>>,
    incoming: mpsc::Sender<Vec<u8>>,
}

impl Card for FakeCard {
    async fn recv(&self, buffer: &mut [u8]) -> io::Result<usize> {
        let packet = self.outgoing.lock().await.recv().await;
        let packet = packet.ok_or(io::Error::other("unplugged"))?;
        buffer[..packet.len()].copy_from_slice(&packet);
        Ok(packet.len())
    }

    fn try_send(&self, packet: &[u8]) -> io::Result<()> {
        self.incoming
            .try_send(packet.to_vec())
            .map_err(|_| io::ErrorKind::WouldBlock.into())
    }
}

/// A device with its network connection open, but nothing running yet. Its
/// address can now go into the other devices' configs.
struct Ready {
    device: Device,
    endpoint: Endpoint,
    if_refused: IfRefused,
}

impl Ready {
    async fn new(name: &'static str, id: u8) -> Self {
        let device = Device::new(name, id);
        let endpoint = Endpoint::bind(EndpointConfig {
            bind: "127.0.0.1:0".parse().unwrap(),
            identity: device.path.clone(),
            stun_server: None,
            relay: None,
            path: PathConfig {
                fast_interval: Duration::from_millis(40),
                ..PathConfig::default()
            },
            exclude: Vec::new(),
        });
        let endpoint = endpoint.await.unwrap();
        Self {
            device,
            endpoint,
            if_refused: IfRefused::KeepOld,
        }
    }

    fn known(&self) -> Known {
        (self.device.clone(), self.endpoint.local_address())
    }

    fn start(self, config: &str) -> Running {
        self.start_with_room(config, 100)
    }

    /// `room`: how many packets the operating system takes before it is full.
    fn start_with_room(self, config: &str, room: usize) -> Running {
        self.start_while(config, room, || true)
    }

    fn start_while(
        self,
        config: &str,
        room: usize,
        valid: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Running {
        let Self {
            device,
            endpoint,
            if_refused,
        } = self;
        let (engine, first_peers) = Engine::new(
            config.parse().unwrap(),
            device.tunnel.clone(),
            device.path_id(),
            Instant::now(),
        )
        .unwrap();
        let (to_agent, outgoing) = mpsc::channel(100);
        let (incoming, from_agent) = mpsc::channel(room);
        let (reloads, reload_queue) = mpsc::channel(1);
        let (stop, stopped) = oneshot::channel::<()>();
        let (tell, new_configs) = std::sync::mpsc::channel();
        let (say, lines) = mpsc::unbounded_channel();
        let address = endpoint.local_address();
        let card = Arc::new(FakeCard {
            outgoing: Mutex::new(outgoing),
            incoming,
        });
        let card_in_use = Arc::downgrade(&card);
        let (networks, found) = latest::channel(Found::default());
        let (publisher, status) = Publisher::new(Sources {
            started: Instant::now(),
            listening: address,
            public_address: endpoint.public_address(),
            offered_addresses: endpoint.offered_addresses(),
            port_mapping: latest::channel(None).1,
            networks: found,
        });
        let parts = Parts {
            card,
            engine,
            first_peers,
            endpoint,
            reloads: reload_queue,
            if_refused,
            config_changed: Box::new(move |config| drop(tell.send(config.clone()))),
            status: publisher,
        };
        let say = move |line| drop(say.send(line));
        let stop_here = async move { drop(stopped.await) };
        let task = tokio::spawn(run_while(parts, say, stop_here, valid));
        Running {
            device,
            address,
            to_agent,
            from_agent,
            reloads,
            new_configs,
            lines,
            stop,
            task,
            card_in_use,
            networks,
            status,
        }
    }
}

struct Running {
    device: Device,
    address: SocketAddr,
    to_agent: mpsc::Sender<Vec<u8>>,
    from_agent: mpsc::Receiver<Vec<u8>>,
    reloads: mpsc::Sender<Reload>,
    /// What the part that installs routes hears.
    new_configs: std::sync::mpsc::Receiver<Config>,
    lines: mpsc::UnboundedReceiver<String>,
    stop: oneshot::Sender<()>,
    task: JoinHandle<(Totals, Result<(), Failure>)>,
    card_in_use: Weak<FakeCard>,
    networks: latest::Sender<Found>,
    status: latest::Receiver<Option<Document>>,
}

impl Running {
    async fn send(&self, packet: &[u8]) {
        self.to_agent.send(packet.to_vec()).await.unwrap();
    }

    async fn next(&mut self) -> Vec<u8> {
        timeout(PATIENCE, self.from_agent.recv())
            .await
            .expect("no packet arrived")
            .unwrap()
    }

    /// Waits for a line that contains `text`.
    async fn says(&mut self, text: &str) {
        let mut heard = Vec::new();
        let search = async {
            while let Some(line) = self.lines.recv().await {
                if line.contains(text) {
                    return;
                }
                heard.push(line);
            }
        };
        let found = timeout(PATIENCE, search).await;
        assert!(found.is_ok(), "never said {text:?}, only {heard:?}");
    }

    /// Waits until the agent says something about itself that fits.
    async fn status(&mut self, fits: impl Fn(&Status) -> bool) -> Status {
        let read =
            |document: &Option<Document>| Status::from_json(document.as_ref()?).ok().filter(&fits);
        let search = async {
            let document = self.status.wait_for(|text| read(text).is_some()).await;
            read(&document.unwrap()).unwrap()
        };
        match timeout(PATIENCE, search).await {
            Ok(status) => status,
            Err(_) => panic!("never fitted: {}", self.status.borrow().as_ref().unwrap()),
        }
    }

    async fn stop(self) -> Totals {
        self.stop.send(()).unwrap();
        let (totals, result) = timeout(PATIENCE, self.task).await.unwrap().unwrap();
        result.unwrap();
        totals
    }
}

/// Packets and reloads take different roads into the loop. This lets the packets
/// just sent arrive before the reload that follows.
async fn settle() {
    tokio::time::sleep(Duration::from_millis(200)).await;
}

type Known = (Device, SocketAddr);

/// The config of `me`, with a fixed address for each peer.
fn config(me: &Device, peers: &[&Known], rules: &[Rule]) -> String {
    let devices: Vec<_> = peers.iter().map(|(device, _)| device).collect();
    let mut text = me.config_text(&devices, rules);
    for (device, address) in peers {
        let own = format!("address = \"{}\"\n", device.ip);
        text = text.replace(&own, &format!("{own}static_addresses = [\"{address}\"]\n"));
    }
    text
}

fn ip_packet(protocol: u8, from: &Device, to: &Device, body: &[u8]) -> Vec<u8> {
    let mut packet = vec![
        0x45,
        0,
        0,
        20 + body.len() as u8,
        0,
        0,
        0,
        0,
        64,
        protocol,
        0,
        0,
    ];
    packet.extend(from.ip.octets());
    packet.extend(to.ip.octets());
    packet.extend(body);
    packet
}

fn ping(from: &Device, to: &Device, number: u8) -> Vec<u8> {
    ip_packet(1, from, to, &[8, 0, 0, 0, 0, 1, 0, number])
}

fn pong(from: &Device, to: &Device, number: u8) -> Vec<u8> {
    ip_packet(1, from, to, &[0, 0, 0, 0, 0, 1, 0, number])
}

fn tcp(from: &Device, to: &Device, port: u8) -> Vec<u8> {
    let mut body = [0; 20];
    body[..4].copy_from_slice(&[200, 1, 0, port]);
    ip_packet(6, from, to, &body)
}

const RULES: &[Rule] = &[("a", "b", "ping"), ("a", "b", "tcp/80")];

/// Two agents that know each other and have a session.
async fn pair(a_rules: &[Rule<'_>], b_rules: &[Rule<'_>]) -> (Running, Running) {
    let (a, b) = (Ready::new("a", 1).await, Ready::new("b", 2).await);
    let a_config = config(&a.device, &[&b.known()], a_rules);
    let b_config = config(&b.device, &[&a.known()], b_rules);
    let (mut a, mut b) = (a.start(&a_config), b.start(&b_config));
    a.says("b: encrypted session ready").await;
    b.says("a: encrypted session ready").await;
    (a, b)
}

#[tokio::test]
async fn traffic_crosses_and_the_receiver_refuses_what_it_did_not_allow() {
    let greedy = [RULES, &[("a", "b", "tcp")]].concat();
    let (mut a, mut b) = pair(&greedy, RULES).await;
    let (ad, bd) = (a.device.clone(), b.device.clone());

    a.send(&ping(&ad, &bd, 1)).await;
    assert_eq!(b.next().await, ping(&ad, &bd, 1));
    b.send(&pong(&bd, &ad, 1)).await;
    assert_eq!(a.next().await, pong(&bd, &ad, 1));

    // Only a's own config allows port 22, and b may start nothing.
    a.send(&tcp(&ad, &bd, 22)).await;
    b.send(&ping(&bd, &ad, 2)).await;
    a.send(&tcp(&ad, &bd, 80)).await;
    assert_eq!(b.next().await, tcp(&ad, &bd, 80), "22 never got out");
    b.send(&tcp(&bd, &ad, 9)).await;

    let (a, b) = (a.stop().await, b.stop().await);
    assert_eq!((a.engine.outgoing.passed, a.engine.incoming.passed), (3, 1));
    assert_eq!((b.engine.outgoing.passed, b.engine.incoming.passed), (1, 2));
    assert_eq!(b.engine.incoming.denied.service_not_allowed, 1);
    assert!(b.engine.outgoing.denied.no_rule_for_destination >= 1);
    assert!(
        b.to_string()
            .contains("in: 2 passed, 1 refused by the rules")
    );
}

/// The next look at the clock can be a while away. A packet does not get through until then.
#[tokio::test]
async fn no_packet_passes_after_the_lease() {
    for (sender_ends, receiver_ends) in [(true, false), (false, true)] {
        let (a, b) = (Ready::new("a", 1).await, Ready::new("b", 2).await);
        let a_config = config(&a.device, &[&b.known()], RULES);
        let b_config = config(&b.device, &[&a.known()], RULES);
        let (leases, flags): (Vec<_>, Vec<_>) = (0..2)
            .map(|_| {
                let lease = Arc::new(AtomicBool::new(true));
                (Arc::clone(&lease), move || lease.load(Relaxed))
            })
            .unzip();
        let mut flags = flags.into_iter();
        let mut a = a.start_while(&a_config, 100, flags.next().unwrap());
        let mut b = b.start_while(&b_config, 100, flags.next().unwrap());
        a.says("b: encrypted session ready").await;
        b.says("a: encrypted session ready").await;
        let (ad, bd) = (a.device.clone(), b.device.clone());
        a.send(&ping(&ad, &bd, 1)).await;
        assert_eq!(b.next().await, ping(&ad, &bd, 1));

        leases[0].store(!sender_ends, Relaxed);
        leases[1].store(!receiver_ends, Relaxed);
        a.send(&ping(&ad, &bd, 2)).await;
        let ended = if sender_ends { a.task } else { b.task };
        let (_, result) = timeout(PATIENCE, ended).await.unwrap().unwrap();
        assert!(matches!(result, Err(Failure::Expired)));
        settle().await;
        assert!(b.from_agent.try_recv().is_err());
    }
}

#[tokio::test]
async fn a_reload_adds_and_removes_a_peer() {
    let (a, b) = (Ready::new("a", 1).await, Ready::new("b", 2).await);
    let (ad, bd) = (a.device.clone(), b.device.clone());
    let alone = config(&ad, &[], &[]);
    let together = config(&ad, &[&b.known()], RULES);
    let b_config = config(&bd, &[&a.known()], RULES);
    let (mut a, mut b) = (a.start(&alone), b.start(&b_config));

    a.send(&ping(&ad, &bd, 1)).await;
    settle().await;
    a.reloads.send(Ok(together.parse().unwrap())).await.unwrap();
    a.says("config reloaded: peer b added, 2 rules added").await;
    a.says("b: encrypted session ready").await;
    a.send(&ping(&ad, &bd, 2)).await;
    assert_eq!(b.next().await, ping(&ad, &bd, 2));

    a.reloads.send(Ok(alone.parse().unwrap())).await.unwrap();
    a.says("config reloaded: peer b removed, 2 rules removed")
        .await;
    a.send(&ping(&ad, &bd, 3)).await;
    // b still trusts a, but a no longer listens to b.
    b.send(&pong(&bd, &ad, 2)).await;
    settle().await;
    a.reloads.send(Ok(together.parse().unwrap())).await.unwrap();
    a.says("b: encrypted session ready").await;
    a.send(&ping(&ad, &bd, 4)).await;
    assert_eq!(b.next().await, ping(&ad, &bd, 4), "3 never got out");

    let totals = a.stop().await;
    assert_eq!(totals.engine.outgoing.wrong_destination, 2);
    assert_eq!(totals.engine.incoming.passed, 0);
    b.stop().await;
}

/// Through a real file, looked at every few milliseconds.
#[tokio::test]
async fn an_edited_file_takes_access_away_and_a_broken_one_changes_nothing() {
    let (a, mut b) = pair(RULES, RULES).await;
    let (ad, bd) = (a.device.clone(), b.device.clone());
    let file: PathBuf = std::env::temp_dir().join(format!("ag5-{}.toml", std::process::id()));
    let good = config(&bd, &[&(ad.clone(), a.address)], RULES);
    fs::write(&file, &good).unwrap();
    let every = Duration::from_millis(20);
    let watcher = tokio::spawn(watch(file.clone(), good.clone(), every, b.reloads.clone()));

    for (broken, why) in [
        (
            good.replace("\"tcp/80\"", "\"tcp/zero\""),
            "rule 2: \"zero\" is not a port",
        ),
        (
            good.replace("id = 2", "id = 7"),
            "changing this device's id needs a restart",
        ),
        (good[..good.len() - 5].to_owned(), "line "),
    ] {
        fs::write(&file, broken).unwrap();
        b.says(&format!(
            "config not used, the old one stays in force: {why}"
        ))
        .await;
        a.send(&tcp(&ad, &bd, 80)).await;
        assert_eq!(b.next().await, tcp(&ad, &bd, 80));
    }
    fs::remove_file(&file).unwrap();
    b.says("cannot read the file").await;

    // The connection to port 80 is open right now. The ping rule stays.
    fs::write(&file, config(&bd, &[&(ad.clone(), a.address)], &RULES[..1])).unwrap();
    b.says("config reloaded: 1 rule removed").await;
    a.send(&tcp(&ad, &bd, 80)).await;
    a.send(&ping(&ad, &bd, 1)).await;
    assert_eq!(b.next().await, ping(&ad, &bd, 1), "port 80 is closed");

    watcher.abort();
    fs::remove_file(&file).unwrap();
    assert_eq!(b.stop().await.engine.incoming.denied.service_not_allowed, 1);
    a.stop().await;
}

/// The test plays a machine on the LAN behind b, and b's system that forwards to it.
#[tokio::test]
async fn a_machine_behind_a_gateway_can_be_reached_from_one_moment_to_the_next() {
    let (a, b) = (Ready::new("a", 1).await, Ready::new("b", 2).await);
    let ad = a.device.clone();
    let (a_known, b_known) = (a.known(), b.known());
    let b_known_as_gateway = (b_known.0.publishing(&["192.168.10.0/24"]), b_known.1);
    let camera = Device {
        ip: "192.168.10.50".parse().unwrap(),
        ..b.device.clone()
    };
    let rules = [("a", "b", "ping"), ("a", "192.168.10.50", "tcp/80")];
    let before = config(&ad, &[&b_known], &rules[..1]);
    let after = config(&ad, &[&b_known_as_gateway], &rules);
    let b_config = config(&b_known_as_gateway.0, &[&a_known], &rules);
    let (mut a, mut b) = (a.start(&before), b.start(&b_config));
    a.says("b: encrypted session ready").await;

    a.send(&tcp(&ad, &camera, 80)).await;
    settle().await;
    assert!(a.new_configs.try_recv().is_err());
    a.reloads.send(Ok(after.parse().unwrap())).await.unwrap();
    a.says("config reloaded: peer b changed, 1 rule added")
        .await;
    assert_eq!(a.new_configs.try_recv().unwrap(), after.parse().unwrap());
    // Without another "session ready": the one they had goes on.
    a.send(&tcp(&ad, &camera, 80)).await;
    assert_eq!(b.next().await, tcp(&ad, &camera, 80));
    b.send(&ip_packet(6, &camera, &ad, &answer_from_port_80()))
        .await;
    assert_eq!(
        a.next().await,
        ip_packet(6, &camera, &ad, &answer_from_port_80())
    );
    let totals = a.stop().await;
    assert_eq!(totals.engine.outgoing.wrong_destination, 1, "too early");
    b.stop().await;
}

fn answer_from_port_80() -> [u8; 20] {
    let mut body = [0; 20];
    body[..4].copy_from_slice(&[0, 80, 200, 1]);
    body
}

/// The word of a control server may take a right away. If the engine cannot follow, whatever
/// the reason, the old rules must not live on.
#[tokio::test]
async fn where_the_old_config_may_not_stay_a_refused_one_ends_the_agent() {
    for (what, change) in [
        ("cannot be read", None),
        (
            "the network needs a restart",
            Some(("10.77.0.0/24", "10.77.0.0/16")),
        ),
    ] {
        let (mut a, b) = (Ready::new("a", 1).await, Ready::new("b", 2).await);
        a.if_refused = IfRefused::Stop;
        let ad = a.device.clone();
        let old = config(&ad, &[&b.known()], RULES);
        let new = match change {
            Some((from, to)) => Ok(old.replace(from, to).parse().unwrap()),
            None => Err(what.into()),
        };
        let a = a.start(&old);
        let card = a.card_in_use.clone();
        a.reloads.send(new).await.unwrap();
        let (_, result) = timeout(PATIENCE, a.task).await.unwrap().unwrap();
        assert!(
            matches!(result, Err(Failure::Config(_))),
            "{what}: {result:?}"
        );
        assert_eq!(card.strong_count(), 0, "{what}");
        assert!(a.new_configs.try_recv().is_err(), "{what}");
    }
}

#[tokio::test]
async fn a_full_card_drops_and_the_agent_keeps_working() {
    let (a, b) = (Ready::new("a", 1).await, Ready::new("b", 2).await);
    let (ad, bd) = (a.device.clone(), b.device.clone());
    let a_config = config(&ad, &[&b.known()], RULES);
    let b_config = config(&bd, &[&a.known()], RULES);
    let (mut a, mut b) = (a.start(&a_config), b.start_with_room(&b_config, 1));
    a.says("b: encrypted session ready").await;

    for number in 0..20 {
        a.send(&ping(&ad, &bd, number)).await;
    }
    settle().await;
    // Nobody read the card, yet the loop still gets around to everything else.
    b.reloads.send(Err("test".into())).await.unwrap();
    b.says("config not used").await;
    b.send(&pong(&bd, &ad, 0)).await;
    assert_eq!(a.next().await, pong(&bd, &ad, 0));
    assert_eq!(b.next().await, ping(&ad, &bd, 0));
    let totals = b.stop().await;
    assert!(totals.agent.card_full >= 1, "{totals}");
    a.stop().await;
}

#[tokio::test]
async fn stopping_lets_go_of_the_card_and_the_port() {
    let (a, b) = pair(RULES, RULES).await;
    let (card, address) = (a.card_in_use.clone(), a.address);
    assert_eq!(card.strong_count(), 2, "the loop and the reader");
    a.stop().await;
    assert_eq!(card.strong_count(), 0);
    let free = async {
        while std::net::UdpSocket::bind(address).is_err() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    timeout(PATIENCE, free).await.expect("port still in use");

    // A card that dies ends the agent with a reason.
    let card = b.card_in_use.clone();
    drop(b.to_agent);
    let (_, result) = timeout(PATIENCE, b.task).await.unwrap().unwrap();
    let error = result.unwrap_err().to_string();
    assert_eq!(error, "the virtual card stopped working: unplugged");
    assert_eq!(card.strong_count(), 0);
}

#[tokio::test]
async fn the_status_says_what_the_agent_does() {
    let (mut a, mut b) = pair(&[("a", "b", "ping")], RULES).await;
    let (ad, bd) = (a.device.clone(), b.device.clone());
    a.send(&ping(&ad, &bd, 1)).await;
    b.next().await;
    a.send(&tcp(&ad, &bd, 80)).await;

    let status = a
        .status(|status| status.packets.outgoing.refused == 1 && status.peers[0].path.is_some())
        .await;
    assert_eq!(status.device.name, ad.name.into());
    assert_eq!(
        (status.device.address, status.device.listen),
        (ad.ip, a.address)
    );
    assert_eq!(status.packets.outgoing.passed, 1);
    assert_eq!((status.relay, status.clashes), (None, None));
    let [peer] = &status.peers[..] else {
        panic!("{:?}", status.peers)
    };
    assert_eq!((&peer.name, peer.address), (&bd.name.into(), bd.ip));
    assert_eq!(peer.path, Some(Path::Direct { address: b.address }));
    assert!(peer.is_answering() && peer.round_trip_ms.is_some());
    assert!(matches!(peer.session, Session::Ready { .. }));
    assert_eq!((peer.sent.packets, peer.sent.bytes), (1, 28));

    // Trouble from outside the loop shows up as well.
    let clash = Clash {
        network: "10.77.0.0/24".into(),
        interface: None,
        overlap: Overlap::Same,
    };
    a.networks.send_replace(Found {
        clashes: Some(vec![clash.clone()]),
        lans: Vec::new(),
    });
    a.reloads.send(Err("secret detail".into())).await.unwrap();
    let status = a.status(|status| status.agent.config_refused).await;
    assert_eq!(status.clashes, Some(vec![clash]));
    assert!(
        !status.to_json().contains("secret detail"),
        "only in the log"
    );

    let good = config(&ad, &[], &[]).parse().unwrap();
    a.reloads.send(Ok(good)).await.unwrap();
    let status = a.status(|status| status.peers.is_empty()).await;
    assert!(!status.agent.config_refused);
    a.stop().await;
    b.stop().await;
}

/// The document is readable by every user of the computer.
#[tokio::test]
async fn the_status_holds_no_keys() {
    let (mut a, b) = pair(RULES, RULES).await;
    let document = a.status(|status| !status.peers.is_empty()).await.to_json();
    for device in [&a.device, &b.device] {
        for key in [
            device.tunnel.expose_base64().to_string(),
            device.tunnel.public_key().to_string(),
            meshnet_engine::PeerId(device.path.to_bytes()).to_string(),
            device.path_id().to_string(),
        ] {
            assert!(!document.contains(&key), "{document}");
        }
    }
    a.stop().await;
    b.stop().await;
}
