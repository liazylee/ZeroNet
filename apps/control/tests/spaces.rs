//! Spaces with a key: who gets in, what the admin can change, and how a space ends. With the
//! program itself, as somebody would start it.

mod common;
#[path = "common/page.rs"]
mod page;
#[path = "common/running.rs"]
mod running;

use std::{
    fs,
    path::Path,
    process::Stdio,
    time::{Duration, Instant},
};

use common::{TestDevice, TestFolder, client::send, value};
use meshnet_control::{
    folder::Folder,
    seal::{self, Signer},
};
use meshnet_control_domain::{
    DeviceState, JoinSecret, Nonce, RegistrationAnswer, SpaceKey, request::Asked,
};
use page::{ask_page, page_time};
use running::{NETWORKS, Running, init, program, refusal, set};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::time::sleep;

impl Running {
    /// As the page gets it, covered with a stream that only somebody with the token can make.
    async fn key(&self, method: &str, network: &str) -> SpaceKey {
        let page = format!("{NETWORKS}/{network}/key");
        let hash = Sha256::digest(&self.token).into();
        let time = page_time(&self.page, &self.token).await;
        let nonce = Nonce::random();
        let asked = Asked {
            method,
            target: &page,
            body: b"",
        };
        let header = seal::sign(&Signer::Token, &hash, time, nonce, asked);
        let answer = send(&self.page, method, &page, &header, "").await.unwrap();
        assert_eq!(answer.status, 200);
        let answer = value(&answer);
        assert_eq!(answer.as_object().unwrap().len(), 1, "nothing beside it");
        let hidden = answer["hidden"].as_str().unwrap();
        // Covering it again uncovers it, byte for byte.
        let bytes = |digits: &str| -> Vec<u8> {
            (0..digits.len())
                .step_by(2)
                .map(|place| u8::from_str_radix(&digits[place..place + 2], 16).unwrap())
                .collect()
        };
        let stream = seal::hide(&hash, nonce, &"\0".repeat(hidden.len() / 2));
        let plain = bytes(hidden).into_iter().zip(bytes(&stream));
        let plain = plain.map(|(a, b)| a ^ b).collect();
        let key: SpaceKey = String::from_utf8(plain).unwrap().parse().unwrap();
        assert!(key.secret.is_some());
        key
    }

    async fn with_token(&self, method: &str, target: &str) -> (u16, Value) {
        let header = format!("Bearer {}", self.token);
        let answer = send(&self.join, method, target, &header, "").await.unwrap();
        (answer.status, value(&answer))
    }

    async fn make(&self, name: &str, admission: &str, members_may: Value) -> Value {
        let body = json!({"name": name, "prefix": "10.78.0.0/24", "admission": admission,
                          "members_may": members_may});
        let (status, answer) = self.ask("POST", NETWORKS, body).await;
        assert_eq!(status, 201, "{answer}");
        answer
    }
}

async fn enter(key: &SpaceKey, name: &str) -> (TestDevice, RegistrationAnswer) {
    let mut device = TestDevice::new(&key.join);
    let answer = device.client.register_with(name, key.secret).await.unwrap();
    device.id = answer.device.0;
    (device, answer)
}

