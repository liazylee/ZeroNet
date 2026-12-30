//! The relay behind TLS: who gets to see a login, and who does not.

mod common;

use std::{
    fs,
    net::SocketAddr,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use common::*;
use meshnet_connectivity::{
    ClientTls, Endpoint, EndpointConfig, Fingerprint, Identity, PathConfig, PathStatus, ProbeKey,
    RelayConfig, RelayProblem,
};
use meshnet_relay::{Config, Relay};
use meshnet_tls::{
    Acceptor, CERTIFICATE_FILE, Certificate, ConnectError, Connector, KEY_FILE, Stream,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{mpsc, watch},
    time::{sleep, timeout},
};

/// The real client, as the agent uses it, with somebody to look for.
async fn device(
    relay: impl ToString,
    identity: &Identity,
    tls: ClientTls,
) -> (Endpoint, watch::Receiver<PathStatus>) {
    let endpoint = Endpoint::bind(EndpointConfig {
        bind: "127.0.0.1:0".parse().unwrap(),
        identity: identity.clone(),
        stun_server: None,
        relay: Some(RelayConfig {
            address: relay.to_string(),
            name: NAME.into(),
            tls,
        }),
        path: PathConfig::default(),
        exclude: Vec::new(),
    })
    .await
    .unwrap();
    let somebody = Identity::generate().id();
    let key = ProbeKey::from_bytes([1; 32]);
    let status = endpoint.add_peer(somebody, key).await.unwrap();
    (endpoint, status)
}

fn pinned(certificate: &Certificate) -> ClientTls {
    ClientTls::Pinned(vec![certificate.fingerprint()])
}

async fn problem_of(device: &Endpoint) -> String {
    eventually("a problem", || device.relay_problem().is_some()).await;
    device.relay_problem().unwrap().to_string()
}

/// Accepts connections and keeps everything that can be read in them.
async fn listen_in(acceptor: Acceptor) -> (SocketAddr, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let heard = Arc::<Mutex<Vec<String>>>::default();
    let log = Arc::clone(&heard);
    tokio::spawn(async move {
        loop {
            let (tcp, _) = listener.accept().await.unwrap();
            let text = match acceptor.accept(tcp).await {
                Err(_) => "handshake refused".into(),
                Ok(mut stream) => {
                    let mut bytes = [0; 1000];
                    let read = timeout(Duration::from_secs(2), stream.read(&mut bytes)).await;
                    let length = read.map_or(0, |read| read.unwrap_or(0));
                    String::from_utf8_lossy(&bytes[..length]).into_owned()
                }
            };
            log.lock().unwrap().push(text);
        }
    });
    (address, heard)
}

#[tokio::test]
async fn an_impostor_with_another_certificate_hears_nothing() {
    let (genuine, impostors) = (Folder::new("genuine"), Folder::new("impostor"));
    let genuine = Certificate::make(&genuine).unwrap();
    let impostor = Certificate::make(&impostors).unwrap();
    let (address, heard) = listen_in(Acceptor::tls(&impostor)).await;
    let [alice] = people();

    let (device_1, status) = device(address, &alice, pinned(&genuine)).await;
    let problem = problem_of(&device_1).await;
    assert!(problem.contains("not in `tls`"), "{problem}");
    // It tries again, and that ends the same way.
    eventually("two attempts", || heard.lock().unwrap().len() >= 2).await;
    assert!(
        heard
            .lock()
            .unwrap()
            .iter()
            .all(|h| h == "handshake refused")
    );
    assert!(!status.borrow().relay_connected);
    drop(device_1);

    // The listener does work: a device that expects *this* certificate speaks to it.
    heard.lock().unwrap().clear();
    let (_device_2, _) = device(address, &alice, pinned(&impostor)).await;
    eventually("it speaks", || {
        let heard = heard.lock().unwrap();
        heard.iter().any(|heard| heard.starts_with("GET / HTTP"))
    })
    .await;
}

#[tokio::test]
async fn a_device_that_expects_tls_tells_a_plain_relay_nothing() {
    let folder = Folder::new("plain");
    let certificate = Certificate::make(&folder).unwrap();
    let [alice, bob] = people();
    let pairs = vec![(alice.id(), bob.id())];

    let (relay, address) = start(Config::new(NAME, pairs), Acceptor::plain()).await;
    for tls in [pinned(&certificate), ClientTls::PublicCa] {
        let refused = relay.refused_logins();
        let (device, _) = device(address, &alice, tls).await;
        let problem = problem_of(&device).await;
        assert!(problem.contains("runs without TLS"), "{problem}");
        eventually("refusal", || relay.refused_logins() > refused).await;
        assert_eq!(relay.connected(), 0);
    }

    // What such a relay, or anybody else, gets to see: not even a web request.
    let (address, heard) = listen_in(Acceptor::plain()).await;
    let _device = device(address, &alice, pinned(&certificate)).await;
    eventually("an attempt", || !heard.lock().unwrap().is_empty()).await;
    let heard = heard.lock().unwrap()[0].clone();
    assert!(heard.starts_with('\u{16}'), "a TLS greeting: {heard:?}");
    assert!(!heard.contains("HTTP") && !heard.contains("GET"));
}

#[tokio::test]
async fn a_device_without_tls_gets_nowhere_at_a_relay_with_tls() {
    let folder = Folder::new("with-tls");
    let certificate = Certificate::make(&folder).unwrap();
    let [alice, bob] = people();
    let config = Config::new(NAME, vec![(alice.id(), bob.id())]);
    let (relay, address) = start(config, Acceptor::tls(&certificate)).await;

    assert!(login(address, &alice, NAME).await.is_none());
    let (device, _) = device(address, &alice, ClientTls::None).await;
    let problem = problem_of(&device).await;
    assert!(problem.contains("without TLS"), "{problem}");
    assert_eq!(relay.connected(), 0);
}

/// Otherwise one relay that hangs would keep a device waiting for ever.
#[tokio::test]
async fn a_device_gives_up_on_a_relay_that_says_nothing_and_tries_again() {
    let folder = Folder::new("mute");
    let certificate = Certificate::make(&folder).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let [alice] = people();
    let address = listener.local_addr().unwrap();
    let (device, _) = device(address, &alice, pinned(&certificate)).await;

    let (_first, _) = within("an attempt", listener.accept()).await.unwrap();
    let (_second, _) = within("another attempt", listener.accept()).await.unwrap();
    let problem = device.relay_problem().unwrap();
    assert!(matches!(problem, RelayProblem::Silent), "{problem}");
}

fn copy(from: &Path, to: &Path, file: &str) {
    fs::write(to.join(file), fs::read(from.join(file)).unwrap()).unwrap();
}

/// Other lines may come first: files are not written in one moment.
async fn until_said(said: &mut mpsc::UnboundedReceiver<String>, text: &str) {
    let found = async { while !said.recv().await.unwrap().contains(text) {} };
    within(text, found).await;
}

#[tokio::test]
async fn the_certificate_is_replaced_without_dropping_anyone() {
    let (folder, prepared) = (Folder::new("in-use"), Folder::new("prepared"));
    let certificate = Certificate::load_or_make(&folder).unwrap();
    let old = certificate.fingerprint();
    let new = Certificate::make(&prepared).unwrap().fingerprint();
    let connector = |pins: &[Fingerprint]| Connector::new(&ClientTls::Pinned(pins.to_vec()));
    let (only_old, both, only_new) = (connector(&[old]), connector(&[old, new]), connector(&[new]));

    let (say, mut said) = mpsc::unbounded_channel();
    let acceptor = Acceptor::tls(&certificate);
    tokio::spawn(async move {
        let say = |line| drop(say.send(line));
        certificate.watch(Duration::from_millis(20), say).await;
    });
    let [alice, bob, carol] = people();
    let pairs = vec![(alice.id(), bob.id()), (alice.id(), carol.id())];
    let (_, address) = start(Config::new(NAME, pairs), acceptor).await;
    let mut a = login_tls(address, &only_old, &alice).await.unwrap();
    let mut b = login_tls(address, &both, &bob).await.unwrap();

    // Only one of the two files, then rubbish: refused, and the old one stays.
    copy(&prepared, &folder, CERTIFICATE_FILE);
    until_said(&mut said, "do not belong together").await;
    fs::write(folder.join(CERTIFICATE_FILE), "rubbish").unwrap();
    until_said(&mut said, "not used, the old one stays").await;
    assert!(login_tls(address, &only_new, &carol).await.is_err());
    login_tls(address, &only_old, &carol).await.unwrap();

    copy(&prepared, &folder, KEY_FILE);
    copy(&prepared, &folder, CERTIFICATE_FILE);
    until_said(&mut said, &new.to_string()).await;

    // Both connections from before still work.
    send(&mut a, &bob, b"still here?").await;
    assert_eq!(
        receive(&mut b).await,
        Some((alice.id(), b"still here?".to_vec()))
    );
    send(&mut b, &alice, b"yes").await;
    assert_eq!(receive(&mut a).await, Some((bob.id(), b"yes".to_vec())));

    // New ones get the new certificate. Having been here before does not help.
    let refused = login_tls(address, &only_old, &carol).await.err().unwrap();
    assert!(matches!(refused, ConnectError::UnknownCertificate));
    login_tls(address, &only_new, &carol).await.unwrap();
    // Whoever knows both was never locked out.
    login_tls(address, &both, &bob).await.unwrap();
}

#[tokio::test]
async fn silent_clients_block_nobody_and_lose_their_slot() {
    let folder = Folder::new("silent");
    let certificate = Certificate::make(&folder).unwrap();
    let [alice, bob, carol] = people();
    let mut config = Config::new(NAME, vec![(alice.id(), bob.id()), (alice.id(), carol.id())]);
    config.max_connections = 4;
    let (relay, address) = start(config, Acceptor::tls(&certificate)).await;
    let connector = Connector::new(&pinned(&certificate));

    // One says nothing at all, one stops in the middle of the TLS greeting, and one
    // completes TLS and then says nothing.
    let begin = Instant::now();
    let mut silent = TcpStream::connect(address).await.unwrap();
    let mut halfway = TcpStream::connect(address).await.unwrap();
    halfway.write_all(&[0x16, 3, 1, 2, 0, 1]).await.unwrap();
    let tcp = TcpStream::connect(address).await.unwrap();
    let mut idle = connector.connect("127.0.0.1", tcp).await.unwrap();

    let _a = login_tls(address, &connector, &alice).await.unwrap();
    assert!(
        begin.elapsed() < Duration::from_secs(2),
        "Alice had to wait"
    );
    // All four slots are taken now.
    let tcp = TcpStream::connect(address).await.unwrap();
    assert!(connector.connect("127.0.0.1", tcp).await.is_err());

    let mut byte = [0];
    let hung_up = async {
        // Whether it ends politely or not, it ends.
        let _ = silent.read(&mut byte).await;
        let _ = halfway.read(&mut byte).await;
        let _ = idle.read(&mut byte).await;
    };
    within("the relay hangs up", hung_up).await;
    let held = begin.elapsed();
    assert!(
        (4.5..6.5).contains(&held.as_secs_f64()),
        "the limit is 5 s, but it took {held:?}"
    );
    eventually("refusals", || relay.refused_logins() == 3).await;
    let _b = login_tls(address, &connector, &bob).await.unwrap();
    let _c = login_tls(address, &connector, &carol).await.unwrap();
    sleep(Duration::from_millis(50)).await;
    assert_eq!(relay.connected(), 3);
}

/// The forms of an address that a config accepts.
#[tokio::test]
async fn a_pinned_relay_is_reached_by_name_and_ipv6_too() {
    let folder = Folder::new("forms");
    let certificate = Certificate::make(&folder).unwrap();
    let [alice, bob] = people();
    for (bind, host) in [("127.0.0.1:0", "localhost"), ("[::1]:0", "[::1]")] {
        let listener = TcpListener::bind(bind).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let relay = Relay::new(Config::new(NAME, vec![(alice.id(), bob.id())]));
        let (server, acceptor) = (relay.clone(), Acceptor::tls(&certificate));
        tokio::spawn(async move { server.serve(listener, acceptor).await });
        let address = format!("{host}:{port}");
        let (device, _) = device(address, &alice, pinned(&certificate)).await;
        eventually(host, || relay.connected() == 1).await;
        assert!(device.relay_problem().is_none());
    }
}

/// Not only silence: a byte now and then must not extend the limit either.
#[tokio::test]
async fn clients_that_send_very_slowly_lose_their_slot_too() {
    let folder = Folder::new("slow");
    let certificate = Certificate::make(&folder).unwrap();
    let [alice, bob] = people();
    let config = Config::new(NAME, vec![(alice.id(), bob.id())]);
    let (relay, address) = start(config, Acceptor::tls(&certificate)).await;
    let connector = Connector::new(&pinned(&certificate));

    /// Sends `drop` ten times a second until the other end hangs up.
    async fn drip(mut stream: Stream, drop: &[u8]) {
        let mut answer = [0];
        while stream.write_all(drop).await.is_ok() && stream.flush().await.is_ok() {
            let answer = timeout(Duration::from_millis(100), stream.read(&mut answer)).await;
            if matches!(answer, Ok(Ok(0) | Err(_))) {
                break;
            }
        }
    }
    let begin = Instant::now();
    let connect = async || TcpStream::connect(address).await.unwrap();
    let mut greeting = connect().await;
    // The start of a TLS greeting that promises 512 bytes.
    greeting.write_all(&[0x16, 3, 1, 2, 0]).await.unwrap();
    let request = connector.connect("127.0.0.1", connect().await).await;
    let mut request = request.unwrap();
    request.write_all(b"GET / HTTP/1.1\r\n").await.unwrap();
    let both = async { tokio::join!(drip(Box::new(greeting), &[0]), drip(request, b"X: y\r\n")) };
    within("the relay hangs up", both).await;
    let held = begin.elapsed();
    assert!(
        held < Duration::from_secs(7),
        "they held a slot for {held:?}"
    );
    eventually("refusals", || relay.refused_logins() == 2).await;
}

/// The files are replaced again and again while many devices connect. One that knows
/// both certificates is never refused, so it never gets to see a mixed pair.
#[tokio::test(flavor = "multi_thread")]
async fn changing_certificates_under_load_refuses_nobody() {
    let (folder, first, second) = (Folder::new("live"), Folder::new("one"), Folder::new("two"));
    let certificate = Certificate::make(&folder).unwrap();
    let pairs = [&first, &second].map(|f| (f, Certificate::make(f).unwrap().fingerprint()));
    let pins = [certificate.fingerprint(), pairs[0].1, pairs[1].1];
    let acceptor = Acceptor::tls(&certificate);
    let (say, mut said) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let say = |line| drop(say.send(line));
        certificate.watch(Duration::from_millis(10), say).await;
    });
    let [alice, bob] = people();
    let (_, address) = start(Config::new(NAME, vec![(alice.id(), bob.id())]), acceptor).await;

    let connector = Connector::new(&ClientTls::Pinned(pins.to_vec()));
    let visits = Arc::new(AtomicUsize::new(0));
    let visitors: Vec<_> = (0..16)
        .map(|_| {
            let (connector, visits) = (connector.clone(), Arc::clone(&visits));
            tokio::spawn(async move {
                loop {
                    let tcp = TcpStream::connect(address).await.unwrap();
                    connector.connect("127.0.0.1", tcp).await.expect("refused");
                    visits.fetch_add(1, Relaxed);
                }
            })
        })
        .collect();
    for (from, fingerprint) in pairs.iter().cycle().take(12) {
        let before = visits.load(Relaxed);
        copy(from, &folder, KEY_FILE);
        copy(from, &folder, CERTIFICATE_FILE);
        until_said(&mut said, &fingerprint.to_string()).await;
        eventually("more visits", || visits.load(Relaxed) > before + 16).await;
    }
    for visitor in visitors {
        assert!(!visitor.is_finished(), "a device was refused");
        visitor.abort();
    }
}
