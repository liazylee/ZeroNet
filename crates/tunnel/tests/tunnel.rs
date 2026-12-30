//! Two or more tunnels in memory, with the test playing the part of the network.

use std::{net::IpAddr, thread::sleep, time::Duration};

use boringtun::noise::{Tunn, TunnResult};
use meshnet_tunnel::{
    AddPeerError, IpNet, PeerConfig, PrivateKey, PublicKey, ReceiveError, SendError, TICK_INTERVAL,
    Tunnel,
};

const A_IP: &str = "10.77.0.1";
const B_IP: &str = "10.77.0.2";

fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

fn net(s: &str) -> IpNet {
    s.parse().unwrap()
}

/// A minimal valid IP packet carrying `body`. The tunnel does not read checksums.
fn packet(from: &str, to: &str, body: &[u8]) -> Vec<u8> {
    match (ip(from), ip(to)) {
        (IpAddr::V4(from), IpAddr::V4(to)) => {
            let mut p = vec![0; 20];
            p[0] = 0x45;
            p[2..4].copy_from_slice(&(20 + body.len() as u16).to_be_bytes());
            p[12..16].copy_from_slice(&from.octets());
            p[16..20].copy_from_slice(&to.octets());
            p.extend(body);
            p
        }
        (IpAddr::V6(from), IpAddr::V6(to)) => {
            let mut p = vec![0; 40];
            p[0] = 0x60;
            p[4..6].copy_from_slice(&(body.len() as u16).to_be_bytes());
            p[8..24].copy_from_slice(&from.octets());
            p[24..40].copy_from_slice(&to.octets());
            p.extend(body);
            p
        }
        _ => panic!("mixed address families"),
    }
}

fn peer(public_key: PublicKey, allowed: &[&str]) -> PeerConfig {
    PeerConfig {
        public_key,
        allowed_ips: allowed.iter().map(|s| net(s)).collect(),
        keepalive_secs: None,
    }
}

/// Two tunnels configured for each other, no handshake yet.
fn pair() -> (Tunnel, Tunnel) {
    let mut a = Tunnel::new(PrivateKey::generate());
    let mut b = Tunnel::new(PrivateKey::generate());
    a.add_peer(peer(b.public_key(), &["10.77.0.2/32", "fd77::2/128"]))
        .unwrap();
    b.add_peer(peer(a.public_key(), &["10.77.0.1/32", "fd77::1/128"]))
        .unwrap();
    (a, b)
}

/// Carries `datagrams` to `to`, its replies to `from`, and so on until both are quiet.
/// Returns the packets each side delivered to its operating system: (`to`, `from`).
fn exchange(
    datagrams: Vec<Vec<u8>>,
    to: &mut Tunnel,
    from: &mut Tunnel,
) -> (Vec<Vec<u8>>, Vec<Vec<u8>>) {
    let (mut at_to, mut at_from, mut replies) = (vec![], vec![], vec![]);
    for datagram in datagrams {
        let received = to.receive(&datagram, None).unwrap();
        at_to.extend(received.packet);
        replies.extend(received.replies);
    }
    if !replies.is_empty() {
        let (from_side, to_side) = exchange(replies, from, to);
        at_from.extend(from_side);
        at_to.extend(to_side);
    }
    (at_to, at_from)
}

fn connected() -> (Tunnel, Tunnel) {
    let (mut a, mut b) = pair();
    let hello = packet(A_IP, B_IP, b"hello");
    let start = a.send(&hello).unwrap().unwrap();
    let (at_b, at_a) = exchange(vec![start.bytes], &mut b, &mut a);
    assert_eq!((at_b, at_a), (vec![hello], vec![]));
    (a, b)
}

fn sealed(from: &mut Tunnel, packet: &[u8]) -> Vec<u8> {
    from.send(packet).unwrap().unwrap().bytes
}

#[test]
fn handshake_then_traffic_in_both_directions() {
    let (mut a, mut b) = connected();
    for (src, dst) in [(A_IP, B_IP), ("fd77::1", "fd77::2")] {
        let ping = packet(src, dst, b"ping");
        let datagram = sealed(&mut a, &ping);
        assert_eq!(datagram.len(), ping.len() + 32);
        assert!(!datagram.windows(4).any(|w| w == b"ping"));
        let received = b.receive(&datagram, None).unwrap();
        assert_eq!(received.peer, Some(a.public_key()));
        assert_eq!(received.packet, Some(ping));

        let pong = packet(dst, src, b"pong");
        let datagram = sealed(&mut b, &pong);
        assert_eq!(a.receive(&datagram, None).unwrap().packet, Some(pong));
    }
    let stats = a.peer_stats(&b.public_key()).unwrap();
    assert_eq!((stats.tx_packets, stats.rx_packets), (3, 2));
    assert!(stats.handshake_age.is_some() && !stats.gave_up);
}

