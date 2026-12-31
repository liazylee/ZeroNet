//! Several networks in one program: made at once, interrupted, killed, and seen by the relay.

mod common;

use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader},
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use common::{TestDevice, TestFolder, client::send, value};
use meshnet_control::folder::{Folder, LockedStore, NOBODY};
use meshnet_control_domain::{ClientTls, Join};
use serde_json::{Value, json};
use tokio::{io::AsyncWriteExt, net::TcpStream, time::sleep};

const NETWORKS: &str = "/v1/admin/networks";

/// The program, with the admin's page. Killed at the end, so nothing is ever finished politely.
struct Running {
    child: Child,
    join: Join,
    /// The admin's listener. It has no TLS, and no key of its own.
    page: Join,
    admin: String,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn program(arguments: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_meshnet-control"));
    command.args(arguments);
    command
}

/// Returns the admin token.
fn init(folder: &Path, more_settings: &str) -> String {
    let made = program(&["init", folder.to_str().unwrap(), "home", "10.77.0.0/24"])
        .output()
        .unwrap();
    assert!(made.status.success());
    set(folder, more_settings);
    String::from_utf8(made.stdout).unwrap().trim().to_owned()
}

fn set(folder: &Path, more: &str) {
    let text = format!("listen = \"127.0.0.1:0\"\nadmin_listen = \"127.0.0.1:0\"\n{more}\n");
    fs::write(folder.join("control.toml"), text).unwrap();
}

impl Running {
    fn start(folder: &Path, token: &str) -> Self {
        let mut child = program(&["run", folder.to_str().unwrap()])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut after = |begin: &str| loop {
            let line = output.next().expect(begin).unwrap();
            if let Some(rest) = line.strip_prefix(begin) {
                break rest.to_owned();
            }
        };
        let join: Join = after("devices join with ").parse().unwrap();
        let page = Join {
            address: after("the admin's page is http://"),
            server: join.server,
            tls: ClientTls::None,
        };
        Self {
            child,
            join,
            page,
            admin: format!("Bearer {token}"),
        }
    }

    async fn ask(&self, method: &str, target: &str, body: Value) -> (u16, Value) {
        let body = if body.is_null() {
            String::new()
        } else {
            body.to_string()
        };
        let answer = send(&self.page, method, target, &self.admin, &body).await;
        let answer = answer.unwrap();
        (answer.status, value(&answer))
    }

    async fn add(&self, name: &str) -> (u16, Value) {
        self.ask("POST", NETWORKS, new(name)).await
    }

    /// The status of each network, by its name.
    async fn networks(&self) -> BTreeMap<String, Value> {
        let (status, answer) = self.ask("GET", NETWORKS, Value::Null).await;
        assert_eq!(status, 200, "{answer}");
        let networks = answer["networks"].as_array().unwrap().iter();
        networks
            .map(|network| {
                let name = network["network"].as_str().unwrap();
                (name.to_owned(), network.clone())
            })
            .collect()
    }

    /// Registers the device in a network and approves it there.
    async fn join(&self, network: &str, device: &TestDevice, name: &str) -> TestDevice {
        let line = self.networks().await[network]["join"].clone();
        let mut device = device.clone();
        device.client.server = line.as_str().unwrap().parse().unwrap();
        device.register(name).await;
        let page = format!("{NETWORKS}/{network}/devices/{}/approve", device.id);
        let body = json!({"fingerprint": device.fingerprint()});
        assert_eq!(self.ask("POST", &page, body).await.0, 200);
        device
    }
}

fn new(name: &str) -> Value {
    json!({"name": name, "prefix": "10.78.0.0/24"})
}

/// The networks in the folder that are complete.
fn databases(folder: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(folder.join("networks")) else {
        return Vec::new();
    };
    let mut names: Vec<_> = entries
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter_map(|file| file.strip_suffix(".db").map(str::to_owned))
        .collect();
    names.sort();
    names
}

/// No spelling of a path and no method leads past the token, on neither listener.
#[tokio::test]
async fn both_listeners_ask_for_the_token() {
    let folder = TestFolder::new("both");
    let token = init(&folder.0, "lease_minutes = 60");
    let server = Running::start(&folder.0, &token);
    assert_eq!(server.add("lab").await.0, 201);
    let almost = &token[..token.len() - 1];
    for listener in [&server.page, &server.join] {
        for authorization in ["", "Bearer ", &token, &format!("Bearer {almost}")] {
            for target in [
                "/v1/admin/networks",
                "/v1/admin/networks/lab/status",
                "/v1/admin/networks/%6cab/devices",
                "/v1/admin/status",
                "/v1/admin/rules/1",
                "/v1/admin/audit?before=9",
                &format!("/v1/admin/networks?token={token}"),
                "/v1/admin//networks",
                "//v1/admin/networks",
                "/v1/admin/networks/",
                "/v1/%61dmin/networks",
                "/v1/admin/networks/lab/../lab/status",
                "/v1/admin/networks/lab%2Fstatus",
            ] {
                for method in ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"] {
                    let answer = send(listener, method, target, authorization, "").await;
                    let status = answer.unwrap().status;
                    assert!(
                        [401, 404, 405].contains(&status),
                        "{method} {target} with {authorization:?}: {status}"
                    );
                }
            }
        }
    }
    assert_eq!(server.networks().await.len(), 2);
}

