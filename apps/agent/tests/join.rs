//! A real agent and control server on loopback. No virtual card or system changes.

#[path = "../../control/tests/common/mod.rs"]
mod common;

use std::{
    fs, io,
    path::Path,
    process::{Child, Command},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering::Relaxed},
    },
    time::Duration,
};

use common::{TestFolder, TestServer, limits};
use meshnet_control_domain::{ClientTls, Identity, Join, Snapshot, snapshot::FORMAT};
use meshnet_engine::PrivateKey;
use meshnet_tls::{Acceptor, Certificate, Fingerprint, Stream};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional},
    net::{TcpListener, TcpStream},
};

const AGENT: &str = env!("CARGO_BIN_EXE_meshnet-agent");
const PREFIX: &str = "10.77.0.0/24";

fn server(name: &str) -> TestServer {
    TestServer::start_as(name, PREFIX, &Default::default(), limits(), true)
}

fn device(name: &str) -> TestFolder {
    let folder = TestFolder::new(name);
    let output = Command::new(AGENT)
        .arg("keygen")
        .arg(&folder.0)
        .output()
        .unwrap();
    assert!(output.status.success());
    folder
}

/// Every attempt must leave exactly the same two files, even after approval.
fn join(folder: &Path, line: &Join, expected: i32) -> (String, String) {
    let keys =
        || ["path.key", "tunnel.key"].map(|file| fs::read_to_string(folder.join(file)).unwrap());
    let before = keys();
    let output = Command::new(AGENT)
        .current_dir(folder)
        .args(["join", ".", &line.to_string(), "laptop"])
        .output()
        .unwrap();
    let out = String::from_utf8(output.stdout).unwrap();
    let err = String::from_utf8(output.stderr).unwrap();
    for key in &before {
        assert!(!out.contains(key.trim()) && !err.contains(key.trim()));
    }
    assert!(keys() == before);
    assert_eq!(fs::read_dir(folder).unwrap().count(), 2);
    assert_eq!(output.status.code(), Some(expected), "{out}\n{err}");
    if expected != 0 {
        assert!(!out.contains("verified snapshot"), "{out}");
    }
    (out, err)
}

#[tokio::test]
async fn the_same_keys_go_from_waiting_to_a_verified_preview_to_removal() {
    let server = server("agent-join");
    let laptop = device("agent-laptop");
    let attempt = |code| join(&laptop.0, &server.join, code);
    let (waiting, _) = attempt(3);
    assert!(
        waiting
            .lines()
            .any(|line| line.starts_with("device 1 is pending")),
        "{waiting}"
    );
    let fingerprint = waiting
        .lines()
        .find_map(|line| line.strip_prefix("device fingerprint: "))
        .unwrap();
    assert!(attempt(3).0.contains("device 1 is pending"));
    let (status, list) = server.admin("GET", "/v1/admin/devices", Value::Null).await;
    assert_eq!(status, 200);
    let devices = list["devices"].as_array().unwrap();
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0]["fingerprint"], fingerprint);
    let approve = json!({"fingerprint": fingerprint});
    let (status, answer) = server
        .admin("POST", "/v1/admin/devices/1/approve", approve)
        .await;
    assert_eq!(status, 200, "{answer}");

    // The admin decides the final name. The preview must show it, even when
    // the device still asks for its original name.
    let rename = json!({"name": "work-laptop"});
    let (status, answer) = server.admin("PATCH", "/v1/admin/devices/1", rename).await;
    assert_eq!(status, 200, "{answer}");
    let desk = server.join("desk").await;
    let rule = json!({"source": 1, "destination": desk.id, "service": "tcp/443"});
    let (status, answer) = server.admin("POST", "/v1/admin/rules", rule).await;
    assert_eq!(status, 201, "{answer}");
    let (approved, _) = attempt(0);
    for expected in [
        fingerprint,
        "device 1 is approved",
        "verified snapshot",
        "work-laptop",
        "10.77.0.2",
        "peers: 1",
        "rules: 1",
        "not applied",
    ] {
        assert!(
            approved.contains(expected),
            "missing {expected} in {approved}"
        );
    }
    // The running agent must lose an existing rule, then exit when removed.
    let rule_id = answer["id"].as_u64().unwrap();
    let mut running = Running::connect(&laptop.0, &server.join);
    running.says("peers: 1, rules: 1").await;
    let (status, _) = server
        .admin("DELETE", &format!("/v1/admin/rules/{rule_id}"), Value::Null)
        .await;
    assert_eq!(status, 204);
    running.says("peers: 0, rules: 0").await;
    let (status, answer) = server
        .admin("DELETE", "/v1/admin/devices/1", Value::Null)
        .await;
    assert_eq!(status, 200, "{answer}");
    running.says("403 Forbidden (removed)").await;
    assert_eq!(running.child.wait().unwrap().code(), Some(1));
    let (_, err) = attempt(1);
    assert!(err.contains("removed"), "{err}");
}

