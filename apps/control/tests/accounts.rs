//! Accounts for the admin's page: who gets one, what it is good for, and how it ends. With the
//! program itself, as somebody would start it.

mod common;
#[path = "common/page.rs"]
mod page;
#[path = "common/running.rs"]
mod running;

use std::{collections::BTreeSet, fs};

use common::{
    TestDevice, TestFolder,
    client::{Answer, send},
    value,
};
use meshnet_control::seal::{self, Key, Signer};
use meshnet_control_domain::{DeviceState, Nonce, SpaceKey, request::Asked};
use page::page_time;
use running::{NETWORKS, Running, init, new, program};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const INVITATION: &str = "/v1/admin/invitation";
const INVITATIONS: &str = "/v1/admin/invitations";
const ACCOUNTS: &str = "/v1/admin/accounts";
const PASSWORD: &str = "/v1/admin/password";

/// Somebody at a browser. What the page makes from a password is any 32 bytes here.
#[derive(Clone)]
struct Person {
    signer: Signer,
    key: Key,
}

impl Person {
    fn admin(server: &Running) -> Self {
        Self {
            signer: Signer::Token,
            key: Sha256::digest(&server.token).into(),
        }
    }

    fn account(name: &str, key: u8) -> Self {
        Self {
            signer: Signer::Account(name.parse().unwrap()),
            key: [key; 32],
        }
    }

    /// Out of the text that the admin sends them.
    fn invited(text: &str) -> Self {
        let rest = text.strip_prefix("meshnet-invitation-").unwrap();
        let (id, digits) = rest.split_once('-').unwrap();
        let mut key = [0; 32];
        for (byte, place) in key.iter_mut().zip((0..64).step_by(2)) {
            *byte = u8::from_str_radix(&digits[place..place + 2], 16).unwrap();
        }
        Self {
            signer: Signer::Invitation(id.parse().unwrap()),
            key,
        }
    }

    async fn send(&self, server: &Running, method: &str, target: &str, body: &str) -> Answer {
        let time = page_time(&server.page, &server.token).await;
        self.send_as(server, method, target, body, time, Nonce::random())
            .await
    }

    async fn send_as(
        &self,
        server: &Running,
        method: &str,
        target: &str,
        body: &str,
        time: u64,
        nonce: Nonce,
    ) -> Answer {
        let asked = Asked {
            method,
            target,
            body: body.as_bytes(),
        };
        let header = seal::sign(&self.signer, &self.key, time, nonce, asked);
        let answer = send(&server.page, method, target, &header, body).await;
        let answer = answer.unwrap();
        // Whoever is believed hears from the real server, and nobody else gets any code.
        let right = seal::proof(&self.key, nonce, answer.status, &answer.body);
        let is_known = !matches!(answer.status, 401 | 429);
        assert_eq!(answer.proof, is_known.then_some(right), "{method} {target}");
        answer
    }

    async fn ask(&self, server: &Running, method: &str, target: &str, body: Value) -> (u16, Value) {
        let body = match body {
            Value::Null => String::new(),
            body => body.to_string(),
        };
        let answer = self.send(server, method, target, &body).await;
        (answer.status, value(&answer))
    }

    /// Asks for something that comes covered, and uncovers it.
    async fn secret(&self, server: &Running, method: &str, target: &str, body: &str) -> String {
        let time = page_time(&server.page, &server.token).await;
        let nonce = Nonce::random();
        let answer = self
            .send_as(server, method, target, body, time, nonce)
            .await;
        let answer = value(&answer);
        let bytes = |digits: &str| -> Vec<u8> {
            let places = (0..digits.len()).step_by(2);
            let byte = |place| u8::from_str_radix(&digits[place..place + 2], 16).unwrap();
            places.map(byte).collect()
        };
        let hidden = answer["hidden"].as_str().expect("something covered");
        let stream = seal::hide(&self.key, nonce, &"\0".repeat(hidden.len() / 2));
        let plain = bytes(hidden).into_iter().zip(bytes(&stream));
        let text = String::from_utf8(plain.map(|(a, b)| a ^ b).collect()).unwrap();
        assert!(!answer.to_string().contains(&text));
        text
    }

