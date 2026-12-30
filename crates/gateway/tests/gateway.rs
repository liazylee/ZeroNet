//! A pretend kernel: its settings are files in a temporary folder, and `nft` is a variable.

use std::{
    cell::RefCell,
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    rc::Rc,
    sync::atomic::{AtomicU32, Ordering::Relaxed},
};

use meshnet_gateway::{Error, Gateway, Lan, Mesh, Nft, Places};

/// Every setting: `ip_forward`, and `forwarding` of each card.
type Settings = BTreeMap<String, String>;

struct Computer {
    folder: PathBuf,
    kernel: Rc<RefCell<Kernel>>,
}

#[derive(Default)]
struct Kernel {
    /// Our table, as it was last sent.
    table: Option<String>,
    broken: bool,
    /// The settings at the moment of each change, and whether there was a table after it.
    changes: Vec<(bool, Settings)>,
}

struct FakeNft {
    kernel: Rc<RefCell<Kernel>>,
    settings: PathBuf,
}

impl Nft for FakeNft {
    fn apply(&mut self, text: &str) -> Result<(), Error> {
        let mut kernel = self.kernel.borrow_mut();
        if kernel.broken {
            return Err(Error::Nft("no such thing".into()));
        }
        let rest = text
            .strip_prefix("table ip meshnet\ndelete table ip meshnet\n")
            .expect("the old table is replaced");
        kernel.table = (!rest.is_empty()).then(|| rest.to_owned());
        let change = (kernel.table.is_some(), read(&self.settings));
        kernel.changes.push(change);
        Ok(())
    }