/// A server that cannot be reached takes no permission away. Being removed does.
#[tokio::test]
async fn an_outage_is_survived_and_a_removal_is_not() {
    let server = server("agent-outage");
    let laptop = device("agent-survivor");
    approve(&server, &laptop.0).await;
    let line = Line::to(&server.join).await;
    let mut running = Running::connect(&laptop.0, &line.join);
    running.says("using signed snapshot").await;
    // Somebody else joins. That gives us a new version, and is no reason to start again.
    server.join("stranger").await;
    line.cut(true);
    running.says("asking again").await;
    line.cut(false);
    running.says("the control server answers again").await;
    assert!(!running.log().contains("the lease ended"));
    let (status, _) = server
        .admin("DELETE", "/v1/admin/devices/1", Value::Null)
        .await;
    assert_eq!(status, 200);
    running.says("403 Forbidden (removed)").await;
    assert_eq!(running.child.wait().unwrap().code(), Some(1));
    let log = running.log();
    assert_eq!(log.matches("using signed snapshot").count(), 1, "{log}");
}

#[tokio::test]
async fn after_the_lease_it_waits_and_goes_on_with_a_new_one() {
    let laptop = device("agent-patient");
    let line = Line::to(&fake_server(6, Changes::default()).await).await;
    let mut running = Running::connect(&laptop.0, &line.join);
    // Renewing works, so more time passes than one lease has.
    running.says("using signed snapshot").await;
    tokio::time::sleep(Duration::from_secs(8)).await;
    assert!(!running.log().contains("the lease ended"));
    line.cut(true);
    running.says("the lease ended").await;
    assert_eq!(running.child.try_wait().unwrap(), None);
    line.cut(false);
    running.says_times("using signed snapshot", 2).await;
}

/// The rules alone do not say whom they are about. And no signature makes an older version
/// good again, also not after the engine was built anew.
#[tokio::test]
async fn a_new_key_of_a_peer_counts_and_an_older_version_does_not() {
    let laptop = device("agent-watchful");
    let desk = Identity::generate().id().to_string();
    let changes = Changes::default();
    let set = |version: u64, key: &PrivateKey| {
        *changes.lock().unwrap() = json!({
            "version": version,
            "peers": [{"id": 2, "name": "desk", "address": "10.77.0.3", "path_id": desk,
                "tunnel_key": key.public_key().to_string()}],
            "rules": [{"source": 1, "destination": 2, "service": "ping"}]
        });
    };
    let (old, new) = (PrivateKey::generate(), PrivateKey::generate());
    set(5, &old);
    let mut running = Running::connect(&laptop.0, &fake_server(300, changes.clone()).await);
    running.says("using signed snapshot").await;
    set(6, &new);
    running.says_times("using signed snapshot", 2).await;
    set(5, &old);
    running.says("version 5, older than the version 6").await;
    assert_eq!(running.log().matches("using signed snapshot").count(), 2);
    assert_eq!(running.child.try_wait().unwrap(), None);
    set(7, &old);
    running.says_times("using signed snapshot", 3).await;
}

/// The lease counts from the question. Whoever holds the answer back does not make it longer.
#[tokio::test]
async fn an_answer_that_took_longer_than_its_lease_is_worth_nothing() {
    let laptop = device("agent-late");
    let changes = Arc::new(Mutex::new(json!({"answer_after_ms": 2500})));
    let running = Running::connect(&laptop.0, &fake_server(2, changes).await);
    running.says("snapshot lease already ended").await;
    assert!(!running.log().contains("using signed snapshot"));
}