    async fn invite(&self, server: &Running, what: Value) -> Person {
        let text = self
            .secret(server, "POST", INVITATIONS, &what.to_string())
            .await;
        Person::invited(&text)
    }

    /// Sends a new key with what else belongs to it, covered as the page does it.
    async fn send_key(
        &self,
        server: &Running,
        target: &str,
        key: Key,
        mut body: Value,
    ) -> (u16, Value) {
        let time = page_time(&server.page, &server.token).await;
        let nonce = Nonce::random();
        body["hidden_key"] = seal::hide_key(&self.key, nonce, &key).into();
        let body = body.to_string();
        let answer = self
            .send_as(server, "POST", target, &body, time, nonce)
            .await;
        (answer.status, value(&answer))
    }

    async fn accept(&self, server: &Running, name: &str, key: u8) -> (u16, Value) {
        self.send_key(server, INVITATION, [key; 32], json!({"name": name}))
            .await
    }

    async fn names(&self, server: &Running) -> Vec<String> {
        let (status, answer) = self.ask(server, "GET", NETWORKS, Value::Null).await;
        assert_eq!(status, 200, "{answer}");
        let names = answer["networks"].as_array().unwrap().iter();
        names
            .map(|network| network["network"].as_str().unwrap().to_owned())
            .collect()
    }
}

/// An account from an invitation by the holder of the token.
async fn make(server: &Running, name: &str, role: &str, key: u8) -> Person {
    let invited = Person::admin(server)
        .invite(server, json!({"role": role}))
        .await;
    let (status, answer) = invited.accept(server, name, key).await;
    assert_eq!((status, answer), (201, json!({"name": name, "role": role})));
    Person::account(name, key)
}

fn word(answer: &(u16, Value)) -> (u16, &str) {
    (answer.0, answer.1["error"].as_str().unwrap_or_default())
}

fn start(name: &str) -> (TestFolder, Running) {
    let folder = TestFolder::new(name);
    let token = init(&folder.0, "lease_minutes = 60");
    let server = Running::start(&folder.0, &token);
    (folder, server)
}

/// What the owner asked for: invited, registered, a space of one's own, and two devices in it that
/// know each other.
#[tokio::test]
async fn from_an_invitation_to_devices_in_a_space_of_ones_own() {
    let (_folder, server) = start("account-whole");
    let admin = Person::admin(&server);
    let invited = admin.invite(&server, json!({"role": "user"})).await;
    let (status, about) = invited.ask(&server, "GET", INVITATION, Value::Null).await;
    assert_eq!(
        (status, &about["role"], &about["account"]),
        (200, &json!("user"), &Value::Null)
    );
    assert_eq!(invited.accept(&server, "alice", 1).await.0, 201);

    let alice = Person::account("alice", 1);
    let (_, first) = alice.ask(&server, "GET", NETWORKS, Value::Null).await;
    assert_eq!(
        first,
        json!({"you": {"name": "alice", "role": "user"}, "networks": [], "left_out": []})
    );
    let space = json!({"name": "lab", "prefix": "10.78.0.0/24", "admission": "key",
                       "members_may": ["ping"]});
    let (status, made) = alice.ask(&server, "POST", NETWORKS, space).await;
    assert_eq!((status, &made["owner"]), (201, &json!("alice")));
    assert_eq!(alice.names(&server).await, ["lab"]);

    let page = |rest: &str| format!("{NETWORKS}/lab/{rest}");
    let key: SpaceKey = alice
        .secret(&server, "GET", &page("key"), "")
        .await
        .parse()
        .unwrap();
    let mut devices = Vec::new();
    for name in ["laptop", "desk"] {
        let mut device = TestDevice::new(&key.join);
        let answer = device.client.register_with(name, key.secret).await.unwrap();
        assert_eq!(answer.state, DeviceState::Approved);
        devices.push(device);
    }
    for (place, other) in [(0, "desk"), (1, "laptop")] {
        let snapshot = devices[place].snapshot().await;
        assert_eq!(snapshot.peers.len(), 1);
        assert_eq!(snapshot.peers[0].name.as_str(), other);
        assert_eq!(snapshot.rules.len(), 2, "ping in both directions");
    }

    // And everything else about it, in her own name.
    let (_, list) = alice
        .ask(&server, "GET", &page("devices"), Value::Null)
        .await;
    assert_eq!(list["devices"].as_array().unwrap().len(), 2);
    let rule = json!({"source": 1, "destination": 2, "service": "tcp/22"});
    assert_eq!(
        alice.ask(&server, "POST", &page("rules"), rule).await.0,
        201
    );
    let log = |answer: Value| -> Vec<(Value, Value)> {
        let entries = answer["entries"].as_array().unwrap().clone().into_iter();
        entries
            .map(|entry| (entry["actor"].clone(), entry["action"].clone()))
            .collect()
    };
    let (_, audit) = alice.ask(&server, "GET", &page("audit"), Value::Null).await;
    let audit = log(audit);
    assert_eq!(audit[0], (json!("account alice"), json!("rule added")));
    assert!(audit.contains(&(json!("account alice"), json!("network created"))));
    // The admin sees it too, and is somebody else in the log.
    assert_eq!(admin.names(&server).await, ["home", "lab"]);
    assert_eq!(
        admin
            .ask(&server, "DELETE", &page("rules/1"), Value::Null)
            .await
            .0,
        204
    );
    let (_, audit) = alice.ask(&server, "GET", &page("audit"), Value::Null).await;
    assert_eq!(log(audit)[0], (json!("admin"), json!("rule removed")));
}