#[tokio::test]
async fn made_at_once_or_without_waiting_for_the_answer() {
    let folder = TestFolder::new("at-once");
    let token = init(&folder.0, "lease_minutes = 60");
    let server = Running::start(&folder.0, &token);

    // One of them wins, and the others are told so.
    let all = tokio::join!(
        server.add("lab"),
        server.add("lab"),
        server.add("lab"),
        server.add("lab")
    );
    let mut statuses = [all.0.0, all.1.0, all.2.0, all.3.0];
    statuses.sort_unstable();
    assert_eq!(statuses, [201, 409, 409, 409]);

    // The admin hangs up at different moments. Whatever is on the disk is served too, or it
    // would appear with the next start, and until then nobody could use its name.
    for n in 0..20 {
        let body = new(&format!("n{n}")).to_string();
        let request = format!(
            "POST {NETWORKS} HTTP/1.1\r\nhost: x\r\nauthorization: {}\r\ncontent-length: {}\r\n\r\n{body}",
            server.admin,
            body.len()
        );
        let mut stream = TcpStream::connect(&server.page.address).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        sleep(Duration::from_millis(n % 5)).await;
    }
    // This one has to wait until those before it are done.
    assert_eq!(server.add("last").await.0, 201);
    let mut served: Vec<_> = server.networks().await.into_keys().collect();
    served.retain(|name| name != "home");
    assert_eq!(served, databases(&folder.0));

    // There is an end, because a stranger's request is compared with every key.
    let mut n = served.len() + 1;
    let refusal = loop {
        let (status, answer) = server.add(&format!("more{n}")).await;
        if status != 201 {
            break answer;
        }
        n += 1;
        assert!(n <= 32, "there is no end");
    };
    assert_eq!((n, &refusal["error"]), (32, &json!("too_many_networks")));
    assert_eq!(databases(&folder.0).len(), 31);
}

/// Whatever was confirmed is there again with its key, and nothing is there by half: every
/// network has the settings, and a name whose network did not come into being can be used.
#[tokio::test]
async fn killed_while_a_network_is_made() {
    const ROUNDS: u32 = 24;
    let folder = TestFolder::new("killed");
    let token = init(&folder.0, "lease_minutes = 77");
    let mut keys = BTreeMap::new();
    let mut unsure: Option<String> = None;
    let mut time_it_takes = Duration::ZERO;
    let (mut confirmed, mut whole, mut nothing) = (0, 0, 0);
    for round in 0..=ROUNDS {
        let server = Running::start(&folder.0, &token);
        let networks = server.networks().await;
        for (name, network) in &networks {
            assert_eq!(network["lease_seconds"], 77 * 60, "{name}");
            let key = network["server_key"].clone();
            assert_eq!(keys.entry(name.clone()).or_insert(key.clone()), &key);
        }
        assert!(keys.keys().all(|name| networks.contains_key(name)));
        if let Some(name) = unsure.take() {
            if networks.contains_key(&name) {
                whole += 1;
            } else {
                nothing += 1;
                let (status, answer) = server.add(&name).await;
                assert_eq!(status, 201, "{name} again: {answer}");
                keys.insert(name, answer["server_key"].clone());
            }
        }

        let name = format!("n{round}");
        let began = Instant::now();
        // The first one is only for measuring. After the others comes `kill -9`.
        let patience = match round {
            0 => Duration::from_secs(10),
            _ => time_it_takes * 3 / 2 * round / ROUNDS,
        };
        tokio::select! {
            (status, answer) = server.add(&name) => {
                assert_eq!(status, 201, "{answer}");
                keys.insert(name, answer["server_key"].clone());
                confirmed += 1;
                time_it_takes = time_it_takes.max(began.elapsed());
            }
            () = sleep(patience) => unsure = Some(name),
        }
    }
    println!("{confirmed} confirmed, {whole} there without an answer, {nothing} not there");
}