/// What cannot be used takes the old permissions away, but not the agent itself.
#[tokio::test]
async fn an_answer_that_cannot_be_used_stops_the_traffic_and_not_the_agent() {
    let laptop = device("agent-stubborn");
    let changes = Changes::default();
    let set = |version: u64, tls: &str| {
        let relay = json!({"address": "127.0.0.1:9", "name": "relay", "tls": tls});
        *changes.lock().unwrap() = json!({"version": version, "relay": relay});
    };
    set(1, "public-ca");
    let mut running = Running::connect(&laptop.0, &fake_server(300, changes.clone()).await);
    running.says("using signed snapshot").await;
    set(2, "none");
    running
        .says("so nothing passes: managed connections require a TLS relay")
        .await;
    // It asks again, and says so only once.
    tokio::time::sleep(Duration::from_secs(6)).await;
    assert_eq!(running.log().matches("nothing passes").count(), 1);
    assert_eq!(running.child.try_wait().unwrap(), None);
    set(3, "public-ca");
    running.says_times("using signed snapshot", 2).await;
}

/// What the fake server says differently from its usual snapshot, and `answer_after_ms`.
type Changes = Arc<Mutex<Value>>;

/// The real server gives no lease below five minutes and never goes back. This one speaks
/// the same way, and knows a single device that is always a member.
async fn fake_server(seconds: u32, changes: Changes) -> Join {
    static NUMBER: AtomicU32 = AtomicU32::new(0);
    let number = NUMBER.fetch_add(1, Relaxed);
    let folder = TestFolder::new(&format!("agent-fake-server-{number}"));
    let certificate = Certificate::make(&folder.0).unwrap();
    let key = Identity::generate();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let join = Join {
        address: listener.local_addr().unwrap().to_string(),
        server: key.id(),
        tls: ClientTls::Pinned(vec![certificate.fingerprint()]),
    };
    let acceptor = Acceptor::tls(&certificate);
    tokio::spawn(async move {
        loop {
            let (tcp, _) = listener.accept().await.unwrap();
            // Whoever cuts the line can end this at any point.
            if let Ok(stream) = acceptor.accept(tcp).await {
                let changes = changes.lock().unwrap().clone();
                let _ = answer(stream, &key, seconds, changes).await;
            }
        }
    });
    join
}

async fn answer(
    mut stream: Stream,
    key: &Identity,
    lease_seconds: u32,
    mut changes: Value,
) -> io::Result<()> {
    let mut asked = Vec::new();
    while !asked.windows(4).any(|end| end == b"\r\n\r\n") {
        if stream.read_buf(&mut asked).await? == 0 {
            return Ok(());
        }
    }
    let asked = String::from_utf8_lossy(&asked);
    let (_, proof) = asked.split_once("MeshNet ").unwrap();
    let proof: Vec<_> = proof.split('.').collect();
    let (signature, document) = if asked.starts_with("GET") {
        let wait = changes
            .as_object_mut()
            .and_then(|changes| changes.remove("answer_after_ms"));
        let wait = wait.and_then(|wait| wait.as_u64()).unwrap_or_default();
        tokio::time::sleep(Duration::from_millis(wait)).await;
        let mut snapshot = json!({
            "format": FORMAT, "generation": "9f3c5a0b7d21e846", "version": 1,
            "request": proof[2], "issued_at": 1, "lease_seconds": lease_seconds,
            "network": {"name": "home", "prefix": PREFIX},
            "device": {"id": 1, "name": "laptop", "path_id": proof[0],
                "address": "10.77.0.2", "publishes": []},
            "stun_server": null, "relay": null, "peers": [], "rules": []
        });
        for (field, value) in changes.as_object().into_iter().flatten() {
            snapshot[field] = value.clone();
        }
        let snapshot: Snapshot = serde_json::from_value(snapshot).unwrap();
        let signed = snapshot.sign(key);
        (signed.signature.to_string(), signed.document)
    } else {
        let registered = json!({"device": 1, "state": "approved"});
        ("none".into(), registered.to_string().into_bytes())
    };
    let head = format!(
        "HTTP/1.1 200 OK\r\nconnection: close\r\nmeshnet-signature: {signature}\r\ncontent-length: {}\r\n\r\n",
        document.len()
    );
    stream
        .write_all(&[head.as_bytes(), &document].concat())
        .await?;
    stream.shutdown().await
}