#[test]
fn packets_queued_during_the_handshake_arrive_in_order() {
    let (mut a, mut b) = pair();
    // The last is far bigger than any handshake message; a small buffer would panic.
    let packets = [&b"one"[..], b"two", &[7; 60_000]].map(|body| packet(A_IP, B_IP, body));
    let start = a.send(&packets[0]).unwrap().unwrap();
    assert_eq!(a.send(&packets[1]).unwrap(), None);
    assert_eq!(a.send(&packets[2]).unwrap(), None);
    let (at_b, _) = exchange(vec![start.bytes], &mut b, &mut a);
    assert_eq!(at_b, packets);
}

#[test]
fn it_is_known_whether_packets_wait() {
    let mut beside_a_session = 0;
    for lost in 0..8 {
        let (mut a, mut b) = pair();
        let (a_key, b_key) = (a.public_key(), b.public_key());
        assert!(!a.has_waiting(&b_key));
        for _ in 0..lost {
            a.connect(&b_key).unwrap();
        }
        assert!(!a.has_waiting(&b_key), "a call is not a packet");
        let packets = [&b"one"[..], b"two"].map(|body| packet(A_IP, B_IP, body));
        a.send(&packets[0]).unwrap();
        assert!(a.has_waiting(&b_key));

        // B calls. A may have a session once it has answered, but its packet still waits,
        // even if the next one goes out at once.
        let call = b.connect(&a_key).unwrap().bytes;
        let answer = a.receive(&call, None).unwrap().replies;
        let has_session = a.peer_stats(&b_key).unwrap().handshake_age.is_some();
        beside_a_session += u32::from(has_session);
        let second = sealed(&mut a, &packets[1]);
        let is_data = second[0] == 4;
        assert_eq!(is_data, has_session, "or it is another call");
        assert!(a.has_waiting(&b_key), "after {lost} lost calls");

        let (mut at_b, _) = exchange(answer, &mut b, &mut a);
        at_b.extend(exchange(vec![second], &mut b, &mut a).0);
        assert_eq!(at_b, packets);
        assert!(!a.has_waiting(&b_key));
        a.send(&packets[0]).unwrap();
        assert!(!a.has_waiting(&b_key), "with a session nothing waits");
    }
    assert!(beside_a_session > 0);
}

#[test]
fn both_sides_may_start_at_once() {
    let (mut a, mut b) = pair();
    let (to_b, to_a) = (packet(A_IP, B_IP, b"from a"), packet(B_IP, A_IP, b"from b"));
    let start_a = a.send(&to_b).unwrap().unwrap().bytes;
    let start_b = b.send(&to_a).unwrap().unwrap().bytes;
    // Both starts are on the wire before either is answered.
    let answer_b = b.receive(&start_a, None).unwrap().replies;
    let answer_a = a.receive(&start_b, None).unwrap().replies;
    let (mut at_a, mut at_b) = exchange(answer_b, &mut a, &mut b);
    let (more_b, more_a) = exchange(answer_a, &mut b, &mut a);
    at_a.extend(more_a);
    at_b.extend(more_b);
    assert_eq!((at_a, at_b), (vec![to_a], vec![to_b]));
}

/// boringtun's own guidance would leave B's packet waiting for the next retry here.
#[test]
fn a_session_started_by_the_peer_releases_our_queue_too() {
    let (mut a, mut b) = pair();
    let (to_b, to_a) = (packet(A_IP, B_IP, b"from a"), packet(B_IP, A_IP, b"from b"));
    let _lost = sealed(&mut b, &to_a);
    let start = sealed(&mut a, &to_b);
    assert_eq!(
        exchange(vec![start], &mut b, &mut a),
        (vec![to_b], vec![to_a])
    );
}