/// The whole way: a key from the page, two devices that show it, and a third one with a key that
/// was replaced. Nobody approves anything.
#[tokio::test]
async fn whoever_has_the_key_is_in_and_can_reach_the_others() {
    let folder = TestFolder::new("space-key");
    let token = init(&folder.0, "lease_minutes = 60\nrelay_pairs = \"pairs\"");
    let server = Running::start(&folder.0, &token);
    let made = server.make("lab", "key", json!(["ping"])).await;
    assert_eq!(
        (&made["admission"], &made["members_may"]),
        (&json!("key"), &json!(["ping"]))
    );

    let key = server.key("GET", "lab").await;
    // The same as with the token, and the line beside it leads to the same place.
    let (status, plain) = server
        .with_token("GET", &format!("{NETWORKS}/lab/key"))
        .await;
    assert_eq!((status, plain), (200, json!({"key": key.to_string()})));
    assert_eq!(made["join"].as_str().unwrap().parse(), Ok(key.join.clone()));

    let (mut a, first) = enter(&key, "laptop").await;
    let (mut b, second) = enter(&key, "laptop").await;
    assert_eq!(
        (first.state, second.state),
        (DeviceState::Approved, DeviceState::Approved)
    );
    let news = a.snapshot().await;
    assert_eq!(news.peers[0].name.as_str(), "laptop-2");
    let rules: Vec<_> = news
        .rules
        .iter()
        .map(|rule| rule.service.to_string())
        .collect();
    assert_eq!(rules, ["ping", "ping"]);
    assert_eq!(b.snapshot().await.peers.len(), 1);
    let end = Instant::now() + Duration::from_secs(10);
    while fs::read_to_string(folder.0.join("pairs")).is_ok_and(|list| list.lines().count() != 1) {
        assert!(Instant::now() < end, "the relay should hear of the two");
        sleep(Duration::from_millis(20)).await;
    }

    // Replaced on the page. Whoever is in notices nothing, whoever is not can only ask. And
    // whoever has the old one on the screen can see that it is old.
    let version = news.version;
    let id = async || server.networks().await["lab"]["key_id"].clone();
    let before = id().await;
    assert_eq!(id().await, before);
    let fresh = server.key("POST", "lab").await;
    assert_ne!(id().await, before);
    assert_eq!(id().await, fresh.secret.unwrap().id());
    assert_eq!(fresh.join, key.join);
    assert!(fresh.secret != key.secret && server.key("GET", "lab").await == fresh);
    let (_, late) = enter(&key, "late").await;
    assert_eq!(late.state, DeviceState::Pending);
    assert_eq!(a.snapshot().await.version, version);
    let (_, in_time) = enter(&fresh, "in-time").await;
    assert_eq!(in_time.state, DeviceState::Approved);

    // The first space has a key too, and its secret is another one. Nobody enters with it,
    // because that space is as it always was.
    let home = server.key("GET", "home").await;
    assert!(home.secret != fresh.secret);
    assert_eq!(enter(&home, "x").await.1.state, DeviceState::Pending);
    let status = &server.networks().await["home"];
    assert_eq!(
        (&status["admission"], &status["members_may"]),
        (&json!("approval"), &json!([]))
    );
}

/// A proxy stands in front of the page and reads along. It must never see the secret there.
#[tokio::test]
async fn the_page_is_never_told_the_secret_in_the_clear() {
    let folder = TestFolder::new("space-secret");
    let token = init(&folder.0, "lease_minutes = 60");
    let server = Running::start(&folder.0, &token);
    server.make("lab", "key", json!([])).await;
    let key = server.key("GET", "lab").await.to_string();
    let (_, letters) = key.split_once('/').unwrap();
    // The first letters are the server's key, which is public.
    let secret = &letters[45..66];
    let mut answers = Vec::new();
    for (method, page) in [
        ("GET", ""),
        ("GET", "/lab/key"),
        ("GET", "/lab/key"),
        ("POST", "/lab/key"),
        ("GET", "/lab/status"),
        ("GET", "/lab/audit"),
        ("GET", "/lab/devices"),
    ] {
        let page = format!("{NETWORKS}{page}");
        let answer = ask_page(&server.page, &token, method, &page, "").await;
        assert_eq!(answer.status, 200, "{page}");
        let text = String::from_utf8(answer.body.to_vec()).unwrap();
        assert!(
            !text.contains(secret) && !text.contains(&key),
            "{page}: {text}"
        );
        answers.push(text);
    }
    assert_ne!(answers[1], answers[2], "covered in another way each time");
}