/// Every page there is, and what each kind of caller hears there. Written by hand, so a new page has
/// to be added here.
const PAGES: [(&str, &str); 42] = [
    ("GET", "/v1/admin/accounts"),
    ("DELETE", "/v1/admin/accounts/alice"),
    ("POST", "/v1/admin/invitations"),
    ("DELETE", "/v1/admin/invitations/1"),
    ("PATCH", "/v1/admin/networks/{}"),
    ("DELETE", "/v1/admin/networks/{}"),
    ("GET", "/v1/admin/networks/{}/key"),
    ("POST", "/v1/admin/networks/{}/key"),
    ("GET", "/v1/admin/networks/{}/status"),
    ("GET", "/v1/admin/networks/{}/devices"),
    ("PATCH", "/v1/admin/networks/{}/devices/1"),
    ("DELETE", "/v1/admin/networks/{}/devices/1"),
    ("POST", "/v1/admin/networks/{}/devices/1/approve"),
    ("POST", "/v1/admin/networks/{}/devices/1/reject"),
    ("GET", "/v1/admin/networks/{}/published"),
    ("POST", "/v1/admin/networks/{}/published"),
    ("DELETE", "/v1/admin/networks/{}/published/1"),
    ("GET", "/v1/admin/networks/{}/rules"),
    ("POST", "/v1/admin/networks/{}/rules"),
    ("DELETE", "/v1/admin/networks/{}/rules/1"),
    ("GET", "/v1/admin/networks/{}/audit"),
    ("GET", "/v1/admin/status"),
    ("GET", "/v1/admin/devices"),
    ("PATCH", "/v1/admin/devices/1"),
    ("DELETE", "/v1/admin/devices/1"),
    ("POST", "/v1/admin/devices/1/approve"),
    ("POST", "/v1/admin/devices/1/reject"),
    ("GET", "/v1/admin/published"),
    ("POST", "/v1/admin/published"),
    ("DELETE", "/v1/admin/published/1"),
    ("GET", "/v1/admin/rules"),
    ("POST", "/v1/admin/rules"),
    ("DELETE", "/v1/admin/rules/1"),
    ("GET", "/v1/admin/audit"),
    ("GET", "/v1/admin/networks"),
    ("POST", "/v1/admin/networks"),
    ("POST", "/v1/admin/password"),
    ("GET", "/v1/admin/networks/{}/devices?state=pending"),
    ("GET", "/v1/admin/networks/{}/audit?before=3"),
    ("GET", "/v1/admin/devices?state=pending"),
    ("GET", "/v1/admin/audit?before=3"),
    ("GET", "/v1/admin/networks/%6Cab/status"),
];