#[test]
fn wrong_keys_cannot_connect() {
    let (_, mut b) = pair();
    let probe = packet(A_IP, B_IP, b"let me in");

    // A stranger who knows B's public key, but whom B was never told about.
    let mut stranger = Tunnel::new(PrivateKey::generate());
    stranger
        .add_peer(peer(b.public_key(), &["10.77.0.2/32"]))
        .unwrap();
    let start = sealed(&mut stranger, &probe);
    assert_eq!(
        b.receive(&start, None),
        Err(ReceiveError::UnknownPeer(stranger.public_key()))
    );

    // Someone expecting a different key at B's address.
    let mut confused = Tunnel::new(PrivateKey::generate());
    let not_b = PrivateKey::generate().public_key();
    confused.add_peer(peer(not_b, &["10.77.0.2/32"])).unwrap();
    let start = sealed(&mut confused, &probe);
    assert_eq!(b.receive(&start, None), Err(ReceiveError::Authentication));

    assert_eq!((b.drops().unknown_peer, b.drops().authentication), (1, 1));
}

#[test]
fn replays_are_rejected() {
    let (mut a, mut b) = pair();
    let start = sealed(&mut a, &packet(A_IP, B_IP, b"x"));
    exchange(vec![start.clone()], &mut b, &mut a);
    let old = ReceiveError::OldHandshake(a.public_key());
    assert_eq!(b.receive(&start, None), Err(old));

    let datagram = sealed(&mut a, &packet(A_IP, B_IP, b"pay 100"));
    assert!(b.receive(&datagram, None).unwrap().packet.is_some());
    assert_eq!(b.receive(&datagram, None), Err(ReceiveError::Replay));

    // Still detected after newer traffic, and when so old the window has moved past it.
    for _ in 0..2000 {
        let next = sealed(&mut a, &packet(A_IP, B_IP, b"later"));
        b.receive(&next, None).unwrap();
    }
    assert_eq!(b.receive(&datagram, None), Err(ReceiveError::Replay));
    assert_eq!(b.drops().replay, 3);
}

#[test]
fn changing_any_byte_is_detected() {
    let (mut a, mut b) = connected();
    let original = packet(A_IP, B_IP, b"pay 100");
    let datagram = sealed(&mut a, &original);
    for i in 0..datagram.len() {
        let mut tampered = datagram.clone();
        tampered[i] ^= 1;
        assert!(
            b.receive(&tampered, None).is_err(),
            "byte {i} was not protected"
        );
    }
    // None of those attempts used up the genuine message.
    assert_eq!(b.receive(&datagram, None).unwrap().packet, Some(original));
}

#[test]
fn a_peer_cannot_use_an_address_it_does_not_own() {
    let (mut a, mut b) = connected();
    let forged = sealed(&mut a, &packet("10.77.0.99", B_IP, b"I am someone else"));
    assert_eq!(
        b.receive(&forged, None),
        Err(ReceiveError::SourceNotAllowed {
            peer: a.public_key(),
            source_ip: ip("10.77.0.99")
        })
    );
    assert_eq!(b.drops().source_not_allowed, 1);

    // A third peer owns a slice of A's range, so A may no longer speak for that slice.
    let c = PrivateKey::generate().public_key();
    let a_key = a.public_key();
    b.remove_peer(&a_key);
    b.add_peer(peer(a_key, &["10.77.0.0/24"])).unwrap();
    b.add_peer(peer(c, &["10.77.0.99/32"])).unwrap();
    // B forgot the old session, so A needs a new one too.
    a.remove_peer(&b.public_key());
    a.add_peer(peer(b.public_key(), &["10.77.0.2/32"])).unwrap();
    let start = sealed(&mut a, &packet("10.77.0.7", B_IP, b"fine"));
    assert_eq!(exchange(vec![start], &mut b, &mut a).0.len(), 1);
    let forged = sealed(&mut a, &packet("10.77.0.99", B_IP, b"not fine"));
    assert!(matches!(
        b.receive(&forged, None),
        Err(ReceiveError::SourceNotAllowed { .. })
    ));
}

