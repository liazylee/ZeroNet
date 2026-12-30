//! What a device accepts as news from its server, and what it refuses.

use meshnet_connectivity::{ClientTls, Fingerprint as TlsFingerprint};
use meshnet_control_domain::{
    DeviceId, Generation, Identity, Nonce, Position, SignedSnapshot, Snapshot, SnapshotError,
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
            rules: vec![Rule {
                source: DeviceId(1),
                destination: DeviceId(2),
                service: "tcp/443".parse().unwrap(),
            }],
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
    // A later server could limit a rule to one machine behind the gateway.
    let narrower = text.replace(
        r#""service":"tcp/443""#,
        r#""service":"tcp/443","subnet":"192.168.10.50/32""#,
    );
    assert_ne!(narrower, text);
    assert!(matches!(open(narrower), Err(SnapshotError::Malformed(_))));
    assert_eq!(
        open(text.replace(r#""format":1"#, r#""format":2,"new":true"#)),
        Err(SnapshotError::UnknownFormat(2))
    );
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
