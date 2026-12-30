//! A pretend kernel: its settings are files in a temporary folder, and `nft` is a variable.

use std::{
    cell::RefCell,
    fs,
    path::{Path, PathBuf},
    rc::Rc,
    sync::atomic::{AtomicU32, Ordering::Relaxed},
};

use meshnet_gateway::{Error, Gateway, Lan, Mesh, Nft, Settings};

struct Computer {
    folder: PathBuf,
    kernel: Rc<RefCell<Kernel>>,
}

#[derive(Default)]
struct Kernel {
    /// Our table, as it was last sent.
    table: Option<String>,
    broken: bool,
    /// The program is not installed.
    missing: bool,
    /// It was built without JSON, so it cannot list the rules.
    without_json: bool,
    changes: Vec<Change>,
}

/// What else was true at the moment when the rules changed.
struct Change {
    /// There are rules after it.
    rules: bool,
    forwarding: Vec<String>,
    noted: Vec<String>,
}

struct FakeNft {
    kernel: Rc<RefCell<Kernel>>,
    settings: PathBuf,
}

impl Nft for FakeNft {
    fn apply(&mut self, text: &str) -> Result<(), Error> {
        let mut kernel = self.kernel.borrow_mut();
        if kernel.missing {
            return Err(Error::NftMissing);
        }
        if kernel.broken {
            return Err(Error::Nft("no such thing".into()));
        }
        let rest = text
            .strip_prefix("table ip meshnet\ndelete table ip meshnet\n")
            .expect("the old table is replaced");
        kernel.table = (!rest.is_empty()).then(|| rest.to_owned());
        let change = Change {
            rules: kernel.table.is_some(),
            forwarding: not_zero(&self.settings, "forwarding"),
            noted: not_zero(&self.settings, "tag"),
        };
        kernel.changes.push(change);
        Ok(())
    }

