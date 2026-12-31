//! The program itself, as somebody would start it, and as `kill -9` would stop it.

mod common;
#[path = "common/page.rs"]
mod page;

use std::{
    collections::HashSet,
    fs::{self, File},
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Child, Command, Output, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU16, Ordering::Relaxed},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use common::{
    TestDevice, TestFolder,
    client::{News, send},
    value,
};
use meshnet_control::folder::{Folder, LockedStore};
use meshnet_control_domain::{ClientTls, Destination, DeviceId, Identity, Join, Registration};
use meshnet_storage::Settings;
use meshnet_tls::{CERTIFICATE_FILE, Certificate, KEY_FILE};
use page::ask_page;
use serde_json::{Value, json};
use tokio::time::{sleep, timeout};

fn program(arguments: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_meshnet-control"));
    command.args(arguments);
    command
}

fn output(arguments: &[&str]) -> Output {
    program(arguments).output().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// What the program says when it refuses to do something. If it does not refuse, a server
/// would run for ever, so the time is limited.
fn refusal(arguments: &[&str]) -> String {
    let mut child = program(arguments)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    for _ in 0..200 {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(!status.success(), "{arguments:?} should be refused");
            return text(&child.wait_with_output().unwrap().stderr);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
    panic!("{arguments:?} should be refused, but it runs");
}

/// Makes a network that listens on any free port. Returns the admin token.
fn init(folder: &Path) -> String {
    let made = output(&["init", folder.to_str().unwrap(), "home", "10.77.0.0/24"]);
    assert!(made.status.success(), "{}", text(&made.stderr));
    listen_on(folder, "127.0.0.1:0");
    text(&made.stdout).trim().to_owned()
}

fn listen_on(folder: &Path, address: &str) {
    let settings = format!("listen = \"{address}\"\nlease_minutes = 60\n");
    fs::write(folder.join("control.toml"), settings).unwrap();
}

struct Running {
    child: Child,
    join: Join,
}

impl Running {
    fn start(folder: &Path, more: &[&str]) -> Self {
        let mut arguments = vec!["run", folder.to_str().unwrap()];
        arguments.extend(more);
        let complaints = fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(folder.join("stderr.txt"))
            .unwrap();
        let mut child = program(&arguments)
            .stdout(Stdio::piped())
            .stderr(complaints)
            .spawn()
            .unwrap();
        let output = child.stdout.take().unwrap();
        Self::when_ready(child, output)
    }

    fn when_ready(child: Child, output: impl Read) -> Self {
        let join = BufReader::new(output)
            .lines()
            .map(|line| line.unwrap())
            .find_map(|line| line.strip_prefix("devices join with ").map(str::to_owned))
            .expect("the server should say where it is");
        Self {
            child,
            join: join.parse().unwrap(),
        }
    }

    /// `kill -9`: the program gets no chance to finish anything.
    fn kill(&mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }

    async fn admin(&self, token: &str, method: &str, target: &str, body: &str) -> (u16, Value) {
        let header = format!("Bearer {token}");
        let answer = send(&self.join, method, target, &header, body)
            .await
            .unwrap();
        (answer.status, value(&answer))
    }

    async fn join(&self, token: &str, name: &str) -> TestDevice {
        let mut device = TestDevice::new(&self.join);
        device.register(name).await;
        let target = format!("/v1/admin/devices/{}/approve", device.id);
        let body = json!({"fingerprint": device.fingerprint()}).to_string();
        assert_eq!(self.admin(token, "POST", &target, &body).await.0, 200);
        device
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// What the server confirmed. A rule is named by its port.
#[derive(Default)]
struct Confirmed {
    added: HashSet<u16>,
    removed: HashSet<u16>,
    /// The server may or may not have got these.
    unsure: HashSet<u16>,
}

impl Confirmed {
    fn total(&self) -> usize {
        self.added.len() + self.removed.len()
    }
}

/// Adds rules, and removes every third one again, until the server is gone.
async fn hammer(
    server: Join,
    token: String,
    ids: (u64, u64),
    ports: Arc<AtomicU16>,
    confirmed: Arc<Mutex<Confirmed>>,
) {
    let header = format!("Bearer {token}");
    loop {
        let port = ports.fetch_add(1, Relaxed);
        let rule = json!({"source": ids.0, "destination": ids.1, "service": format!("tcp/{port}")});
        let rule = rule.to_string();
        let answer = send(&server, "POST", "/v1/admin/rules", &header, &rule);
        let id = match answer.await {
            Ok(answer) => {
                assert_eq!(answer.status, 201);
                confirmed.lock().unwrap().added.insert(port);
                value(&answer)["id"].as_u64().unwrap()
            }
            Err(_) => {
                confirmed.lock().unwrap().unsure.insert(port);
                return;
            }
        };
        if port.is_multiple_of(3) {
            let target = format!("/v1/admin/rules/{id}");
            let answer = send(&server, "DELETE", &target, &header, "").await;
            let mut confirmed = confirmed.lock().unwrap();
            confirmed.added.remove(&port);
            match answer {
                Ok(answer) => {
                    assert_eq!(answer.status, 204);
                    confirmed.removed.insert(port);
                }
                Err(_) => {
                    confirmed.unsure.insert(port);
                    return;
                }
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn killed_in_the_middle_of_many_changes_nothing_confirmed_is_lost() {
    let folder = TestFolder::new("kill");
    let token = init(&folder.0);
    let mut server = Running::start(&folder.0, &[]);
    let (a, mut b) = (
        server.join(&token, "a").await,
        server.join(&token, "b").await,
    );
    let ports = Arc::new(AtomicU16::new(1));
    let confirmed = Arc::new(Mutex::new(Confirmed::default()));
    let mut last_version = 0;
    for round in 0..6 {
        let workers: Vec<_> = (0..6)
            .map(|_| {
                tokio::spawn(hammer(
                    server.join.clone(),
                    token.clone(),
                    (a.id, b.id),
                    ports.clone(),
                    confirmed.clone(),
                ))
            })
            .collect();
        // As many as this disk manages, but enough of them. Then at some odd moment.
        let enough = async {
            while confirmed.lock().unwrap().total() < 60 * (round + 1) {
                sleep(Duration::from_millis(5)).await;
            }
        };
        timeout(Duration::from_secs(60), enough)
            .await
            .expect("the server should confirm something");
        sleep(Duration::from_millis(round as u64 * 3)).await;
        server.kill();
        for worker in workers {
            worker.await.unwrap();
        }

        server = Running::start(&folder.0, &[]);
        let (_, rules) = server.admin(&token, "GET", "/v1/admin/rules", "").await;
        let present: HashSet<u16> = rules["rules"]
            .as_array()
            .unwrap()
            .iter()
            .map(|rule| rule["service"].as_str().unwrap()[4..].parse().unwrap())
            .collect();
        {
            let confirmed = confirmed.lock().unwrap();
            let lost: Vec<_> = confirmed.added.difference(&present).collect();
            assert!(lost.is_empty(), "round {round}: lost {lost:?}");
            let back: Vec<_> = confirmed.removed.intersection(&present).collect();
            assert!(back.is_empty(), "round {round}: came back {back:?}");
            assert!(
                present.iter().all(|port| {
                    confirmed.added.contains(port) || confirmed.unsure.contains(port)
                })
            );
        }

        // The version, the log and what a device is told all agree.
        b.client.server = server.join.clone();
        let snapshot = b.snapshot().await;
        assert_eq!(snapshot.rules.len(), present.len());
        assert!(snapshot.version > last_version);
        last_version = snapshot.version;
        let mut before = String::new();
        let mut steps = 0;
        loop {
            let page = format!("/v1/admin/audit{before}");
            let (_, audit) = server.admin(&token, "GET", &page, "").await;
            let entries = audit["entries"].as_array().unwrap().clone();
            let Some(oldest) = entries.last() else { break };
            let is_step = |entry: &&Value| {
                let action = entry["action"].as_str().unwrap();
                !["network created", "asked to join"].contains(&action)
            };
            steps += entries.iter().filter(is_step).count() as u64;
            before = format!("?before={}", oldest["id"]);
        }
        assert_eq!(steps + 1, snapshot.version);
    }
    let confirmed = confirmed.lock().unwrap();
    println!(
        "{} confirmed, {} unsure",
        confirmed.total(),
        confirmed.unsure.len()
    );
}

#[tokio::test]
async fn a_recorded_request_does_not_work_after_a_restart() {
    let folder = TestFolder::new("replay");
    let token = init(&folder.0);
    let mut server = Running::start(&folder.0, &[]);
    let mut device = server.join(&token, "a").await;
    device.snapshot().await; // so that it knows a time that is accepted
    let target = "/v1/device/snapshot";
    let (_, recorded) = device.client.authorization("GET", target, "");
    let ask = async |server: &Join| {
        let answer = send(server, "GET", target, &recorded, "").await.unwrap();
        (answer.status, value(&answer)["error"].clone())
    };
    assert_eq!(ask(&server.join).await.0, 200);
    server.kill();
    server = Running::start(&folder.0, &[]);
    assert_eq!(ask(&server.join).await, (401, json!("clock")));
    // The device itself gets through, with a new request.
    device.client.server = server.join.clone();
    device.snapshot().await;
}

/// What the program answers to somebody who speaks without TLS.
fn plain_answer(server: &Running) -> String {
    let mut tcp = std::net::TcpStream::connect(&server.join.address).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    tcp.write_all(b"GET /v1/admin/status HTTP/1.1\r\nhost: x\r\n\r\n")
        .unwrap();
    let mut answer = Vec::new();
    let _ = tcp.read_to_end(&mut answer);
    text(&answer)
}

#[tokio::test]
async fn it_speaks_tls_unless_told_otherwise() {
    let folder = TestFolder::new("speaks");
    let token = init(&folder.0);
    let path = folder.0.to_str().unwrap();
    let (key, certificate) = (folder.0.join(KEY_FILE), folder.0.join(CERTIFICATE_FILE));
    let mut server = Running::start(&folder.0, &[]);
    assert!(!plain_answer(&server).contains("HTTP"));
    let status = "/v1/admin/status";
    assert_eq!(server.admin(&token, "GET", status, "").await.0, 200);
    #[cfg(unix)]
    assert_eq!(
        std::os::unix::fs::PermissionsExt::mode(&fs::metadata(&key).unwrap().permissions()) & 0o777,
        0o600
    );

    // Devices know this certificate, so it stays the same.
    let first = server.join.tls.clone();
    server.kill();
    server = Running::start(&folder.0, &[]);
    assert_eq!(server.join.tls, first);
    server.kill();

    server = Running::start(&folder.0, &["--listen-without-encryption"]);
    assert_eq!(server.join.tls, ClientTls::None);
    assert!(plain_answer(&server).contains("not_admin"));
    server.kill();
    // A mistake in the option is not taken for consent.
    assert_eq!(output(&["run", path, "--listen"]).status.code(), Some(2));

    // Half of a pair: a new one would lock out every device.
    fs::remove_file(&certificate).unwrap();
    let message = refusal(&["run", path]);
    assert!(message.contains("from a backup"), "{message}");
    assert!(key.exists() && !certificate.exists());
}

/// Whoever renews a certificate copies the files into the folder. Nobody is disconnected.
#[tokio::test]
async fn a_replaced_certificate_is_used_without_a_restart() {
    let folder = TestFolder::new("replaced");
    let token = init(&folder.0);
    let server = Running::start(&folder.0, &[]);
    let (mut a, b) = (
        server.join(&token, "a").await,
        server.join(&token, "b").await,
    );
    let waiting = a.wait_for_news(a.clone().snapshot().await.position());

    let next = TestFolder::new("replaced-next");
    let certificate = Certificate::make(&next.0).unwrap();
    for file in [KEY_FILE, CERTIFICATE_FILE] {
        fs::copy(next.0.join(file), folder.0.join(file)).unwrap();
    }
    let new = Join {
        tls: ClientTls::Pinned(vec![certificate.fingerprint()]),
        ..server.join.clone()
    };
    let status = "/v1/admin/status";
    let header = format!("Bearer {token}");
    let seen = async {
        while send(&new, "GET", status, &header, "").await.is_err() {
            sleep(Duration::from_millis(50)).await;
        }
    };
    let seen = timeout(Duration::from_secs(20), seen).await;
    seen.expect("the new certificate should be used");
    assert!(
        send(&server.join, "GET", status, &header, "")
            .await
            .is_err()
    );

    // A question that was open all the time is still answered.
    let rule = json!({"source": a.id, "destination": b.id, "service": "ping"}).to_string();
    let added = send(&new, "POST", "/v1/admin/rules", &header, &rule).await;
    assert_eq!(added.unwrap().status, 201);
    assert!(matches!(waiting.await.unwrap(), News::Snapshot(..)));
    a.client.server = new;
    assert_eq!(a.snapshot().await.rules.len(), 1);
}

/// Everything that the page needs, as somebody would set it up, and still there after a restart.
#[tokio::test]
async fn the_page_makes_a_network_that_stays() {
    let folder = TestFolder::new("page");
    let token = init(&folder.0);
    let pairs = folder.0.join("pairs");
    let settings = "listen = \"127.0.0.1:0\"\nadmin_listen = \"127.0.0.1:0\"\nlease_minutes = 60\n\
         relay_pairs = \"pairs\"\njoin = { address = \"mesh.example.org:443\", tls = \"public-ca\" }\n";
    fs::write(folder.0.join("control.toml"), settings).unwrap();
    let path = folder.0.to_str().unwrap();
    let start = || {
        let mut child = program(&["run", path])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut next = |begin: &str| loop {
            let line = output.next().expect(begin).unwrap();
            if let Some(rest) = line.strip_prefix(begin) {
                break rest.to_owned();
            }
        };
        let join: Join = next("devices join with ").parse().unwrap();
        let page: std::net::SocketAddr = next("the admin's page is http://").parse().unwrap();
        // Nothing of the server's key goes there: this listener has nothing to do with devices.
        let page = Join {
            address: page.to_string(),
            server: join.server,
            tls: ClientTls::None,
        };
        let running = Running {
            child,
            join: join.clone(),
        };
        (running, page)
    };
    let until = async |expected: &str| {
        let end = Instant::now() + Duration::from_secs(10);
        while fs::read_to_string(&pairs).ok().as_deref() != Some(expected) {
            assert!(
                Instant::now() < end,
                "the relay should be told {expected:?}"
            );
            sleep(Duration::from_millis(20)).await;
        }
    };

    let (mut server, page) = start();
    let admin = format!("Bearer {token}");
    for (target, authorization, status) in [
        ("/", "", 200),
        ("/app.js", "", 200),
        ("/words.js", "", 200),
        ("/style.css", "", 200),
        ("/v1/admin/networks", "", 401),
        // Not even with the token: this page wants requests that are signed with it.
        ("/v1/admin/networks", admin.as_str(), 401),
        ("/v1/device/snapshot", "", 404),
        ("/../control.toml", "", 404),
    ] {
        let answer = send(&page, "GET", target, authorization, "").await.unwrap();
        assert_eq!(answer.status, status, "{target}");
    }
    // And the page is not where devices, and perhaps strangers, are.
    let answer = send(&server.join, "GET", "/", "", "").await.unwrap();
    assert_eq!(answer.status, 404);

    until("").await;
    let body = r#"{"name": "lab", "prefix": "10.78.0.0/24"}"#;
    let made = value(&ask_page(&page, &token, "POST", "/v1/admin/networks", body).await);
    let line: Join = made["join"].as_str().unwrap().parse().unwrap();
    assert_eq!(line.address, "mesh.example.org:443");
    assert_eq!(line.tls, ClientTls::PublicCa);
    assert_ne!(line.server, server.join.server);

    // The proxy at that address is not there, so the devices come directly.
    let direct = |server: &Running| Join {
        server: line.server,
        ..server.join.clone()
    };
    let mut devices = Vec::new();
    for name in ["a", "b"] {
        let mut device = TestDevice::new(&direct(&server));
        device.register(name).await;
        let page = format!("/v1/admin/networks/lab/devices/{}/approve", device.id);
        let body = json!({"fingerprint": device.fingerprint()}).to_string();
        assert_eq!(server.admin(&token, "POST", &page, &body).await.0, 200);
        devices.push(device);
    }
    let rules = "/v1/admin/networks/lab/rules";
    for (source, destination) in [(1, 2), (2, 1)] {
        let rule = json!({"source": source, "destination": destination, "service": "ping"});
        let (status, _) = server.admin(&token, "POST", rules, &rule.to_string()).await;
        assert_eq!(status, 201);
    }
    let mut ids = [0, 1].map(|n: usize| devices[n].client.path.id().to_string());
    ids.sort();
    let pair = format!("{}:{}\n", ids[0], ids[1]);
    until(&pair).await;
    // Somebody deletes it, and no rule changes for a long time.
    fs::remove_file(&pairs).unwrap();
    until(&pair).await;

    server.kill();
    fs::remove_file(&pairs).unwrap();
    let (mut server, _) = start();
    until(&pair).await;
    devices[0].client.server = direct(&server);
    let before = devices[0].snapshot().await;
    assert_eq!(
        (before.network.name.as_str(), before.peers.len()),
        ("lab", 1)
    );
    let (status, _) = server
        .admin(&token, "DELETE", "/v1/admin/networks/lab/devices/2", "")
        .await;
    assert_eq!(status, 200);
    until("").await;

    // A backup is a backup of all networks.
    server.kill();
    let restored = output(&["restored", path]);
    let message = text(&restored.stderr);
    assert!(message.contains("network lab at") && message.contains("network home at"));
    let (mut server, _) = start();
    devices[0].client.server = direct(&server);
    let after = devices[0].snapshot().await;
    assert_ne!(after.generation, before.generation);
    let status = "/v1/admin/networks/lab/status";
    assert_eq!(server.admin(&token, "GET", status, "").await.0, 401);
    let fresh = text(&restored.stdout);
    assert_eq!(server.admin(fresh.trim(), "GET", status, "").await.0, 200);
    server.kill();
}

/// The page has no TLS. Whoever wants it elsewhere takes a tunnel.
#[test]
fn the_page_and_the_join_line_are_not_set_up_carelessly() {
    let folder = TestFolder::new("careless");
    init(&folder.0);
    for (line, expected) in [
        (
            "admin_listen = \"0.0.0.0:0\"",
            "can be reached from outside",
        ),
        (
            "admin_listen = \"192.168.1.5:80\"",
            "can be reached from outside",
        ),
        (
            "join = { address = \"mesh.example.org\", tls = \"public-ca\" }",
            "and TLS",
        ),
        (
            "join = { address = \"mesh.example.org:443\", tls = \"none\" }",
            "and TLS",
        ),
    ] {
        let text = format!("listen = \"127.0.0.1:0\"\nlease_minutes = 60\n{line}\n");
        fs::write(folder.0.join("control.toml"), text).unwrap();
        let message = refusal(&["run", folder.0.to_str().unwrap()]);
        assert!(message.contains(expected), "{line}: {message}");
    }
}

#[tokio::test]
async fn commands_beside_a_running_server() {
    let folder = TestFolder::new("beside");
    let old = init(&folder.0);
    let path = folder.0.to_str().unwrap();
    let again = refusal(&["init", path, "other", "10.78.0.0/24"]);
    assert!(again.contains("already exists; nothing was changed"));

    let server = Running::start(&folder.0, &[]);
    for command in ["run", "restored"] {
        assert!(refusal(&[command, path]).contains("is running with"));
    }
    // The token can be replaced without stopping anything.
    let new = text(&output(&["new-admin-token", path]).stdout);
    let status = "/v1/admin/status";
    assert_eq!(server.admin(&old, "GET", status, "").await.0, 401);
    assert_eq!(server.admin(new.trim(), "GET", status, "").await.0, 200);
}

/// Ctrl-S in a terminal, or the reader of a pipe hangs. Nobody else may have to wait.
#[tokio::test]
async fn a_reader_that_stops_holds_nobody_up() {
    let folder = TestFolder::new("stalled");
    let token = init(&folder.0);
    // One for both outputs, like a terminal.
    let (screen, mut input) = std::io::pipe().unwrap();
    let child = program(&["run", folder.0.to_str().unwrap()])
        .stdout(input.try_clone().unwrap())
        .stderr(input.try_clone().unwrap())
        .spawn()
        .unwrap();
    let mut server = Running::when_ready(child, &screen);
    // Fills it, and then waits like everybody who writes.
    let filler = std::thread::spawn(move || input.write_all(&vec![b'.'; 1 << 22]));

    // A version that the server never had makes it complain, before it answers.
    let mut device = server.join(&token, "a").await;
    let mut held = device.snapshot().await.position();
    held.version += 1;
    let answer = timeout(Duration::from_secs(20), device.client.news(Some(held)));
    let error = answer.await.expect("it should answer").unwrap_err();
    assert!(error.to_string().contains("server_went_back"), "{error}");
    #[cfg(unix)]
    {
        let id = server.child.id().to_string();
        let asked = Command::new("kill").args(["-TERM", &id]).status();
        assert!(asked.unwrap().success());
        let end = Instant::now() + Duration::from_secs(20);
        while server.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < end, "it should end");
            sleep(Duration::from_millis(20)).await;
        }
    }
    server.kill();
    drop(screen);
    assert!(filler.join().unwrap().is_err(), "it should have been full");
}

/// The admin puts an old copy of the folder back. In between, the token was replaced and a
/// device removed.
#[tokio::test]
async fn an_old_backup_is_noticed_and_brings_no_old_token_back() {
    const DATABASE: [&str; 2] = ["control.db", "control.db-wal"];
    let folder = TestFolder::new("backup");
    let path = folder.0.to_str().unwrap();
    let stolen = init(&folder.0);
    let mut server = Running::start(&folder.0, &[]);
    let (mut a, mut c) = (
        server.join(&stolen, "a").await,
        server.join(&stolen, "c").await,
    );
    let lost = server.join(&stolen, "lost").await;
    server.kill();
    // The program was killed, so the latest changes may still be in SQLite's other file.
    let backup = DATABASE.map(|file| fs::read(folder.0.join(file)).unwrap());

    let present = text(&output(&["new-admin-token", path]).stdout);
    server = Running::start(&folder.0, &[]);
    let page = format!("/v1/admin/devices/{}", lost.id);
    let (status, _) = server.admin(present.trim(), "DELETE", &page, "").await;
    assert_eq!(status, 200);
    a.client.server = server.join.clone();
    let held = a.snapshot().await.position();
    server.kill();
    for (file, content) in DATABASE.iter().zip(backup) {
        fs::write(folder.0.join(file), content).unwrap();
    }
    let _ = fs::remove_file(folder.0.join("control.db-shm"));

    // `restored` was forgotten. The first device that names its version gives it away.
    server = Running::start(&folder.0, &[]);
    (a.client.server, c.client.server) = (server.join.clone(), server.join.clone());
    let warnings = || fs::read_to_string(folder.0.join("stderr.txt")).unwrap();
    let ahead = async || {
        let status = server.admin(&stolen, "GET", "/v1/admin/status", "").await.1;
        status["devices_ahead"].clone()
    };
    c.snapshot().await; // says nothing about what it had
    assert_eq!((ahead().await, warnings()), (json!([]), String::new()));
    for _ in 0..2 {
        let error = a.client.news(Some(held)).await.unwrap_err().to_string();
        assert!(error.contains("server_went_back"), "{error}");
    }
    assert_eq!(ahead().await, json!([a.id]));
    // It is written on the side, so it may come a moment after the answer.
    let end = Instant::now() + Duration::from_secs(20);
    while !warnings().contains("meshnet-control restored") {
        assert!(Instant::now() < end, "{}", warnings());
        sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(warnings().matches("WARNING: a (device 1)").count(), 1);
    // A device cannot raise the alarm with a version of some other life of the server.
    let mut other = held;
    other.generation = meshnet_control_domain::Generation::random();
    assert!(matches!(
        c.client.news(Some(other)).await,
        Ok(News::Snapshot(..))
    ));
    assert_eq!(ahead().await, json!([a.id]));
    server.kill();

    // Now the admin says it. Every earlier token is worthless, also the one that the
    // backup brought back.
    let restored = output(&["restored", path]);
    assert!(text(&restored.stderr).contains("device 3 lost"));
    let fresh = text(&restored.stdout);
    server = Running::start(&folder.0, &[]);
    for (token, expected) in [
        (stolen.as_str(), 401),
        (present.trim(), 401),
        (fresh.trim(), 200),
    ] {
        let (status, _) = server.admin(token, "GET", "/v1/admin/status", "").await;
        assert_eq!(status, expected);
    }
    a.client.server = server.join.clone();
    let News::Snapshot(news, _) = a.client.news(Some(held)).await.unwrap() else {
        panic!("no snapshot");
    };
    assert_ne!(news.generation, held.generation);
}

/// A server that was killed leaves its last changes in `control.db-wal`. Somebody deletes
/// only `control.db`, to start afresh.
#[tokio::test]
async fn a_new_network_takes_nothing_from_what_a_killed_server_left() {
    let folder = TestFolder::new("afresh");
    let old = init(&folder.0);
    let mut server = Running::start(&folder.0, &[]);
    server.join(&old, "a").await;
    server.kill();
    let old_key = server.join.server;
    fs::remove_file(folder.0.join("control.db")).unwrap();
    // As long as there is no new network, this is all that is left of the old one.
    let path = folder.0.to_str().unwrap();
    refusal(&["init", path, "home", "10.77.0.0/32"]);
    assert!(folder.0.join("control.db-wal").exists());

    let new = init(&folder.0);
    let server = Running::start(&folder.0, &[]);
    let status = "/v1/admin/status";
    let (answer, network) = server.admin(&new, "GET", status, "").await;
    assert_eq!((answer, &network["devices"]["approved"]), (200, &json!(0)));
    assert_eq!(server.admin(&old, "GET", status, "").await.0, 401);
    assert_ne!(server.join.server, old_key);
}

/// A server that was stopped once in between leaves a short `-wal`. It has the whole log, but
/// not the page that says who was removed.
#[test]
fn a_mixture_that_brings_a_removed_device_back_is_refused() {
    let own = TestFolder::new("mixed-short");
    let path = own.0.clone();
    init(&path);
    let folder = Folder::new(&path);
    let (database, log) = (path.join("control.db"), path.join("control.db-wal"));
    let mut store = folder.open().unwrap();
    let (a, b, stolen) = (
        join_directly(&mut store, "a"),
        join_directly(&mut store, "b"),
        join_directly(&mut store, "stolen"),
    );
    drop(store);
    let backup = fs::read(&database).unwrap();
    folder
        .open()
        .unwrap()
        .remove(stolen, SystemTime::now())
        .unwrap(); // and stopped
    let mut store = folder.open().unwrap();
    store
        .add_rule(
            a,
            Destination::Device(b),
            "tcp/80".parse().unwrap(),
            SystemTime::now(),
        )
        .unwrap();
    let left = fs::read(&log).unwrap(); // and killed
    drop(store);
    fs::write(&database, &backup).unwrap();
    fs::write(&log, &left).unwrap();
    let message = refusal(&["restored", path.to_str().unwrap()]);
    assert!(message.contains("according to the log"), "{message}");
}

fn join_directly(store: &mut LockedStore, name: &str) -> DeviceId {
    let tunnel_key = meshnet_engine::PrivateKey::generate().public_key();
    let wish = Registration {
        name: name.parse().unwrap(),
        tunnel_key,
        admission: None,
    };
    let now = SystemTime::now();
    let device = store
        .register(Identity::generate().id(), &wish, now)
        .unwrap();
    store
        .approve(device.id, device.fingerprint(), now)
        .unwrap()
        .id
}

/// The admin edits `control.toml`, and later the power fails. If the server did not start,
/// the network would end with the leases, and nobody may be there to read why.
#[test]
fn a_relay_behind_a_gateway_is_said_and_stops_nothing() {
    let folder = TestFolder::new("hidden-relay");
    init(&folder.0);
    let mut store = Folder::new(&folder.0).open().unwrap();
    let (laptop, factory) = (
        join_directly(&mut store, "laptop"),
        join_directly(&mut store, "factory"),
    );
    let now = SystemTime::now();
    let prefix = |text: &str| text.parse().unwrap();
    store
        .publish(factory, prefix("192.168.10.0/24"), now)
        .unwrap();
    for machine in ["192.168.10.5/32", "192.168.10.50/32"] {
        let destination = Destination::Subnet {
            gateway: factory,
            prefix: prefix(machine),
        };
        store
            .add_rule(laptop, destination, "tcp".parse().unwrap(), now)
            .unwrap();
    }
    drop(store);

    let relay = "relay = { address = \"192.168.10.5:8080\", name = \"r\", tls = \"none\" }";
    let settings = format!("listen = \"127.0.0.1:0\"\nlease_minutes = 60\n{relay}\n");
    fs::write(folder.0.join("control.toml"), settings).unwrap();
    let mut child = program(&["run", folder.0.to_str().unwrap()])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let said: Vec<_> = lines
        .map(Result::unwrap)
        .take_while(|line| !line.starts_with("devices join with "))
        .collect();
    child.kill().unwrap();
    child.wait().unwrap();
    let said = said.join("\n");
    assert!(said.contains("ready: network"), "{said}");
    let warning =
        "warning: rule 1 in the network home is about addresses that include 192.168.10.5:8080";
    assert!(said.contains(warning) && !said.contains("rule 2"), "{said}");

    // And after a backup was put back, the admin sees what is published again.
    let message = text(&output(&["restored", folder.0.to_str().unwrap()]).stderr);
    assert!(
        message.contains("192.168.10.0/24 behind device 2"),
        "{message}"
    );
}

/// Somebody copies a backup over the folder of a server that was killed. What the server
/// left in `control.db-wal` is then taken for a part of the backup.
#[test]
fn a_backup_mixed_with_a_later_state_is_noticed_or_refused() {
    let folder = TestFolder::new("mixed");
    let path = folder.0.to_str().unwrap();
    init(&folder.0);
    let files = Folder::new(&folder.0);
    drop(files.open().unwrap());
    let database = folder.0.join("control.db");
    let log = folder.0.join("control.db-wal");
    let backup = fs::read(&database).unwrap();
    assert!(!log.exists(), "a server that was stopped leaves none");

    let mut store = files.open().unwrap();
    let mut lease_seconds = 3600;
    let mut change = || {
        lease_seconds = 10_800 - lease_seconds;
        let settings = Settings {
            lease_seconds,
            ..Settings::default()
        };
        let now = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        assert!(store.apply_settings(&settings, now).unwrap());
    };
    change();
    let whole = fs::read(&log).unwrap();
    // When it has become long, SQLite brings it into the database and begins it anew. After
    // that it holds only a part of what the backup lacks.
    let beginning = || {
        let mut header = [0; 32];
        File::open(&log).unwrap().read_exact(&mut header).unwrap();
        header
    };
    let first = beginning();
    while beginning() == first {
        change();
    }
    // At first SQLite itself finds nothing wrong with the mixture.
    let mut parts = vec![fs::read(&log).unwrap()];
    for _ in 0..60 {
        change();
    }
    parts.push(fs::read(&log).unwrap());
    drop(store);

    // Nobody can tell this from the backup of a killed server. Only the admin can.
    fs::write(&database, &backup).unwrap();
    fs::write(&log, whole).unwrap();
    let restored = output(&["restored", path]);
    let message = text(&restored.stderr);
    assert!(restored.status.success(), "{message}");
    assert!(message.contains("at version 2"), "{message}");
    let time = "2027-01-15 08:00:00 UTC, settings changed";
    assert!(message.contains(time), "{message}");

    for part in parts {
        fs::write(&database, &backup).unwrap();
        fs::write(&log, &part).unwrap();
        let message = refusal(&["restored", path]);
        assert!(message.contains("the database is damaged"), "{message}");
        let advice = "Put the backup into an empty";
        assert!(message.contains(advice), "{message}");
        assert!(fs::read(&database).unwrap() == backup && fs::read(&log).unwrap() == part);
    }
}

/// Killed at any moment, `init` leaves either a network that runs or a folder in which it
/// can be repeated.
#[test]
fn init_can_be_killed_at_any_moment() {
    const ROUNDS: u32 = 40;
    let whole = {
        let folder = TestFolder::new("init-whole");
        let started = Instant::now();
        init(&folder.0);
        started.elapsed()
    };
    let mut complete = 0;
    for round in 0..ROUNDS {
        let folder = TestFolder::new(&format!("init-{round}"));
        let path = folder.0.to_str().unwrap();
        let mut child = program(&["init", path, "home", "10.77.0.0/24"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        std::thread::sleep(whole * 5 / 4 * round / ROUNDS);
        child.kill().unwrap();
        child.wait().unwrap();
        if folder.0.join("control.db").exists() {
            complete += 1;
            let again = refusal(&["init", path, "home", "10.77.0.0/24"]);
            assert!(again.contains("meshnet-control new-admin-token"), "{again}");
            assert!(output(&["new-admin-token", path]).status.success());
        } else {
            assert!(refusal(&["run", path]).contains("Create one with"));
            let again = output(&["init", path, "home", "10.77.0.0/24"]);
            assert!(again.status.success(), "{}", text(&again.stderr));
        }
        listen_on(&folder.0, "127.0.0.1:0");
        Running::start(&folder.0, &[]);
    }
    println!("{complete} of {ROUNDS} were complete already");
}

/// The token is shown once, so either somebody gets it or the command has failed. Whether
/// the words around it arrive does not matter.
#[test]
#[cfg(target_os = "linux")]
fn a_token_that_nobody_got_is_an_error() {
    let full = || {
        fs::OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .unwrap()
    };
    let folder = TestFolder::new("full");
    let path = folder.0.to_str().unwrap();
    let init = ["init", path, "home", "10.77.0.0/24"];
    for command in [&init[..], &["new-admin-token", path], &["restored", path]] {
        for lost in [true, false] {
            if command == init {
                let _ = fs::remove_dir_all(&folder.0);
            }
            let mut program = program(command);
            if lost {
                program.stdout(full());
            } else {
                program.stderr(full());
            }
            let done = program.output().unwrap();
            let (code, message) = (done.status.code(), text(&done.stderr));
            if lost {
                assert_eq!(code, Some(1), "{command:?}: {message}");
                let advice = format!("meshnet-control new-admin-token {path}");
                assert!(message.contains(&advice), "{command:?}: {message}");
            } else {
                assert_eq!(code, Some(0), "{command:?}");
                assert!(text(&done.stdout).starts_with("meshnet-admin-"));
            }
        }
    }
}

/// `exists()` says "no" when it could not look. `run` would then say that there is no
/// network, and `init` would put a new one in its place. A link to itself stands for all
/// reasons, because it stops the administrator of a computer too.
#[test]
#[cfg(unix)]
fn a_file_that_cannot_be_looked_at_is_not_a_missing_one() {
    let folder = TestFolder::new("hidden");
    let path = folder.0.to_str().unwrap();
    init(&folder.0);
    for (hidden, commands) in [
        ("control.db", &["run", "new-admin-token", "init"][..]),
        ("control.toml", &["init"]),
    ] {
        let hidden = folder.0.join(hidden);
        fs::remove_file(&hidden).unwrap();
        std::os::unix::fs::symlink(&hidden, &hidden).unwrap();
        for command in commands {
            let mut arguments = vec![*command, path];
            if *command == "init" {
                arguments.extend(["home", "10.77.0.0/24"]);
            }
            let message = refusal(&arguments);
            let expected = format!("cannot look for {}: ", hidden.display());
            assert!(message.contains(&expected), "{command}: {message}");
        }
        assert!(hidden.is_symlink());
        fs::remove_file(&hidden).unwrap();
    }
}

#[test]
#[cfg(target_os = "linux")]
fn a_folder_may_have_a_name_that_is_not_text() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
    let folder = TestFolder::new("no-text");
    let odd = OsStr::from_bytes(b"\xff");
    let path = folder.0.join(odd);
    let mut init = program(&["init"]);
    let made = init.arg(&path).args(["home", "10.77.0.0/24"]).output();
    assert!(made.unwrap().status.success());
    assert!(path.join("control.db").exists());

    // The other arguments may not. That is a mistake like any other.
    let mut init = program(&["init", folder.0.to_str().unwrap()]);
    let refused = init.arg(odd).arg("10.77.0.0/24").output().unwrap();
    assert_eq!(refused.status.code(), Some(1));
    assert!(text(&refused.stderr).contains("a name has"));
    let usage = program(&[]).arg(odd).output().unwrap();
    assert_eq!(usage.status.code(), Some(2));
}

#[test]
fn mistakes_are_explained() {
    let folder = TestFolder::new("mistakes");
    let path = folder.0.to_str().unwrap();
    for (arguments, expected) in [
        (vec![], "usage"),
        (vec!["run"], "usage"),
        (vec!["run", path], "Create one with"),
        (vec!["init", path, "My Home", "10.77.0.0/24"], "a name has"),
        (vec!["init", path, "home", "10.77.0.1/24"], "did you mean"),
        (vec!["init", path, "home", "10.77.0.0/32"], "no room"),
    ] {
        let message = refusal(&arguments);
        assert!(message.contains(expected), "{arguments:?}: {message}");
        assert!(!folder.0.join("control.db").exists());
    }
    init(&folder.0);
    listen_on(&folder.0, "somewhere");
    assert!(refusal(&["run", path]).contains("control.toml"));
}
