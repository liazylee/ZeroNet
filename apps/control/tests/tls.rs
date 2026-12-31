//! Who gets to hear a request, and what a client that only costs time can take from others.

mod common;

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use common::{
    TestDevice, TestFolder, TestServer,
    client::{News, connect},
    limits,
};
use meshnet_control::connections::Limits;
use meshnet_control_domain::{ClientTls, Join};
use meshnet_storage::Settings;
use meshnet_tls::{Acceptor, Certificate, Stream};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::{sleep, timeout},
};

fn start(name: &str, limits: Limits) -> TestServer {
    TestServer::start_as(name, "10.77.0.0/24", &Settings::default(), limits, true)
}

fn pinned(certificate: &Certificate) -> ClientTls {
    ClientTls::Pinned(vec![certificate.fingerprint()])
}

/// Somebody at another address than the server's, who keeps everything that can be read.
async fn listen_in(acceptor: Acceptor) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let heard = Arc::<Mutex<Vec<String>>>::default();
    let log = Arc::clone(&heard);
    tokio::spawn(async move {
        loop {
            let (tcp, _) = listener.accept().await.unwrap();
            let text = match acceptor.accept(tcp).await {
                Err(_) => "handshake refused".into(),
                Ok(mut stream) => {
                    let mut bytes = [0; 1000];
                    let length = stream.read(&mut bytes).await.unwrap_or(0);
                    String::from_utf8_lossy(&bytes[..length]).into_owned()
                }
            };
            log.lock().unwrap().push(text);
        }
    });
    (address, heard)
}

/// Waits for the other side to hang up, and returns what it said before. Fails if that takes
/// longer than any limit in these tests.
async fn until_closed(stream: &mut (impl AsyncReadExt + Unpin)) -> String {
    let mut said = Vec::new();
    let end = timeout(Duration::from_secs(10), stream.read_to_end(&mut said)).await;
    let _ = end.expect("the server should hang up"); // politely or not
    String::from_utf8_lossy(&said).into_owned()
}

async fn eventually(what: &str, mut condition: impl AsyncFnMut() -> bool) {
    let waiting = async {
        while !condition().await {
            sleep(Duration::from_millis(10)).await;
        }
    };
    let done = timeout(Duration::from_secs(10), waiting).await;
    done.unwrap_or_else(|_| panic!("never happened: {what}"));
}

#[tokio::test]
async fn a_device_joins_and_follows_the_network_through_tls() {
    let server = start("tls-join", limits());
    assert!(server.join.to_string().starts_with("https://127.0.0.1:"));
    let (a, mut b) = (server.join("a").await, server.join("b").await);
    let held = b.snapshot().await.position();
    let news = b.wait_for_news(held);
    server.allow(&a, &b, "tcp/443").await;
    let News::Snapshot(snapshot, _) = news.await.unwrap() else {
        panic!("no snapshot");
    };
    assert_eq!((snapshot.peers.len(), snapshot.rules.len()), (1, 1));
}

/// Not even who asks. The admin's token goes the same way, so this is about it as well.
#[tokio::test]
async fn an_impostor_with_another_certificate_hears_nothing() {
    let server = start("tls-genuine", limits());
    let folder = TestFolder::new("tls-impostor");
    let impostor = Certificate::make(&folder.0).unwrap();
    let (address, heard) = listen_in(Acceptor::tls(&impostor)).await;

    let mut device = TestDevice::new(&Join {
        address: address.clone(),
        ..server.join.clone()
    });
    let error = device.client.register("a").await.unwrap_err().to_string();
    assert!(error.contains("not in `tls`"), "{error}");
    // Nor if a public authority was expected.
    device.client.server.tls = ClientTls::PublicCa;
    assert!(device.client.register("a").await.is_err());
    eventually("two attempts", async || heard.lock().unwrap().len() == 2).await;
    assert_eq!(*heard.lock().unwrap(), ["handshake refused"; 2]);

    // The listener does work: a device that expects this certificate speaks to it.
    device.client.server.tls = pinned(&impostor);
    assert!(device.client.register("a").await.is_err());
    let heard = heard.lock().unwrap().last().unwrap().clone();
    assert!(heard.starts_with("POST /v1/device/register"), "{heard}");
}

/// Nobody falls back to an open connection by themselves, neither device nor server.
#[tokio::test]
async fn both_sides_must_agree_about_tls() {
    let folder = TestFolder::new("tls-agree");
    let certificate = Certificate::make(&folder.0).unwrap();
    let plain = TestServer::start("tls-plain", "10.77.0.0/24");
    let mut device = plain.join("a").await;
    device.client.server.tls = pinned(&certificate);
    assert!(device.client.news(None).await.is_err());

    let protected = start("tls-protected", limits());
    let mut device = protected.join("a").await;
    device.snapshot().await;
    device.client.server.tls = ClientTls::None;
    assert!(device.client.news(None).await.is_err());
}