#[test]
fn the_most_specific_prefix_picks_the_peer() {
    let mut tunnel = Tunnel::new(PrivateKey::generate());
    let [wide, narrow] = [0; 2].map(|_| PrivateKey::generate().public_key());
    tunnel.add_peer(peer(wide, &["10.0.0.0/8"])).unwrap();
    tunnel.add_peer(peer(narrow, &["10.1.0.0/16"])).unwrap();
    let mut to = |dst| {
        tunnel
            .send(&packet("10.9.9.9", dst, b""))
            .map(|d| d.unwrap().peer)
    };
    assert_eq!(to("10.1.2.3"), Ok(narrow));
    assert_eq!(to("10.2.2.3"), Ok(wide));
    assert_eq!(
        to("8.8.8.8"),
        Err(SendError::NoRoute {
            destination: ip("8.8.8.8")
        })
    );

    let other = PrivateKey::generate().public_key();
    assert_eq!(
        tunnel.add_peer(peer(other, &["10.1.99.99/16"])), // host bits are ignored
        Err(AddPeerError::PrefixInUse {
            prefix: net("10.1.0.0/16"),
            owner: narrow
        })
    );
    assert_eq!(
        tunnel.add_peer(peer(wide, &[])),
        Err(AddPeerError::DuplicatePeer(wide))
    );
    assert!(tunnel.remove_peer(&narrow));
    let sent = tunnel.send(&packet("10.9.9.9", "10.1.2.3", b"")).unwrap();
    assert!(sent.is_none_or(|d| d.peer == wide));
}

#[test]
fn addresses_can_change_owner_without_a_new_session() {
    let (mut a, mut b) = connected();
    let c = PrivateKey::generate().public_key();
    b.add_peer(peer(c, &["192.168.10.0/24"])).unwrap();
    let a_key = a.public_key();
    let from_lan = packet("192.168.10.50", B_IP, b"");
    let bytes = sealed(&mut a, &from_lan);
    let not_allowed = Err(ReceiveError::SourceNotAllowed {
        peer: a_key,
        source_ip: ip("192.168.10.50"),
    });
    assert_eq!(b.receive(&bytes, None), not_allowed);

    // Taken by C, so A cannot have it, and keeps what it had.
    let wanted = [net("10.77.0.1/32"), net("192.168.10.0/24")];
    assert_eq!(
        b.set_allowed_ips(&a_key, &wanted),
        Err(AddPeerError::PrefixInUse {
            prefix: wanted[1],
            owner: c
        })
    );
    assert_eq!(b.owner_of(ip(A_IP)), Some(a_key));

    b.set_allowed_ips(&c, &[]).unwrap();
    b.set_allowed_ips(&a_key, &wanted).unwrap();
    let bytes = sealed(&mut a, &from_lan);
    assert_eq!(b.receive(&bytes, None).unwrap().packet, Some(from_lan));
    assert_eq!(b.owner_of(ip("192.168.10.50")), Some(a_key));

    b.set_allowed_ips(&a_key, &wanted[..1]).unwrap();
    let bytes = sealed(&mut a, &packet("192.168.10.50", B_IP, b""));
    assert_eq!(b.receive(&bytes, None), not_allowed);
    let stranger = PrivateKey::generate().public_key();
    assert_eq!(
        b.set_allowed_ips(&stranger, &[]),
        Err(AddPeerError::UnknownPeer(stranger))
    );
}

#[test]
fn loss_and_reordering_are_tolerated() {
    let (mut a, mut b) = connected();
    let mut wire: Vec<_> = (0..200u8)
        .map(|n| (n, sealed(&mut a, &packet(A_IP, B_IP, &[n]))))
        .filter(|(n, _)| n % 5 != 0) // every fifth is lost
        .collect();
    wire.sort_by_key(|(n, _)| n.wrapping_mul(73)); // the rest arrive scrambled
    assert!(!wire.is_sorted_by_key(|(n, _)| *n));
    for (n, datagram) in &wire {
        assert_eq!(
            b.receive(datagram, None).unwrap().packet,
            Some(packet(A_IP, B_IP, &[*n]))
        );
    }
    assert_eq!(b.peer_stats(&a.public_key()).unwrap().rx_packets, 1 + 160);
}

