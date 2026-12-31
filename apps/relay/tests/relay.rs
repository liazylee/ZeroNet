//! The relay against real sockets on this machine.

mod common;

use std::{net::SocketAddr, time::Duration};

use common::*;
use futures_util::{SinkExt, StreamExt};
use meshnet_connectivity::{
    ClientTls, Endpoint, EndpointConfig, Identity, PathConfig, ProbeKey, RelayConfig, Route,
    SendError,
    probe::{Kind, Probe},
    relay_protocol::{MAX_FRAME, MAX_PAYLOAD, encode_login},
    stun,
};
use meshnet_relay::{Config, Traffic};
use meshnet_tls::{Acceptor, Certificate, Connector, Stream};
use tokio::{
    io::AsyncWriteExt,
    net::{TcpSocket, TcpStream, UdpSocket},
    time::{sleep, timeout},
};
use tokio_tungstenite::{client_async, tungstenite::Message};

#[tokio::test]
async fn forwards_an_allowed_pair_and_stamps_the_source() {
    let [alice, bob] = people();
    let (relay, address) = start(
        Config::new(NAME, vec![(alice.id(), bob.id())]),
        Acceptor::plain(),
    )
    .await;
    let mut a = login(address, &alice, NAME).await.unwrap();
    let mut b = login(address, &bob, NAME).await.unwrap();

    send(&mut a, &bob, b"hello").await;
    assert_eq!(receive(&mut b).await, Some((alice.id(), b"hello".to_vec())));
    send(&mut b, &alice, b"hi").await;
    assert_eq!(receive(&mut a).await, Some((bob.id(), b"hi".to_vec())));

    assert_eq!(
        relay.traffic(alice.id(), bob.id()),
        Some(Traffic {
            frames: 1,
            bytes: 5,
            dropped: 0
        })
    );
    assert_eq!(
        relay.traffic(bob.id(), alice.id()),
        Some(Traffic {
            frames: 1,
            bytes: 2,
            dropped: 0
        })
    );
}

#[tokio::test]
async fn refuses_a_pair_that_is_not_allowed() {
    let [alice, bob, carol, dave] = people();
    let pairs = vec![(alice.id(), bob.id()), (carol.id(), dave.id())];
    let (relay, address) = start(Config::new(NAME, pairs), Acceptor::plain()).await;
    let mut b = login(address, &bob, NAME).await.unwrap();
    let mut a = login(address, &alice, NAME).await.unwrap();
    let mut c = login(address, &carol, NAME).await.unwrap();

    send(&mut c, &bob, b"let me in").await;
    eventually("refusal", || relay.refused_frames() == 1).await;
    // Bob's first message is Alice's, so Carol's never reached him.
    send(&mut a, &bob, b"hello").await;
    assert_eq!(receive(&mut b).await, Some((alice.id(), b"hello".to_vec())));
}

#[tokio::test]
async fn refuses_identities_that_are_unknown_or_not_proven() {
    let [alice, bob, stranger] = people();
    let (relay, address) = start(
        Config::new(NAME, vec![(alice.id(), bob.id())]),
        Acceptor::plain(),
    )
    .await;

    assert!(login(address, &stranger, NAME).await.is_none(), "unknown");
    assert!(
        login(address, &alice, "other-relay").await.is_none(),
        "signed for another relay"
    );

    // The stranger claims to be Alice, but can only sign as himself.
    let tcp = TcpStream::connect(address).await.unwrap();
    let (mut client, _) = client_async("ws://relay/", tcp).await.unwrap();
    let challenge = client.next().await.unwrap().unwrap().into_data();
    let mut claim = encode_login(&stranger, NAME, challenge.as_ref().try_into().unwrap());
    claim[..32].copy_from_slice(&alice.id().0);
    client.send(Message::binary(claim)).await.unwrap();
    assert!(!matches!(client.next().await, Some(Ok(Message::Binary(_)))));

    eventually("three refusals", || relay.refused_logins() == 3).await;
    assert_eq!(relay.connected(), 0);
}