#[tokio::test]
async fn an_account_reaches_only_what_is_its_own() {
    let (folder, server) = start("account-own");
    let admin = Person::admin(&server);
    let alice = make(&server, "alice", "user", 1).await;
    let bob = make(&server, "bob", "user", 2).await;
    assert_eq!(
        alice.ask(&server, "POST", NETWORKS, new("lab")).await.0,
        201
    );
    assert_eq!(bob.ask(&server, "POST", NETWORKS, new("zoo")).await.0, 201);
    assert_eq!(admin.names(&server).await, ["home", "lab", "zoo"]);
    assert_eq!(bob.names(&server).await, ["zoo"]);
    assert_eq!(server.add("other").await.0, 201);
    // A name is taken, whoever has it.
    let taken = bob.ask(&server, "POST", NETWORKS, new("lab")).await;
    assert_eq!(word(&taken), (409, "name_taken"));

    // What somebody hears about the space of another is, to the last byte, what they hear about
    // one that does not exist.
    let paths = || PAGES.iter().take_while(|(_, page)| *page != NETWORKS);
    let paths = paths().chain(PAGES.iter().filter(|(_, page)| page.contains(['?', '%'])));
    for (method, page) in paths {
        let is_for_admins = page.contains("accounts") || page.contains("invitations");
        let at = |name| page.replace("{}", name);
        let theirs = bob.send(&server, method, &at("lab"), "{}").await;
        if is_for_admins {
            let answer = (theirs.status, value(&theirs));
            assert_eq!(word(&answer), (403, "not_allowed"), "{method} {page}");
            continue;
        }
        let nobodys = bob.send(&server, method, &at("nowhere"), "{}").await;
        assert_eq!(theirs.status, 404, "{method} {page}");
        assert_eq!(theirs.body, nobodys.body, "{method} {page}");
        assert_eq!(value(&theirs)["error"], "no_such_network");
    }
    assert_eq!(admin.names(&server).await.len(), 4, "nothing has changed");
    let (_, accounts) = admin.ask(&server, "GET", ACCOUNTS, Value::Null).await;
    assert_eq!(accounts["accounts"][0]["networks"], json!(["lab"]));
    assert_eq!(accounts["accounts"][1]["networks"], json!(["zoo"]));

    // The owner of a space is written in its file.
    drop(server);
    let server = Running::start(&folder.0, &program_token(&folder));
    assert_eq!(bob.names(&server).await, ["zoo"]);
    assert_eq!(alice.names(&server).await, ["lab"]);
}

/// Another token for the same folder, for tests that start the program a second time.
fn program_token(folder: &TestFolder) -> String {
    let made = program(&["new-admin-token", folder.0.to_str().unwrap()]).output();
    String::from_utf8(made.unwrap().stdout)
        .unwrap()
        .trim()
        .into()
}

#[tokio::test]
async fn whoever_has_no_account_reaches_nothing() {
    let (folder, server) = start("account-none");
    let admin = Person::admin(&server);
    make(&server, "alice", "user", 1).await;
    let invited = admin.invite(&server, json!({"role": "admin"})).await;
    let strangers = [
        // A wrong password, a name that does not exist, and a good invitation.
        Person::account("alice", 9),
        Person::account("nobody", 1),
        invited.clone(),
        Person {
            signer: Signer::Token,
            key: [1; 32],
        },
    ];
    let mut answers = BTreeSet::new();
    for (n, (method, page)) in PAGES.iter().enumerate() {
        let page = page.replace("{}", "home");
        // Not all of them as one account, or there would soon be too many tries.
        for (m, stranger) in strangers.iter().enumerate() {
            if m < 2 && n >= 9 {
                continue;
            }
            let answer = stranger.send(&server, method, &page, "{}").await;
            assert_eq!(answer.status, 401, "{m}: {method} {page}");
            answers.insert(answer.body.to_vec());
        }
    }
    assert_eq!(answers.len(), 1, "nobody learns which names exist");

    // The other way round: these pages are for invitations only.
    for person in [&admin, &Person::account("bob", 1)] {
        for method in ["GET", "POST"] {
            let answer = person.send(&server, method, INVITATION, "{}").await;
            assert_eq!(answer.status, 401);
        }
    }
    // The address for devices knows the token and nothing else.
    for (signer, key) in [
        (Signer::Account("alice".parse().unwrap()), [1; 32]),
        (invited.signer.clone(), invited.key),
    ] {
        for page in [NETWORKS, INVITATION, "/v1/admin/salt", PASSWORD] {
            let asked = Asked {
                method: "GET",
                target: page,
                body: b"",
            };
            let time = page_time(&server.page, &server.token).await;
            let header = seal::sign(&signer, &key, time, Nonce::random(), asked);
            let answer = send(&server.join, "GET", page, &header, "").await.unwrap();
            let expected = if page == NETWORKS { 401 } else { 404 };
            assert_eq!(answer.status, expected, "{page}");
        }
    }
    // The salt is for everybody, and always the same.
    let salt = send(&server.page, "GET", "/v1/admin/salt", "", "").await;
    let salt = value(&salt.unwrap());
    let about = format!("MeshNet account salt v1\n{}", server.join.server);
    let digits: String = Sha256::digest(about)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(salt, json!({ "salt": digits }));
    drop(folder);
}

