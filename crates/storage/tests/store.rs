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
    ClientTls, DeviceId, DeviceState, Fingerprint, Identity, Nonce, Registration, Snapshot,
    snapshot::Relay,
};
use meshnet_storage::{
    AuditEntry, Device, Error, MAX_PENDING, NewNetwork, Overview, Refusal, Rule, Settings, Store,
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

/// Everything that a change could change.
type Everything = (Overview, Vec<Device>, Vec<Rule>, Vec<AuditEntry>, [u8; 32]);

fn everything(store: &Store) -> Everything {
    (
        store.overview(at(0)).unwrap(),
        store.devices(None).unwrap(),
        store.rules().unwrap(),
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
        .add_rule(laptop.id, server.id, "tcp/443".parse().unwrap(), at(3))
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
            .add_rule(source.id, destination.id, service.parse().unwrap(), at(0))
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
        .add_rule(a.id, b.id, "ping".parse().unwrap(), at(0))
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
            Box::new(|s| s.add_rule(b.id, a.id, tcp, at(1)).is_err()),
        ),
        (
            "remove rule",
            Box::new(|s| s.remove_rule(rule.id, at(1)).is_err()),
        ),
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
        .add_rule(a.id, b.id, "ping".parse().unwrap(), at(0))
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
        .add_rule(a.id, b.id, "ping".parse().unwrap(), at(0))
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
    let (rule, new) = store.add_rule(a.id, b.id, ping, at(0)).unwrap();
    assert!(new);
    let rejected = register(&mut store, "c");
    store.reject(rejected.id, at(0)).unwrap();
    let removed = join(&mut store, "d");
    store.remove(removed.id, at(0)).unwrap();

    let before = everything(&store);
    let again = Registration {
        name: "other".parse().unwrap(),
        tunnel_key: a.tunnel_key,
    };
    assert_eq!(store.register(a.path_id, &again, at(9)).unwrap(), a);
    assert_eq!(store.approve(a.id, a.fingerprint(), at(9)).unwrap(), a);
    assert_eq!(store.rename(a.id, &a.name, at(9)).unwrap(), a);
    store.reject(rejected.id, at(9)).unwrap();
    store.remove(removed.id, at(9)).unwrap();
    assert_eq!(
        store.add_rule(a.id, b.id, ping, at(9)).unwrap(),
        (rule, false)
    );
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
    };
    assert_eq!(
        refusal(store.register(mallory, &other, at(0))),
        Refusal::OtherTunnelKey
    );
    let zero = Registration {
        name: "x".parse().unwrap(),
        tunnel_key: format!("{}=", "A".repeat(43)).parse().unwrap(),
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
        .add_rule(a.id, b.id, "tcp".parse().unwrap(), at(0))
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
            refusal(store.add_rule(a.id, DeviceId(id), ping, at(0))),
            unknown
        );
        assert_eq!(
            refusal(store.remove_rule(id, at(0))),
            Refusal::UnknownRule(id)
        );
    }
    assert_eq!(
        refusal(store.add_rule(a.id, a.id, ping, at(0))),
        Refusal::SourceIsDestination
    );
}