#[tokio::test]
async fn control_toml_is_for_all_networks() {
    let folder = TestFolder::new("settings");
    let token = init(&folder.0, "lease_minutes = 60");
    let server = Running::start(&folder.0, &token);
    let (_, lab) = server.add("lab").await;
    assert_eq!(lab["lease_seconds"], 3600);
    drop(server);

    set(
        &folder.0,
        "lease_minutes = 90\nstun_server = \"192.0.2.1:3478\"",
    );
    let server = Running::start(&folder.0, &token);
    server.add("late").await;
    let networks = server.networks().await;
    assert_eq!(networks.len(), 3);
    for (name, network) in &networks {
        assert_eq!(network["lease_seconds"], 5400, "{name}");
        assert_eq!(network["stun_server"], "192.0.2.1:3478", "{name}");
    }
    // Its devices hear of it.
    assert!(networks["lab"]["version"].as_u64() > lab["version"].as_u64());
    drop(server);

    // Two with one name could not be told apart.
    let file = |name| folder.0.join("networks").join(name);
    fs::copy(file("lab.db"), file("copy.db")).unwrap();
    let mut refused = program(&["run", folder.0.to_str().unwrap()])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let end = Instant::now() + Duration::from_secs(10);
    while refused.try_wait().unwrap().is_none() && Instant::now() < end {
        sleep(Duration::from_millis(20)).await;
    }
    // If it runs all the same.
    let _ = refused.kill();
    let message = String::from_utf8(refused.wait_with_output().unwrap().stderr).unwrap();
    assert!(message.contains("two networks are called lab"), "{message}");
}

/// Used alone, the file of a further network lets nobody in: no token has this hash. `restored`
/// must not change that, although it makes a new token.
#[tokio::test]
async fn only_the_first_network_knows_the_admin() {
    let folder = TestFolder::new("nobody");
    let token = init(&folder.0, "lease_minutes = 60");
    let hashes = || {
        let networks = Folder::new(&folder.0).lock_all().unwrap().networks();
        let hash = |store: &LockedStore| store.admin_token_hash().unwrap();
        networks.unwrap().iter().map(hash).collect::<Vec<_>>()
    };
    let server = Running::start(&folder.0, &token);
    for name in ["lab", "zoo"] {
        assert_eq!(server.add(name).await.0, 201);
    }
    drop(server);
    let before = hashes();
    assert_ne!(before[0], NOBODY);
    assert_eq!(before[1..], [NOBODY; 2]);

    let restored = program(&["restored", folder.0.to_str().unwrap()]).output();
    assert!(restored.unwrap().status.success());
    let after = hashes();
    assert!(after[0] != before[0] && after[0] != NOBODY);
    assert_eq!(after[1..], [NOBODY; 2]);
}

/// The same two devices may be neighbours in two networks. The relay knows only the pair, so
/// it goes when the last of the two networks lets go of it.
#[tokio::test]
async fn the_relay_keeps_a_pair_that_another_network_still_needs() {
    let folder = TestFolder::new("shared-pair");
    let list = folder.0.join("pairs");
    let settings = format!(
        "lease_minutes = 60\nrelay_pairs = {:?}",
        list.to_str().unwrap()
    );
    let token = init(&folder.0, &settings);
    let server = Running::start(&folder.0, &token);
    server.add("lab").await;

    let people = [0, 1, 2].map(|_| TestDevice::new(&server.join));
    let id = |n: usize| people[n].client.path.id().to_string();
    let pair = |a, b| {
        let mut ids = [id(a), id(b)];
        ids.sort();
        format!("{}:{}\n", ids[0], ids[1])
    };
    let until = async |mut expected: Vec<String>| {
        expected.sort();
        let expected = expected.concat();
        let end = Instant::now() + Duration::from_secs(10);
        while fs::read_to_string(&list).ok().as_ref() != Some(&expected) {
            assert!(
                Instant::now() < end,
                "the relay should be told {expected:?}"
            );
            sleep(Duration::from_millis(10)).await;
        }
    };
    let mut rules = Vec::new();
    // Joining in another order, so that the numbers of the devices differ.
    for (network, order) in [("home", [0, 1, 2]), ("lab", [2, 1, 0])] {
        let mut ids = [0; 3];
        for n in order {
            ids[n] = server.join(network, &people[n], &format!("p{n}")).await.id;
        }
        // The first and the second in both, the second and the third only in this one.
        let page = format!("{NETWORKS}/{network}/rules");
        for (a, b) in [(0, 1), if network == "home" { (1, 2) } else { (0, 2) }] {
            let rule = json!({"source": ids[a], "destination": ids[b], "service": "ping"});
            let (status, rule) = server.ask("POST", &page, rule).await;
            assert_eq!(status, 201, "{rule}");
            rules.push(format!("{page}/{}", rule["id"]));
        }
    }
    until(vec![pair(0, 1), pair(1, 2), pair(0, 2)]).await;

    // Rule by rule: the shared one at home, the other one at home, the shared one in the lab.
    for (rule, left) in [
        (0, vec![pair(0, 1), pair(1, 2), pair(0, 2)]),
        (1, vec![pair(0, 1), pair(0, 2)]),
        (2, vec![pair(0, 2)]),
        (3, vec![]),
    ] {
        let (status, _) = server.ask("DELETE", &rules[rule], Value::Null).await;
        assert_eq!(status, 204);
        // Long enough for a wrong list to be written.
        sleep(Duration::from_millis(200)).await;
        until(left).await;
    }
}