#[test]
fn malformed_input_never_panics() {
    let (mut a, mut b) = connected();
    let valid = [sealed(&mut a, &packet(A_IP, B_IP, b"data")), {
        let (mut fresh, _) = pair();
        sealed(&mut fresh, &packet(A_IP, B_IP, b"handshake"))
    }];
    // Deterministic pseudo-random bytes, so a failure repeats.
    let mut seed = 1u64;
    let mut random = move || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) as usize
    };
    assert_eq!(b.receive(&[], None), Err(ReceiveError::Malformed));
    assert_eq!(
        b.receive(&vec![4; 100_000], None),
        Err(ReceiveError::Malformed)
    );
    for round in 0..20_000 {
        let mut bytes: Vec<u8> = if round % 2 == 0 {
            let len = random() % 200;
            (0..len).map(|_| random() as u8).collect()
        } else {
            valid[random() % 2].clone()
        };
        if bytes.len() >= 4 {
            // A plausible type, or nearly everything would fail the first check.
            bytes[..4].copy_from_slice(&[(random() % 6) as u8, 0, 0, 0]);
            let (at, len) = (random() % bytes.len(), random() % (bytes.len() + 1));
            bytes[at] ^= 1 << (random() % 8);
            bytes.truncate(len);
        }
        let _ = b.receive(&bytes, Some(ip("192.0.2.1")));
        let _ = b.send(&bytes);
    }
    // Highest possible message counter on a real session.
    let mut extreme = sealed(&mut a, &packet(A_IP, B_IP, b"x"));
    extreme[8..16].fill(0xff);
    assert_eq!(b.receive(&extreme, None), Err(ReceiveError::Replay));
    // The session survived it all.
    let after = packet(A_IP, B_IP, b"still here");
    assert_eq!(
        b.receive(&sealed(&mut a, &after), None).unwrap().packet,
        Some(after)
    );
}

/// A genuine peer running modified software: it has the right key but encrypts nonsense.
#[test]
fn garbage_from_an_authenticated_peer_is_contained() {
    let mut b = Tunnel::new(PrivateKey::generate());
    let secret = boringtun::x25519::StaticSecret::from([9; 32]);
    let public = boringtun::x25519::PublicKey::from(&secret);
    let b_public = decode_key(b.public_key());
    let key: PublicKey = encode_key(public.to_bytes());
    b.add_peer(peer(key, &["10.77.0.1/32"])).unwrap();

    let mut evil = Tunn::new(secret, b_public.into(), None, None, 1, None);
    let mut buf = [0; 2048];
    let step = |result: TunnResult| match result {
        TunnResult::WriteToNetwork(bytes) => bytes.to_vec(),
        other => panic!("unexpected {other:?}"),
    };
    let start = step(evil.format_handshake_initiation(&mut buf, false));
    let answer = b.receive(&start, None).unwrap().replies.remove(0);
    let confirm = step(evil.decapsulate(None, &answer, &mut buf));
    b.receive(&confirm, None).unwrap();

    let mut claims_zero_length = packet(A_IP, B_IP, b"");
    claims_zero_length[2..4].fill(0);
    let mut claims_too_long = packet(A_IP, B_IP, b"");
    claims_too_long[2..4].fill(0xff);
    for inner in [
        &b"not an ip packet"[..],
        &[0x45],
        &claims_zero_length,
        &claims_too_long,
    ] {
        let datagram = step(evil.encapsulate(inner, &mut buf));
        assert_eq!(
            b.receive(&datagram, None),
            Err(ReceiveError::InvalidInner(key))
        );
    }
    assert_eq!(b.drops().invalid_inner, 4);
}

fn encode_key(bytes: [u8; 32]) -> PublicKey {
    use base64::{Engine, prelude::BASE64_STANDARD};
    BASE64_STANDARD.encode(bytes).parse().unwrap()
}

fn decode_key(key: PublicKey) -> [u8; 32] {
    use base64::{Engine, prelude::BASE64_STANDARD};
    BASE64_STANDARD
        .decode(key.to_string())
        .unwrap()
        .try_into()
        .unwrap()
}

/// The slow test (about 6 s): boringtun waits 5 real seconds before retrying.
#[test]
fn timers_retry_a_lost_handshake_even_under_attack() {
    let (mut a, mut b) = pair();
    let a_address = Some(ip("192.0.2.10"));
    let hello = packet(A_IP, B_IP, b"hello");
    let start = sealed(&mut a, &hello);

    // An attacker floods B with copies of a handshake that names an unknown key.
    let mut stranger = Tunnel::new(PrivateKey::generate());
    stranger
        .add_peer(peer(b.public_key(), &["10.77.0.2/32"]))
        .unwrap();
    let junk = sealed(&mut stranger, &hello);
    for _ in 0..200 {
        assert!(b.receive(&junk, None).is_err());
    }
    assert_eq!(b.receive(&junk, None), Err(ReceiveError::UnderLoad));

    // B answers A with a cookie ("prove your address") instead of doing costly work.
    let challenge = b.receive(&start, a_address).unwrap();
    assert_eq!((challenge.peer, challenge.packet), (None, None));
    a.receive(&challenge.replies[0], None).unwrap();

    // A's timers retry with that proof. B was never ticked, so it is still overloaded.
    let retry = loop {
        sleep(TICK_INTERVAL);
        if let Some(datagram) = a.tick().pop() {
            break datagram.bytes;
        }
    };
    assert!(
        a.peer_stats(&b.public_key())
            .unwrap()
            .handshake_age
            .is_none()
    );
    let accepted = b.receive(&retry, a_address).unwrap();
    assert_eq!(accepted.peer, Some(a.public_key()));

    // Once a second has passed, a tick ends the overload and address-less peers work too.
    sleep(Duration::from_secs(1));
    b.tick();
    assert_eq!(exchange(accepted.replies, &mut a, &mut b).1, [hello]);
}