/// A body that is too large is refused before anybody has looked at the signature. That answer must
/// not show anything that was made with the key either. `Person::send` looks for it.
#[tokio::test]
async fn no_refusal_gives_material_for_guessing() {
    let (_folder, server) = start("account-oracle");
    make(&server, "alice", "user", 1).await;
    let nonce = Nonce::random();
    let time = page_time(&server.page, &server.token).await;
    let header = format!("MeshNetAccount alice.{time}.{nonce}.{}", "0".repeat(64));
    for (method, body, status) in [
        ("GET", String::new(), 401),
        ("POST", " ".repeat(17 * 1024), 413),
    ] {
        let answer = send(&server.page, method, NETWORKS, &header, &body).await;
        let answer = answer.unwrap();
        assert_eq!((answer.status, answer.proof), (status, None));
    }
}

#[tokio::test]
async fn an_invitation_is_good_once() {
    let (folder, server) = start("account-once");
    let admin = Person::admin(&server);
    for bad in [
        json!({}),
        json!({"role": "owner"}),
        json!({"role": "user", "account": "alice"}),
        json!({"account": "Alice"}),
    ] {
        let answer = admin.ask(&server, "POST", INVITATIONS, bad.clone()).await;
        assert_eq!(answer.0, 400, "{bad}");
    }
    let unknown = json!({"account": "nobody"});
    let unknown = admin.ask(&server, "POST", INVITATIONS, unknown).await;
    assert_eq!(word(&unknown), (404, "unknown_account"));

    let invited = admin.invite(&server, json!({"role": "user"})).await;
    // What is wrong does not use it up.
    let bad = invited.accept(&server, "Alice", 1).await;
    assert_eq!(word(&bad), (400, "bad_name"));
    let plain = json!({"name": "alice", "hidden_key": "00"});
    let plain = invited.ask(&server, "POST", INVITATION, plain).await;
    assert_eq!(word(&plain), (400, "bad_request"));
    // Two at once: one of them gets it.
    let (one, two) = tokio::join!(
        invited.accept(&server, "alice", 1),
        invited.accept(&server, "bob", 2)
    );
    let mut both = [one.0, two.0];
    both.sort();
    assert!(matches!(both, [201, 401 | 404]), "{both:?}");
    for method in ["GET", "POST"] {
        let again = invited.send(&server, method, INVITATION, "{}").await;
        assert_eq!(again.status, 401);
    }

    // The number of an invitation is easy to guess, so the key has to be right too.
    let open = admin.invite(&server, json!({"role": "admin"})).await;
    let guess = Person {
        key: [0; 32],
        ..open.clone()
    };
    assert_eq!(guess.send(&server, "GET", INVITATION, "").await.status, 401);
    assert_eq!(guess.accept(&server, "mallory", 9).await.0, 401);
    let old = "UPDATE invitation SET expires_at = 1";
    let db = rusqlite::Connection::open(folder.0.join("control.db")).unwrap();
    db.execute(old, []).unwrap();
    assert_eq!(open.accept(&server, "mallory", 9).await.0, 401);

    let withdrawn = admin.invite(&server, json!({"role": "user"})).await;
    let Signer::Invitation(id) = withdrawn.signer else {
        unreachable!()
    };
    let (_, list) = admin.ask(&server, "GET", ACCOUNTS, Value::Null).await;
    assert_eq!(list["invitations"].as_array().unwrap().len(), 1);
    assert_eq!(list["invitations"][0]["id"], id);
    let page = format!("{INVITATIONS}/{id}");
    for status in [204, 404] {
        let gone = admin.ask(&server, "DELETE", &page, Value::Null).await;
        assert_eq!(gone.0, status);
    }
    assert_eq!(withdrawn.accept(&server, "carol", 3).await.0, 401);
}

