//! What a device accepts as news from its server, and what it refuses.

use meshnet_connectivity::{ClientTls, Fingerprint as TlsFingerprint};
use meshnet_control_domain::{
    Destination, DeviceId, Generation, Identity, Nonce, Position, SignedSnapshot, Snapshot,
    SnapshotError,
    snapshot::{Device, FORMAT, Network, Peer, Relay, Rule, snapshot_target},
};
use meshnet_tunnel::PrivateKey;

struct Scene {
    server: Identity,
    device: Identity,
    request: Nonce,
}

impl Scene {
    fn new() -> Self {
        Self {
            server: Identity::generate(),
            device: Identity::generate(),
            request: Nonce::random(),
        }
    }

    fn snapshot(&self, generation: Generation, version: u64) -> Snapshot {
        Snapshot {
            format: FORMAT,
            network: Network {
                name: "home".parse().unwrap(),
                prefix: "10.77.0.0/24".parse().unwrap(),
            },
            device: Device {
                id: DeviceId(1),
                name: "laptop".parse().unwrap(),
                path_id: self.device.id(),
                address: "10.77.0.2".parse().unwrap(),
                publishes: vec!["192.168.20.0/24".parse().unwrap()],
            },
            generation,
            version,
            request: self.request,
            issued_at: 1_798_000_000,
            lease_seconds: 86_400,
            stun_server: Some("203.0.113.1:3478".parse().unwrap()),
            relay: Some(Relay {
                address: "203.0.113.1:8080".into(),
                name: "relay".into(),
                tls: ClientTls::Pinned(vec![TlsFingerprint::of(b"a"), TlsFingerprint::of(b"b")]),
            }),
            peers: vec![Peer {
                id: DeviceId(2),
                name: "server".parse().unwrap(),
                tunnel_key: PrivateKey::generate().public_key(),
                path_id: Identity::generate().id(),
                address: "10.77.0.3".parse().unwrap(),
            }],
            rules: vec![
                Rule {
                    source: DeviceId(1),
                    destination: Destination::Device(DeviceId(2)),
                    service: "tcp/443".parse().unwrap(),
                },
                Rule {
                    source: DeviceId(1),
                    destination: Destination::Subnet {
                        gateway: DeviceId(2),
                        prefix: "192.168.10.50/32".parse().unwrap(),
                    },
                    service: "tcp/80".parse().unwrap(),
                },
            ],
        }
    }

    fn open(
        &self,
        signed: &SignedSnapshot,
        held: Option<Position>,
    ) -> Result<Snapshot, SnapshotError> {
        signed.open_answer(self.server.id(), self.device.id(), self.request, held)
    }
}

#[test]
fn arrives_unchanged() {
    let scene = Scene::new();
    let snapshot = scene.snapshot(Generation::random(), 7);
    let signed = snapshot.sign(&scene.server);
    assert_eq!(scene.open(&signed, None), Ok(snapshot.clone()));

    // Stored in two files, or whatever the device likes, and read again after a restart.
    let stored = SignedSnapshot {
        document: signed.document.clone(),
        signature: signed.signature.to_string().parse().unwrap(),
    };
    assert_eq!(
        stored.open_stored(scene.server.id(), scene.device.id()),
        Ok(snapshot)
    );
}

#[test]
fn any_change_on_the_way_is_noticed() {
    let scene = Scene::new();
    let signed = scene.snapshot(Generation::random(), 7).sign(&scene.server);
    for position in (0..signed.document.len()).step_by(5) {
        let mut altered = signed.clone();
        altered.document[position] ^= 1;
        assert_eq!(scene.open(&altered, None), Err(SnapshotError::BadSignature));
    }
    // Even one that means the same.
    let mut longer = signed.clone();
    longer.document.push(b' ');
    assert_eq!(scene.open(&longer, None), Err(SnapshotError::BadSignature));
    // Somebody else's server, also if it copies everything else.
    let forged = scene
        .snapshot(Generation::random(), 7)
        .sign(&Identity::generate());
    assert_eq!(scene.open(&forged, None), Err(SnapshotError::BadSignature));
}

#[test]
fn a_snapshot_for_somebody_else_is_refused() {
    let scene = Scene::new();
    let other = Scene {
        server: scene.server.clone(),
        device: Identity::generate(),
        request: scene.request,
    };
    let for_other = other.snapshot(Generation::random(), 7).sign(&scene.server);
    assert!(other.open(&for_other, None).is_ok());
    assert_eq!(
        scene.open(&for_other, None),
        Err(SnapshotError::OtherDevice)
    );
    assert_eq!(
        for_other.open_stored(scene.server.id(), scene.device.id()),
        Err(SnapshotError::OtherDevice)
    );
}

/// Somebody on the way keeps an answer from the time before a device was removed, and
/// hands it out again and again.
#[test]
fn an_answer_to_an_earlier_question_is_refused() {
    let mut scene = Scene::new();
    let kept = scene.snapshot(Generation::random(), 7).sign(&scene.server);
    assert!(scene.open(&kept, None).is_ok());
    scene.request = Nonce::random();
    assert_eq!(scene.open(&kept, None), Err(SnapshotError::OtherRequest));
}

