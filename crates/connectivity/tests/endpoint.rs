//! The endpoint with real sockets on this computer and a pretend clock: whenever every task
//! waits, the clock jumps to the next moment at which one has something to do.

use std::{
    net::{Ipv4Addr, SocketAddr},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::Duration,
};

use meshnet_connectivity::{
    Endpoint, EndpointConfig, Identity, PathConfig, ProbeKey, Route,
    probe::{Kind, Probe},
    stun::{self, Message},
};
use tokio::{
    net::UdpSocket,
    time::{Instant, sleep, timeout},
};

async fn endpoint(bind: &str, identity: &Identity, stun_server: Option<SocketAddr>) -> Endpoint {
    let config = EndpointConfig {
        bind: bind.parse().unwrap(),
        identity: identity.clone(),
        stun_server,
        relay: None,
        path: PathConfig::default(),
        exclude: Vec::new(),
    };
    Endpoint::bind(config).await.unwrap()
}

/// "Any address" means both families, whichever one is written down. The peer has only one.
#[tokio::test(start_paused = true)]
async fn on_any_address_a_device_speaks_ipv4_and_ipv6() {
    for any in ["0.0.0.0:0", "[::]:0"] {
        for loopback in ["127.0.0.1:0", "[::1]:0"] {
            let [alice, bob] = [Identity::generate(), Identity::generate()];
            let server = UdpSocket::bind(loopback).await.unwrap();
            let server_address = server.local_addr().unwrap();
            tokio::spawn(stun::serve(server));
            let a = endpoint(any, &alice, Some(server_address)).await;
            let b = endpoint(loopback, &bob, Some(server_address)).await;
            let [a_address, b_address] = [&a, &b].map(|endpoint| endpoint.public_address());
            let mut addresses = Vec::new();
            for mut public in [a_address, b_address] {
                let answer = timeout(Duration::from_secs(5), public.wait_for(Option::is_some));
                addresses.extend(*answer.await.expect("an answer").unwrap());
            }

            // Only one of them knows where the other is.
            let key = ProbeKey::from_bytes([1; 32]);
            let mut a_status = a.add_peer(bob.id(), key.clone()).await.unwrap();
            let mut b_status = b.add_peer(alice.id(), key).await.unwrap();
            a.add_candidate(bob.id(), addresses[1]).await.unwrap();
            for (status, address) in [(&mut a_status, addresses[1]), (&mut b_status, addresses[0])]
            {
                let direct = status.wait_for(|status| status.route == Route::Direct(address));
                let direct = timeout(Duration::from_secs(10), direct).await;
                direct.expect("a direct path").unwrap();
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_port_that_the_router_passes_on_is_offered_as_long_as_it_does() {
    let device = endpoint("127.0.0.1:0", &Identity::generate(), None).await;
    let (own, forwarded) = (device.local_address(), device.forwarded().unwrap());
    assert_eq!(forwarded.port(), own.port());
    let outside = SocketAddr::from(([127, 0, 0, 9], 4000));
    let mut offered = device.offered_addresses();
    for (address, expected) in [(Some(outside), vec![outside, own]), (None, vec![own])] {
        forwarded.set(address).await.unwrap();
        let told = timeout(Duration::from_secs(5), offered.wait_for(|o| *o == expected));
        told.await.expect("not offered").unwrap();
    }
    drop(device);
    sleep(Duration::from_secs(1)).await;
    assert!(forwarded.set(None).await.is_err(), "it keeps nothing alive");
}

#[tokio::test(start_paused = true)]
async fn the_public_address_is_forgotten_when_nobody_confirms_it_any_more() {
    let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let address = server.local_addr().unwrap();
    let outside = SocketAddr::from(([127, 0, 0, 9], 4000));
    // As our own server on [::] once said it to everybody.
    let old_form = SocketAddr::from((Ipv4Addr::new(127, 0, 0, 9).to_ipv6_mapped(), 4000));
    let answers = Arc::new(AtomicBool::new(true));
    let answering = Arc::clone(&answers);
    tokio::spawn(async move {
        let mut buffer = [0; 100];
        loop {
            let (len, from) = server.recv_from(&mut buffer).await.unwrap();
            if let Ok(Message::BindingRequest { transaction }) = Message::parse(&buffer[..len])
                && answering.load(Relaxed)
            {
                let answer = Message::BindingSuccess {
                    transaction,
                    mapped: old_form,
                };
                server.send_to(&answer.encode(), from).await.unwrap();
            }
        }
    });

    let device = endpoint("127.0.0.1:0", &Identity::generate(), Some(address)).await;
    let own = device.local_address();
    let (mut public, offered) = (device.public_address(), device.offered_addresses());
    let patience = Duration::from_secs(300);
    for _ in 0..2 {
        answers.store(true, Relaxed);
        let known = timeout(patience, public.wait_for(Option::is_some)).await;
        assert_eq!(*known.expect("an answer").unwrap(), Some(outside));
        sleep(Duration::from_secs(600)).await;
        assert_eq!(*public.borrow(), Some(outside), "confirmed all the time");
        assert_eq!(*offered.borrow(), [outside, own]);

        // A short interruption means nothing.
        answers.store(false, Relaxed);
        sleep(Duration::from_secs(50)).await;
        assert_eq!(*public.borrow(), Some(outside));
        answers.store(true, Relaxed);
        sleep(Duration::from_secs(30)).await;

        answers.store(false, Relaxed);
        let begin = Instant::now();
        let forgotten = timeout(patience, public.wait_for(Option::is_none)).await;
        forgotten.expect("still said to be ours").unwrap();
        assert!(begin.elapsed() >= Duration::from_secs(60));
        assert!(begin.elapsed() <= Duration::from_secs(90));
        assert_eq!(*offered.borrow(), [own], "peers are told so too");
    }
}

/// How many pings a peer gets from us in a minute, if it answers each, and payload goes this way.
async fn pings_in_a_minute(we_send: bool, peer_sends: bool) -> usize {
    let [alice, bob] = [Identity::generate(), Identity::generate()];
    let key = ProbeKey::from_bytes([1; 32]);
    let device = endpoint("127.0.0.1:0", &alice, None).await;
    let peer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut status = device.add_peer(bob.id(), key.clone()).await.unwrap();
    let here = peer.local_addr().unwrap();
    device.add_candidate(bob.id(), here).await.unwrap();

    let mut buffer = [0; 2000];
    let mut pings = 0;
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let begin = Instant::now();
    // The first minute is for finding the path and coming to rest.
    while begin.elapsed() < Duration::from_secs(120) {
        tokio::select! {
            received = peer.recv_from(&mut buffer) => {
                let (length, from) = received.unwrap();
                let Ok(ping) = Probe::open(&buffer[..length], &key, &bob.id(), &alice.id()) else {
                    continue;
                };
                pings += usize::from(begin.elapsed() >= Duration::from_secs(60));
                let pong = Probe { kind: Kind::Pong, sender: bob.id(), ..ping };
                peer.send_to(&pong.seal(&key, &alice.id()), from).await.unwrap();
            }
            _ = tick.tick() => {
                if we_send {
                    device.send(bob.id(), vec![4; 100]).unwrap();
                }
                if peer_sends {
                    peer.send_to(&[4; 100], device.local_address()).await.unwrap();
                }
            }
        }
    }
    assert_eq!(status.borrow_and_update().route, Route::Direct(here));
    pings
}

#[tokio::test(start_paused = true)]
async fn payload_in_either_direction_keeps_the_path_under_watch() {
    let quiet = pings_in_a_minute(false, false).await;
    assert!((3..=6).contains(&quiet), "{quiet}");
    for (we_send, peer_sends) in [(true, false), (false, true)] {
        let busy = pings_in_a_minute(we_send, peer_sends).await;
        assert!((100..=130).contains(&busy), "{busy}");
    }
}

/// A route into the tunnel may lead there.
#[tokio::test(start_paused = true)]
async fn nothing_goes_to_an_excluded_address_not_even_a_question() {
    let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let address = server.local_addr().unwrap();
    let device = endpoint("127.0.0.1:0", &Identity::generate(), Some(address)).await;
    let mut buffer = [0; 100];
    server.recv_from(&mut buffer).await.unwrap();

    let excluder = device.excluder();
    let exclude = move || excluder.set(vec![address.ip()..=address.ip()]);
    tokio::task::spawn_blocking(exclude).await.unwrap().unwrap();
    while server.try_recv_from(&mut buffer).is_ok() {}
    let later = timeout(Duration::from_secs(60), server.recv_from(&mut buffer)).await;
    assert!(later.is_err());
    assert_eq!(
        *device.offered_addresses().borrow(),
        [],
        "nor is it offered"
    );
}