#[tokio::test]
async fn a_password_can_be_replaced_by_its_owner_or_with_a_link() {
    let (_folder, server) = start("account-password");
    let admin = Person::admin(&server);
    let alice = make(&server, "alice", "user", 1).await;
    assert_eq!(
        alice.ask(&server, "POST", NETWORKS, new("lab")).await.0,
        201
    );
    let changed = alice.send_key(&server, PASSWORD, [2; 32], json!({})).await;
    assert_eq!(changed.0, 204);
    assert_eq!(
        alice.send(&server, "GET", NETWORKS, "").await.status,
        401,
        "the old one is worth nothing"
    );
    assert_eq!(Person::account("alice", 2).names(&server).await, ["lab"]);

    let link = admin.invite(&server, json!({"account": "alice"})).await;
    let (_, about) = link.ask(&server, "GET", INVITATION, Value::Null).await;
    assert_eq!(about["account"], "alice");
    let other = link.accept(&server, "bob", 3).await;
    assert_eq!(word(&other), (409, "other_account"));
    assert_eq!(link.accept(&server, "alice", 3).await.0, 201);
    let alice = Person::account("alice", 3);
    assert_eq!(alice.names(&server).await, ["lab"], "what she had is hers");
    // The token has none.
    let token = admin.send_key(&server, PASSWORD, [4; 32], json!({})).await;
    assert_eq!(word(&token), (409, "no_account"));
}

#[tokio::test]
async fn an_admin_with_an_account_can_do_what_the_token_can_until_removed() {
    let (_folder, server) = start("account-admin");
    let boss = make(&server, "boss", "admin", 1).await;
    let (_, answer) = boss.ask(&server, "GET", NETWORKS, Value::Null).await;
    assert_eq!(answer["you"], json!({"name": "boss", "role": "admin"}));
    assert_eq!(answer["networks"][0]["network"], "home");
    let invited = boss.invite(&server, json!({"role": "user"})).await;
    assert_eq!(invited.accept(&server, "alice", 2).await.0, 201);
    let alice = Person::account("alice", 2);
    assert_eq!(
        alice.ask(&server, "POST", NETWORKS, new("lab")).await.0,
        201
    );
    assert_eq!(boss.names(&server).await, ["home", "lab"]);

    // The space stays when its owner goes, and nobody inherits it.
    let page = format!("{ACCOUNTS}/alice");
    assert_eq!(boss.ask(&server, "DELETE", &page, Value::Null).await.0, 204);
    assert_eq!(alice.send(&server, "GET", NETWORKS, "").await.status, 401);
    let (_, answer) = boss.ask(&server, "GET", NETWORKS, Value::Null).await;
    assert_eq!(answer["networks"][1]["owner"], Value::Null);
    let new_alice = make(&server, "alice", "user", 2).await;
    assert!(new_alice.names(&server).await.is_empty());

    // Whoever is sent away takes their invitations along.
    let left = boss.invite(&server, json!({"role": "admin"})).await;
    let admin = Person::admin(&server);
    let page = format!("{ACCOUNTS}/boss");
    assert_eq!(
        admin.ask(&server, "DELETE", &page, Value::Null).await.0,
        204
    );
    assert_eq!(boss.send(&server, "GET", NETWORKS, "").await.status, 401);
    assert_eq!(left.accept(&server, "mallory", 3).await.0, 401);
}

#[tokio::test]
async fn whoever_guesses_has_to_wait_and_the_token_still_works() {
    let (_folder, server) = start("account-guess");
    let alice = make(&server, "alice", "user", 1).await;
    for name in ["alice", "nobody"] {
        let mut heard = Vec::new();
        for key in 100..112 {
            let guess = Person::account(name, key);
            heard.push(guess.send(&server, "GET", NETWORKS, "").await.status);
        }
        assert_eq!(heard[..10], [401; 10]);
        assert_eq!(heard[10..], [429; 2], "the same for a name without account");
    }
    // Not even the right one, or a guess that fits would show.
    assert_eq!(alice.send(&server, "GET", NETWORKS, "").await.status, 429);
    assert_eq!(Person::admin(&server).names(&server).await, ["home"]);
}

