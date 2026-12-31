//! The real server and real connections, all on this computer.

mod common;

use std::time::{Duration, Instant};

use common::{
    TestServer, WAIT,
    client::{News, now, send},
    limits, value,
};
use meshnet_control::admin::AdminToken;
use meshnet_control_domain::{
    Identity, Nonce,
    request::{self, Asked},
};
use meshnet_storage::Settings;
use serde_json::{Value, json};
use tokio::{io::AsyncWriteExt, net::TcpStream, time::sleep};

const SNAPSHOT: &str = "/v1/device/snapshot";

fn refused(news: News) -> String {
    match news {
        News::Refused(word, _) => word,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[tokio::test]
async fn from_registration_to_a_shared_rule() {
    let server = TestServer::start("story", "10.77.0.0/24");
    let mut laptop = server.device();
    assert_eq!(
        refused(laptop.client.news(None).await.unwrap()),
        "not_registered"
    );
    laptop.register("laptop").await;
    assert_eq!(refused(laptop.client.news(None).await.unwrap()), "pending");

    // The admin sees who waits, and what to compare.
    let (_, list) = server
        .admin("GET", "/v1/admin/devices?state=pending", Value::Null)
        .await;
    let waiting = &list["devices"][0];
    assert_eq!(waiting["name"], "laptop");
    assert_eq!(waiting["fingerprint"], laptop.fingerprint());
    assert_eq!(waiting["address"], Value::Null);
    let approve = format!("/v1/admin/devices/{}/approve", laptop.id);
    let wrong = json!({"fingerprint": "0000-0000-0000-0000-0000"});
    let (status, answer) = server.admin("POST", &approve, wrong).await;
    assert_eq!(
        (status, &answer["error"]),
        (409, &json!("wrong_fingerprint"))
    );
    let right = json!({"fingerprint": laptop.fingerprint()});
    let (status, answer) = server.admin("POST", &approve, right).await;
    assert_eq!((status, &answer["address"]), (200, &json!("10.77.0.2")));

    // The other device waits for news, and gets it as soon as there is a rule.
    let mut desk = server.join("desk").await;
    let first = desk.snapshot().await;
    assert_eq!((first.peers.len(), first.rules.len()), (0, 0));
    let waiting = desk.wait_for_news(first.position());
    sleep(Duration::from_millis(100)).await;
    let changed = Instant::now();
    let rule = server.allow(&laptop, &desk, "tcp/443").await;
    let News::Snapshot(news, _) = waiting.await.unwrap() else {
        panic!("no snapshot");
    };
    assert!(changed.elapsed() < WAIT / 2, "it only came by itself");
    assert_eq!(news.peers[0].name.as_str(), "laptop");
    assert_eq!(news.peers[0].tunnel_key, laptop.client.tunnel_key);
    assert_eq!(news.version, first.version + 1);

    // Asked for the same rule again, the server has it already.
    let again = json!({"source": laptop.id, "destination": desk.id, "service": "tcp/0443"});
    let (status, answer) = server.admin("POST", "/v1/admin/rules", again).await;
    assert_eq!((status, answer["id"].as_u64()), (200, Some(rule)));
    let (status, _) = server
        .admin("DELETE", &format!("/v1/admin/rules/{rule}"), Value::Null)
        .await;
    assert_eq!(status, 204);
    assert_eq!(desk.snapshot().await.peers, []);

    let (_, status) = server.admin("GET", "/v1/admin/status", Value::Null).await;
    assert_eq!(status["devices"]["approved"], 2);
    assert_eq!(status["server_key"], server.join.server.to_string());
    let (_, audit) = server.admin("GET", "/v1/admin/audit", Value::Null).await;
    let actions: Vec<_> = audit["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["action"].as_str().unwrap())
        .collect();
    assert_eq!(
        actions,
        [
            "rule removed",
            "rule added",
            "device approved",
            "asked to join",
            "device approved",
            "asked to join",
            "network created"
        ]
    );
}

/// Both ends are waiting while the admin opens one camera, and closes the network again.
#[tokio::test]
async fn a_camera_behind_a_gateway() {
    let server = TestServer::start("camera", "10.77.0.0/24");
    let (mut laptop, mut factory) = (server.join("laptop").await, server.join("factory").await);
    let post = async |page: &str, body: Value| {
        let page = format!("/v1/admin/{page}");
        server.admin("POST", &page, body).await
    };
    let news = async |waiting: tokio::task::JoinHandle<News>| match waiting.await.unwrap() {
        News::Snapshot(snapshot, _) => *snapshot,
        other => panic!("expected a snapshot, got {other:?}"),
    };
    let visitor = laptop.id;
    let camera = |gateway: u64, prefix: &str| {
        json!({"source": visitor, "service": "tcp/443",
               "destination": {"gateway": gateway, "prefix": prefix}})
    };

    let (status, answer) = post("rules", camera(factory.id, "192.168.10.50")).await;
    assert_eq!((status, &answer["error"]), (409, &json!("not_published")));
    let held = factory.snapshot().await.position();
    let waiting = factory.wait_for_news(held);
    let lan = json!({"gateway": factory.id, "prefix": "192.168.10.0/24"});
    let (status, published) = post("published", lan.clone()).await;
    assert_eq!(status, 201);
    assert_eq!(
        published,
        json!({"id": 1, "gateway": factory.id, "prefix": "192.168.10.0/24"})
    );
    let heard = news(waiting).await;
    assert_eq!(heard.device.publishes, ["192.168.10.0/24".parse().unwrap()]);
    assert_eq!(post("published", lan).await, (200, published.clone()));
    let part = json!({"gateway": laptop.id, "prefix": "192.168.10.9"});
    let (status, answer) = post("published", part).await;
    assert_eq!((status, &answer["error"]), (409, &json!("overlap")));

    let held = laptop.snapshot().await.position();
    let waiting = laptop.wait_for_news(held);
    let (status, rule) = post("rules", camera(factory.id, "192.168.10.50")).await;
    assert_eq!(status, 201);
    let mut expected = camera(factory.id, "192.168.10.50/32");
    expected["id"] = 1.into();
    assert_eq!(rule, expected);
    // What an answer says can be asked for again.
    let same = camera(factory.id, "192.168.10.50/32");
    assert_eq!(post("rules", same).await, (200, rule.clone()));
    let heard = news(waiting).await;
    let gateway = heard.peers[0].id;
    assert_eq!(
        heard.networks_behind(gateway),
        ["192.168.10.50/32".parse().unwrap()]
    );

    let get = async |page: &str| server.admin("GET", page, Value::Null).await.1;
    assert_eq!(
        get("/v1/admin/published").await,
        json!({"published": [published]})
    );
    assert_eq!(get("/v1/admin/rules").await, json!({"rules": [rule]}));
    assert_eq!(get("/v1/admin/status").await["published"], 1);

    let waiting = laptop.wait_for_news(heard.position());
    let (status, withdrawn) = server
        .admin("DELETE", "/v1/admin/published/1", Value::Null)
        .await;
    assert_eq!(status, 200);
    assert_eq!(withdrawn["prefix"], "192.168.10.0/24");
    assert_eq!(withdrawn["rules"], json!([rule]));
    let heard = news(waiting).await;
    assert_eq!((heard.peers.len(), heard.rules.len()), (0, 0));
    assert_eq!(factory.snapshot().await.device.publishes, []);
}

#[tokio::test]
async fn a_question_without_news_ends_and_the_lease_can_be_renewed() {
    let server = TestServer::start("nothing", "10.77.0.0/24");
    let mut device = server.join("a").await;
    let first = device.snapshot().await;
    let asked = Instant::now();
    let nothing = device.client.news(Some(first.position())).await.unwrap();
    assert!(matches!(nothing, News::Nothing));
    assert!(asked.elapsed() >= WAIT);
    // Without "after", the same version comes again, signed anew.
    let again = device.snapshot().await;
    assert_eq!(again.version, first.version);
    assert_ne!(again.request, first.request);
}

#[tokio::test]
async fn whoever_is_not_a_member_gets_nothing_also_while_waiting() {
    let server = TestServer::start("removed", "10.77.0.0/24");
    let mut rejected = server.device();
    rejected.register("rejected").await;
    let (status, _) = server
        .admin(
            "POST",
            &format!("/v1/admin/devices/{}/reject", rejected.id),
            Value::Null,
        )
        .await;
    assert_eq!(status, 200);
    assert_eq!(
        refused(rejected.client.news(None).await.unwrap()),
        "rejected"
    );

    let (mut laptop, desk) = (server.join("laptop").await, server.join("desk").await);
    server.allow(&laptop, &desk, "ping").await;
    let position = laptop.snapshot().await.position();
    let waiting = [laptop.wait_for_news(position), desk.wait_for_news(position)];
    sleep(Duration::from_millis(200)).await;
    assert!(waiting.iter().all(|task| !task.is_finished()));

    let removed = Instant::now();
    let (status, answer) = server
        .admin(
            "DELETE",
            &format!("/v1/admin/devices/{}", laptop.id),
            Value::Null,
        )
        .await;
    assert_eq!((status, &answer["state"]), (200, &json!("removed")));
    let [laptop_heard, desk_heard] = waiting;
    assert_eq!(refused(laptop_heard.await.unwrap()), "removed");
    let News::Snapshot(news, _) = desk_heard.await.unwrap() else {
        panic!("no snapshot");
    };
    assert!(removed.elapsed() < WAIT / 2, "it only came by itself");
    assert_eq!((news.peers.len(), news.rules.len()), (0, 0));
    assert_eq!(refused(laptop.client.news(None).await.unwrap()), "removed");
    // Asking to join again does not help.
    laptop.register("laptop").await;
    assert_eq!(refused(laptop.client.news(None).await.unwrap()), "removed");
}

/// News are held back for a moment. Whoever is removed in that moment must not get them.
#[tokio::test]
async fn whoever_is_removed_while_news_are_gathered_gets_nothing() {
    let server = TestServer::start("gathered", "10.77.0.0/24");
    let (mut laptop, desk) = (server.join("laptop").await, server.join("desk").await);
    let position = laptop.snapshot().await.position();
    let waiting = laptop.wait_for_news(position);
    sleep(Duration::from_millis(200)).await;
    server.allow(&laptop, &desk, "ping").await; // From now on there are news.
    let page = format!("/v1/admin/devices/{}", laptop.id);
    let (status, _) = server.admin("DELETE", &page, Value::Null).await;
    assert_eq!(status, 200);
    assert!(!waiting.is_finished(), "too slow to show anything");
    assert_eq!(refused(waiting.await.unwrap()), "removed");
}

/// Many changes, very close together, and a device that must not miss the last one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_change_slips_between_two_questions() {
    let server = TestServer::start("slips", "10.77.0.0/24");
    let (a, mut b) = (server.join("a").await, server.join("b").await);
    let mut held = b.snapshot().await.position();
    let last = held.version + 60;
    let mut client = b.client.clone();
    let changes = async {
        for port in 1..=60 {
            server.allow(&a, &b, &format!("tcp/{port}")).await;
        }
    };
    let watch = async {
        while held.version < last {
            let asked = Instant::now();
            match client.news(Some(held)).await.unwrap() {
                News::Snapshot(news, _) => held = news.position(),
                other => panic!("{other:?} after {:?} at {}", asked.elapsed(), held.version),
            }
        }
    };
    tokio::join!(changes, watch);
    assert_eq!(b.snapshot().await.rules.len(), 60);
}

/// The admin works through a long list, or a program does. Every device is woken by every
/// change, and must not be told to be quiet just when the last change matters.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn after_hundreds_of_changes_a_removal_is_still_heard_at_once() {
    let server = TestServer::start("burst", "10.77.0.0/24");
    let (laptop, mut desk) = (server.join("laptop").await, server.join("desk").await);
    server.allow(&laptop, &desk, "ping").await;
    let mut held = desk.snapshot().await.position();
    let mut client = desk.client.clone();
    let follow = tokio::spawn(async move {
        let mut snapshots = 0;
        loop {
            match client.news(Some(held)).await {
                Ok(News::Snapshot(news, _)) => {
                    snapshots += 1;
                    held = news.position();
                    if news.peers.is_empty() {
                        return (Instant::now(), snapshots);
                    }
                }
                Ok(News::Nothing) => {}
                other => panic!("after {snapshots} snapshots: {other:?}"),
            }
        }
    });
    let started = Instant::now();
    let rule = |port| server.allow(&laptop, &desk, format!("udp/{port}").leak());
    for ports in (1..=400).collect::<Vec<u16>>().chunks(4) {
        let [a, b, c, d] = ports else { unreachable!() };
        tokio::join!(rule(a), rule(b), rule(c), rule(d));
    }
    let page = format!("/v1/admin/devices/{}", laptop.id);
    server.admin("DELETE", &page, Value::Null).await;
    let removed = Instant::now();
    let (heard, snapshots) = follow.await.unwrap();
    let late = heard.saturating_duration_since(removed);
    println!(
        "401 changes in {:?}: {snapshots} snapshots, removal heard after {late:?}",
        removed - started
    );
    assert!(late < Duration::from_secs(2), "{late:?}");
    let most = (heard - started).as_millis() / 500 + 1;
    assert!(
        snapshots <= most,
        "{snapshots} snapshots, expected {most} at most"
    );
}

#[tokio::test]
async fn requests_that_are_not_genuine_and_fresh_are_refused() {
    let server = TestServer::start("forged", "10.77.0.0/24");
    let mut device = server.join("a").await;
    device.snapshot().await; // now it knows a time that the server accepts
    let client = &device.client;
    let ask = async |header: String, method: &str, target: &str, body: &str| {
        let answer = send(&server.join, method, target, &header, body)
            .await
            .unwrap();
        let word = value(&answer)["error"].as_str().map(str::to_owned);
        (answer.status, word.unwrap_or_default())
    };
    let refused = |word: &str| (401, word.to_owned());
    let genuine = || client.authorization("GET", SNAPSHOT, "").1;

    let header = genuine();
    assert_eq!(ask(header.clone(), "GET", SNAPSHOT, "").await.0, 200);
    assert_eq!(ask(header, "GET", SNAPSHOT, "").await, refused("repeated"));

    // Changed on the way.
    let after = format!("{SNAPSHOT}?after=0000000000000000.1");
    assert_eq!(
        ask(genuine(), "GET", &after, "").await,
        refused("signature")
    );
    assert_eq!(
        ask(genuine(), "GET", SNAPSHOT, "x").await,
        refused("signature")
    );
    // HEAD is answered by the same code as GET.
    assert_eq!(ask(genuine(), "HEAD", SNAPSHOT, "").await.0, 401);
    // Nobody, and the admin in the wrong place.
    assert_eq!(
        ask("".into(), "GET", SNAPSHOT, "").await,
        refused("signature")
    );
    let admin = format!("Bearer {}", server.token.expose());
    assert_eq!(ask(admin, "GET", SNAPSHOT, "").await, refused("signature"));

    // Somebody else's name with an own key.
    let mut thief = client.clone();
    thief.path = Identity::generate();
    let (_, header) = thief.authorization("GET", SNAPSHOT, "");
    let (thief_id, id) = (thief.path.id().to_string(), client.path.id().to_string());
    let header = header.replace(&thief_id, &id);
    assert_eq!(ask(header, "GET", SNAPSHOT, "").await, refused("signature"));
    // Meant for another server.
    let mut astray = client.clone();
    astray.server.server = Identity::generate().id();
    let (_, header) = astray.authorization("GET", SNAPSHOT, "");
    assert_eq!(ask(header, "GET", SNAPSHOT, "").await, refused("signature"));

    // Too old, and from the future.
    for wrong in [-61_000, 11_500] {
        let mut late = client.clone();
        late.clock_difference += wrong;
        let (_, header) = late.authorization("GET", SNAPSHOT, "");
        assert_eq!(ask(header, "GET", SNAPSHOT, "").await, refused("clock"));
    }

    // Registering is protected in the same way, also the very first time.
    let stranger = server.device();
    let body = json!({"name": "b", "tunnel_key": stranger.client.tunnel_key.to_string()});
    let body = body.to_string();
    let mut stranger = stranger.client;
    stranger.clock_difference = client.clock_difference;
    let (_, header) = stranger.authorization("POST", "/v1/device/register", &body);
    let register = "/v1/device/register";
    let other_name = body.replace("\"b\"", "\"c\"");
    assert_eq!(
        ask(header.clone(), "POST", register, &other_name).await,
        refused("signature")
    );
    assert_eq!(ask(header.clone(), "POST", register, &body).await.0, 200);
    assert_eq!(
        ask(header, "POST", register, &body).await,
        refused("repeated")
    );
}

#[tokio::test]
async fn a_device_with_a_wrong_clock_still_gets_through() {
    let server = TestServer::start("clock", "10.77.0.0/24");
    for (name, wrong) in [("past", -3_600_000_000), ("future", 86_400_000)] {
        let mut device = server.device();
        device.client.clock_difference = wrong;
        device.join(&server.token, name).await;
        assert_eq!(device.snapshot().await.device.name.as_str(), name);
        assert!(device.client.clock_difference.abs() < 60_000);
    }
}

#[tokio::test]
async fn every_admin_page_needs_the_token() {
    let server = TestServer::start("token", "10.77.0.0/24");
    let device = server.join("a").await;
    let pages = [
        ("GET", "/v1/admin/status".to_owned()),
        ("GET", "/v1/admin/devices".into()),
        ("PATCH", format!("/v1/admin/devices/{}", device.id)),
        ("DELETE", format!("/v1/admin/devices/{}", device.id)),
        ("POST", format!("/v1/admin/devices/{}/approve", device.id)),
        ("POST", format!("/v1/admin/devices/{}/reject", device.id)),
        ("GET", "/v1/admin/published".into()),
        ("POST", "/v1/admin/published".into()),
        ("DELETE", "/v1/admin/published/1".into()),
        ("GET", "/v1/admin/rules".into()),
        ("POST", "/v1/admin/rules".into()),
        ("DELETE", "/v1/admin/rules/1".into()),
        ("GET", "/v1/admin/audit".into()),
        ("GET", "/v1/admin/networks".into()),
        ("POST", "/v1/admin/networks".into()),
        ("GET", "/v1/admin/networks/home/devices".into()),
        ("DELETE", "/v1/admin/networks/home/rules/1".into()),
        // Not even whether there is such a network.
        ("GET", "/v1/admin/networks/none/status".into()),
    ];
    let right = server.token.expose();
    let wrong = [
        String::new(),
        "Bearer ".into(),
        format!("Bearer {}", AdminToken::generate().expose()),
        format!("Bearer {}", &right[..right.len() - 1]),
        format!("Basic {right}"),
        right.to_owned(),
        // A member with a perfect signature is still not the admin.
        device.client.authorization("GET", "/v1/admin/status", "").1,
    ];
    for (method, target) in &pages {
        for authorization in &wrong {
            let answer = send(&server.join, method, target, authorization, "{}")
                .await
                .unwrap();
            assert_eq!(answer.status, 401, "{method} {target} {authorization}");
            assert_eq!(value(&answer)["error"], "not_admin");
        }
        let in_the_address = format!("{target}?token={right}");
        let answer = send(&server.join, method, &in_the_address, "", "{}").await;
        assert_eq!(answer.unwrap().status, 401);
    }
    // Nothing happened.
    let (_, status) = server.admin("GET", "/v1/admin/status", Value::Null).await;
    assert_eq!(status["devices"]["approved"], 1);

    // Replaced by a command next to the running server.
    let new = AdminToken::generate();
    meshnet_control::folder::Folder::new(&server.folder.0)
        .open_beside()
        .unwrap()
        .replace_admin_token(new.hash(), std::time::SystemTime::now())
        .unwrap();
    let (status, _) = server.admin("GET", "/v1/admin/status", Value::Null).await;
    assert_eq!(status, 401);
    let page = "/v1/admin/status";
    let (status, _) = common::admin(&server.join, &new, "GET", page, Value::Null).await;
    assert_eq!(status, 200);
}

/// A device in one network must be nobody in the other, also with the same keys and numbers.
#[tokio::test]
async fn networks_on_one_server_know_nothing_of_each_other() {
    let server = TestServer::start("networks", "10.77.0.0/24");
    let new = |name: &str, prefix: &str| json!({"name": name, "prefix": prefix});
    let add = |body| server.admin("POST", "/v1/admin/networks", body);
    // The same addresses are fine: nobody is in both at once.
    let (status, lab) = add(new("lab", "10.77.0.0/24")).await;
    assert_eq!((status, &lab["version"]), (201, &json!(1)), "{lab}");
    for (body, status, error) in [
        (new("lab", "10.78.0.0/24"), 409, "name_taken"),
        (new("home", "10.78.0.0/24"), 409, "name_taken"),
        (new("Lab 2", "10.78.0.0/24"), 400, "bad_request"),
        (new("../lab2", "10.78.0.0/24"), 400, "bad_request"),
        (new("lab2", "10.78.0.1/24"), 400, "bad_request"),
        (new("lab2", "10.78.0.0/32"), 400, "bad_request"),
        // Agents refuse public addresses.
        (new("lab2", "11.0.0.0/24"), 400, "bad_request"),
    ] {
        let (is, answer) = add(body.clone()).await;
        assert_eq!((is, &answer["error"]), (status, &json!(error)), "{body}");
    }
    let (_, all) = server.admin("GET", "/v1/admin/networks", Value::Null).await;
    assert_eq!(all["networks"].as_array().unwrap().len(), 2);
    assert_eq!(all["networks"][0]["join"], server.join.to_string());
    assert_eq!(all["networks"][1], lab);

    // The join line alone says which network is meant.
    let join: meshnet_control_domain::Join = lab["join"].as_str().unwrap().parse().unwrap();
    assert_ne!(join.server, server.join.server);
    let mut a = common::TestDevice::new(&join);
    a.register("a").await;
    let mut b = common::TestDevice::new(&join);
    b.register("b").await;
    let approve = |device: &common::TestDevice, network: &str| {
        let page = format!("/v1/admin/networks/{network}/devices/{}/approve", device.id);
        let body = json!({"fingerprint": device.fingerprint()});
        let server = &server;
        async move { server.admin("POST", &page, body).await }
    };
    let (status, answer) = approve(&a, "home").await;
    assert_eq!((status, &answer["error"]), (404, &json!("unknown_device")));
    assert_eq!(approve(&a, "lab").await.0, 200);
    let (_, answer) = approve(&b, "lab").await;
    assert!(answer["seconds_since_asked"].as_u64().unwrap() < 60);
    let rule = json!({"source": a.id, "destination": b.id, "service": "ping"});
    let page = "/v1/admin/networks/lab/rules";
    assert_eq!(server.admin("POST", page, rule).await.0, 201);
    let snapshot = a.snapshot().await;
    assert_eq!(snapshot.network.name.as_str(), "lab");
    assert_eq!((snapshot.peers.len(), snapshot.rules.len()), (1, 1));

    // For the first network, with the same keys, it is a stranger.
    let mut at_home = common::TestDevice {
        client: common::client::Device {
            server: server.join.clone(),
            ..a.client.clone()
        },
        ..a.clone()
    };
    let refusal = at_home.client.news(None).await.unwrap();
    assert_eq!(refused(refusal), "not_registered");
    let (_, home) = server.admin("GET", "/v1/admin/status", Value::Null).await;
    assert_eq!((&home["rules"], &home["version"]), (&json!(0), &json!(1)));
    at_home.join(&server.token, "a").await;
    assert_eq!(at_home.snapshot().await.peers.len(), 0);

    // A change here wakes nobody there.
    let waiting = a.wait_for_news(snapshot.position());
    server.join("another").await;
    assert!(matches!(waiting.await.unwrap(), News::Nothing));
    for page in ["none/status", "none/rules", "Lab/status"] {
        let page = format!("/v1/admin/networks/{page}");
        let (status, answer) = server.admin("GET", &page, Value::Null).await;
        assert_eq!((status, &answer["error"]), (404, &json!("no_such_network")));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn approvals_at_the_same_time_and_a_full_network() {
    // Room for 5 devices. 12 want to join, and everything is asked twice at once.
    let server = TestServer::start("full", "10.77.0.0/29");
    let mut devices = Vec::new();
    for n in 0..12 {
        let mut device = server.device();
        device.register(&format!("d{n}")).await;
        devices.push(device);
    }
    let approvals: Vec<_> = devices
        .iter()
        .chain(&devices)
        .map(|device| {
            let (join, header) = (
                server.join.clone(),
                format!("Bearer {}", server.token.expose()),
            );
            let target = format!("/v1/admin/devices/{}/approve", device.id);
            let body = json!({"fingerprint": device.fingerprint()}).to_string();
            tokio::spawn(async move {
                let answer = send(&join, "POST", &target, &header, &body).await.unwrap();
                (answer.status, value(&answer))
            })
        })
        .collect();
    let mut answers = Vec::new();
    for approval in approvals {
        answers.push(approval.await.unwrap());
    }
    let mut addresses: Vec<_> = answers
        .iter()
        .filter(|(status, _)| *status == 200)
        .map(|(_, answer)| answer["address"].to_string())
        .collect();
    addresses.sort();
    addresses.dedup();
    assert_eq!(addresses.len(), 5);
    assert!(
        answers
            .iter()
            .filter(|(status, _)| *status != 200)
            .all(|(status, answer)| *status == 409 && answer["error"] == "no_address")
    );
    let (_, status) = server.admin("GET", "/v1/admin/status", Value::Null).await;
    assert_eq!(
        (
            &status["devices"]["approved"],
            &status["devices"]["pending"]
        ),
        (&json!(5), &json!(7))
    );
    assert_eq!(status["version"], 6, "a refusal is not a change");
}

#[tokio::test]
async fn nonsense_gets_a_polite_answer() {
    let server = TestServer::start("nonsense", "10.77.0.0/24");
    let too_long = "x".repeat(20_000);
    let only_an_address = r#"{"source":1,"destination":"192.168.10.50","service":"tcp"}"#;
    for (method, target, body, status) in [
        ("GET", "/", "", 404),
        ("GET", "/v1/admin/devices?state=lost", "", 400),
        ("GET", "/v1/admin/devices?stat=pending", "", 400),
        ("GET", "/v1/admin/audit?before=-1", "", 400),
        (
            "GET",
            "/v1/admin/audit?before=18446744073709551615",
            "",
            200,
        ),
        ("PUT", "/v1/admin/devices", "", 405),
        ("DELETE", "/v1/admin/devices/x", "", 400),
        ("DELETE", "/v1/admin/devices/99", "", 404),
        ("DELETE", "/v1/admin/devices/18446744073709551615", "", 404),
        ("DELETE", "/v1/admin/rules/7", "", 404),
        ("POST", "/v1/admin/rules", "", 400),
        ("POST", "/v1/admin/rules", "{}", 400),
        (
            "POST",
            "/v1/admin/rules",
            r#"{"source":1,"destination":1,"service":"tcp"}"#,
            400,
        ),
        (
            "POST",
            "/v1/admin/rules",
            r#"{"source":1,"destination":2,"service":"http"}"#,
            400,
        ),
        (
            "POST",
            "/v1/admin/rules",
            r#"{"source":1,"destination":2,"service":"tcp"}"#,
            404,
        ),
        ("POST", "/v1/admin/rules", &too_long, 413),
        ("POST", "/v1/admin/rules", only_an_address, 400),
        (
            "POST",
            "/v1/admin/rules",
            r#"{"source":1,"destination":{"gateway":2},"service":"tcp"}"#,
            400,
        ),
        (
            "POST",
            "/v1/admin/rules",
            r#"{"source":1,"destination":{"gateway":2,"prefix":"192.168.10.50/24"},"service":"tcp"}"#,
            400,
        ),
        ("DELETE", "/v1/admin/published/7", "", 404),
        (
            "DELETE",
            "/v1/admin/published/18446744073709551615",
            "",
            404,
        ),
        ("POST", "/v1/admin/published", r#"{"gateway":2}"#, 400),
        (
            "POST",
            "/v1/admin/published",
            r#"{"gateway":2,"prefix":"factory"}"#,
            400,
        ),
        (
            "POST",
            "/v1/admin/published",
            r#"{"gateway":2,"prefix":"192.168.10.0/24"}"#,
            404,
        ),
    ] {
        let body = Some(body).filter(|body| !body.is_empty());
        let authorization = format!("Bearer {}", server.token.expose());
        let answer = send(
            &server.join,
            method,
            target,
            &authorization,
            body.unwrap_or_default(),
        )
        .await
        .unwrap();
        assert_eq!(answer.status, status, "{method} {target} {body:?}");
        if status != 200 {
            let error = answer.error().unwrap();
            assert!(!error.error.is_empty() && !error.message.is_empty());
            // Whoever writes an address, as in an agent's own config, is told what to write.
            let shows_how = error.message.contains(r#"{"gateway": 2, "prefix": "#);
            assert_eq!(shows_how, body == Some(only_an_address));
        }
    }
}

/// A client that starts a request and never finishes it costs only itself.
#[tokio::test]
async fn an_unfinished_request_holds_nobody_up() {
    let server = TestServer::start("slow", "10.77.0.0/24");
    let mut slow = Vec::new();
    for text in [
        "",
        "GET /v1/admin/st",
        "POST /v1/device/register HTTP/1.1\r\nhost: x\r\ncontent-length: 100\r\n\r\n{",
    ] {
        for _ in 0..20 {
            let mut stream = TcpStream::connect(&server.join.address).await.unwrap();
            stream.write_all(text.as_bytes()).await.unwrap();
            slow.push(stream);
        }
    }
    let asked = Instant::now();
    let mut device = server.join("a").await;
    device.snapshot().await;
    assert!(asked.elapsed() < Duration::from_secs(2));
}

/// The nonce in a request is not there for the server alone: it comes back in the answer.
#[tokio::test]
async fn an_answer_belongs_to_one_question() {
    let server = TestServer::start("answer", "10.77.0.0/24");
    let mut device = server.join("a").await;
    device.snapshot().await;
    let nonce = Nonce::random();
    let asked = Asked {
        method: "GET",
        target: SNAPSHOT,
        body: b"",
    };
    let time = now().saturating_add_signed(device.client.clock_difference);
    let header = request::sign(&device.client.path, server.join.server, time, nonce, asked);
    let answer = send(&server.join, "GET", SNAPSHOT, &header, "")
        .await
        .unwrap();
    assert_eq!(value(&answer)["request"], nonce.to_string());
}

/// A measurement, not a test: `cargo test -p meshnet-control --release --test server --
/// --ignored --nocapture`. 300 devices wait, and one change concerns them all.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "a measurement"]
async fn how_long_until_300_devices_know() {
    const DEVICES: usize = 300;
    let settings = Settings::default();
    let server = TestServer::start_as("many", "10.77.0.0/16", &settings, limits(), true);
    let hub = server.join("hub").await;
    let mut devices = Vec::new();
    for n in 0..DEVICES {
        let device = server.join(&format!("d{n}")).await;
        server.allow(&device, &hub, "tcp/443").await;
        devices.push(device);
    }
    for round in 1..=5 {
        let mut waiting = Vec::new();
        for device in &mut devices {
            let position = device.snapshot().await.position();
            waiting.push(device.wait_for_news(position));
        }
        sleep(Duration::from_millis(300)).await;
        let changed = Instant::now();
        server
            .allow(&hub, &devices[0], &format!("tcp/{round}"))
            .await;
        let confirmed = changed.elapsed();
        for news in waiting {
            assert!(matches!(news.await.unwrap(), News::Snapshot(..)));
        }
        println!(
            "round {round}: confirmed after {confirmed:?}, all {DEVICES} know after {:?}",
            changed.elapsed()
        );
    }
}