    fn list(&mut self) -> Result<String, Error> {
        let kernel = self.kernel.borrow();
        if kernel.missing {
            return Err(Error::NftMissing);
        }
        if kernel.without_json {
            return Err(Error::Nft("JSON support not compiled-in".into()));
        }
        let table = match kernel.table {
            Some(_) => r#"{"table": {"family": "ip", "name": "meshnet", "handle": 7}}"#,
            None => r#"{"table": {"family": "ip6", "name": "meshnet", "handle": 7}}"#,
        };
        Ok(format!(r#"{{"nftables": [{table}]}}"#))
    }
}

/// The cards where this setting is not 0. "everywhere" is `ip_forward`.
fn not_zero(folder: &Path, setting: &str) -> Vec<String> {
    let is_on = |path: PathBuf| fs::read_to_string(path).unwrap().trim() != "0";
    let mut cards: Vec<_> = fs::read_dir(folder.join("conf"))
        .unwrap()
        .map(|card| card.unwrap())
        .filter(|card| is_on(card.path().join(setting)))
        .map(|card| card.file_name().into_string().unwrap())
        .collect();
    if setting == "forwarding" && is_on(folder.join("ip_forward")) {
        cards.push("everywhere".to_owned());
    }
    cards.sort();
    cards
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
        for card in ["all", "default", "eth0", "eth1", "meshnet0"] {
            computer.plug_in(card);
        }
        fs::write(computer.folder.join("ip_forward"), "0\n").unwrap();
        computer
    }

    fn plug_in(&self, card: &str) {
        fs::create_dir_all(self.folder.join("conf").join(card)).unwrap();
        self.set(card, "forwarding", "0");
        self.set(card, "tag", "0");
    }

    fn unplug(&self, card: &str) {
        // Whoever has it open gets no number any more. The kernel answers with an error.
        self.set(card, "tag", "gone");
        fs::remove_dir_all(self.folder.join("conf").join(card)).unwrap();
    }

    fn set(&self, card: &str, setting: &str, value: &str) {
        let path = self.folder.join("conf").join(card).join(setting);
        fs::write(path, format!("{value}\n")).unwrap();
    }

    fn tag(&self, card: &str) -> String {
        let path = self.folder.join("conf").join(card).join("tag");
        fs::read_to_string(path).unwrap().trim().to_owned()
    }

    /// `sysctl net.ipv4.ip_forward=...`, which sets every card too.
    fn set_everywhere(&self, value: &str) {
        fs::write(self.folder.join("ip_forward"), format!("{value}\n")).unwrap();
        for card in fs::read_dir(self.folder.join("conf")).unwrap() {
            let card = card.unwrap().file_name().into_string().unwrap();
            self.set(&card, "forwarding", value);
        }
    }

    /// Everything that a gateway could change.
    fn state(&self) -> (String, Vec<String>, Vec<(String, String)>) {
        let cards = fs::read_dir(self.folder.join("conf")).unwrap();
        let mut tags: Vec<_> = cards
            .map(|card| card.unwrap().file_name().into_string().unwrap())
            .map(|card| (card.clone(), self.tag(&card)))
            .collect();
        tags.sort();
        (self.table(), self.forwarding(), tags)
    }

    fn forwarding(&self) -> Vec<String> {
        not_zero(&self.folder, "forwarding")
    }

    fn table(&self) -> String {
        self.kernel.borrow().table.clone().unwrap_or_default()
    }

    fn try_open(&self) -> Result<(Gateway<FakeNft>, bool), Error> {
        let nft = FakeNft {
            kernel: Rc::clone(&self.kernel),
            settings: self.folder.clone(),
        };
        let settings = Settings(self.folder.clone());
        let mesh = Mesh {
            card: "meshnet0".parse().unwrap(),
            network: "10.77.0.0/24".parse().unwrap(),
            address: "10.77.0.10".parse().unwrap(),
        };
        Gateway::open(nft, settings, mesh)
    }

    fn open(&self) -> Gateway<FakeNft> {
        let (gateway, leftovers) = self.try_open().unwrap();
        assert!(!leftovers);
        gateway
    }

    fn assert_untouched(&self) {
        assert_eq!(self.forwarding(), [""; 0]);
        assert_eq!(self.table(), "");
        assert_eq!(not_zero(&self.folder, "tag"), [""; 0]);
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
    assert!(gateway.withdraw().unwrap());
    computer.assert_untouched();
    assert!(!gateway.withdraw().unwrap());

    // First the notes, then the rules, then forwarding; and back in the opposite order. So
    // there is never a change without a note, nor forwarding without rules.
    let changes = &computer.kernel.borrow().changes;
    assert_eq!(changes.len(), 2);
    assert!(changes[0].rules && !changes[1].rules);
    for change in changes {
        assert_eq!(change.forwarding, [""; 0]);
        assert_eq!(change.noted, ["all", "eth0", "meshnet0"]);
    }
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
    computer.set("eth0", "forwarding", "1");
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
        let all = ["all", "default", "eth0", "eth1", "everywhere", "meshnet0"];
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
    computer.set("eth0", "forwarding", "0");
    assert!(gateway.publish(&[lan("eth0")]).unwrap().restored);
    assert_eq!(computer.table(), table);
    assert_eq!(computer.forwarding(), ["eth0", "meshnet0"]);
    assert!(!gateway.publish(&[lan("eth0")]).unwrap().restored);
}

/// As above, but nobody can see that the rules are gone.
#[test]
fn rules_that_nobody_can_list_are_sent_again_at_every_look() {
    let computer = Computer::new();
    computer.kernel.borrow_mut().without_json = true;
    let mut gateway = computer.open();
    gateway.publish(&[lan("eth0")]).unwrap();
    let table = computer.table();
    computer.kernel.borrow_mut().table = None;
    let report = gateway.publish(&[lan("eth0")]).unwrap();
    assert_eq!(computer.table(), table);
    assert!(!report.restored, "nobody knows that");
    assert!(report.blockers.is_err());
    assert_eq!(computer.forwarding(), ["eth0", "meshnet0"]);
    drop(gateway);
    computer.assert_untouched();
}

#[test]
fn when_the_rules_may_be_gone_and_cannot_be_sent_nothing_is_forwarded() {
    let computer = Computer::new();
    let mut gateway = computer.open();
    gateway.publish(&[lan("eth0")]).unwrap();
    // The old rules are certainly there, and still guard what is open.
    computer.kernel.borrow_mut().broken = true;
    gateway.publish(&[lan("eth0"), lan("eth1")]).unwrap_err();
    assert_eq!(computer.forwarding(), ["eth0", "meshnet0"]);

    // Somebody removes the program, and maybe the rules with it.
    computer.kernel.borrow_mut().missing = true;
    let error = gateway.publish(&[lan("eth0")]).unwrap_err();
    assert!(matches!(error, Error::NftMissing));
    assert_eq!(computer.forwarding(), [""; 0]);

    let mut kernel = computer.kernel.borrow_mut();
    (kernel.missing, kernel.broken, kernel.table) = (false, false, None);
    drop(kernel);
    gateway.publish(&[lan("eth0")]).unwrap();
    assert!(computer.table().contains(GUARD));
    assert_eq!(computer.forwarding(), ["eth0", "meshnet0"]);
    drop(gateway);
    computer.assert_untouched();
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
    assert_eq!(computer.kernel.borrow().changes[1].forwarding, ["meshnet0"]);
    assert_eq!(computer.tag("eth0"), "0");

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

/// Without nft, a start with `publishes` fails. The next one, without it, must not.
#[test]
fn a_start_that_failed_leaves_nothing_behind() {
    let fail = |missing: bool, broken: bool| {
        let computer = Computer::new();
        computer.kernel.borrow_mut().missing = missing;
        computer.kernel.borrow_mut().broken = broken;
        let mut gateway = computer.open();
        gateway.publish(&[lan("eth0")]).unwrap_err();
        (computer, gateway)
    };
    for (missing, broken) in [(true, false), (false, true)] {
        let (computer, gateway) = fail(missing, broken);
        drop(gateway);
        computer.assert_untouched();
        // Even if it is killed at this moment.
        let (computer, gateway) = fail(missing, broken);
        std::mem::forget(gateway);
        computer.try_open().unwrap();
        computer.assert_untouched();
    }
}

/// If rules were in force and cannot be removed, that is a problem to talk about. What
/// matters most is put back all the same, and the rest at the next start.
#[test]
fn rules_that_cannot_be_removed_are_not_forgotten() {
    let computer = Computer::new();
    let mut gateway = computer.open();
    gateway.publish(&[lan("eth0")]).unwrap();
    std::mem::forget(gateway);
    computer.kernel.borrow_mut().missing = true;
    let error = computer.try_open().err().unwrap();
    assert!(matches!(error, Error::NftMissing));
    assert_eq!(computer.forwarding(), [""; 0]);
    computer.kernel.borrow_mut().missing = false;
    assert!(computer.try_open().unwrap().1);
    computer.assert_untouched();
}

/// The kernel copies the settings for all cards into each new network namespace, with the
/// note of a gateway that runs in the first one. There is nothing to put back here, so this
/// is not a reason to demand `nft` from an ordinary device.
#[test]
fn a_note_that_was_copied_from_another_place_is_no_leftover() {
    for (missing, without_json) in [(false, false), (true, false), (false, true)] {
        let computer = Computer::new();
        computer.set("all", "tag", "1296975617"); // rules are in force
        computer.kernel.borrow_mut().missing = missing;
        computer.kernel.borrow_mut().without_json = without_json;
        let (mut gateway, leftovers) = computer.try_open().unwrap();
        assert!(!leftovers, "missing: {missing}, no JSON: {without_json}");
        gateway.publish(&[]).unwrap();
        drop(gateway);
        // Without nft nobody has looked for the rules, so the next start should.
        assert_eq!(computer.tag("all") == "0", !missing);

        // Without nft it cannot be a gateway. That is no reason to refuse the next start
        // without `publishes`.
        if missing {
            let mut gateway = computer.open();
            gateway.publish(&[lan("eth0")]).unwrap_err();
            drop(gateway);
            assert_eq!(computer.forwarding(), [""; 0]);
            computer.open().publish(&[]).unwrap();
        }

        // It can become a gateway all the same.
        computer.kernel.borrow_mut().missing = false;
        let mut gateway = computer.open();
        gateway.publish(&[lan("eth0")]).unwrap();
        drop(gateway);
        computer.assert_untouched();
    }
}

/// The same note, but it is ours, and the cards with the other ones are gone.
#[test]
fn rules_that_are_left_without_any_card_are_found_too() {
    let computer = Computer::new();
    let mut gateway = computer.open();
    gateway.publish(&[lan("eth0")]).unwrap();
    std::mem::forget(gateway);
    computer.unplug("eth0");
    computer.unplug("meshnet0");
    computer.kernel.borrow_mut().broken = true;
    assert!(matches!(computer.try_open(), Err(Error::Nft(_))));
    computer.kernel.borrow_mut().broken = false;
    assert!(computer.try_open().unwrap().1);
    computer.assert_untouched();
}

/// The one who is killed had the rules in force, and both cards have been replaced since. The
/// next one finds no nft. It must not take its own notes for the whole truth.
#[test]
fn a_failed_start_does_not_forget_the_rules_of_a_killed_one() {
    let computer = Computer::new();
    let mut gateway = computer.open();
    gateway.publish(&[lan("eth0")]).unwrap();
    std::mem::forget(gateway);
    for card in ["eth0", "meshnet0"] {
        computer.unplug(card);
        computer.plug_in(card);
    }
    computer.kernel.borrow_mut().missing = true;
    let mut gateway = computer.open();
    gateway.publish(&[lan("eth0")]).unwrap_err();
    drop(gateway);
    assert!(computer.table().contains(GUARD), "they are still there");

    computer.kernel.borrow_mut().missing = false;
    assert!(computer.try_open().unwrap().1);
    computer.assert_untouched();
}

/// Another card with the same name, here or in another network namespace. How the old one
/// was says nothing about it.
#[test]
fn a_note_is_about_one_card_and_goes_away_with_it() {
    let computer = Computer::new();
    let mut gateway = computer.open();
    gateway.publish(&[lan("eth0")]).unwrap();
    let replace = || {
        computer.unplug("eth0");
        computer.plug_in("eth0");
        computer.set("eth0", "forwarding", "1"); // by whoever needs that
    };
    replace();
    gateway.publish(&[lan("eth0")]).unwrap();
    assert!(!computer.table().contains(GUARD));
    replace();
    std::mem::forget(gateway);
    assert!(computer.try_open().unwrap().1);
    assert_eq!(computer.forwarding(), ["eth0"]);
}

/// An interface can be renamed at any time. It keeps its settings, and so its note.
#[test]
fn a_card_is_still_the_same_one_under_another_name() {
    let computer = Computer::new();
    let mut gateway = computer.open();
    gateway.publish(&[lan("eth0")]).unwrap();
    let tag = computer.tag("eth0");
    computer.unplug("eth0");
    computer.plug_in("lan0");
    computer.set("lan0", "tag", &tag);
    computer.set("lan0", "forwarding", "1");
    gateway.publish(&[lan("lan0")]).unwrap();
    assert!(computer.table().contains(&GUARD.replace("eth0", "lan0")));
    drop(gateway);
    computer.assert_untouched();
}

#[test]
fn a_number_that_somebody_else_put_there_is_left_alone() {
    for card in ["all", "eth0", "meshnet0"] {
        let computer = Computer::new();
        computer.set(card, "tag", "7");
        let before = computer.state();
        let mut gateway = computer.open();
        for _ in 0..2 {
            let error = gateway.publish(&[lan("eth0")]).unwrap_err().to_string();
            assert!(
                error.contains(card) && error.contains("is 7. MeshNet"),
                "{error}"
            );
            assert_eq!(computer.state(), before, "{card}");
        }
        assert!(computer.kernel.borrow().changes.is_empty());
        drop(gateway);
        assert_eq!(computer.state(), before, "{card}");
        // Nobody uses it any more.
        computer.set(card, "tag", "0");
        let mut gateway = computer.open();
        gateway.publish(&[lan("eth0")]).unwrap();
        drop(gateway);
        computer.assert_untouched();
    }
}

/// Our things are put back whatever happens to our notes, and the other number stays.
#[test]
fn a_number_that_somebody_writes_while_we_run_is_left_alone_too() {
    for card in ["all", "eth0", "meshnet0"] {
        for number in ["7", "0"] {
            let start = || {
                let computer = Computer::new();
                let mut after = computer.state();
                let its_tag = after.2.iter_mut().find(|(name, _)| name == card).unwrap();
                its_tag.1 = number.to_owned();
                let mut gateway = computer.open();
                gateway.publish(&[lan("eth0")]).unwrap();
                computer.set(card, "tag", number);
                (computer, gateway, after)
            };
            // We are asked to stop before we have noticed.
            let (computer, gateway, after) = start();
            drop(gateway);
            assert_eq!(computer.state(), after, "{card} {number}, stop");

            // We notice.
            let (computer, mut gateway, after) = start();
            let result = gateway.publish(&[lan("eth0")]);
            if number == "0" {
                result.unwrap();
                assert!(computer.table().contains(GUARD));
                assert_ne!(computer.tag(card), "0", "there is a note again");
            } else {
                assert!(matches!(result, Err(Error::TagInUse { .. })));
                assert_eq!(computer.state(), after, "{card} {number}, noticed");
            }
            drop(gateway);
            assert_eq!(computer.state(), after, "{card} {number}, the end");

            // We are killed. The other notes are enough, except that nothing but its own
            // says how a card was.
            let (computer, gateway, after) = start();
            std::mem::forget(gateway);
            assert!(computer.try_open().unwrap().1);
            assert_eq!(computer.table(), "");
            if card == "all" {
                assert_eq!(computer.state(), after, "{card} {number}, killed");
            }
        }
    }
}
