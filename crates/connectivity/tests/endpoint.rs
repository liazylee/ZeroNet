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

use meshnet_connectivity::{Endpoint, EndpointConfig, Identity, PathConfig, stun::Message};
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

/// An IPv6 socket on "any address" receives IPv4 packets too, on Linux. Their senders are
/// then called `::ffff:127.0.0.1`, which only that computer understands.
#[cfg(target_os = "linux")]
#[tokio::test(start_paused = true)]
async fn an_ipv6_socket_that_serves_ipv4_calls_the_addresses_by_their_plain_names() {
    use meshnet_connectivity::{ProbeKey, Route, stun};

    let [alice, bob] = [Identity::generate(), Identity::generate()];
    let server = UdpSocket::bind("[::]:0").await.unwrap();
    let port = server.local_addr().unwrap().port();
    tokio::spawn(stun::serve(server));
    let server = SocketAddr::from(([127, 0, 0, 1], port));

    let a = endpoint("[::]:0", &alice, Some(server)).await;
    let b = endpoint("127.0.0.1:0", &bob, Some(server)).await;
    let a_address = SocketAddr::from(([127, 0, 0, 1], a.local_address().port()));
    for (endpoint, address) in [(&a, a_address), (&b, b.local_address())] {
        let mut public = endpoint.public_address();
        let answer = timeout(Duration::from_secs(5), public.wait_for(Option::is_some)).await;
        assert_eq!(*answer.expect("an answer").unwrap(), Some(address));
    }

    // Only one of them knows where the other is.
    let key = ProbeKey::from_bytes([1; 32]);
    let mut a_status = a.add_peer(bob.id(), key.clone()).await.unwrap();
    let mut b_status = b.add_peer(alice.id(), key).await.unwrap();
    a.add_candidate(bob.id(), b.local_address()).await.unwrap();
    for (status, address) in [
        (&mut a_status, b.local_address()),
        (&mut b_status, a_address),
    ] {
        let direct = status.wait_for(|status| status.route == Route::Direct(address));
        let direct = timeout(Duration::from_secs(10), direct).await;
        direct.expect("a direct path").unwrap();
    }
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
