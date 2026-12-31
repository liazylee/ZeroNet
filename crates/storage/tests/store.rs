//! The promises of the store: all or nothing, one owner per address, no way back for
//! rights that were taken away.

use std::{
    collections::HashSet,
    fs,
    net::Ipv4Addr,
    path::PathBuf,
    sync::{Arc, Barrier},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use meshnet_control_domain::{
    ClientTls, Destination, DeviceId, DeviceState, Fingerprint, Identity, Nonce, Prefix,
    Registration, Snapshot, snapshot::Relay,
};
use meshnet_storage::{
    AuditEntry, Device, Error, MAX_PENDING, NewNetwork, Overview, Published, Refusal, Rule,
    Settings, Store,
};
use meshnet_tunnel::PrivateKey;
use rusqlite::Connection;

const LEASE: u64 = 24 * 3600;

fn at(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_800_000_000 + seconds)
}

/// A folder of its own, deleted at the end.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let folder = std::env::temp_dir().join(format!("ct6-store-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir(&folder).unwrap();
        Self(folder)
    }

    fn file(&self) -> PathBuf {
        self.0.join("control.db")
    }

    fn create(&self, prefix: &str) -> Store {
        let network = NewNetwork {
            name: &"home".parse().unwrap(),
            prefix: prefix.parse().unwrap(),
            server_key: &Identity::from_bytes([7; 32]),
            admin_token_hash: [1; 32],
        };
        Store::create(&self.file(), network, at(0)).unwrap();
        Store::open(&self.file()).unwrap()
    }

    /// Around our own code, as a mistake in it would be.
    fn raw(&self) -> Connection {
        let db = Connection::open(self.file()).unwrap();
        db.pragma_update(None, "foreign_keys", true).unwrap();
        db
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn wish(name: &str) -> Registration {
    Registration {
        name: name.parse().unwrap(),
        tunnel_key: PrivateKey::generate().public_key(),
        admission: None,
    }
}

fn register(store: &mut Store, name: &str) -> Device {
    store
        .register(Identity::generate().id(), &wish(name), at(0))
        .unwrap()
}

fn join(store: &mut Store, name: &str) -> Device {
    let device = register(store, name);
    store
        .approve(device.id, device.fingerprint(), at(0))
        .unwrap()
}

fn refusal<T: std::fmt::Debug>(result: Result<T, Error>) -> Refusal {
    match result {
        Err(Error::Refused(refusal)) => refusal,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

fn snapshot(store: &mut Store, device: &Device) -> Snapshot {
    store
        .snapshot(device.path_id, Nonce::random(), at(0))
        .unwrap()
}

fn to(device: &Device) -> Destination {
    Destination::Device(device.id)
}

fn behind(gateway: &Device, machines: &str) -> Destination {
    Destination::Subnet {
        gateway: gateway.id,
        prefix: prefix(machines),
    }
}

fn prefix(text: &str) -> Prefix {
    Prefix::of_machines(text).unwrap()
}

/// Everything that a change could change.
type Everything = (
    Overview,
    Vec<Device>,
    Vec<Rule>,
    Vec<Published>,
    Vec<AuditEntry>,
    [u8; 32],
);

fn everything(store: &Store) -> Everything {
    (
        store.overview(at(0)).unwrap(),
        store.devices(None).unwrap(),
        store.rules().unwrap(),
        store.published().unwrap(),
        store.audit(None, 10_000).unwrap(),
        store.admin_token_hash().unwrap(),
    )
}

fn ip(last: u8) -> Option<Ipv4Addr> {
    Some(Ipv4Addr::new(10, 77, 0, last))
}

#[test]
fn a_device_joins_is_connected_and_leaves() {
    let folder = Folder::new("life");
    let mut store = folder.create("10.77.0.0/24");
    let (laptop, server) = (
        register(&mut store, "laptop"),
        register(&mut store, "server"),
    );
    assert_eq!((laptop.state, laptop.address), (DeviceState::Pending, None));
    assert_eq!(
        store.version().unwrap(),
        1,
        "strangers cannot make members ask for news"
    );

    let laptop = store
        .approve(laptop.id, laptop.fingerprint(), at(1))
        .unwrap();
    let server = store
        .approve(server.id, server.fingerprint(), at(2))
        .unwrap();
    assert_eq!((laptop.address, server.address), (ip(2), ip(3)));
    store
        .add_rule(laptop.id, to(&server), "tcp/443".parse().unwrap(), at(3))
        .unwrap();
    assert_eq!(store.version().unwrap(), 4);
    let news = snapshot(&mut store, &server);
    assert_eq!((news.peers.len(), news.rules.len()), (1, 1));
    assert_eq!(news.peers[0].path_id, laptop.path_id);

    // Everything is there after a restart.
    let before = everything(&store);
    drop(store);
    let mut store = Store::open(&folder.file()).unwrap();
    assert_eq!(everything(&store), before);
    assert_eq!(store.server_key().unwrap().to_bytes(), [7; 32]);

    let gone = store.remove(laptop.id, at(4)).unwrap();
    assert_eq!((gone.state, gone.address), (DeviceState::Removed, None));
    assert_eq!(store.rules().unwrap(), []);
    let news = snapshot(&mut store, &server);
    assert_eq!(
        (news.version, news.peers.len(), news.rules.len()),
        (5, 0, 0)
    );

    let log = store.audit(None, 100).unwrap();
    let actions: Vec<_> = log
        .iter()
        .rev()
        .map(|entry| (entry.actor.as_str(), entry.action.as_str(), entry.version))
        .collect();
    assert_eq!(
        actions,
        [
            ("console", "network created", 1),
            ("device 1", "asked to join", 1),
            ("device 2", "asked to join", 1),
            ("admin", "device approved", 2),
            ("admin", "device approved", 3),
            ("admin", "rule added", 4),
            ("admin", "device removed", 5),
        ]
    );
    // In pages, newest first.
    assert_eq!(store.audit(Some(log[2].id), 2).unwrap(), log[3..5]);
    assert_eq!(store.audit(Some(u64::MAX), 100).unwrap(), log);
}

#[test]
fn only_members_get_a_snapshot_and_only_of_their_own_business() {
    let folder = Folder::new("visibility");
    let mut store = folder.create("10.77.0.0/24");
    let [a, b, c, d] = ["a", "b", "c", "d"].map(|name| join(&mut store, name));
    for (source, destination, service) in [(&a, &b, "ping"), (&a, &b, "tcp/22"), (&c, &a, "tcp")] {
        store
            .add_rule(source.id, to(destination), service.parse().unwrap(), at(0))
            .unwrap();
    }
    let mut seen = |device: &Device| {
        let news = snapshot(&mut store, device);
        assert_eq!(news.device.path_id, device.path_id);
        let names: Vec<_> = news
            .peers
            .iter()
            .map(|peer| peer.name.to_string())
            .collect();
        (names.join(" "), news.rules.len())
    };
    assert_eq!(seen(&a), ("b c".into(), 3));
    assert_eq!(seen(&b), ("a".into(), 2));
    assert_eq!(seen(&c), ("a".into(), 1));
    assert_eq!(seen(&d), ("".into(), 0));

    let mut ask = |path_id| refusal(store.snapshot(path_id, Nonce::random(), at(0)));
    assert_eq!(ask(Identity::generate().id()), Refusal::NotRegistered);
    let waiting = register(&mut store, "e");
    let rejected = register(&mut store, "f");
    store.reject(rejected.id, at(0)).unwrap();
    store.remove(b.id, at(0)).unwrap();
    for (device, state) in [
        (waiting, DeviceState::Pending),
        (rejected, DeviceState::Rejected),
        (b, DeviceState::Removed),
    ] {
        assert_eq!(
            refusal(store.snapshot(device.path_id, Nonce::random(), at(0))),
            Refusal::NotApproved(state)
        );
    }
}

/// Two programs with the same database, which is worse than anything the server does.
#[test]
fn approvals_at_the_same_time_never_share_an_address() {
    const DEVICES: usize = 60;
    let folder = Folder::new("race");
    let mut store = folder.create("10.77.0.0/26"); // 61 addresses for devices
    let devices: Arc<Vec<Device>> = Arc::new(
        (0..DEVICES)
            .map(|n| register(&mut store, &format!("d{n}")))
            .collect(),
    );
    let start = Arc::new(Barrier::new(4));
    let workers: Vec<_> = (0..4)
        .map(|worker| {
            let (devices, start, file) = (devices.clone(), start.clone(), folder.file());
            thread::spawn(move || {
                let mut store = Store::open(&file).unwrap();
                start.wait();
                // Two workers for every device, so half of the approvals are repeated.
                for device in devices.iter().skip(worker % 2).step_by(2) {
                    let approved = store.approve(device.id, device.fingerprint(), at(0));
                    assert!(approved.unwrap().address.is_some());
                }
            })
        })
        .collect();
    for worker in workers {
        worker.join().unwrap();
    }
    let addresses: HashSet<_> = store
        .devices(Some(DeviceState::Approved))
        .unwrap()
        .iter()
        .map(|device| device.address.unwrap())
        .collect();
    assert_eq!(addresses.len(), DEVICES);
    // Repeated approvals changed nothing and were not logged.
    assert_eq!(store.version().unwrap(), 1 + DEVICES as u64);
    let log = store.audit(None, 1000).unwrap();
    assert_eq!(log.len(), 1 + 2 * DEVICES);
}

#[test]
fn a_full_network_leaves_nothing_half_done() {
    let folder = Folder::new("full");
    let mut store = folder.create("10.77.0.0/30"); // room for one device
    let first = join(&mut store, "first");
    let second = register(&mut store, "second");
    let before = everything(&store);
    let approve = |store: &mut Store, now| store.approve(second.id, second.fingerprint(), now);
    assert!(matches!(
        refusal(approve(&mut store, at(0))),
        Refusal::NoAddress(_)
    ));
    assert_eq!(everything(&store), before);

    // An address that was given back is not free yet.
    store.remove(first.id, at(10)).unwrap();
    let before = everything(&store);
    assert!(matches!(
        refusal(approve(&mut store, at(10 + LEASE))),
        Refusal::NoAddress(full) if full.next_free == Some(at(11 + LEASE))
    ));
    assert_eq!(everything(&store), before);
    // What the admin reads agrees with what an approval would find.
    let resting = |store: &Store, now| store.overview(now).unwrap().resting_addresses;
    assert_eq!(resting(&store, at(10 + LEASE)), 1);
    assert_eq!(resting(&store, at(11 + LEASE)), 0);
    let second = approve(&mut store, at(11 + LEASE)).unwrap();
    assert_eq!(second.address, ip(2));
    assert_eq!(resting(&store, at(10)), 0);

    let small = NewNetwork {
        name: &"small".parse().unwrap(),
        prefix: "10.77.0.0/32".parse().unwrap(),
        server_key: &Identity::generate(),
        admin_token_hash: [1; 32],
    };
    let file = folder.0.join("small.db");
    assert!(matches!(
        Store::create(&file, small, at(0)),
        Err(Error::PrefixTooSmall(_))
    ));
    assert!(!file.exists());
}

/// The lease was 24 hours when the snapshots were given out. Making it short afterwards
/// does not call them back.
#[test]
fn an_address_rests_until_the_longest_promise_has_ended() {
    let folder = Folder::new("lease");
    let mut store = folder.create("10.77.0.0/30");
    let first = join(&mut store, "first");
    let second = register(&mut store, "second");
    let short = Settings {
        lease_seconds: 300,
        ..Settings::default()
    };
    assert!(store.apply_settings(&short, at(1000)).unwrap());
    // Restarting with the same settings must not prolong anything.
    assert!(!store.apply_settings(&short, at(2000)).unwrap());
    store.remove(first.id, at(3000)).unwrap();

    let mut approve = |now| store.approve(second.id, second.fingerprint(), now);
    assert!(approve(at(3000 + 301)).is_err());
    assert!(approve(at(1000 + LEASE)).is_err());
    assert!(approve(at(1001 + LEASE)).is_ok());

    // From now on only the short lease counts.
    store.remove(second.id, at(1000 + 3 * LEASE)).unwrap();
    let mut approve = |now| store.approve(first.id, first.fingerprint(), now);
    assert!(approve(at(1300 + 3 * LEASE)).is_err());
    assert!(approve(at(1301 + 3 * LEASE)).is_ok());
}

/// Every kind of change, with an audit log that cannot be written.
#[test]
fn without_an_audit_entry_nothing_changes() {
    let folder = Folder::new("audit");
    let mut store = folder.create("10.77.0.0/24");
    let (a, b) = (join(&mut store, "a"), join(&mut store, "b"));
    let waiting = register(&mut store, "c");
    let (rule, _) = store
        .add_rule(a.id, to(&b), "ping".parse().unwrap(), at(0))
        .unwrap();
    let (lan, _) = store
        .publish(b.id, prefix("192.168.10.0/24"), at(0))
        .unwrap();
    folder
        .raw()
        .execute_batch(
            "CREATE TRIGGER broken BEFORE INSERT ON audit BEGIN SELECT RAISE(ABORT, 'no'); END;",
        )
        .unwrap();
    let before = everything(&store);
    let stranger = Identity::generate().id();
    let new_settings = Settings {
        lease_seconds: 600,
        ..Settings::default()
    };
    let name = "new".parse().unwrap();
    let tcp = "tcp".parse().unwrap();
    type Attempt<'a> = (&'a str, Box<dyn Fn(&mut Store) -> bool + 'a>);
    let attempts: Vec<Attempt> = vec![
        (
            "register",
            Box::new(|s| s.register(stranger, &wish("d"), at(1)).is_err()),
        ),
        (
            "approve",
            Box::new(|s| s.approve(waiting.id, waiting.fingerprint(), at(1)).is_err()),
        ),
        ("reject", Box::new(|s| s.reject(waiting.id, at(1)).is_err())),
        (
            "rename",
            Box::new(|s| s.rename(a.id, &name, at(1)).is_err()),
        ),
        ("remove", Box::new(|s| s.remove(a.id, at(1)).is_err())),
        (
            "add rule",
            Box::new(|s| s.add_rule(b.id, to(&a), tcp, at(1)).is_err()),
        ),
        (
            "remove rule",
            Box::new(|s| s.remove_rule(rule.id, at(1)).is_err()),
        ),
        (
            "publish",
            Box::new(|s| s.publish(b.id, prefix("10.9.0.0/16"), at(1)).is_err()),
        ),
        ("withdraw", Box::new(|s| s.withdraw(lan.id, at(1)).is_err())),
        (
            "settings",
            Box::new(|s| s.apply_settings(&new_settings, at(1)).is_err()),
        ),
        (
            "token",
            Box::new(|s| s.replace_admin_token([9; 32], at(1)).is_err()),
        ),
        (
            "restored",
            Box::new(|s| s.declare_restored([9; 32], at(1)).is_err()),
        ),
    ];
    for (what, attempt) in &attempts {
        assert!(attempt(&mut store), "{what} should fail");
        assert_eq!(everything(&store), before, "{what} left something behind");
    }
    // The same attempts work once the log does.
    folder.raw().execute_batch("DROP TRIGGER broken").unwrap();
    assert!(!attempts[0].1(&mut store));
}

/// Removing a device takes four steps. Here the last one fails, for example on a full disk.
#[test]
fn a_change_that_breaks_in_the_middle_is_undone() {
    let folder = Folder::new("middle");
    let mut store = folder.create("10.77.0.0/24");
    let (a, b) = (join(&mut store, "a"), join(&mut store, "b"));
    store
        .add_rule(a.id, to(&b), "ping".parse().unwrap(), at(0))
        .unwrap();
    folder
        .raw()
        .execute_batch(
            "CREATE TRIGGER broken BEFORE INSERT ON resting_address
             BEGIN SELECT RAISE(ABORT, 'no'); END;",
        )
        .unwrap();
    let before = everything(&store);
    assert!(matches!(store.remove(a.id, at(1)), Err(Error::Database(_))));
    assert_eq!(everything(&store), before);
}

/// What the schema refuses even if our code asks for it.
#[test]
fn the_schema_itself_refuses_a_wrong_network() {
    let folder = Folder::new("schema");
    let mut store = folder.create("10.77.0.0/24");
    let (a, b) = (join(&mut store, "a"), join(&mut store, "b"));
    let c = register(&mut store, "c");
    let d = join(&mut store, "d");
    store.remove(d.id, at(0)).unwrap();
    store
        .add_rule(a.id, to(&b), "ping".parse().unwrap(), at(0))
        .unwrap();
    let before = everything(&store);
    let db = folder.raw();
    let (a, b, c) = (a.id.0, b.id.0, c.id.0);
    for wrong in [
        // One address, two devices.
        format!("UPDATE device SET address = '10.77.0.2' WHERE id = {b}"),
        // An address without approval, and the reverse.
        format!("UPDATE device SET address = '10.77.0.9' WHERE id = {c}"),
        format!("UPDATE device SET state = 'approved' WHERE id = {c}"),
        // An address that somebody may still know as another device's.
        format!("UPDATE device SET state = 'approved', address = '10.77.0.4' WHERE id = {c}"),
        format!("UPDATE device SET name = 'a' WHERE id = {b}"),
        format!("UPDATE device SET tunnel_key = (SELECT tunnel_key FROM device WHERE id = {a}) WHERE id = {b}"),
        format!("UPDATE device SET state = 'lost' WHERE id = {c}"),
        // Rights for somebody who is not a member, or who is no longer one.
        format!("INSERT INTO rule (source, destination, service) VALUES ({a}, {c}, 'ping')"),
        format!("UPDATE device SET state = 'removed', address = NULL WHERE id = {a}"),
        format!("INSERT INTO rule (source, destination, service) VALUES ({a}, {a}, 'ping')"),
        format!("INSERT INTO rule (source, destination, service) VALUES ({a}, {b}, 'ping')"),
        "INSERT INTO rule (source, destination, service) VALUES (98, 99, 'ping')".into(),
        // History.
        "DELETE FROM audit".into(),
        "UPDATE audit SET actor = 'nobody'".into(),
        "UPDATE OR REPLACE audit SET id = 1 WHERE id = 2".into(),
        "INSERT OR REPLACE INTO audit (id, at, actor, action, detail, version)
         VALUES (3, 0, 'nobody', 'nothing happened', '', 1)".into(),
        "REPLACE INTO audit SELECT * FROM audit".into(),
        "INSERT INTO network SELECT 2, name, prefix, server_secret, admin_token_hash, version, generation, lease_seconds, older_leases_end, stun_server, relay FROM network".into(),
    ] {
        assert!(db.execute_batch(&wrong).is_err(), "{wrong}");
    }
    assert_eq!(everything(&store), before);
}

#[test]
fn asking_twice_changes_nothing() {
    let folder = Folder::new("twice");
    let mut store = folder.create("10.77.0.0/24");
    let (a, b) = (join(&mut store, "a"), join(&mut store, "b"));
    let ping = "ping".parse().unwrap();
    let (rule, new) = store.add_rule(a.id, to(&b), ping, at(0)).unwrap();
    assert!(new);
    let rejected = register(&mut store, "c");
    store.reject(rejected.id, at(0)).unwrap();
    let removed = join(&mut store, "d");
    store.remove(removed.id, at(0)).unwrap();
    let lan = prefix("192.168.10.0/24");
    let (published, new) = store.publish(b.id, lan, at(0)).unwrap();
    assert!(new);
    let camera = behind(&b, "192.168.10.50");
    let (camera_rule, new) = store.add_rule(a.id, camera, ping, at(0)).unwrap();
    assert!(
        new,
        "a rule for a machine is another one than for its gateway"
    );

    let before = everything(&store);
    let again = Registration {
        name: "other".parse().unwrap(),
        tunnel_key: a.tunnel_key,
        admission: None,
    };
    assert_eq!(store.register(a.path_id, &again, at(9)).unwrap(), a);
    assert_eq!(store.approve(a.id, a.fingerprint(), at(9)).unwrap(), a);
    assert_eq!(store.rename(a.id, &a.name, at(9)).unwrap(), a);
    store.reject(rejected.id, at(9)).unwrap();
    store.remove(removed.id, at(9)).unwrap();
    assert_eq!(
        store.add_rule(a.id, to(&b), ping, at(9)).unwrap(),
        (rule, false)
    );
    assert_eq!(
        store.add_rule(a.id, camera, ping, at(9)).unwrap(),
        (camera_rule, false)
    );
    assert_eq!(store.publish(b.id, lan, at(9)).unwrap(), (published, false));
    assert_eq!(everything(&store), before);
}

#[test]
fn the_admin_approves_only_what_was_compared() {
    let folder = Folder::new("fingerprint");
    let mut store = folder.create("10.77.0.0/24");
    // Mallory is first, with the server's name and public tunnel key.
    let (real, mallory) = (Identity::generate().id(), Identity::generate().id());
    let wish = wish("server");
    let fake = store.register(mallory, &wish, at(0)).unwrap();
    let device = store.register(real, &wish, at(0)).unwrap();

    // The server shows this on its own screen.
    let shown = Fingerprint::of(real, wish.tunnel_key);
    assert_eq!(
        refusal(store.approve(fake.id, shown, at(0))),
        Refusal::WrongFingerprint(fake.id)
    );
    store.approve(device.id, shown, at(0)).unwrap();
    // And should somebody approve both, there is still one owner of the key and the name.
    assert_eq!(
        refusal(store.approve(fake.id, fake.fingerprint(), at(0))),
        Refusal::NameTaken {
            name: wish.name.clone(),
            other: device.id
        }
    );
    store
        .rename(fake.id, &"harmless".parse().unwrap(), at(0))
        .unwrap();
    assert_eq!(
        refusal(store.approve(fake.id, fake.fingerprint(), at(0))),
        Refusal::TunnelKeyTaken(device.id)
    );

    // Nor can a device change its tunnel key between the comparison and the approval.
    let other = Registration {
        name: "x".parse().unwrap(),
        tunnel_key: PrivateKey::generate().public_key(),
        admission: None,
    };
    assert_eq!(
        refusal(store.register(mallory, &other, at(0))),
        Refusal::OtherTunnelKey
    );
    let zero = Registration {
        name: "x".parse().unwrap(),
        tunnel_key: format!("{}=", "A".repeat(43)).parse().unwrap(),
        admission: None,
    };
    assert_eq!(
        refusal(store.register(Identity::generate().id(), &zero, at(0))),
        Refusal::UnusableTunnelKey
    );
}

#[test]
fn a_device_that_comes_back_finds_no_old_rights_and_no_old_address() {
    let folder = Folder::new("back");
    let mut store = folder.create("10.77.0.0/24");
    let (a, b) = (join(&mut store, "a"), join(&mut store, "b"));
    store
        .add_rule(a.id, to(&b), "tcp".parse().unwrap(), at(0))
        .unwrap();
    store.remove(a.id, at(0)).unwrap();
    let back = store.approve(a.id, a.fingerprint(), at(1)).unwrap();
    assert_eq!((a.address, back.address), (ip(2), ip(4)));
    assert_eq!(snapshot(&mut store, &back).peers, []);
}

#[test]
fn the_waiting_list_has_an_end() {
    let folder = Folder::new("pending");
    let mut store = folder.create("10.77.0.0/24");
    let devices: Vec<_> = (0..MAX_PENDING)
        .map(|n| register(&mut store, &format!("d{n}")))
        .collect();
    let before = everything(&store);
    let too_many =
        |store: &mut Store| store.register(Identity::generate().id(), &wish("late"), at(0));
    assert_eq!(refusal(too_many(&mut store)), Refusal::TooManyPending);
    // Those who wait may still ask how it stands.
    let same = Registration {
        name: devices[0].name.clone(),
        tunnel_key: devices[0].tunnel_key,
        admission: None,
    };
    store.register(devices[0].path_id, &same, at(0)).unwrap();
    assert_eq!(everything(&store), before);
    store.reject(devices[0].id, at(0)).unwrap();
    too_many(&mut store).unwrap();
}

#[test]
fn settings_reach_every_device_and_a_restored_backup_starts_a_new_generation() {
    let folder = Folder::new("settings");
    let mut store = folder.create("10.77.0.0/24");
    let device = join(&mut store, "a");
    let old = snapshot(&mut store, &device);
    let settings = Settings {
        lease_seconds: 3600,
        stun_server: Some("203.0.113.1:3478".parse().unwrap()),
        relay: Some(Relay {
            address: "relay.example:443".into(),
            name: "relay".into(),
            tls: ClientTls::PublicCa,
        }),
    };
    assert!(store.apply_settings(&settings, at(0)).unwrap());
    let new = snapshot(&mut store, &device);
    assert_eq!(
        (new.lease_seconds, new.stun_server, &new.relay),
        (3600, settings.stun_server, &settings.relay)
    );
    assert_eq!(
        (new.version, new.generation),
        (old.version + 1, old.generation)
    );
    for lease_seconds in [0, 299, 30 * 24 * 3600 + 1] {
        let bad = Settings {
            lease_seconds,
            ..Settings::default()
        };
        assert_eq!(
            refusal(store.apply_settings(&bad, at(0))),
            Refusal::LeaseOutOfRange
        );
    }

    store.declare_restored([9; 32], at(0)).unwrap();
    assert_eq!(store.admin_token_hash().unwrap(), [9; 32]);
    let restored = snapshot(&mut store, &device);
    assert_ne!(restored.generation, new.generation);
    assert_eq!(restored.version, new.version + 1);
}

#[test]
fn files_that_are_not_ours_are_left_alone() {
    let folder = Folder::new("files");
    assert!(Store::open(&folder.file()).is_err());
    assert!(!folder.file().exists(), "looking must not create a file");
    fs::write(folder.file(), "").unwrap();
    assert!(matches!(Store::open(&folder.file()), Err(Error::NoNetwork)));
    fs::remove_file(folder.file()).unwrap();

    // What an interrupted `create` may leave is in nobody's way.
    for helper in ["", "-wal", "-shm", "-journal"] {
        fs::write(folder.0.join(format!("control.unfinished{helper}")), "x").unwrap();
    }
    let store = folder.create("10.77.0.0/24");
    for file in fs::read_dir(&folder.0).unwrap() {
        let name = file.unwrap().file_name().into_string().unwrap();
        assert!(name.starts_with("control.db"), "{name} was left behind");
    }
    let network = NewNetwork {
        name: &"other".parse().unwrap(),
        prefix: "10.78.0.0/24".parse().unwrap(),
        server_key: &Identity::generate(),
        admin_token_hash: [2; 32],
    };
    assert!(matches!(
        Store::create(&folder.file(), network, at(0)),
        Err(Error::Create(_))
    ));
    assert_eq!(store.overview(at(0)).unwrap().name.as_str(), "home");
    #[cfg(unix)]
    for file in fs::read_dir(&folder.0).unwrap() {
        use std::os::unix::fs::PermissionsExt;
        let file = file.unwrap();
        let mode = file.metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "{:?}", file.file_name());
    }

    folder
        .raw()
        .pragma_update(None, "user_version", 99)
        .unwrap();
    assert!(matches!(
        Store::open(&folder.file()),
        Err(Error::NewerProgram)
    ));
    assert!(matches!(
        Store::open_beside(&folder.file()),
        Err(Error::OtherProgram)
    ));
}

/// One page of an index is gone. Whoever only uses the database may not notice for long.
#[test]
fn damage_is_found_and_left_as_it_is() {
    let folder = Folder::new("damage");
    drop(folder.create("10.77.0.0/24"));
    Store::check(&folder.file()).unwrap();
    let one_number = |query| {
        let db = folder.raw();
        db.query_row(query, [], |row| row.get::<_, usize>(0))
            .unwrap()
    };
    let size = one_number("PRAGMA page_size");
    let page = one_number("SELECT rootpage FROM sqlite_schema WHERE name = 'device_by_state'");
    let mut content = fs::read(folder.file()).unwrap();
    content[size * (page - 1)..size * page].fill(0);
    fs::write(folder.file(), &content).unwrap();
    assert!(matches!(
        Store::check(&folder.file()),
        Err(Error::Damaged(_))
    ));
    assert!(fs::read(folder.file()).unwrap() == content);

    fs::write(folder.file(), "").unwrap();
    assert!(matches!(
        Store::check(&folder.file()),
        Err(Error::NoNetwork)
    ));
}

#[test]
fn unknown_ids_are_refused_also_absurd_ones() {
    let folder = Folder::new("ids");
    let mut store = folder.create("10.77.0.0/24");
    let a = join(&mut store, "a");
    let ping = "ping".parse().unwrap();
    for id in [0, 99, u64::MAX] {
        let unknown = Refusal::UnknownDevice(DeviceId(id));
        assert_eq!(refusal(store.reject(DeviceId(id), at(0))), unknown);
        assert_eq!(refusal(store.remove(DeviceId(id), at(0))), unknown);
        assert_eq!(
            refusal(store.add_rule(a.id, Destination::Device(DeviceId(id)), ping, at(0))),
            unknown
        );
        assert_eq!(
            refusal(store.remove_rule(id, at(0))),
            Refusal::UnknownRule(id)
        );
        assert_eq!(
            refusal(store.publish(DeviceId(id), prefix("192.168.10.0/24"), at(0))),
            unknown
        );
        assert_eq!(
            refusal(store.withdraw(id, at(0))),
            Refusal::UnknownPublished(id)
        );
    }
    assert_eq!(
        refusal(store.add_rule(a.id, to(&a), ping, at(0))),
        Refusal::SourceIsDestination
    );
}

/// Publishing shows the way and permits nothing. And whoever may use one camera hears of that
/// camera, not of the network around it.
#[test]
fn a_network_is_published_used_and_withdrawn() {
    let folder = Folder::new("published");
    let mut store = folder.create("10.77.0.0/24");
    let [laptop, factory, guest] = ["laptop", "factory", "guest"].map(|n| join(&mut store, n));
    let version = store.version().unwrap();
    let lan = prefix("192.168.10.0/24");
    let (published, _) = store.publish(factory.id, lan, at(0)).unwrap();
    assert_eq!(store.version().unwrap(), version + 1);
    let news = snapshot(&mut store, &factory);
    assert_eq!(news.device.publishes, [lan]);
    assert_eq!((news.rules.len(), news.peers.len()), (0, 0));
    assert_eq!(snapshot(&mut store, &laptop).peers, []);

    let mut allow = |destination, service: &str| {
        let service = service.parse().unwrap();
        let (rule, _) = store
            .add_rule(laptop.id, destination, service, at(0))
            .unwrap();
        rule
    };
    let own = allow(to(&factory), "tcp/22");
    let camera = allow(behind(&factory, "192.168.10.50"), "tcp/443");
    let printers = allow(behind(&factory, "192.168.10.48/29"), "tcp/631");
    let nas = allow(behind(&factory, "192.168.10.9"), "tcp/445");
    let news = snapshot(&mut store, &laptop);
    // The camera is one of the printers' addresses, so the block leads there too.
    assert_eq!(
        news.networks_behind(factory.id),
        [prefix("192.168.10.9"), prefix("192.168.10.48/29")]
    );
    assert_eq!(news.device.publishes, []);
    let sent = String::from_utf8(news.sign(&Identity::generate()).document).unwrap();
    assert!(!sent.contains("192.168.10.0/24"), "{sent}");
    // The gateway gets the same rules, but none of them leads it anywhere.
    let news = snapshot(&mut store, &factory);
    assert_eq!(news.rules.len(), 4);
    assert_eq!(news.networks_behind(factory.id), []);
    let news = snapshot(&mut store, &guest);
    assert_eq!((news.rules.len(), news.peers.len()), (0, 0));

    // What a restart must not lose.
    let before = everything(&store);
    drop(store);
    let mut store = Store::open(&folder.file()).unwrap();
    assert_eq!(everything(&store), before);

    let (gone, rules) = store.withdraw(published.id, at(1)).unwrap();
    assert_eq!(gone, published);
    assert_eq!(rules, [camera, printers, nas]);
    assert_eq!(store.rules().unwrap(), [own]);
    let news = snapshot(&mut store, &laptop);
    assert_eq!(
        (news.rules.len(), news.networks_behind(factory.id)),
        (1, vec![])
    );
    let log = &store.audit(None, 1).unwrap()[0];
    assert_eq!(log.action, "network withdrawn");
    // Enough to do it all again by hand.
    for part in [
        "192.168.10.0/24 behind factory (device 2), rules: 3",
        "laptop (device 1) -> 192.168.10.50/32 behind factory (device 2) tcp/443",
        "laptop (device 1) -> 192.168.10.48/29 behind factory (device 2) tcp/631",
        "laptop (device 1) -> 192.168.10.9/32 behind factory (device 2) tcp/445",
    ] {
        assert!(log.detail.contains(part), "{}", log.detail);
    }

    // The same network again, here or elsewhere, brings no old rights back.
    let (again, new) = store.publish(guest.id, lan, at(2)).unwrap();
    assert!(new && again.id > published.id);
    assert_eq!(snapshot(&mut store, &laptop).rules.len(), 1);
}

#[test]
fn a_gateway_that_is_removed_takes_its_networks_along() {
    let folder = Folder::new("gateway-gone");
    let mut store = folder.create("10.77.0.0/24");
    let [laptop, factory, spare] = ["laptop", "factory", "spare"].map(|n| join(&mut store, n));
    let lan = prefix("192.168.10.0/24");
    let camera = |gateway| behind(gateway, "192.168.10.50");
    let ping = "ping".parse().unwrap();
    store.publish(factory.id, lan, at(0)).unwrap();
    store
        .add_rule(laptop.id, camera(&factory), ping, at(0))
        .unwrap();

    store.remove(factory.id, at(1)).unwrap();
    assert_eq!(
        (store.published().unwrap(), store.rules().unwrap()),
        (vec![], vec![])
    );
    // One step for the devices. The log keeps the rules, for whoever sets up another gateway.
    let log = store.audit(None, 2).unwrap();
    assert_eq!(log[0].version, log[1].version);
    assert_eq!(
        (log[0].action.as_str(), log[1].action.as_str()),
        ("device removed", "network withdrawn")
    );
    let rule = "laptop (device 1) -> 192.168.10.50/32 behind factory (device 2) ping";
    assert!(log[1].detail.contains(rule), "{}", log[1].detail);
    // Somebody else can take over, and the old one comes back with nothing.
    store.publish(spare.id, lan, at(2)).unwrap();
    store
        .approve(factory.id, factory.fingerprint(), at(2))
        .unwrap();
    assert_eq!(snapshot(&mut store, &factory).device.publishes, []);
    assert_eq!(
        refusal(store.add_rule(laptop.id, camera(&factory), ping, at(2))),
        Refusal::NotPublished {
            gateway: factory.id,
            prefix: prefix("192.168.10.50")
        }
    );
    // A visitor that leaves takes only its own rules.
    store
        .add_rule(laptop.id, camera(&spare), ping, at(2))
        .unwrap();
    store.remove(laptop.id, at(3)).unwrap();
    assert_eq!(
        (
            store.published().unwrap().len(),
            store.rules().unwrap().len()
        ),
        (1, 0)
    );
}

#[test]
fn what_cannot_be_published_or_named_in_a_rule() {
    let folder = Folder::new("not-published");
    let mut store = folder.create("10.77.0.0/24");
    let [laptop, factory, other] = ["laptop", "factory", "other"].map(|n| join(&mut store, n));
    let waiting = register(&mut store, "waiting");
    let settings = Settings {
        stun_server: Some("192.168.20.7:3478".parse().unwrap()),
        relay: Some(Relay {
            address: "[::ffff:192.168.20.8]:8080".into(),
            name: "relay".into(),
            tls: ClientTls::PublicCa,
        }),
        ..Settings::default()
    };
    store.apply_settings(&settings, at(0)).unwrap();
    let (lan, _) = store
        .publish(factory.id, prefix("192.168.10.0/24"), at(0))
        .unwrap();
    store
        .publish(factory.id, prefix("192.168.20.0/24"), at(0))
        .unwrap();
    let before = everything(&store);

    let mut publish =
        |gateway: &Device, text| refusal(store.publish(gateway.id, prefix(text), at(1)));
    assert!(matches!(
        publish(&waiting, "192.168.30.0/24"),
        Refusal::WrongState { .. }
    ));
    // Somebody on the internet has these, and devices would send what is theirs elsewhere.
    for public in [
        "1.1.1.1",
        "203.0.113.0/24",
        "100.64.0.0/10",
        "172.0.0.0/8",
        "192.168.0.0/15",
    ] {
        assert_eq!(publish(&other, public), Refusal::NotPrivate(prefix(public)));
    }
    for no_place in ["127.0.0.0/8", "169.254.1.0/24", "224.0.0.0/8"] {
        assert_eq!(
            publish(&other, no_place),
            Refusal::NotPrivate(prefix(no_place))
        );
    }
    for text in ["10.77.0.0/24", "10.77.0.9", "10.0.0.0/8"] {
        assert!(
            matches!(
                publish(&other, text),
                Refusal::OverlapsVirtualNetwork { .. }
            ),
            "{text}"
        );
    }
    // The same, a part, and one around it. For the gateway itself too.
    for gateway in [&other, &factory] {
        for text in [
            "192.168.10.0/24",
            "192.168.10.50",
            "192.168.10.128/25",
            "192.168.0.0/16",
        ] {
            if gateway == &factory && text == "192.168.10.0/24" {
                continue; // That is asking twice.
            }
            assert_eq!(
                publish(gateway, text),
                Refusal::OverlapsPublished {
                    prefix: prefix(text),
                    other: lan
                },
            );
        }
    }

    let tcp = "tcp".parse().unwrap();
    let mut rule = |destination| refusal(store.add_rule(laptop.id, destination, tcp, at(1)));
    // Next to it, around it, and behind somebody else.
    for destination in [
        behind(&factory, "192.168.11.1"),
        behind(&factory, "192.168.9.255"),
        behind(&factory, "192.168.10.0/23"),
        behind(&other, "192.168.10.50"),
    ] {
        assert!(
            matches!(rule(destination), Refusal::NotPublished { .. }),
            "{destination:?}"
        );
    }
    // Two published networks side by side are not one.
    for (text, server) in [
        ("192.168.20.7", "192.168.20.7:3478"),
        ("192.168.20.8/31", "[::ffff:192.168.20.8]:8080"),
        ("192.168.20.0/24", "192.168.20.7:3478"),
    ] {
        let expected = Refusal::HidesServer {
            prefix: prefix(text),
            server: server.parse().unwrap(),
        };
        assert_eq!(rule(behind(&factory, text)), expected);
    }
    assert_eq!(
        refusal(store.add_rule(factory.id, behind(&factory, "192.168.10.50"), tcp, at(1))),
        Refusal::SourceIsDestination
    );
    assert_eq!(everything(&store), before);

    // The machine beside the servers is fine, until somebody moves the relay there.
    let beside = behind(&factory, "192.168.20.9");
    let (rule, _) = store.add_rule(laptop.id, beside, tcp, at(1)).unwrap();
    assert_eq!(store.rules_that_hide_a_server().unwrap(), []);
    let moved = Settings {
        stun_server: Some("192.168.20.9:3478".parse().unwrap()),
        relay: None,
        ..settings
    };
    store.apply_settings(&moved, at(2)).unwrap();
    assert_eq!(
        store.rules_that_hide_a_server().unwrap(),
        [(rule, "192.168.20.9:3478".parse().unwrap())]
    );
}

/// What the schema refuses about networks behind gateways, even if our code asks for it.
#[test]
fn the_schema_itself_keeps_networks_and_their_rules_apart() {
    let folder = Folder::new("schema-lans");
    let mut store = folder.create("10.77.0.0/24");
    let [a, b, c] = ["a", "b", "c"].map(|name| join(&mut store, name));
    let waiting = register(&mut store, "d");
    let tcp = "tcp".parse().unwrap();
    let (lan, _) = store
        .publish(b.id, prefix("192.168.10.0/24"), at(0))
        .unwrap();
    let (other, _) = store
        .publish(c.id, prefix("192.168.20.0/24"), at(0))
        .unwrap();
    store.add_rule(a.id, to(&b), tcp, at(0)).unwrap();
    store
        .add_rule(a.id, behind(&b, "192.168.10.50"), tcp, at(0))
        .unwrap();
    let before = everything(&store);
    let db = folder.raw();
    let first = |text: &str| u32::from(text.parse::<Ipv4Addr>().unwrap());
    let (a, b, c, waiting) = (a.id.0, b.id.0, c.id.0, waiting.id.0);
    let (camera, lan, other) = (first("192.168.10.50"), lan.id, other.id);
    let network = |gateway, start: &str, length| {
        let start = first(start);
        format!(
            "INSERT INTO published (gateway, first, length) VALUES ({gateway}, {start}, {length})"
        )
    };
    let rule = |values: String| {
        format!(
            "INSERT INTO rule (source, destination, service, published, first, length) VALUES ({values})"
        )
    };
    for wrong in [
        // The same, inside, around, and one that only begins in the other.
        network(c, "192.168.10.0", 24),
        network(b, "192.168.10.128", 25),
        network(c, "192.168.0.0", 16),
        network(c, "192.168.10.255", 32),
        // An address inside a block, and more than the largest private block.
        network(c, "192.168.30.5", 24),
        network(c, "10.0.0.0", 7),
        // Not private, or not to the end.
        network(c, "8.8.8.0", 24),
        network(c, "172.0.0.0", 8),
        network(c, "172.32.0.0", 16),
        network(c, "192.169.0.0", 16),
        network(c, "192.160.0.0", 12),
        network(c, "11.0.0.0", 8),
        network(waiting, "192.168.30.0", 24),
        network(99, "192.168.30.0", 24),
        // Under a rule that was checked against something else.
        format!(
            "UPDATE published SET first = {} WHERE id = {lan}",
            first("10.0.0.0")
        ),
        format!(
            "INSERT OR REPLACE INTO published (id, gateway, first, length) VALUES ({lan}, {b}, {}, 8)",
            first("10.0.0.0")
        ),
        format!("UPDATE published SET gateway = {c} WHERE id = {lan}"),
        format!("DELETE FROM published WHERE id = {lan}"),
        format!("UPDATE device SET state = 'removed', address = NULL WHERE id = {c}"),
        // The same rule twice, with and without machines.
        format!("INSERT INTO rule (source, destination, service) VALUES ({a}, {b}, 'tcp')"),
        rule(format!("{a}, {b}, 'tcp', {lan}, {camera}, 32")),
        // Machines behind somebody else, outside, and around the published network.
        rule(format!("{a}, {c}, 'ping', {lan}, {camera}, 32")),
        rule(format!("{a}, {b}, 'ping', {other}, {camera}, 32")),
        rule(format!(
            "{a}, {b}, 'ping', {lan}, {}, 32",
            first("192.168.11.0")
        )),
        rule(format!(
            "{a}, {b}, 'ping', {lan}, {}, 23",
            first("192.168.10.0")
        )),
        rule(format!("{a}, {b}, 'ping', 99, {camera}, 32")),
        // Half a block, and machines without a network. Read back, either would be a rule
        // for the gateway itself.
        rule(format!("{a}, {b}, 'ping', {lan}, NULL, NULL")),
        rule(format!("{a}, {b}, 'ping', {lan}, {camera}, NULL")),
        rule(format!("{a}, {b}, 'ping', NULL, {camera}, 32")),
        "UPDATE rule SET published = NULL, first = NULL, length = NULL".into(),
        "UPDATE rule SET service = 'udp'".into(),
        // A camera would become the gateway itself.
        format!(
            "INSERT OR REPLACE INTO rule (id, source, destination, service) VALUES (2, {a}, {b}, 'udp')"
        ),
        // A stranger would take over the number of the gateway, with its networks and rules.
        format!("UPDATE OR REPLACE device SET id = {b} WHERE id = {waiting}"),
        format!("UPDATE device SET path_id = '{:064}' WHERE id = {b}", 5),
        format!("UPDATE device SET tunnel_key = '{:044}' WHERE id = {b}", 5),
        // A member would go or come without its rules, networks and address being looked at.
        format!(
            "INSERT OR REPLACE INTO device SELECT id, name, path_id, tunnel_key, 'removed', NULL, 0 FROM device WHERE id = {b}"
        ),
        format!(
            "INSERT OR REPLACE INTO device SELECT id, name, path_id, tunnel_key, 'pending', NULL, 0 FROM device WHERE id = {b}"
        ),
        format!(
            "INSERT OR REPLACE INTO device SELECT NULL, 'new', path_id, tunnel_key, 'pending', NULL, 0 FROM device WHERE id = {waiting}"
        ),
        format!(
            "INSERT INTO device SELECT NULL, 'new', '{:064}', '{:044}', 'approved', '10.77.0.99', 0",
            5, 5
        ),
    ] {
        assert!(db.execute_batch(&wrong).is_err(), "{wrong}");
    }
    assert_eq!(everything(&store), before);
    // Right next to each other is not an overlap.
    db.execute_batch(&network(c, "192.168.11.0", 24)).unwrap();
    db.execute_batch(&network(b, "192.168.9.255", 32)).unwrap();
}

/// Later changes that come into a backup can bring the log without the rest, or the rest
/// without the log.
#[test]
fn a_network_that_the_log_does_not_know_is_damage() {
    let folder = Folder::new("network-log");
    let mut store = folder.create("10.77.0.0/24");
    let [laptop, factory] = ["laptop", "factory"].map(|name| join(&mut store, name));
    let lans = ["192.168.10.0/24", "192.168.20.0/24", "192.168.30.0/24"].map(prefix);
    let [first, ..] = lans.map(|lan| store.publish(factory.id, lan, at(0)).unwrap().0);
    store.withdraw(first.id, at(0)).unwrap();
    Store::check(&folder.file()).unwrap();
    let break_it = |sql: &str| {
        let db = folder.raw();
        db.execute_batch(&format!("BEGIN; {sql}")).unwrap();
        db.execute_batch("COMMIT").unwrap();
        match Store::check(&folder.file()) {
            Err(Error::Damaged(why)) => why,
            other => panic!("{other:?}"),
        }
    };
    let withdrawn = format!(
        "INSERT INTO published (gateway, first, length) VALUES ({}, {}, 24)",
        factory.id.0,
        u32::from(Ipv4Addr::new(192, 168, 10, 0))
    );
    assert!(break_it(&withdrawn).contains("3 published networks, but 2"));
    let why = break_it("DELETE FROM published WHERE length = 24");
    assert!(why.contains("0 published networks, but 2"));
    // The removal of a gateway counts too.
    folder.raw().execute_batch(&withdrawn).unwrap();
    folder
        .raw()
        .execute_batch(
            &withdrawn
                .replace(" 24)", " 25)")
                .replace("3232238080", "3232240640"),
        )
        .unwrap();
    Store::check(&folder.file()).unwrap();
    store.remove(factory.id, at(1)).unwrap();
    store.remove(laptop.id, at(1)).unwrap();
    Store::check(&folder.file()).unwrap();
}