/// Somebody on the way has recorded a request. Each signer has a memory of their own: another one may
/// draw the same number.
#[tokio::test]
async fn a_request_of_an_account_is_accepted_once() {
    let (_folder, server) = start("account-repeated");
    let alice = make(&server, "alice", "user", 1).await;
    let bob = make(&server, "bob", "user", 2).await;
    let invited = Person::admin(&server)
        .invite(&server, json!({"role": "user"}))
        .await;
    let time = page_time(&server.page, &server.token).await;
    let nonce = Nonce::random();
    for (person, page) in [
        (&alice, NETWORKS),
        (&bob, NETWORKS),
        (&invited, INVITATION),
        (&Person::admin(&server), NETWORKS),
    ] {
        let asked = Asked {
            method: "GET",
            target: page,
            body: b"",
        };
        let header = seal::sign(&person.signer, &person.key, time, nonce, asked);
        let mut heard = Vec::new();
        for _ in 0..2 {
            let answer = send(&server.page, "GET", page, &header, "").await.unwrap();
            heard.push((answer.status, value(&answer)["error"].clone()));
        }
        assert_eq!(heard[0], (200, Value::Null), "{page}");
        assert_eq!(heard[1], (401, json!("repeated")), "{page}");
    }
}

/// Which files are broken is for admins. And the log says which of them has invited somebody.
#[tokio::test]
async fn what_only_admins_hear() {
    let folder = TestFolder::new("account-left-out");
    let token = init(&folder.0, "lease_minutes = 60");
    fs::create_dir(folder.0.join("networks")).unwrap();
    fs::write(folder.0.join("networks").join("broken.db"), "x").unwrap();
    let server = Running::start(&folder.0, &token);
    let boss = make(&server, "boss", "admin", 1).await;
    let alice = make(&server, "alice", "user", 2).await;
    for (person, number) in [(&boss, 1), (&alice, 0)] {
        let (_, answer) = person.ask(&server, "GET", NETWORKS, Value::Null).await;
        assert_eq!(answer["left_out"].as_array().unwrap().len(), number);
    }
    boss.invite(&server, json!({"role": "user"})).await;
    let (_, log) = boss
        .ask(&server, "GET", "/v1/admin/audit", Value::Null)
        .await;
    assert_eq!(log["entries"][0]["actor"], "account boss");
    assert_eq!(log["entries"][0]["action"], "invitation made");
}

/// Somebody has stolen an admin's password. While it is replaced, they go on inviting themselves.
#[tokio::test]
async fn no_invitation_outlives_the_password_that_made_it() {
    let (_folder, server) = start("account-race");
    let boss = make(&server, "boss", "admin", 1).await;
    for key in 1..9 {
        let thief = Person::account("boss", key);
        let steal = async || {
            let role = json!({"role": "admin"});
            thief.ask(&server, "POST", INVITATIONS, role).await.0
        };
        let change = thief.send_key(&server, PASSWORD, [key + 1; 32], json!({}));
        let (a, b, c, changed, d, e, f) =
            tokio::join!(steal(), steal(), steal(), change, steal(), steal(), steal());
        assert_eq!(changed.0, 204);
        for status in [a, b, c, d, e, f] {
            assert!(matches!(status, 201 | 401 | 409), "{status}");
        }
        let (_, list) = Person::admin(&server)
            .ask(&server, "GET", ACCOUNTS, Value::Null)
            .await;
        assert_eq!(list["invitations"], json!([]), "round {key}");
    }
    assert_eq!(boss.send(&server, "GET", NETWORKS, "").await.status, 401);
}

