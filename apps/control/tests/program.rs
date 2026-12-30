//! The program itself, as somebody would start it, and as `kill -9` would stop it.

mod common;

use std::{
    collections::HashSet,
    fs,
    io::{BufRead, BufReader},
    path::Path,
    process::{Child, Command, Output, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU16, Ordering::Relaxed},
    },
    time::Duration,
};

use common::{
    TestDevice, TestFolder,
    client::{News, send},
    value,
};
use meshnet_control_domain::PeerId;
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
    address: String,
    key: PeerId,
}

impl Running {
    fn start(folder: &Path, more: &[&str]) -> Self {
        let mut arguments = vec!["run", folder.to_str().unwrap()];
        arguments.extend(more);
        let mut child = program(&arguments).stdout(Stdio::piped()).spawn().unwrap();
        let lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let join = lines
            .map(|line| line.unwrap())
            .find_map(|line| {
                line.strip_prefix("devices join with http://")
                    .map(str::to_owned)
            })
            .expect("the server should say where it is");
        let (address, key) = join.split_once('#').unwrap();
        Self {
            child,
            address: address.into(),
            key: key.parse().unwrap(),
        }
    }

    /// `kill -9`: the program gets no chance to finish anything.
    fn kill(&mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }

    async fn admin(&self, token: &str, method: &str, target: &str, body: &str) -> (u16, Value) {
        let header = format!("Bearer {token}");
        let answer = send(&self.address, method, target, &header, body)
            .await
            .unwrap();
        (answer.status, value(&answer))
    }

    async fn join(&self, token: &str, name: &str) -> TestDevice {
        let mut device = TestDevice::new(&self.address, self.key);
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
    address: String,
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
        let answer = send(&address, "POST", "/v1/admin/rules", &header, &rule);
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
        if port % 3 == 0 {
            let target = format!("/v1/admin/rules/{id}");
            let answer = send(&address, "DELETE", &target, &header, "").await;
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
                    server.address.clone(),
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
        b.client.address = server.address.clone();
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
    let ask = async |address: &str| {
        let answer = send(address, "GET", target, &recorded, "").await.unwrap();
        (answer.status, value(&answer)["error"].clone())
    };
    assert_eq!(ask(&server.address).await.0, 200);
    server.kill();
    server = Running::start(&folder.0, &[]);
    assert_eq!(ask(&server.address).await, (401, json!("clock")));
    // The device itself gets through, with a new request.
    device.client.address = server.address.clone();
    device.snapshot().await;
}

#[tokio::test]
async fn an_address_that_others_can_reach_needs_the_dangerous_option() {
    let folder = TestFolder::new("public");
    init(&folder.0);
    // An address for documentation, which no computer has. Should the check ever be missing,
    // this test must not open a door on the computer that runs it.
    listen_on(&folder.0, "192.0.2.1:8070");
    let path = folder.0.to_str().unwrap();
    let message = refusal(&["run", path]);
    assert!(
        message.contains("admin token") && message.contains("--listen-without-encryption"),
        "{message}"
    );
    // A mistake in the option is not taken for consent.
    assert_eq!(output(&["run", path, "--listen"]).status.code(), Some(2));
}

#[tokio::test]
async fn commands_beside_a_running_server() {
    let folder = TestFolder::new("beside");
    let old = init(&folder.0);
    let path = folder.0.to_str().unwrap();
    let again = refusal(&["init", path, "other", "10.78.0.0/24"]);
    assert!(again.contains("already exists; nothing was changed"));

    let mut server = Running::start(&folder.0, &[]);
    for command in ["run", "restored"] {
        assert!(refusal(&[command, path]).contains("is running with"));
    }
    // The token can be replaced without stopping anything.
    let new = text(&output(&["new-admin-token", path]).stdout);
    let status = "/v1/admin/status";
    assert_eq!(server.admin(&old, "GET", status, "").await.0, 401);
    assert_eq!(server.admin(new.trim(), "GET", status, "").await.0, 200);
    let new = new.trim();

    // A copy of the folder from a quiet moment, one removal later, and back to the copy.
    let mut device = server.join(new, "a").await;
    server.join(new, "b").await;
    server.kill();
    let backup = fs::read(folder.0.join("control.db")).unwrap();
    // The program was killed, so the latest changes may still be in SQLite's other file.
    let wal = fs::read(folder.0.join("control.db-wal")).unwrap();
    server = Running::start(&folder.0, &[]);
    server.admin(new, "DELETE", "/v1/admin/devices/2", "").await;
    device.client.address = server.address.clone();
    let held = device.snapshot().await.position();
    server.kill();
    fs::write(folder.0.join("control.db"), backup).unwrap();
    fs::write(folder.0.join("control.db-wal"), wal).unwrap();
    let _ = fs::remove_file(folder.0.join("control.db-shm"));

    // The device refuses to go back, until the admin says that it is meant.
    server = Running::start(&folder.0, &[]);
    device.client.address = server.address.clone();
    let error = device.client.news(Some(held)).await.unwrap_err();
    assert!(error.to_string().contains("older than the version"));
    server.kill();
    let restored = output(&["restored", path]);
    let members = text(&restored.stdout);
    assert!(members.contains("device 2 b"), "{members}");
    server = Running::start(&folder.0, &[]);
    device.client.address = server.address.clone();
    let News::Snapshot(news, _) = device.client.news(Some(held)).await.unwrap() else {
        panic!("no snapshot");
    };
    assert_ne!(news.generation, held.generation);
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