#[tokio::test]
async fn the_choices_of_a_space_can_be_changed_and_nothing_else_is_accepted() {
    let folder = TestFolder::new("space-access");
    let token = init(&folder.0, "lease_minutes = 60");
    let server = Running::start(&folder.0, &token);
    let change = async |network: &str, body: Value| {
        let page = format!("{NETWORKS}/{network}");
        let (status, answer) = server.ask("PATCH", &page, body).await;
        let word = answer["error"].as_str().unwrap_or_default().to_owned();
        (
            status,
            word,
            answer["admission"].clone(),
            answer["members_may"].clone(),
        )
    };
    let everything = json!(["ping", "tcp", "udp"]);
    for (body, admission, members_may) in [
        (json!({"admission": "key"}), "key", json!([])),
        (json!({"members_may": ["ping"]}), "key", json!(["ping"])),
        (
            json!({"admission": "approval", "members_may": everything}),
            "approval",
            everything.clone(),
        ),
        (json!({"members_may": []}), "approval", json!([])),
    ] {
        let now = change("home", body.clone()).await;
        assert_eq!(
            now,
            (200, String::new(), json!(admission), members_may),
            "{body}"
        );
    }
    let before = server.networks().await;
    for bad in [
        json!({}),
        json!({"admission": "anybody"}),
        json!({"members_may": ["tcp"]}),
        json!({"members_may": ["ping", "ping"]}),
        json!({"members_may": "ping"}),
        json!({"name": "other"}),
        // One is right. Nothing of it may be done.
        json!({"admission": "key", "members_may": ["tcp/22"]}),
    ] {
        let (status, word, ..) = change("home", bad.clone()).await;
        assert_eq!((status, word.as_str()), (400, "bad_request"), "{bad}");
    }
    assert_eq!(server.networks().await, before);
    let (status, word, ..) = change("nowhere", json!({"admission": "key"})).await;
    assert_eq!((status, word.as_str()), (404, "no_such_network"));
    // Without the two fields a new one is closed.
    server.add("lab").await;
    let lab = &server.networks().await["lab"];
    assert_eq!(
        (&lab["admission"], &lab["members_may"]),
        (&json!("approval"), &json!([]))
    );
    // What people meet has a word of its own, so that the page can explain it.
    for (name, prefix, members_may, word) in [
        ("bad", "10.79.0.0/24", json!(["tcp"]), "bad_request"),
        ("Bad", "10.79.0.0/24", json!([]), "bad_name"),
        ("我的家", "10.79.0.0/24", json!([]), "bad_name"),
        ("bad", "10.79.0.1/24", json!([]), "bad_prefix"),
        ("bad", "8.8.8.0/24", json!([]), "bad_prefix"),
        ("bad", "10.79.0.0/32", json!([]), "bad_prefix"),
    ] {
        let body = json!({"name": name, "prefix": prefix, "members_may": members_may});
        let (status, answer) = server.ask("POST", NETWORKS, body).await;
        assert_eq!(
            (status, &answer["error"]),
            (400, &json!(word)),
            "{name} {prefix}"
        );
    }
    assert_eq!(server.networks().await.len(), 2);
}