#[tokio::test]
async fn an_account_can_have_so_many_spaces() {
    let (_folder, server) = start("account-quota");
    let alice = make(&server, "alice", "user", 1).await;
    let add = async |n: usize| {
        let space = new(&format!("s{n}"));
        alice.ask(&server, "POST", NETWORKS, space).await
    };
    // At once, or several could each see that there is one place left.
    let (a, b, c, d, e, f) = tokio::join!(add(1), add(2), add(3), add(4), add(5), add(6));
    let mut all = [a.0, b.0, c.0, d.0, e.0, f.0];
    all.sort();
    assert_eq!(all, [201, 201, 201, 201, 201, 409]);
    assert_eq!(word(&add(7).await), (409, "too_many_of_yours"));
    // Deleting makes room, but what is deleted is kept aside, so there is an end to that too.
    let one = alice.names(&server).await.swap_remove(0);
    let mut last = Vec::new();
    for _ in 0..16 {
        let page = format!("{NETWORKS}/{one}");
        let gone = alice.ask(&server, "DELETE", &page, Value::Null).await;
        assert_eq!(gone.0, 204);
        last.push(alice.ask(&server, "POST", NETWORKS, new(&one)).await);
        if last.last().unwrap().0 != 201 {
            break;
        }
    }
    assert_eq!(last.len(), 16);
    assert_eq!(word(&last[15]), (409, "too_many_today"));
    assert_eq!(server.add("others-are-free").await.0, 201);
}

/// The backup can be from before an account was removed, or its password stolen and replaced.
#[tokio::test]
async fn a_backup_lets_no_account_in_before_there_is_a_new_password() {
    let (folder, server) = start("account-restored");
    let alice = make(&server, "alice", "user", 1).await;
    assert_eq!(
        alice.ask(&server, "POST", NETWORKS, new("lab")).await.0,
        201
    );
    let admin = Person::admin(&server);
    let open = admin.invite(&server, json!({"role": "admin"})).await;
    drop(server);
    let restored = program(&["restored", folder.0.to_str().unwrap()]).output();
    let restored = restored.unwrap();
    assert!(restored.status.success());
    let said = String::from_utf8(restored.stderr).unwrap();
    assert!(said.contains("No account can sign in") && said.contains("alice (user)"));

    let token = String::from_utf8(restored.stdout).unwrap();
    let server = Running::start(&folder.0, token.trim());
    assert_eq!(alice.send(&server, "GET", NETWORKS, "").await.status, 401);
    assert_eq!(open.accept(&server, "bob", 2).await.0, 401);
    let admin = Person::admin(&server);
    let (_, list) = admin.ask(&server, "GET", ACCOUNTS, Value::Null).await;
    assert_eq!(list["accounts"][0]["is_locked"], true);
    let link = admin.invite(&server, json!({"account": "alice"})).await;
    assert_eq!(link.accept(&server, "alice", 3).await.0, 201);
    assert_eq!(Person::account("alice", 3).names(&server).await, ["lab"]);
}

/// What is open when the token is replaced may have been made by whoever had stolen it.
#[tokio::test]
async fn a_new_token_ends_open_invitations_and_names_the_admins() {
    let (folder, server) = start("account-token");
    make(&server, "boss", "admin", 1).await;
    make(&server, "alice", "user", 2).await;
    let admin = Person::admin(&server);
    let open = admin.invite(&server, json!({"role": "admin"})).await;
    let made = program(&["new-admin-token", folder.0.to_str().unwrap()]).output();
    let said = String::from_utf8(made.unwrap().stderr).unwrap();
    assert!(said.contains("boss") && !said.contains("alice"), "{said}");
    let time = now_of(&server).await;
    let body = r#"{"name":"mallory","hidden_key":""}"#;
    let late = open
        .send_as(&server, "POST", INVITATION, body, time, Nonce::random())
        .await;
    assert_eq!(late.status, 401);
    assert!(fs::exists(folder.0.join("control.db")).unwrap());
}

/// The server's time, without the token, which is another one by now.
async fn now_of(server: &Running) -> u64 {
    let asked = Asked {
        method: "GET",
        target: NETWORKS,
        body: b"",
    };
    let boss = Person::account("boss", 1);
    let header = seal::sign(&boss.signer, &boss.key, 1, Nonce::random(), asked);
    let answer = send(&server.page, "GET", NETWORKS, &header, "").await;
    answer.unwrap().error().unwrap().server_time.unwrap()
}