    fn list(&mut self) -> Result<String, Error> {
        let table = match self.kernel.borrow().table {
            Some(_) => r#"{"table": {"family": "ip", "name": "meshnet", "handle": 7}}"#,
            None => r#"{"table": {"family": "ip6", "name": "meshnet", "handle": 7}}"#,
        };
        Ok(format!(r#"{{"nftables": [{table}]}}"#))
    }
}

fn read(folder: &Path) -> Settings {
    let value = |path: PathBuf| fs::read_to_string(path).unwrap().trim().to_owned();
    let cards = fs::read_dir(folder.join("conf")).unwrap().map(|card| {
        let card = card.unwrap();
        let name = card.file_name().into_string().unwrap();
        (name, value(card.path().join("forwarding")))
    });
    cards
        .chain([("ip_forward".to_owned(), value(folder.join("ip_forward")))])
        .collect()
}

impl Computer {
    /// With the cards eth0, eth1 and meshnet0, and nothing forwarded.
    fn new() -> Self {
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        let number = NUMBER.fetch_add(1, Relaxed);
        let name = format!("gw7-{}-{number}", std::process::id());
        let computer = Self {
            folder: std::env::temp_dir().join(name),
            kernel: Rc::default(),
        };
        fs::create_dir_all(computer.settings()).unwrap();
        for card in ["eth0", "eth1", "meshnet0"] {
            computer.plug_in(card);
        }
        computer.set("ip_forward", "0");
        computer
    }

    fn settings(&self) -> PathBuf {
        self.folder.join("settings")
    }

    fn note(&self) -> PathBuf {
        self.folder.join("run").join("note")
    }

    fn plug_in(&self, card: &str) {
        fs::create_dir_all(self.settings().join("conf").join(card)).unwrap();
        self.set(card, "0");
    }

    fn unplug(&self, card: &str) {
        fs::remove_dir_all(self.settings().join("conf").join(card)).unwrap();
    }

    fn set(&self, name: &str, value: &str) {
        let path = match name {
            "ip_forward" => self.settings().join(name),
            card => self.settings().join("conf").join(card).join("forwarding"),
        };
        fs::write(path, format!("{value}\n")).unwrap();
    }

    /// `sysctl net.ipv4.ip_forward=...`, which sets every card too.
    fn set_everywhere(&self, value: &str) {
        for name in read(&self.settings()).keys() {
            self.set(name, value);
        }
    }

    fn forwarding(&self) -> Vec<String> {
        let settings = read(&self.settings());
        let on = settings.into_iter().filter(|(_, value)| value != "0");
        on.map(|(name, _)| name).collect()
    }

    fn table(&self) -> String {
        self.kernel.borrow().table.clone().unwrap_or_default()
    }

    fn try_open(&self) -> Result<(Gateway<FakeNft>, bool), Error> {
        let nft = FakeNft {
            kernel: Rc::clone(&self.kernel),
            settings: self.settings(),
        };
        let places = Places {
            settings: self.settings(),
            note: self.note(),
        };
        let mesh = Mesh {
            card: "meshnet0".parse().unwrap(),
            network: "10.77.0.0/24".parse().unwrap(),
        };
        Gateway::open(nft, places, mesh)
    }

    fn open(&self) -> Gateway<FakeNft> {
        let (gateway, leftovers) = self.try_open().unwrap();
        assert!(!leftovers);
        gateway
    }

    fn assert_untouched(&self) {
        assert_eq!(self.forwarding(), [""; 0]);
        assert_eq!(self.table(), "");
        assert!(!self.note().exists());
    }
}

impl Drop for Computer {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

fn lan(card: &str) -> Lan {
    Lan {
        card: card.parse().unwrap(),
        prefix: "192.168.10.0/24".parse().unwrap(),
    }
}

const GUARD: &str = r#"iifname "eth0" counter drop"#;

#[test]
fn only_the_two_cards_forward_and_never_without_the_rules() {
    let computer = Computer::new();
    let mut gateway = computer.open();
    computer.assert_untouched();
    let report = gateway.publish(&[lan("eth0")]).unwrap();
    assert!(!report.restored && report.blockers.unwrap().is_empty());
    assert_eq!(computer.forwarding(), ["eth0", "meshnet0"]);
    assert!(computer.table().contains(GUARD));

    // Again and again, as the agent does. Nothing is sent to the kernel twice.
    gateway.publish(&[lan("eth0")]).unwrap();
    gateway.withdraw().unwrap();
    computer.assert_untouched();
    gateway.withdraw().unwrap();
    let changes = &computer.kernel.borrow().changes;
    let nothing_forwards = |settings: &Settings| settings.values().all(|value| value == "0");
    assert_eq!(changes.len(), 2);
    assert!(changes[0].0 && nothing_forwards(&changes[0].1));
    assert!(!changes[1].0 && nothing_forwards(&changes[1].1));
}

#[test]
fn dropping_the_gateway_puts_things_back_too() {
    let computer = Computer::new();
    let mut gateway = computer.open();
    gateway.publish(&[lan("eth0")]).unwrap();
    drop(gateway);
    computer.assert_untouched();
}

#[test]
fn the_next_start_cleans_up_after_a_killed_one() {
    let computer = Computer::new();
    let mut gateway = computer.open();
    gateway.publish(&[lan("eth0")]).unwrap();
    std::mem::forget(gateway); // kill -9
    computer.unplug("meshnet0"); // goes away with the process
    assert_eq!(computer.forwarding(), ["eth0"]);
    assert!(computer.table().contains(GUARD), "still guarded");

    computer.plug_in("meshnet0");
    let (mut gateway, leftovers) = computer.try_open().unwrap();
    assert!(leftovers);
    computer.assert_untouched();
    // And it does not take the leftovers for how things were.
    gateway.publish(&[lan("eth0")]).unwrap();
    drop(gateway);
    computer.assert_untouched();
}

#[test]
fn a_card_that_forwarded_before_still_does_afterwards() {
    let computer = Computer::new();
    computer.set("eth0", "1");
    let mut gateway = computer.open();
    gateway.publish(&[lan("eth0")]).unwrap();
    // Somebody relies on it, so other traffic from there is none of our business.
    assert!(!computer.table().contains(GUARD));
    gateway.withdraw().unwrap();
    assert_eq!(computer.forwarding(), ["eth0"]);
}

/// Docker starts while we run. It needs forwarding, and must still have it when we stop.
#[test]
fn forwarding_that_others_switch_on_meanwhile_is_theirs_to_keep() {
    for killed in [false, true] {
        let computer = Computer::new();
        let mut gateway = computer.open();
        gateway.publish(&[lan("eth0")]).unwrap();
        computer.set_everywhere("1");
        if killed {
            std::mem::forget(gateway);
            assert!(computer.try_open().unwrap().1);
        } else {
            gateway.publish(&[lan("eth0")]).unwrap();
            assert!(!computer.table().contains(GUARD), "in Docker's way");
            drop(gateway);
        }
        let all = ["eth0", "eth1", "ip_forward", "meshnet0"];
        assert_eq!(computer.forwarding(), all, "killed: {killed}");
    }
}

#[test]
fn what_others_remove_is_put_back() {
    let computer = Computer::new();
    let mut gateway = computer.open();
    gateway.publish(&[lan("eth0")]).unwrap();
    let table = computer.table();
    computer.kernel.borrow_mut().table = None; // nft flush ruleset
    computer.set("eth0", "0");
    assert!(gateway.publish(&[lan("eth0")]).unwrap().restored);
    assert_eq!(computer.table(), table);
    assert_eq!(computer.forwarding(), ["eth0", "meshnet0"]);
    assert!(!gateway.publish(&[lan("eth0")]).unwrap().restored);
}

#[test]
fn a_lan_can_move_to_another_card_or_vanish() {
    let computer = Computer::new();
    let mut gateway = computer.open();
    gateway.publish(&[lan("eth0")]).unwrap();
    gateway.publish(&[lan("eth1")]).unwrap();
    assert_eq!(computer.forwarding(), ["eth1", "meshnet0"]);
    assert!(!computer.table().contains("eth0"));
    // At the moment when the rules stopped guarding eth0, it did not forward any more.
    assert_eq!(computer.kernel.borrow().changes[1].1["eth0"], "0");

    computer.unplug("eth1");
    gateway.publish(&[]).unwrap();
    computer.assert_untouched();
}

#[test]
fn without_rules_nothing_is_forwarded() {
    let computer = Computer::new();
    let mut gateway = computer.open();
    computer.kernel.borrow_mut().broken = true;
    let error = gateway.publish(&[lan("eth0")]).unwrap_err();
    assert_eq!(error.to_string(), "nft failed: no such thing");
    assert_eq!(computer.forwarding(), [""; 0]);
    let error = gateway.publish(&[lan("eth7")]).unwrap_err();
    assert!(error.to_string().starts_with("cannot read "), "{error}");
    computer.kernel.borrow_mut().broken = false;
    gateway.publish(&[lan("eth0")]).unwrap();
    assert_eq!(computer.forwarding(), ["eth0", "meshnet0"]);
}

#[test]
fn a_damaged_note_does_not_prevent_a_start() {
    let computer = Computer::new();
    computer.set("eth0", "1");
    fs::create_dir_all(computer.note().parent().unwrap()).unwrap();
    fs::write(
        computer.note(),
        "* 0\neth0 0\n../../x 0\nnonsense\n\neth9 1",
    )
    .unwrap();
    assert!(computer.try_open().unwrap().1);
    computer.assert_untouched();
}