/// Each stops at another place: before TLS, inside it, before the request, in its head, and
/// in its body. The last one sends a letter now and then.
#[tokio::test]
async fn whoever_does_not_go_on_is_thrown_out() {
    const PATIENCE: Duration = Duration::from_millis(500);
    let limits = Limits {
        connections: 6,
        patience: PATIENCE,
        ..limits()
    };
    let server = start("tls-slow", limits);
    let head = "POST /v1/device/register HTTP/1.1\r\nhost: x\r\n";
    let began = Instant::now();

    let mut slow: Vec<Stream> = Vec::new();
    for bytes in [&b""[..], b"\x16\x03\x01\x02\x00\x01"] {
        let mut tcp = TcpStream::connect(&server.join.address).await.unwrap();
        tcp.write_all(bytes).await.unwrap();
        slow.push(Box::new(tcp));
    }
    for text in ["", head, &format!("{head}content-length: 100\r\n\r\n{{")] {
        let mut stream = connect(&server.join).await.unwrap();
        stream.write_all(text.as_bytes()).await.unwrap();
        slow.push(stream);
    }
    let mut dripping = connect(&server.join).await.unwrap();
    // All places are taken, so the next one is sent away at once, and not kept waiting.
    assert!(connect(&server.join).await.is_err());
    assert!(began.elapsed() < PATIENCE, "too slow to say anything");
    let drip = tokio::spawn(async move {
        while dripping.write_all(b"G").await.is_ok() && dripping.flush().await.is_ok() {
            sleep(PATIENCE / 10).await;
        }
    });

    let mut said = Vec::new();
    for stream in &mut slow {
        said.push(until_closed(stream).await);
    }
    timeout(Duration::from_secs(10), drip)
        .await
        .expect("whoever drips should be thrown out as well")
        .unwrap();
    assert!(began.elapsed() < PATIENCE * 6, "{:?}", began.elapsed());
    // Only a request that we understood so far gets an answer.
    assert!(
        said[..4].iter().all(|said| !said.contains("200 OK")),
        "{said:?}"
    );
    assert!(
        said[4].contains("408") && said[4].contains("too_slow"),
        "{said:?}"
    );
    server.join("a").await.snapshot().await;
}

/// The question of a member stays open much longer than anybody may be silent. It ends when
/// the member goes away, and the place is free again.
#[tokio::test]
async fn an_open_question_keeps_its_place_until_the_device_is_gone() {
    let limits = Limits {
        connections: 3,
        patience: Duration::from_millis(300),
        question: Duration::from_secs(60),
    };
    let server = start("tls-place", limits);
    let mut questions = Vec::new();
    for name in ["a", "b", "c"] {
        let mut device = server.join(name).await;
        let held = device.snapshot().await.position();
        // The next one joins meanwhile, and that is no news for this one: they share no rule.
        questions.push((device, held));
    }
    let newest = questions[2].1;
    let questions: Vec<_> = questions
        .iter()
        .map(|(device, _)| device.wait_for_news(newest))
        .collect();
    sleep(limits.patience * 3).await;
    assert!(questions.iter().all(|question| !question.is_finished()));
    assert!(connect(&server.join).await.is_err(), "all places are taken");

    questions[0].abort();
    eventually("a free place", async || connect(&server.join).await.is_ok()).await;
    assert!(!questions[1].is_finished() && !questions[2].is_finished());
}

/// Everybody at once could fill the memory with requests that never end.
#[tokio::test]
async fn a_request_with_an_endless_head_is_refused_at_once() {
    let server = start("tls-head", limits());
    let mut stream = connect(&server.join).await.unwrap();
    let began = Instant::now();
    let head = format!("GET / HTTP/1.1\r\nhost: x\r\nx: {}", "x".repeat(40_000));
    let _ = stream.write_all(head.as_bytes()).await; // it may hang up in the middle
    until_closed(&mut stream).await;
    assert!(began.elapsed() < limits().patience / 2, "it wants more");
}

/// So the longest time for a connection can be calculated.
#[tokio::test]
async fn a_connection_carries_one_request() {
    let server = start("tls-one", limits());
    let mut stream = connect(&server.join).await.unwrap();
    let request = "GET /v1/device/snapshot HTTP/1.1\r\nhost: x\r\n\r\n";
    stream
        .write_all(request.repeat(3).as_bytes())
        .await
        .unwrap();
    let said = until_closed(&mut stream).await;
    assert_eq!(said.matches("HTTP/1.1 ").count(), 1, "{said}");
}
