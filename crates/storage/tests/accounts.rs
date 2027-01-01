//! The promises about accounts: an invitation is the only way to one, it works once, and nothing
//! that was taken away comes back.

use std::{
    fs,
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use meshnet_control_domain::{DeviceName, Identity};
use meshnet_storage::{
    Access, Account, Credential, Error, INVITATION_LASTS, NewNetwork, Purpose, Refusal, Role, Store,
};
use rusqlite::Connection;

fn at(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_800_000_000 + seconds)
}

fn name(text: &str) -> DeviceName {
    text.parse().unwrap()
}

/// A database of its own, deleted at the end.
struct File(PathBuf);

impl File {
    fn new(test: &str) -> Self {
        let file = format!("ct18-accounts-{}-{test}.db", std::process::id());
        let file = Self(std::env::temp_dir().join(file));
        file.remove();
        file
    }

    fn create(&self, owner: Option<&Account>) -> Store {
        let network = NewNetwork {
            name: &name("home"),
            prefix: "10.77.0.0/24".parse().unwrap(),
            server_key: &Identity::from_bytes([7; 32]),
            admin_token_hash: [1; 32],
            access: Access::default(),
            owner,
        };
        Store::create(&self.0, network, at(0)).unwrap();
        Store::open(&self.0).unwrap()
    }

    fn remove(&self) {
        for end in ["", "-wal", "-shm"] {
            let _ = fs::remove_file(format!("{}{end}", self.0.display()));
        }
    }
}

impl Drop for File {
    fn drop(&mut self) {
        self.remove();
    }
}

/// The one of `File::create`.
const TOKEN: Credential = Credential::Token([1; 32]);