#[test]
fn the_version_never_goes_back_within_a_generation() {
    let scene = Scene::new();
    let (generation, restored) = (Generation::random(), Generation::random());
    let held = Some(Position {
        generation,
        version: 7,
    });
    let offer = |generation, version| {
        let signed = scene.snapshot(generation, version).sign(&scene.server);
        scene.open(&signed, held).map(|snapshot| snapshot.version)
    };
    assert_eq!(
        offer(generation, 6),
        Err(SnapshotError::Older {
            held: 7,
            offered: 6
        })
    );
    // The same version again renews the lease.
    assert_eq!(offer(generation, 7), Ok(7));
    assert_eq!(offer(generation, 8), Ok(8));
    // The admin said that a backup was restored.
    assert_eq!(offer(restored, 3), Ok(3));
}

#[test]
fn what_this_program_does_not_know_is_not_ignored() {
    let scene = Scene::new();
    let text = String::from_utf8(
        scene
            .snapshot(Generation::random(), 7)
            .sign(&scene.server)
            .document,
    )
    .unwrap();
    let open = |text: String| {
        let signature = scene.server.sign_for(
            meshnet_connectivity::identity::Purpose::Snapshot,
            text.as_bytes(),
        );
        let signature = base64::Engine::encode(&base64::prelude::BASE64_STANDARD, signature);
        let signed = SignedSnapshot {
            document: text.into_bytes(),
            signature: signature.parse().unwrap(),
        };
        scene.open(&signed, None)
    };
    assert!(open(text.clone()).is_ok());
    let machine = r#"{"gateway":2,"prefix":"192.168.10.50/32"}"#;
    for (part, other) in [
        // A later server could limit a rule in more ways.
        (
            r#""service":"tcp/443""#,
            r#""service":"tcp/443","until":1800000000"#,
        ),
        (
            machine,
            r#"{"gateway":2,"prefix":"192.168.10.50/32","port":80}"#,
        ),
        // Never a rule for the gateway itself, whatever is missing.
        (machine, r#"{"gateway":2}"#),
        (machine, r#"{"gateway":2,"prefix":null}"#),
        (machine, r#"{"prefix":"192.168.10.50/32"}"#),
        (machine, r#"{"gateway":2,"prefix":"192.168.10.50/24"}"#),
        (machine, r#""192.168.10.50/32""#),
        (machine, "null"),
        (
            r#""publishes":["192.168.20.0/24"]"#,
            r#""publishes":["192.168.20.1/24"]"#,
        ),
        (r#","publishes":["192.168.20.0/24"]"#, ""),
    ] {
        assert!(text.contains(part), "{part} is not in {text}");
        let result = open(text.replace(part, other));
        assert!(
            matches!(result, Err(SnapshotError::Malformed(_))),
            "{other}: {result:?}"
        );
    }
    for format in [1, 3] {
        assert_eq!(
            open(text.replace(r#""format":2"#, &format!(r#""format":{format},"new":true"#))),
            Err(SnapshotError::UnknownFormat(format))
        );
    }
    assert!(matches!(
        open("[]".into()),
        Err(SnapshotError::Malformed(_))
    ));
}

#[test]
fn a_position_survives_the_request_line() {
    let position = Position {
        generation: Generation::random(),
        version: 12,
    };
    assert_eq!(snapshot_target(None), "/v1/device/snapshot");
    let target = snapshot_target(Some(position));
    let (_, text) = target.split_once("?after=").unwrap();
    assert_eq!(text.parse(), Ok(position));
    for bad in ["", "12", "12.", ".12", "xyz.12"] {
        assert!(bad.parse::<Position>().is_err());
    }
}

/// An agent refuses networks that overlap, and needs no route to what another one covers.
#[test]
fn a_device_is_led_to_what_its_own_rules_name_and_no_further() {
    let mut snapshot = Scene::new().snapshot(Generation::random(), 7);
    let mut behind = |source, gateway, prefix: &str| {
        snapshot.rules.push(Rule {
            source: DeviceId(source),
            destination: Destination::Subnet {
                gateway: DeviceId(gateway),
                prefix: prefix.parse().unwrap(),
            },
            service: "ping".parse().unwrap(),
        });
    };
    behind(1, 2, "192.168.10.50/32"); // again, for another service
    behind(1, 2, "192.168.10.0/26");
    behind(1, 2, "192.168.10.64/26"); // next to it
    behind(1, 2, "10.1.2.3/32");
    behind(1, 2, "10.1.0.0/16");
    behind(1, 3, "172.16.0.0/12"); // somebody else's
    behind(2, 1, "192.168.20.0/24"); // what others may use here
    let networks = |gateway| -> Vec<_> {
        let networks = snapshot.networks_behind(DeviceId(gateway)).into_iter();
        networks.map(|prefix| prefix.to_string()).collect()
    };
    assert_eq!(
        networks(2),
        ["10.1.0.0/16", "192.168.10.0/26", "192.168.10.64/26"]
    );
    assert_eq!(networks(3), ["172.16.0.0/12"]);
    assert!(networks(1).is_empty() && networks(4).is_empty());
}