async fn approve(server: &TestServer, folder: &Path) {
    let (waiting, _) = join(folder, &server.join, 3);
    let fingerprint = waiting
        .lines()
        .find_map(|line| line.strip_prefix("device fingerprint: "))
        .unwrap();
    let body = json!({"fingerprint": fingerprint});
    let (status, answer) = server
        .admin("POST", "/v1/admin/devices/1/approve", body)
        .await;
    assert_eq!(status, 200, "{answer}");
}

/// The way to a server, which can be cut.
struct Line {
    join: Join,
    cut: Arc<AtomicBool>,
}

impl Line {
    async fn to(server: &Join) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let join = Join {
            address: listener.local_addr().unwrap().to_string(),
            ..server.clone()
        };
        let (cut, target) = (Arc::new(AtomicBool::new(false)), server.address.clone());
        let is_cut = Arc::clone(&cut);
        tokio::spawn(async move {
            loop {
                let (mut device, _) = listener.accept().await.unwrap();
                if is_cut.load(Relaxed) {
                    continue;
                }
                let target = target.clone();
                tokio::spawn(async move {
                    let mut server = TcpStream::connect(target).await.unwrap();
                    let _ = copy_bidirectional(&mut device, &mut server).await;
                });
            }
        });
        Self { join, cut }
    }

    fn cut(&self, cut: bool) {
        self.cut.store(cut, Relaxed);
    }
}

struct Running {
    child: Child,
    folder: TestFolder,
}

impl Running {
    fn connect(keys: &Path, line: &Join) -> Self {
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        let number = NUMBER.fetch_add(1, Relaxed);
        let folder = TestFolder::new(&format!("managed-output-{number}"));
        fs::create_dir(&folder.0).unwrap();
        let log = fs::File::create(folder.0.join("log")).unwrap();
        let child = Command::new(AGENT)
            .current_dir(keys)
            .args(["connect", ".", &line.to_string(), "laptop", "--probe"])
            .stderr(log.try_clone().unwrap())
            .stdout(log)
            .spawn()
            .unwrap();
        Self { child, folder }
    }

    fn log(&self) -> String {
        fs::read_to_string(self.folder.0.join("log")).unwrap()
    }

    async fn says(&self, text: &str) {
        self.says_times(text, 1).await;
    }

    async fn says_times(&self, text: &str, times: usize) {
        tokio::time::timeout(Duration::from_secs(30), async {
            while self.log().matches(text).count() < times {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("missing {text}: {}", self.log()));
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[tokio::test]
async fn rejection_and_a_different_tunnel_key_are_reported() {
    let server = server("agent-refusal");
    let laptop = device("agent-refused");
    join(&laptop.0, &server.join, 3);
    let (status, answer) = server
        .admin("POST", "/v1/admin/devices/1/reject", Value::Null)
        .await;
    assert_eq!(status, 200, "{answer}");
    let (_, err) = join(&laptop.0, &server.join, 1);
    assert!(err.contains("rejected"), "{err}");
    fs::write(
        laptop.0.join("tunnel.key"),
        PrivateKey::generate().expose_base64(),
    )
    .unwrap();
    let (_, err) = join(&laptop.0, &server.join, 1);
    assert!(err.contains("other_tunnel_key"), "{err}");
}

#[tokio::test]
async fn neither_plain_http_nor_the_wrong_certificate_can_register_a_device() {
    let laptop = device("agent-untrusted");
    let tls = server("agent-tls");
    let plain = TestServer::start("agent-plain", PREFIX);
    let wrong = Join {
        tls: ClientTls::Pinned(vec![Fingerprint::of(b"another certificate")]),
        ..tls.join.clone()
    };
    for (server, line) in [(&tls, &wrong), (&plain, &plain.join)] {
        join(&laptop.0, line, 1);
        let (status, list) = server.admin("GET", "/v1/admin/devices", Value::Null).await;
        assert_eq!(status, 200);
        assert_eq!(list["devices"], json!([]));
    }
}