fn refusal<T: std::fmt::Debug>(result: Result<T, Error>) -> Refusal {
    match result {
        Err(Error::Refused(refusal)) => refusal,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

fn invite(store: &mut Store, purpose: Purpose) -> u64 {
    store.invite(purpose, [5; 32], &TOKEN, at(0)).unwrap().id
}

fn make(store: &mut Store, who: &str, role: Role, key: u8) -> Account {
    let id = invite(store, Purpose::NewAccount(role));
    store
        .accept_invitation(id, &name(who), [key; 32], at(1))
        .unwrap()
}

/// The newest entries of the log: who, what, and about what.
fn log(store: &Store, number: usize) -> Vec<String> {
    let entries = store.audit(None, number as u32).unwrap();
    let line = |entry: &meshnet_storage::AuditEntry| {
        format!("{}: {}: {}", entry.actor, entry.action, entry.detail)
    };
    entries.iter().rev().map(line).collect()
}

#[test]
fn an_invitation_makes_one_account_and_is_gone() {
    let file = File::new("once");
    let mut store = file.create(None);
    let version = store.version().unwrap();
    let first = invite(&mut store, Purpose::NewAccount(Role::User));
    let second = invite(&mut store, Purpose::NewAccount(Role::Admin));
    let (found, key) = store.invitation_key(first, at(0)).unwrap().unwrap();
    assert_eq!(found.purpose, Purpose::NewAccount(Role::User));
    assert_eq!(key, [5; 32]);

    let alice = name("alice");
    let account = store
        .accept_invitation(first, &alice, [2; 32], at(1))
        .unwrap();
    assert_eq!((account.role, account.is_locked), (Role::User, false));
    assert_eq!(
        store.account_key(&alice).unwrap(),
        Some((account.clone(), [2; 32]))
    );
    // Used up, also for another name.
    for who in ["alice", "bob"] {
        let again = store.accept_invitation(first, &name(who), [3; 32], at(2));
        assert_eq!(refusal(again), Refusal::UnknownInvitation(first));
    }
    assert_eq!(store.invitation_key(first, at(2)).unwrap(), None);
    // A name that is taken does not use the invitation up, and changes nothing about its owner.
    let taken = store.accept_invitation(second, &alice, [3; 32], at(2));
    assert_eq!(refusal(taken), Refusal::AccountNameTaken(alice.clone()));
    assert_eq!(store.account_key(&alice).unwrap().unwrap().1, [2; 32]);
    let bob = store
        .accept_invitation(second, &name("bob"), [3; 32], at(2))
        .unwrap();
    assert_eq!(bob.role, Role::Admin);
    assert_ne!(bob.id, account.id);
    assert_eq!(store.accounts().unwrap(), [account, bob]);
    assert_eq!(store.invitations(at(2)).unwrap(), []);
    assert_eq!(store.account_key(&name("carol")).unwrap(), None);

    assert_eq!(
        log(&store, 4),
        [
            "admin: invitation made: invitation 1, for a new account (user)",
            "admin: invitation made: invitation 2, for a new account (admin)",
            "account alice: account made: alice (user) with invitation 1",
            "account bob: account made: bob (admin) with invitation 2",
        ]
    );
    assert_eq!(store.version().unwrap(), version, "no device needs to ask");
}

#[test]
fn an_invitation_runs_out_and_can_be_withdrawn() {
    let file = File::new("ends");
    let mut store = file.create(None);
    let old = invite(&mut store, Purpose::NewAccount(Role::User));
    let taken_back = invite(&mut store, Purpose::NewAccount(Role::User));
    store.withdraw_invitation(taken_back, at(1)).unwrap();
    assert_eq!(
        refusal(store.withdraw_invitation(taken_back, at(1))),
        Refusal::UnknownInvitation(taken_back)
    );
    let (last, end) = (at(INVITATION_LASTS - 1), at(INVITATION_LASTS));
    assert!(store.invitation_key(old, last).unwrap().is_some());
    assert!(store.invitation_key(taken_back, last).unwrap().is_none());
    assert_eq!(store.invitations(last).unwrap().len(), 1);

    assert!(store.invitation_key(old, end).unwrap().is_none());
    assert_eq!(store.invitations(end).unwrap(), []);
    for id in [old, taken_back, 99, u64::MAX] {
        let late = store.accept_invitation(id, &name("alice"), [2; 32], end);
        assert_eq!(refusal(late), Refusal::UnknownInvitation(id));
    }
    assert_eq!(store.accounts().unwrap(), []);
    // No number is given out twice, or an old link could fit to a new invitation.
    let next = store
        .invite(Purpose::NewAccount(Role::User), [6; 32], &TOKEN, end)
        .unwrap();
    assert_eq!(next.id, 3);
}

#[test]
fn a_new_password_ends_the_old_one_and_all_links() {
    let file = File::new("password");
    let mut store = file.create(None);
    let alice = make(&mut store, "alice", Role::User, 2);
    make(&mut store, "bob", Role::User, 3);
    let key = |store: &Store| store.account_key(&alice.name).unwrap().unwrap().1;
    let link = Purpose::NewPassword(alice.name.clone());
    let (used, left) = (
        invite(&mut store, link.clone()),
        invite(&mut store, link.clone()),
    );
    // The link leads to this account only, not to a new one or another.
    for who in ["bob", "carol"] {
        let other = store.accept_invitation(used, &name(who), [4; 32], at(1));
        assert_eq!(
            refusal(other),
            Refusal::InvitationOfAnother(alice.name.clone())
        );
    }
    let same = store.accept_invitation(used, &alice.name, [4; 32], at(1));
    assert_eq!(same.unwrap(), alice, "only the password is another one");
    assert_eq!(key(&store), [4; 32]);
    assert!(store.invitation_key(left, at(1)).unwrap().is_none());

    let left = invite(&mut store, link);
    // Somebody has the password from before the link was used, and asked a moment too late.
    assert_eq!(
        refusal(store.replace_account_key(&alice, [2; 32], [9; 32], at(1))),
        Refusal::ReplacedMeanwhile
    );
    assert_eq!(key(&store), [4; 32]);
    store
        .replace_account_key(&alice, [4; 32], [5; 32], at(1))
        .unwrap();
    assert_eq!(key(&store), [5; 32]);
    assert!(store.invitation_key(left, at(1)).unwrap().is_none());
    assert_eq!(
        refusal(store.invite(Purpose::NewPassword(name("carol")), [5; 32], &TOKEN, at(1))),
        Refusal::UnknownAccount(name("carol"))
    );
}

/// Somebody who registers the name of an account that is gone is somebody else.
#[test]
fn a_removed_account_leaves_nothing_to_whoever_takes_its_name() {
    let file = File::new("removed");
    let mut store = file.create(None);
    let alice = make(&mut store, "alice", Role::User, 2);
    let link = invite(&mut store, Purpose::NewPassword(alice.name.clone()));
    let space = File::new("removed-space");
    let owned = space.create(Some(&alice));
    assert_eq!(owned.owner().unwrap(), Some(alice.id.clone()));
    assert!(log(&owned, 1)[0].starts_with("account alice: network created: home"));
    assert_eq!(store.owner().unwrap(), None);

    store.act_for(Some(name("bob")));
    store.remove_account(&alice.name, at(1)).unwrap();
    assert_eq!(
        log(&store, 1),
        ["account bob: account removed: alice (user)"]
    );
    store.act_for(None);
    assert!(store.account_key(&alice.name).unwrap().is_none());
    assert!(store.invitation_key(link, at(1)).unwrap().is_none());
    assert_eq!(
        refusal(store.remove_account(&alice.name, at(1))),
        Refusal::UnknownAccount(alice.name.clone())
    );
    let other = make(&mut store, "alice", Role::User, 2);
    // Nor can a request of the old one change anything for the new one, with the same password.
    assert_eq!(
        refusal(store.replace_account_key(&alice, [2; 32], [3; 32], at(1))),
        Refusal::ReplacedMeanwhile
    );
    assert_ne!(owned.owner().unwrap(), Some(other.id));
}

/// Somebody has stolen an admin's password or the token, and invites themselves before we notice.
#[test]
fn whatever_ends_a_stolen_access_ends_what_it_has_handed_out() {
    let file = File::new("stolen");
    let mut store = file.create(None);
    let mallory = make(&mut store, "mallory", Role::Admin, 2);
    let new = || Purpose::NewAccount(Role::Admin);
    let by_mallory = |store: &mut Store, key: u8| {
        let shown = Credential::Account(mallory.id.clone(), [key; 32]);
        store.invite(new(), [6; 32], &shown, at(1))
    };
    let is_open = |store: &Store, id| store.invitation_key(id, at(1)).unwrap().is_some();

    let theirs = by_mallory(&mut store, 2).unwrap().id;
    let mine = invite(&mut store, new());
    store
        .replace_account_key(&mallory, [2; 32], [3; 32], at(1))
        .unwrap();
    assert!(!is_open(&store, theirs) && is_open(&store, mine));
    // This request was signed before, and comes to the database after that.
    let late = by_mallory(&mut store, 2);
    assert_eq!(refusal(late), Refusal::ReplacedMeanwhile);

    let theirs = by_mallory(&mut store, 3).unwrap().id;
    store.remove_account(&mallory.name, at(1)).unwrap();
    assert!(!is_open(&store, theirs) && is_open(&store, mine));
    let late = by_mallory(&mut store, 3);
    assert_eq!(refusal(late), Refusal::ReplacedMeanwhile);

    store.replace_admin_token([9; 32], at(1)).unwrap();
    assert!(!is_open(&store, mine));
    let late = store.invite(new(), [6; 32], &TOKEN, at(1));
    assert_eq!(refusal(late), Refusal::ReplacedMeanwhile);
    assert_eq!(store.invitations(at(1)).unwrap(), []);
}

/// Whoever replaces a stolen password by itself would believe that the thief is out.
#[test]
fn a_new_password_is_another_one() {
    let file = File::new("same");
    let mut store = file.create(None);
    let alice = make(&mut store, "alice", Role::User, 2);
    let same = store.replace_account_key(&alice, [2; 32], [2; 32], at(1));
    assert_eq!(refusal(same), Refusal::SamePassword);
    let link = invite(&mut store, Purpose::NewPassword(alice.name.clone()));
    let same = store.accept_invitation(link, &alice.name, [2; 32], at(1));
    assert_eq!(refusal(same), Refusal::SamePassword);
    let other = store.accept_invitation(link, &alice.name, [3; 32], at(1));
    assert!(other.is_ok(), "the link is still good");
}

/// The backup may be from before a password was stolen, or an account removed.
#[test]
fn a_backup_lets_nobody_in_until_there_is_a_new_password() {
    let file = File::new("restored");
    let mut store = file.create(None);
    let alice = make(&mut store, "alice", Role::Admin, 2);
    let old = invite(&mut store, Purpose::NewAccount(Role::Admin));
    store.declare_restored([9; 32], at(1)).unwrap();
    assert!(store.account_key(&alice.name).unwrap().is_none());
    assert!(store.invitation_key(old, at(1)).unwrap().is_none());
    assert!(store.accounts().unwrap()[0].is_locked);

    // The token from before the backup is good for nothing either.
    let purpose = Purpose::NewPassword(alice.name.clone());
    let late = store.invite(purpose.clone(), [5; 32], &TOKEN, at(1));
    assert_eq!(refusal(late), Refusal::ReplacedMeanwhile);
    let link = store.invite(purpose, [5; 32], &Credential::Token([9; 32]), at(1));
    let link = link.unwrap().id;
    let back = store.accept_invitation(link, &alice.name, [3; 32], at(2));
    assert_eq!(back.unwrap(), alice, "with the same id, so with its spaces");
}

#[test]
fn the_schema_itself_forbids_what_must_never_be() {
    let file = File::new("schema");
    let mut store = file.create(None);
    let alice = make(&mut store, "alice", Role::User, 2);
    invite(&mut store, Purpose::NewAccount(Role::User));
    let db = Connection::open(&file.0).unwrap();
    db.pragma_update(None, "foreign_keys", true).unwrap();
    let (key, id) = ("x'".to_owned() + &"07".repeat(32) + "'", alice.id.as_str());
    for wrong in [
        "UPDATE account SET role = 'owner'".into(),
        "UPDATE account SET key = x'00'".into(),
        "UPDATE account SET id = 'short'".into(),
        format!(
            "INSERT INTO account (name, role, key, made_at) VALUES ('alice', 'user', {key}, 0)"
        ),
        "UPDATE invitation SET role = NULL".into(),
        format!("UPDATE invitation SET account = '{id}'"),
        format!("INSERT INTO invitation (key, account, expires_at) VALUES ({key}, 'nobody', 0)"),
        format!("UPDATE network SET owner = '{id}'"),
    ] {
        assert!(db.execute_batch(&wrong).is_err(), "{wrong}");
    }
}