fn deleted(folder: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(folder.join("networks").join("deleted")) else {
        return Vec::new();
    };
    let mut names: Vec<_> = entries
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn an_empty_space_can_be_deleted_and_its_name_used_again() {
    let folder = TestFolder::new("space-delete");
    let token = init(&folder.0, "lease_minutes = 60");
    let server = Running::start(&folder.0, &token);
    server.make("lab", "key", json!([])).await;
    let old = server.key("GET", "lab").await;
    let delete = async |network: &str| {
        let page = format!("{NETWORKS}/{network}");
        let (status, answer) = server.ask("DELETE", &page, Value::Null).await;
        (
            status,
            answer["error"].as_str().unwrap_or_default().to_owned(),
        )
    };
    let said = |status, word: &str| (status, word.to_owned());
    assert_eq!(delete("home").await, said(409, "first_network"));
    assert_eq!(delete("nowhere").await, said(404, "no_such_network"));
    let (mut member, _) = enter(&old, "member").await;
    assert_eq!(delete("lab").await, said(409, "has_members"));
    assert_eq!(member.snapshot().await.network.name.as_str(), "lab");

    // Somebody who waits is no member.
    let page = format!("{NETWORKS}/lab/devices/{}", member.id);
    assert_eq!(server.ask("DELETE", &page, Value::Null).await.0, 200);
    let mut waiting = TestDevice::new(&old.join);
    waiting.register("waiting").await;
    assert_eq!(delete("lab").await, said(204, ""));
    assert_eq!(delete("lab").await, said(404, "no_such_network"));
    assert_eq!(server.networks().await.len(), 1);
    for page in ["lab", "lab/status", "lab/key", "lab/devices", "lab/rules"] {
        let page = format!("{NETWORKS}/{page}");
        let method = if page.ends_with("lab") {
            "DELETE"
        } else {
            "GET"
        };
        assert_eq!(
            server.ask(method, &page, Value::Null).await.0,
            404,
            "{page}"
        );
    }
    // Its devices hear the same as from a server that never had it.
    for device in [&mut member, &mut waiting] {
        let error = device.client.news(None).await.unwrap_err().to_string();
        assert!(
            error.contains("401") && error.contains("signature"),
            "{error}"
        );
        assert!(device.client.register("again").await.is_err());
    }

    // The next one with this name has nothing of it, and both files stay.
    server.make("lab", "key", json!([])).await;
    let new = server.key("GET", "lab").await;
    assert!(new.join.server != old.join.server && new.secret != old.secret);
    let (_, devices) = server
        .ask("GET", &format!("{NETWORKS}/lab/devices"), Value::Null)
        .await;
    assert_eq!(devices["devices"], json!([]));
    assert_eq!(delete("lab").await.0, 204);
    let files = deleted(&folder.0);
    let databases = files
        .iter()
        .filter(|name| name.starts_with("lab-") && name.ends_with(".db"));
    assert_eq!(databases.count(), 2, "{files:?}");
    // They stay away at the next start.
    drop(server);
    let server = Running::start(&folder.0, &token);
    assert_eq!(
        server.networks().await.into_keys().collect::<Vec<_>>(),
        ["home"]
    );
    drop(server);

    // A person can put one back while the server is stopped.
    let networks = folder.0.join("networks");
    fs::rename(
        networks.join("deleted").join(&files[0]),
        networks.join("lab.db"),
    )
    .unwrap();
    let server = Running::start(&folder.0, &token);
    assert_eq!(server.networks().await.len(), 2);
}

/// The file cannot be moved, for example on a full disk. Then the space is as it was, and not
/// half gone.
#[tokio::test]
async fn a_space_that_cannot_be_moved_away_stays() {
    let folder = TestFolder::new("space-stays");
    let token = init(&folder.0, "lease_minutes = 60");
    let server = Running::start_with(&folder.0, &token, Stdio::null());
    server.make("lab", "key", json!([])).await;
    let key = server.key("GET", "lab").await;
    // Where the folder should be.
    let obstacle = folder.0.join("networks").join("deleted");
    fs::write(&obstacle, "").unwrap();
    let page = format!("{NETWORKS}/lab");
    let (status, answer) = server.ask("DELETE", &page, Value::Null).await;
    assert_eq!((status, &answer["error"]), (500, &json!("internal")));
    assert_eq!(server.key("GET", "lab").await, key);
    let (mut device, answer) = enter(&key, "a").await;
    assert_eq!(answer.state, DeviceState::Approved);
    device.snapshot().await;
    let (_, removed) = server
        .ask(
            "DELETE",
            &format!("{page}/devices/{}", device.id),
            Value::Null,
        )
        .await;
    assert_eq!(removed["state"], "removed");
    fs::remove_file(&obstacle).unwrap();
    assert_eq!(server.ask("DELETE", &page, Value::Null).await.0, 204);
}

/// Devices knock at the door while the admin locks it for good. Either somebody got in and the
/// space stays, or nobody did: no device may believe that it is a member of a space that is gone.
#[tokio::test]
async fn nobody_enters_a_space_while_it_is_deleted() {
    const ROUNDS: u64 = 24;
    let folder = TestFolder::new("space-race");
    let token = init(&folder.0, "lease_minutes = 60");
    let server = Running::start(&folder.0, &token);
    let (mut gone, mut stayed) = (0, 0);
    for round in 0..ROUNDS {
        let name = format!("r{round}");
        server.make(&name, "key", json!(["ping"])).await;
        let key = server.key("GET", &name).await;
        // Clocks are compared first, so that all of them arrive at the same time.
        let mut warm = TestDevice::new(&key.join);
        let _ = warm.client.news(None).await;
        let devices: Vec<_> = (0..6u64)
            .map(|n| {
                let (key, clock) = (key.clone(), warm.client.clock_difference);
                tokio::spawn(async move {
                    let mut device = TestDevice::new(&key.join);
                    device.client.clock_difference = clock;
                    sleep(Duration::from_millis(n * 3)).await;
                    let answer = device.client.register_with("d", key.secret).await;
                    answer.is_ok_and(|answer| answer.state == DeviceState::Approved)
                })
            })
            .collect();
        sleep(Duration::from_millis(round / 2)).await;
        let page = format!("{NETWORKS}/{name}");
        let (status, answer) = server.ask("DELETE", &page, Value::Null).await;
        let mut entered = 0;
        for device in devices {
            entered += u32::from(device.await.unwrap());
        }
        match status {
            204 => {
                assert_eq!(entered, 0, "{name} is gone, and somebody is in");
                gone += 1;
            }
            409 => {
                assert_eq!(answer["error"], "has_members");
                assert!(entered > 0);
                stayed += 1;
            }
            other => panic!("{other}: {answer}"),
        }
    }
    println!("{gone} deleted, {stayed} not");
    assert_eq!(server.networks().await.len(), 1 + stayed);
    assert_eq!(
        deleted(&folder.0)
            .iter()
            .filter(|name| name.ends_with(".db"))
            .count(),
        gone
    );
}

/// The key in an old backup may have been replaced since, because somebody had stolen it.
#[tokio::test]
async fn a_backup_brings_no_old_key_back() {
    let folder = TestFolder::new("space-restored");
    let token = init(&folder.0, "lease_minutes = 60");
    let server = Running::start(&folder.0, &token);
    server.make("lab", "key", json!([])).await;
    let old = [
        server.key("GET", "home").await,
        server.key("GET", "lab").await,
    ];
    drop(server);
    let restored = program(&["restored", folder.0.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(restored.status.success());
    let said = String::from_utf8(restored.stderr).unwrap();
    assert!(said.contains("Each space has a new key"), "{said}");
    let token = String::from_utf8(restored.stdout).unwrap();
    let server = Running::start(&folder.0, token.trim());
    for (name, old) in ["home", "lab"].into_iter().zip(old) {
        let new = server.key("GET", name).await;
        assert_eq!(new.join.server, old.join.server);
        assert!(new.secret != old.secret, "{name}");
    }
    let old = SpaceKey {
        secret: Some(JoinSecret::generate()),
        ..server.key("GET", "lab").await
    };
    assert_eq!(enter(&old, "x").await.1.state, DeviceState::Pending);
}

/// What devices are told about a relay and a STUN server with a name. The names are ones that
/// this computer knows by itself, so nobody else is asked.
#[tokio::test]
async fn a_relay_and_a_stun_server_can_have_a_name() {
    let folder = TestFolder::new("space-names");
    let relay =
        "relay = { address = \"relay.example.org:8080\", name = \"r\", tls = \"public-ca\" }";
    let settings = |stun: &str| format!("lease_minutes = 60\nstun_server = \"{stun}\"\n{relay}");
    let token = init(&folder.0, &settings("192.0.2.1:3478"));
    let server = Running::start(&folder.0, &token);
    server.make("lab", "key", json!([])).await;
    let (_, answer) = enter(&server.key("GET", "lab").await, "early").await;
    assert_eq!(answer.state, DeviceState::Approved);
    drop(server);

    // "localhost" is no public address, so the last one stays, with the port that is said now.
    set(&folder.0, &settings("localhost:23478"));
    let complaints = folder.0.join("complaints");
    let server = Running::start_with(&folder.0, &token, fs::File::create(&complaints).unwrap());
    let end = Instant::now() + Duration::from_secs(20);
    while !fs::read_to_string(&complaints)
        .unwrap()
        .contains("no public IPv4 address")
    {
        assert!(Instant::now() < end, "it should say what is wrong");
        sleep(Duration::from_millis(20)).await;
    }
    for (name, network) in server.networks().await {
        assert_eq!(network["stun_server"], "192.0.2.1:23478", "{name}");
        assert_eq!(
            network["relay"]["address"], "relay.example.org:8080",
            "{name}"
        );
    }
    // It goes to devices as it is, and rules about machines behind a gateway still work: nobody
    // here can say which address the name means.
    let key = server.key("GET", "lab").await;
    let (mut a, _) = enter(&key, "a").await;
    let (b, _) = enter(&key, "b").await;
    let base = format!("{NETWORKS}/lab");
    let lan = json!({"gateway": b.id, "prefix": "192.168.10.0/24"});
    assert_eq!(
        server
            .ask("POST", &format!("{base}/published"), lan)
            .await
            .0,
        201
    );
    let rule = json!({"source": a.id, "service": "tcp",
                      "destination": {"gateway": b.id, "prefix": "192.168.10.0/24"}});
    assert_eq!(
        server.ask("POST", &format!("{base}/rules"), rule).await.0,
        201
    );
    let snapshot = a.snapshot().await;
    assert_eq!(snapshot.relay.unwrap().address, "relay.example.org:8080");
    assert_eq!(
        snapshot.stun_server,
        Some("192.0.2.1:23478".parse().unwrap())
    );
    drop(server);

    // Without an earlier address there is none, and the server runs all the same.
    set(&folder.0, "lease_minutes = 60");
    drop(Running::start(&folder.0, &token));
    set(&folder.0, &settings("localhost:3478"));
    let server = Running::start_with(&folder.0, &token, Stdio::null());
    assert_eq!(server.networks().await["lab"]["stun_server"], Value::Null);
}

#[tokio::test]
async fn a_key_needs_a_way_with_tls() {
    let server = common::TestServer::start("space-no-tls", "10.77.0.0/24");
    let page = format!("{NETWORKS}/home/key");
    for method in ["GET", "POST"] {
        let (status, answer) = server.admin(method, &page, Value::Null).await;
        assert_eq!(
            (status, &answer["error"]),
            (409, &json!("no_tls")),
            "{method}"
        );
    }
    let (_, log) = server.admin("GET", "/v1/admin/audit", Value::Null).await;
    assert_eq!(
        log["entries"].as_array().unwrap().len(),
        1,
        "nothing was replaced"
    );
}

#[cfg(not(unix))]
#[test]
fn a_socket_is_refused_where_there_are_none() {
    let folder = TestFolder::new("space-socket");
    init(&folder.0, "lease_minutes = 60\nadmin_socket = \"page\"");
    let message = refusal(&["run", folder.0.to_str().unwrap()]);
    assert!(message.contains("Use admin_listen"), "{message}");
}

#[cfg(unix)]
mod socket {
    use std::os::unix::fs::{PermissionsExt, chown, symlink};

    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::UnixStream,
    };

    use super::*;

    async fn raw(socket: &Path, request: &str) -> String {
        let mut stream = UnixStream::connect(socket).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut answer = Vec::new();
        let _ = stream.read_to_end(&mut answer).await;
        String::from_utf8_lossy(&answer).into_owned()
    }

    async fn get(socket: &Path, target: &str, authorization: &str) -> String {
        let request =
            format!("GET {target} HTTP/1.1\r\nhost: x\r\nauthorization: {authorization}\r\n\r\n");
        raw(socket, &request).await
    }

    #[tokio::test]
    async fn a_proxy_finds_the_page_at_a_socket() {
        let folder = TestFolder::new("space-socket");
        let token = init(
            &folder.0,
            "lease_minutes = 60\nadmin_socket = \"page.sock\"",
        );
        let socket = folder.0.join("page.sock");
        let mut server = Running::start(&folder.0, &token);
        assert!(get(&socket, "/", "").await.starts_with("HTTP/1.1 200"));
        for target in ["/v1/admin/networks", "/v1/admin/networks/home/key"] {
            // Not with the token itself: it goes through nobody's hands.
            let refused = get(&socket, target, &format!("Bearer {token}")).await;
            assert!(refused.starts_with("HTTP/1.1 401"), "{refused}");
            let hash = Sha256::digest(&token).into();
            let time = page_time(&server.page, &token).await;
            let asked = Asked {
                method: "GET",
                target,
                body: b"",
            };
            let header = seal::sign(&Signer::Token, &hash, time, Nonce::random(), asked);
            let answer = get(&socket, target, &header).await;
            assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
            assert!(answer.contains("meshnet-proof: "));
            // Both listeners have one memory: what was used here does not work there.
            let again = send(&server.page, "GET", target, &header, "")
                .await
                .unwrap();
            assert_eq!(value(&again)["error"], "repeated");
        }
        // Devices do not come here.
        assert!(
            get(&socket, "/v1/device/snapshot", "")
                .await
                .starts_with("HTTP/1.1 404")
        );
        // Another account can open it, and that is all it can do.
        let mode = fs::metadata(&socket).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o666);

        // `kill -9` leaves the file. The next server takes its place.
        server.child.kill().unwrap();
        server.child.wait().unwrap();
        assert!(socket.exists() && UnixStream::connect(&socket).await.is_err());
        let server = Running::start(&folder.0, &token);
        assert!(
            get(&socket, "/app.js", "")
                .await
                .starts_with("HTTP/1.1 200")
        );
        drop(server);
    }

    #[test]
    fn a_socket_that_others_could_replace_is_refused() {
        let folder = TestFolder::new("space-socket-bad");
        init(&folder.0, "");
        let refusal = |line: &str| {
            set(
                &folder.0,
                &format!("lease_minutes = 60\nadmin_socket = \"{line}\""),
            );
            refusal(&["run", folder.0.to_str().unwrap()])
        };
        let open = folder.0.join("open");
        fs::create_dir(&open).unwrap();
        for mode in [0o777, 0o775, 0o1777] {
            fs::set_permissions(&open, fs::Permissions::from_mode(mode)).unwrap();
            let message = refusal("open/page.sock");
            assert!(message.contains("others may write into"), "{message}");
        }
        // Closed for all others, but not ours. Only root can give a folder away.
        fs::set_permissions(&open, fs::Permissions::from_mode(0o755)).unwrap();
        match chown(&open, Some(65534), None) {
            Ok(()) => assert!(refusal("open/page.sock").contains("others may write into")),
            Err(error) => println!("not tried with another owner: {error}"),
        }
        assert!(refusal("nowhere/page.sock").contains("No such file"));
        assert!(refusal("/").contains("not the name of a file"));
        // Neither our own database nor what a link leads to is thrown away.
        symlink(folder.0.join("control.db"), folder.0.join("link")).unwrap();
        for file in ["control.db", "link"] {
            assert!(refusal(file).contains("is another file"));
            assert!(folder.0.join(file).exists());
        }
        let taken = folder.0.join("taken");
        let _other = std::os::unix::net::UnixListener::bind(&taken).unwrap();
        assert!(refusal("taken").contains("another program listens"));
    }
}

/// Used by itself, the old command still makes a space that is closed.
#[tokio::test]
async fn the_first_space_begins_closed_and_has_a_key() {
    let folder = TestFolder::new("space-first");
    init(&folder.0, "lease_minutes = 60");
    let store = Folder::new(&folder.0).open().unwrap();
    let access = store.overview(std::time::SystemTime::now()).unwrap().access;
    assert_eq!(access, meshnet_storage::Access::default());
    store.join_secret().unwrap();
}