#[tokio::test]
async fn an_oversized_frame_ends_that_connection_only() {
    let [alice, bob] = people();
    let (relay, address) = start(
        Config::new(NAME, vec![(alice.id(), bob.id())]),
        Acceptor::plain(),
    )
    .await;
    let mut a = login(address, &alice, NAME).await.unwrap();
    let mut b = login(address, &bob, NAME).await.unwrap();

    send(&mut a, &bob, &[7; MAX_PAYLOAD]).await;
    assert_eq!(
        receive(&mut b).await,
        Some((alice.id(), vec![7; MAX_PAYLOAD])),
        "largest allowed"
    );

    let _ = a.send(Message::binary(vec![0; MAX_FRAME + 1])).await;
    eventually("hang up", || relay.connected() == 1).await;
    let mut a = login(address, &alice, NAME).await.unwrap();
    send(&mut a, &bob, b"back").await;
    assert_eq!(receive(&mut b).await, Some((alice.id(), b"back".to_vec())));
}

/// With TLS, which has buffers of its own between the relay and the sleeper.
#[tokio::test]
async fn a_client_that_stops_reading_does_not_slow_others() {
    let folder = Folder::new("sleeper");
    let certificate = Certificate::make(&folder).unwrap();
    let connector = Connector::new(&ClientTls::Pinned(vec![certificate.fingerprint()]));
    let [alice, sleeper, bob] = people();
    let pairs = vec![(alice.id(), sleeper.id()), (alice.id(), bob.id())];
    let (relay, address) = start(Config::new(NAME, pairs), Acceptor::tls(&certificate)).await;
    // A small receive buffer fills quickly.
    let socket = TcpSocket::new_v4().unwrap();
    socket.set_recv_buffer_size(4096).unwrap();
    let tcp = socket.connect(address).await.unwrap();
    let asleep = connector.connect("127.0.0.1", tcp).await.unwrap();
    let _asleep = login_over(asleep, &sleeper, NAME).await.unwrap();
    let mut a = login_tls(address, &connector, &alice).await.unwrap();
    let mut b = login_tls(address, &connector, &bob).await.unwrap();

    let dropped = || relay.traffic(alice.id(), sleeper.id()).unwrap().dropped;
    timeout(Duration::from_secs(20), async {
        while dropped() < 100 {
            send(&mut a, &sleeper, &[0; MAX_PAYLOAD]).await;
        }
    })
    .await
    .expect("the relay must keep reading from Alice");
    assert_eq!(
        relay.connected(),
        3,
        "dropped because slow, not because offline"
    );

    send(&mut a, &bob, b"still quick?").await;
    let answer = timeout(Duration::from_secs(1), receive(&mut b))
        .await
        .expect("not held up");
    assert_eq!(answer, Some((alice.id(), b"still quick?".to_vec())));
}