#[test]
fn connect_starts_a_session_without_a_packet() {
    let (mut a, mut b) = pair();
    let b_key = b.public_key();
    let lost = a.connect(&b_key).unwrap();
    let again = a.connect(&b_key).unwrap();
    assert_ne!(lost, again);
    assert_eq!(
        exchange(vec![again.bytes], &mut b, &mut a),
        (vec![], vec![])
    );
    assert!(a.peer_stats(&b_key).unwrap().handshake_age.is_some());
    assert_eq!(a.connect(&b_key), None, "already connected");
    assert_eq!(a.connect(&PrivateKey::generate().public_key()), None);
}

/// boringtun reads the real clock, so this needs 95 real seconds. Run it with `--ignored`.
#[test]
#[ignore = "takes 95 seconds"]
fn connect_revives_a_peer_that_was_given_up_on() {
    let (mut a, mut b) = pair();
    let b_key = b.public_key();
    a.send(&packet(A_IP, B_IP, b"too late")).unwrap();
    assert!(a.has_waiting(&b_key));
    for _ in 0..95 {
        a.tick();
        sleep(Duration::from_secs(1));
    }
    assert!(a.peer_stats(&b_key).unwrap().gave_up);
    assert_eq!(a.tick(), [], "boringtun no longer tries by itself");
    assert!(!a.has_waiting(&b_key), "nor does it keep the packet");

    let start = a.connect(&b_key).unwrap();
    assert_eq!(
        exchange(vec![start.bytes], &mut b, &mut a),
        (vec![], vec![])
    );
    let stats = a.peer_stats(&b_key).unwrap();
    assert!(stats.handshake_age.is_some() && !stats.gave_up);
}

#[test]
fn shared_keys_match_only_for_the_same_pair_and_purpose() {
    let [a, b, c] = [(); 3].map(|()| Tunnel::new(PrivateKey::generate()));
    let key = |from: &Tunnel, to: &Tunnel, info| from.derive_shared_key(&to.public_key(), info);
    assert_eq!(key(&a, &b, b"x"), key(&b, &a, b"x"));
    assert_ne!(key(&a, &b, b"x"), key(&a, &b, b"y"));
    assert_ne!(key(&a, &b, b"x"), key(&a, &c, b"x"));
    // For these public keys the Diffie-Hellman result is zero whoever computes it.
    for low_order in [[0; 32], std::array::from_fn(|i| u8::from(i == 0))] {
        assert_eq!(a.derive_shared_key(&encode_key(low_order), b"x"), None);
    }
}

#[test]
fn private_keys_do_not_leak_and_keys_round_trip() {
    let key = PrivateKey::generate();
    let secret = key.expose_base64();
    assert_eq!(format!("{key:?}"), "PrivateKey(redacted)");
    let restored: PrivateKey = secret.parse().unwrap();
    assert_eq!(restored.public_key(), key.public_key());
    assert_eq!(key.public_key().to_string().parse(), Ok(key.public_key()));

    let error = secret[1..].parse::<PrivateKey>().unwrap_err();
    assert!(!format!("{error:?} {error}").contains(&secret[1..]));
    assert!("AAAA".parse::<PublicKey>().is_err());

    // RFC 7748 section 6.1: the published answer for a known private key.
    let alice: PrivateKey = "dwdtCnMYpX08FsFyUbJmRd9ML4frwJkqsXf7pR25LCo="
        .parse()
        .unwrap();
    assert_eq!(
        alice.public_key().to_string(),
        "hSDwCYkwp1R0i33ctD73Wg2/Og0mOBr066SpjqqbTmo="
    );
}