#[tokio::test]
async fn connections_over_the_limit_are_closed_and_slots_are_reused() {
    let [alice, bob, carol] = people();
    let mut config = Config::new(NAME, vec![(alice.id(), bob.id()), (alice.id(), carol.id())]);
    config.max_connections = 2;
    let (relay, address) = start(config, Acceptor::plain()).await;
    let a = login(address, &alice, NAME).await.unwrap();
    let _b = login(address, &bob, NAME).await.unwrap();
    assert!(login(address, &carol, NAME).await.is_none());

    drop(a);
    eventually("slot freed", || relay.connected() == 1).await;
    timeout(Duration::from_secs(5), async {
        while login(address, &carol, NAME).await.is_none() {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("Carol gets the free slot");
}

#[tokio::test]
async fn a_second_login_replaces_the_first() {
    let [alice, bob] = people();
    let (relay, address) = start(
        Config::new(NAME, vec![(alice.id(), bob.id())]),
        Acceptor::plain(),
    )
    .await;
    let mut old = login(address, &bob, NAME).await.unwrap();
    let mut new = login(address, &bob, NAME).await.unwrap();
    let mut a = login(address, &alice, NAME).await.unwrap();

    assert_eq!(receive(&mut old).await, None, "the old connection ends");
    assert_eq!(relay.connected(), 2);
    send(&mut a, &bob, b"hello").await;
    assert_eq!(
        receive(&mut new).await,
        Some((alice.id(), b"hello".to_vec()))
    );
}

#[tokio::test]
async fn a_changed_list_counts_for_open_connections() {
    let [alice, bob, carol, dave] = people();
    let pair = |one: &Identity, other: &Identity| (one.id(), other.id());
    let start_with = vec![pair(&alice, &bob), pair(&carol, &dave)];
    let (relay, address) = start(Config::new(NAME, start_with), Acceptor::plain()).await;
    let mut a = login(address, &alice, NAME).await.unwrap();
    let mut b = login(address, &bob, NAME).await.unwrap();
    let mut c = login(address, &carol, NAME).await.unwrap();
    let mut d = login(address, &dave, NAME).await.unwrap();
    send(&mut a, &bob, b"one").await;
    assert_eq!(receive(&mut b).await, Some((alice.id(), b"one".to_vec())));

    // A new pair, whose devices are both here already.
    let [ab, ac, cd] = [
        pair(&bob, &alice), // the other way round is the same pair
        pair(&alice, &carol),
        pair(&carol, &dave),
    ];
    relay.allow(&[ab, ac, cd]);
    send(&mut a, &carol, b"new").await;
    assert_eq!(receive(&mut c).await, Some((alice.id(), b"new".to_vec())));

    // It is gone again. Both devices are still in another pair.
    relay.allow(&[cd, ab]);
    send(&mut a, &carol, b"too late").await;
    send(&mut a, &bob, b"two").await;
    assert_eq!(receive(&mut b).await, Some((alice.id(), b"two".to_vec())));
    assert_eq!(relay.refused_frames(), 1);
    assert_eq!(relay.traffic(alice.id(), carol.id()), None);
    send(&mut d, &carol, b"hi").await;
    assert_eq!(receive(&mut c).await, Some((dave.id(), b"hi".to_vec())));

    let both = Traffic {
        frames: 2,
        bytes: 6,
        dropped: 0,
    };
    assert_eq!(relay.traffic(alice.id(), bob.id()), Some(both));
    assert_eq!(relay.connected(), 4);
}

#[tokio::test]
async fn a_device_in_no_pair_any_more_is_disconnected() {
    let [alice, bob, carol] = people();
    let pairs = [(alice.id(), bob.id()), (alice.id(), carol.id())];
    let (relay, address) = start(Config::new(NAME, pairs.to_vec()), Acceptor::plain()).await;
    let mut a = login(address, &alice, NAME).await.unwrap();
    let mut b = login(address, &bob, NAME).await.unwrap();
    let mut c = login(address, &carol, NAME).await.unwrap();

    relay.allow(&pairs[..1]);
    assert_eq!(receive(&mut c).await, None, "the connection ends");
    assert!(login(address, &carol, NAME).await.is_none(), "unknown now");
    assert_eq!(relay.connected(), 2);
    send(&mut a, &bob, b"hello").await;
    assert_eq!(receive(&mut b).await, Some((alice.id(), b"hello".to_vec())));

    relay.allow(&pairs);
    assert!(login(address, &carol, NAME).await.is_some(), "known again");
}

/// A device that logs in and then never reads. What it sends goes past the WebSocket library,
/// which would answer and read for it.
async fn deaf(relay: SocketAddr, identity: &Identity) -> Stream {
    let socket = TcpSocket::new_v4().unwrap();
    socket.set_recv_buffer_size(4096).unwrap();
    let tcp = socket.connect(relay).await.unwrap();
    let client = login_over(Box::new(tcp), identity, NAME).await;
    client.expect("welcome").into_inner()
}

/// WebSocket pings, each asking for an answer of 125 bytes.
fn pings(count: usize) -> Vec<u8> {
    [&[0x89, 0x80 | 125, 0, 0, 0, 0], [7; 125].as_slice()]
        .concat()
        .repeat(count)
}

#[tokio::test]
async fn a_second_login_ends_the_first_even_if_that_never_reads() {
    let [alice, mallory, carol] = people();
    let pairs = vec![(alice.id(), mallory.id()), (alice.id(), carol.id())];
    let mut config = Config::new(NAME, pairs);
    config.max_connections = 3;
    let (relay, address) = start(config, Acceptor::plain()).await;
    let mut a = login(address, &alice, NAME).await.unwrap();
    let mut old = deaf(address, &mallory).await;

    // The relay cannot finish sending the first of these that does not fit on the way.
    let stuck = async {
        while relay.traffic(alice.id(), mallory.id()).unwrap().dropped == 0 {
            send(&mut a, &mallory, &[0; MAX_PAYLOAD]).await;
        }
    };
    within("its queue is full", stuck).await;
    let _new = deaf(address, &mallory).await;

    // Three places, and three devices.
    let carol_gets_in = async {
        while login(address, &carol, NAME).await.is_none() {
            old.write_all(&pings(1)).await.ok(); // still alive, if anybody cares
            sleep(Duration::from_millis(20)).await;
        }
    };
    within("the old connection's place", carol_gets_in).await;
}

/// The relay must answer pings, but not keep the answers for somebody who never takes them.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_client_that_pings_and_never_reads_does_not_fill_the_memory() {
    fn used_kib() -> u64 {
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let used = status.lines().find_map(|line| line.strip_prefix("VmRSS:"));
        let used = used.unwrap().trim().trim_end_matches(" kB");
        used.parse().unwrap()
    }
    let [mallory, bob] = people();
    let config = Config::new(NAME, vec![(mallory.id(), bob.id())]);
    let (relay, address) = start(config, Acceptor::plain()).await;
    let mut mallory = deaf(address, &mallory).await;
    let before = used_kib();
    let pings = pings(1000);
    within("the relay reads on", async {
        for _ in 0..1000 {
            mallory.write_all(&pings).await.unwrap();
        }
    })
    .await;
    let grown = used_kib().saturating_sub(before) / 1024;
    assert_eq!(relay.connected(), 1);
    assert!(grown < 40, "{grown} MiB more after 125 MiB of pings");
}

/// Everything together: TLS to the relay, and STUN, probes and payload on one socket per
/// side, starting on the relay and ending up direct, with no help from the caller.
#[tokio::test]
async fn two_endpoints_start_on_the_relay_and_go_direct() {
    let [alice, bob] = people();
    let folder = Folder::new("two-endpoints");
    let certificate = Certificate::make(&folder).unwrap();
    let config = Config::new(NAME, vec![(alice.id(), bob.id())]);
    let (relay, relay_address) = start(config, Acceptor::tls(&certificate)).await;
    let stun_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let stun_server = stun_socket.local_addr().unwrap();
    tokio::spawn(stun::serve(stun_socket));

    let endpoint = |identity: &Identity| {
        Endpoint::bind(EndpointConfig {
            bind: "127.0.0.1:0".parse().unwrap(),
            identity: identity.clone(),
            stun_server: Some(stun_server),
            relay: Some(RelayConfig {
                address: relay_address.to_string(),
                name: NAME.into(),
                tls: ClientTls::Pinned(vec![certificate.fingerprint()]),
            }),
            path: PathConfig {
                fast_interval: Duration::from_millis(50),
                ..PathConfig::default()
            },
            exclude: Vec::new(),
        })
    };
    let mut a = endpoint(&alice).await.unwrap();
    let mut b = endpoint(&bob).await.unwrap();
    let key = ProbeKey::from_bytes([1; 32]);
    let mut a_status = a.add_peer(bob.id(), key.clone()).await.unwrap();
    let mut b_status = b.add_peer(alice.id(), key).await.unwrap();

    within(
        "relay",
        a_status.wait_for(|s| s.relay_connected && s.rtt.is_some()),
    )
    .await
    .unwrap();
    // First byte 1, like a WireGuard handshake and a STUN response.
    let payload = [&[1, 0, 0, 0], b"payload".as_slice()].concat();
    a.send(bob.id(), payload.clone()).unwrap();
    let received = within("payload by relay", b.recv()).await.unwrap();
    assert_eq!(
        (received.peer, received.via, &received.payload[..]),
        (alice.id(), Route::Relay, &payload[..])
    );
    let by_relay = relay.traffic(alice.id(), bob.id()).unwrap().frames;
    assert!(by_relay > 0);

    // STUN and the socket agree here, so there is one address to tell.
    let bob_address = b.local_address();
    assert_eq!(*b.offered_addresses().borrow(), [bob_address]);
    within(
        "direct",
        a_status.wait_for(|s| s.route == Route::Direct(bob_address)),
    )
    .await
    .unwrap();
    within(
        "direct",
        b_status.wait_for(|s| s.route == Route::Direct(a.local_address())),
    )
    .await
    .unwrap();

    b.send(alice.id(), payload.clone()).unwrap();
    let received = within("payload direct", a.recv()).await.unwrap();
    assert_eq!(
        (received.via, &received.payload[..]),
        (Route::Direct(bob_address), &payload[..])
    );

    // A stranger's packets are not delivered, whatever they contain.
    let stranger = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    stranger
        .send_to(b"\x01\0\0\0noise", a.local_address())
        .await
        .unwrap();
    b.send(alice.id(), b"after".as_slice()).unwrap();
    assert_eq!(
        &within("next", a.recv()).await.unwrap().payload[..],
        b"after"
    );

    assert_eq!(
        a.send(bob.id(), vec![0; MAX_PAYLOAD + 1]),
        Err(SendError::TooLarge)
    );
    assert_eq!(
        a.send(bob.id(), b"MNP1...".as_slice()),
        Err(SendError::LooksLikeProbe)
    );

    // Three payloads reach Alice, but she removes Bob before reading them.
    for number in 0..3 {
        b.send(alice.id(), vec![number]).unwrap();
    }
    sleep(Duration::from_millis(200)).await;
    assert_eq!(&a.recv().await.unwrap().payload[..], [0], "they did arrive");
    a.remove_peer(bob.id()).await.unwrap();
    assert!(a_status.wait_for(|_| false).await.is_err(), "watch closed");
    b.send(alice.id(), b"direct, too late".as_slice()).unwrap();
    // Without answers Bob returns to the relay, and that is no way in either.
    within("fallback", b_status.wait_for(|s| s.route == Route::Relay))
        .await
        .unwrap();
    b.send(alice.id(), b"by relay, too late".as_slice())
        .unwrap();
    let nothing = timeout(Duration::from_millis(300), a.recv()).await;
    assert!(nothing.is_err(), "{nothing:?}");

    // Bob can be added again, and only then is he heard.
    let key = ProbeKey::from_bytes([1; 32]);
    a.add_peer(bob.id(), key).await.unwrap();
    b.send(alice.id(), b"welcome back".as_slice()).unwrap();
    let received = within("after adding again", a.recv()).await.unwrap();
    assert_eq!(&received.payload[..], b"welcome back");
}

#[tokio::test]
async fn removing_a_peer_stops_probes_and_excluded_addresses_get_none() {
    let [alice, bob, carol] = people();
    let elsewhere = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let excluded = UdpSocket::bind("127.0.0.2:0").await;
    let a = Endpoint::bind(EndpointConfig {
        bind: "127.0.0.1:0".parse().unwrap(),
        identity: alice.clone(),
        stun_server: None,
        relay: None,
        path: PathConfig {
            fast_interval: Duration::from_millis(20),
            ..PathConfig::default()
        },
        exclude: vec!["127.0.0.2".parse().unwrap()..="127.0.0.9".parse().unwrap()],
    })
    .await
    .unwrap();
    let key = ProbeKey::from_bytes([1; 32]);
    a.add_peer(bob.id(), key.clone()).await.unwrap();
    if let Ok(excluded) = &excluded {
        let address = excluded.local_addr().unwrap();
        a.add_candidate(bob.id(), address).await.unwrap();
        // Even a genuine ping from there gets no answer.
        let ping = Probe {
            kind: Kind::Ping,
            sender: bob.id(),
            transaction: [0; 12],
            sequence: 1,
        }
        .seal(&key, &alice.id());
        let to = a.local_address();
        excluded.send_to(&ping, to).await.unwrap();
    }
    let address = elsewhere.local_addr().unwrap();
    a.add_candidate(bob.id(), address).await.unwrap();
    let mut buffer = [0; 200];
    for _ in 0..3 {
        within("probe", elsewhere.recv_from(&mut buffer))
            .await
            .unwrap();
    }

    // The other way round: what was fine is excluded, and what was excluded is tried.
    let exclude = |range| {
        let excluder = a.excluder();
        tokio::task::spawn_blocking(move || excluder.set(vec![range]))
    };
    let used = "127.0.0.1".parse().unwrap();
    within("exclude", exclude(used..=used))
        .await
        .unwrap()
        .unwrap();
    while elsewhere.try_recv_from(&mut buffer).is_ok() {}
    let more = timeout(Duration::from_millis(300), elsewhere.recv_from(&mut buffer)).await;
    assert!(more.is_err(), "still probing");
    if let Ok(excluded) = &excluded {
        // From 127.0.0.1 to 127.0.0.2 works on both systems.
        within("probe", excluded.recv_from(&mut buffer))
            .await
            .unwrap();
        let excluded_again = "127.0.0.2".parse().unwrap();
        within("exclude", exclude(excluded_again..=excluded_again))
            .await
            .unwrap()
            .unwrap();
        while excluded.try_recv_from(&mut buffer).is_ok() {}
        within("probe", elsewhere.recv_from(&mut buffer))
            .await
            .unwrap();
    }

    a.remove_peer(bob.id()).await.unwrap();
    a.remove_peer(carol.id()).await.unwrap();
    // Whatever was sent before that has arrived by now.
    sleep(Duration::from_millis(100)).await;
    while elsewhere.try_recv_from(&mut buffer).is_ok() {}
    let more = timeout(Duration::from_millis(300), elsewhere.recv_from(&mut buffer)).await;
    assert!(more.is_err(), "still probing");
    if let Ok(excluded) = excluded {
        assert!(excluded.try_recv_from(&mut buffer).is_err());
    }
}

/// On Windows, sending to a closed port makes the *next receive* fail.
#[tokio::test]
async fn a_closed_port_at_the_other_end_does_not_break_the_socket() {
    let [alice, bob] = people();
    let config = |identity: &Identity| EndpointConfig {
        bind: "127.0.0.1:0".parse().unwrap(),
        identity: identity.clone(),
        stun_server: None,
        relay: None,
        path: PathConfig {
            fast_interval: Duration::from_millis(20),
            ..PathConfig::default()
        },
        exclude: Vec::new(),
    };
    let key = ProbeKey::from_bytes([1; 32]);
    let a = Endpoint::bind(config(&alice)).await.unwrap();
    let mut status = a.add_peer(bob.id(), key.clone()).await.unwrap();
    let closed = UdpSocket::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap();
    a.add_candidate(bob.id(), closed).await.unwrap();
    sleep(Duration::from_millis(200)).await;

    let b = Endpoint::bind(config(&bob)).await.unwrap();
    b.add_peer(alice.id(), key).await.unwrap();
    b.add_candidate(alice.id(), a.local_address())
        .await
        .unwrap();
    within("direct", status.wait_for(|s| s.route != Route::Relay))
        .await
        .unwrap();
}
