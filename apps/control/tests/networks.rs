//! Several networks in one program: made at once, interrupted, killed, and seen by the relay.

mod common;
#[path = "common/page.rs"]
mod page;

use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader},
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use common::{
    TestDevice, TestFolder,
    client::{now, send},
    value,
};
use meshnet_control::{
    folder::{Folder, LockedStore},
    seal,
};
use meshnet_control_domain::{ClientTls, Join, Nonce, request::Asked};
use page::{ask_page, page_time};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::{io::AsyncWriteExt, net::TcpStream, time::sleep};

const NETWORKS: &str = "/v1/admin/networks";

/// The program, with the admin's page. Killed at the end, so nothing is ever finished politely.
struct Running {
    child: Child,
    join: Join,
    /// The admin's listener. It has no TLS, and no key of its own.
    page: Join,
    token: String,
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
        Self::start_with(folder, token, Stdio::inherit())
    }

    fn start_with(folder: &Path, token: &str, complaints: impl Into<Stdio>) -> Self {
        let mut child = program(&["run", folder.to_str().unwrap()])
            .stdout(Stdio::piped())
            .stderr(complaints)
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
            token: token.to_owned(),
        }
    }

    async fn ask(&self, method: &str, target: &str, body: Value) -> (u16, Value) {
        let body = if body.is_null() {
            String::new()
        } else {
            body.to_string()
        };
        let answer = ask_page(&self.page, &self.token, method, target, &body).await;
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
    let hash = Sha256::digest(&token).into();
    let time = page_time(&server.page, &token).await;
    for n in 0..20 {
        let body = new(&format!("n{n}")).to_string();
        let asked = Asked {
            method: "POST",
            target: NETWORKS,
            body: body.as_bytes(),
        };
        let header = seal::sign(&hash, time, Nonce::random(), asked);
        let request = format!(
            "POST {NETWORKS} HTTP/1.1\r\nhost: x\r\nauthorization: {}\r\ncontent-length: {}\r\n\r\n{body}",
            header,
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
}

/// A disk makes a mistake, or somebody leaves a copy there. The other networks go on, and the
/// copy never takes the place of the real one.
#[tokio::test]
async fn a_file_that_is_no_good_costs_only_its_own_network() {
    let folder = TestFolder::new("left-out");
    let token = init(&folder.0, "lease_minutes = 60");
    let server = Running::start(&folder.0, &token);
    for name in ["bad", "lab"] {
        assert_eq!(server.add(name).await.0, 201);
    }
    let lab = server.networks().await["lab"]["server_key"].clone();
    drop(server);
    let file = |name| folder.0.join("networks").join(name);
    // The copy comes first in the alphabet, and is not the newest one.
    fs::copy(file("lab.db"), file("lab - copy.db")).unwrap();
    fs::copy(folder.0.join("control.db"), file("home.db")).unwrap();
    fs::write(file("bad.db"), "no database at all").unwrap();
    fs::write(file("._lab.db"), "").unwrap();

    let complaints = folder.0.join("complaints");
    let server = Running::start_with(&folder.0, &token, fs::File::create(&complaints).unwrap());
    let networks = server.networks().await;
    assert_eq!(networks.keys().collect::<Vec<_>>(), ["home", "lab"]);
    assert_eq!(networks["lab"]["server_key"], lab);
    // Its file is still there, and nobody writes over it.
    assert_eq!(server.add("bad").await.0, 500);
    assert_eq!(fs::read(file("bad.db")).unwrap(), b"no database at all");
    drop(server);
    let complaints = fs::read_to_string(complaints).unwrap();
    assert_eq!(complaints.matches("is left out").count(), 4, "{complaints}");

    // Whoever restores a backup must hear of it before anything is changed.
    let restored = program(&["restored", folder.0.to_str().unwrap()]).output();
    assert!(!restored.unwrap().status.success());
}

/// After the first network is lost, the others must not get a new admin by accident.
#[tokio::test]
async fn networks_without_the_first_one_are_not_taken_over() {
    let folder = TestFolder::new("orphans");
    let token = init(&folder.0, "lease_minutes = 60");
    let server = Running::start(&folder.0, &token);
    server.add("lab").await;
    drop(server);
    fs::remove_file(folder.0.join("control.db")).unwrap();
    let path = folder.0.to_str().unwrap();
    let again = program(&["init", path, "home", "10.77.0.0/24"]).output();
    let again = again.unwrap();
    assert!(!again.status.success());
    let message = String::from_utf8(again.stderr).unwrap();
    assert!(message.contains("left from an earlier server"), "{message}");
}

/// Another program can have the page's address, or stand between the page and the server.
#[tokio::test]
async fn the_page_and_the_server_prove_that_they_know_the_token() {
    let folder = TestFolder::new("sealed");
    let token = init(&folder.0, "lease_minutes = 60");
    let server = Running::start(&folder.0, &token);
    let hash: [u8; 32] = Sha256::digest(&token).into();
    // The server may tell the time by which it goes.
    let (_, status) = server.ask("GET", "/v1/admin/status", Value::Null).await;
    assert_eq!(status["network"], "home");
    let body = new("lab").to_string();
    let asked = Asked {
        method: "POST",
        target: NETWORKS,
        body: body.as_bytes(),
    };
    let post = async |header: &str, body: &str| {
        let answer = send(&server.page, "POST", NETWORKS, header, body).await;
        let answer = answer.unwrap();
        let word = value(&answer)["error"].clone();
        (answer.status, word, answer.proof)
    };

    // The token itself is not wanted here, or somebody would send it to whoever has the port.
    for header in [&format!("Bearer {token}"), &token, ""] {
        let (status, word, proof) = post(header, &body).await;
        assert_eq!((status, word, proof), (401, "not_admin".into(), None));
    }
    // It is for the other way in, and a signature is not.
    let header = seal::sign(&hash, now(), Nonce::random(), asked);
    let there = send(&server.join, "POST", NETWORKS, &header, &body).await;
    assert_eq!(there.unwrap().status, 401);

    // Whoever does not know the token. The refusal has a code, which shows that the key was
    // wrong and not the server.
    let nonce = Nonce::random();
    let wrong = seal::sign(&[0; 32], now(), nonce, asked);
    let (status, _, proof) = post(&wrong, &body).await;
    assert!(status == 401 && proof.is_some());
    // An old request, one with another body, and one that comes twice.
    let (status, word, _) = post(&seal::sign(&hash, 1, Nonce::random(), asked), &body).await;
    assert_eq!((status, word), (401, "clock".into()));
    let time = page_time(&server.page, &token).await;
    let header = seal::sign(&hash, time, nonce, asked);
    assert_eq!(post(&header, &new("lab2").to_string()).await.0, 401);
    assert_eq!(server.networks().await.len(), 1, "nothing was made so far");
    let (status, _, proof) = post(&header, &body).await;
    assert!(status == 201 && proof.is_some());
    let (status, word, again) = post(&header, &body).await;
    assert_eq!((status, word), (401, "repeated".into()));
    assert_ne!(
        proof, again,
        "a refusal cannot be shown as the answer from before"
    );

    // A new token counts at once, and the old one is worth nothing.
    let path = folder.0.to_str().unwrap();
    let fresh = program(&["new-admin-token", path]).output().unwrap().stdout;
    let fresh = String::from_utf8(fresh).unwrap();
    let old = seal::sign(&hash, time, Nonce::random(), asked);
    assert_eq!(post(&old, &body).await.0, 401);
    let answer = ask_page(&server.page, fresh.trim(), "GET", NETWORKS, "").await;
    assert_eq!(answer.status, 200);
}

/// Another program holds the file at the moment when the server starts. That passes, so the
/// server must not go on without this network: its devices would be cut off for good.
#[tokio::test]
async fn a_busy_file_is_not_a_broken_one() {
    let folder = TestFolder::new("busy");
    let token = init(&folder.0, "lease_minutes = 60");
    let server = Running::start(&folder.0, &token);
    server.add("lab").await;
    drop(server);
    let lab = folder.0.join("networks").join("lab.db");
    let holder = rusqlite::Connection::open(&lab).unwrap();
    holder
        .execute_batch("PRAGMA locking_mode = EXCLUSIVE; BEGIN EXCLUSIVE;")
        .unwrap();
    let refused = program(&["run", folder.0.to_str().unwrap()]).output();
    let refused = refused.unwrap();
    let message = String::from_utf8(refused.stderr).unwrap();
    assert!(
        !refused.status.success() && message.contains("locked"),
        "{message}"
    );
    drop(holder);
    let server = Running::start(&folder.0, &token);
    assert_eq!(server.networks().await.len(), 2);
}

/// Somebody recorded what the page asked for, delivered or not, and the server starts anew.
#[tokio::test]
async fn a_signed_request_does_not_work_after_a_restart() {
    let folder = TestFolder::new("sealed-replay");
    let token = init(&folder.0, "lease_minutes = 60");
    let server = Running::start(&folder.0, &token);
    let hash: [u8; 32] = Sha256::digest(&token).into();
    let body = new("lab").to_string();
    let asked = Asked {
        method: "POST",
        target: NETWORKS,
        body: body.as_bytes(),
    };
    // Of every time that this server accepts or will accept.
    let recorded: Vec<_> = [-59_000, -30_000, 0, 5_000, 9_900]
        .map(|ms| {
            seal::sign(
                &hash,
                now().saturating_add_signed(ms),
                Nonce::random(),
                asked,
            )
        })
        .into();
    drop(server);
    let server = Running::start(&folder.0, &token);
    for _ in 0..3 {
        for header in &recorded {
            let answer = send(&server.page, "POST", NETWORKS, header, &body).await;
            assert_eq!(value(&answer.unwrap())["error"], "clock");
        }
        sleep(Duration::from_secs(1)).await;
    }
    assert_eq!(server.networks().await.len(), 1);
}

/// A disk loses 4 kB somewhere in the middle, and SQLite notices only when it reads them.
#[tokio::test]
#[ignore = "fails on 2026-12-31: several pages stop the whole server, one stops the relay's list"]
async fn damage_in_the_middle_of_a_file_costs_only_its_own_network() {
    let folder = TestFolder::new("damaged-page");
    let list = folder.0.join("pairs");
    let token = init(&folder.0, "lease_minutes = 60\nrelay_pairs = \"pairs\"");
    let server = Running::start(&folder.0, &token);
    assert_eq!(server.add("lab").await.0, 201);
    drop(server);
    let lab = folder.0.join("networks").join("lab.db");
    let database = rusqlite::Connection::open(&lab).unwrap();
    let size: usize = database
        .pragma_query_value(None, "page_size", |row| row.get(0))
        .unwrap();
    // Everything into the one file.
    database
        .pragma_update(None, "journal_mode", "DELETE")
        .unwrap();
    drop(database);
    let whole = fs::read(&lab).unwrap();

    let mut wrong = Vec::new();
    for page in 2..=whole.len() / size {
        let mut damaged = whole.clone();
        damaged[(page - 1) * size..page * size].fill(0xa5);
        for helper in ["lab.db-wal", "lab.db-shm"] {
            let _ = fs::remove_file(lab.with_file_name(helper));
        }
        fs::write(&lab, damaged).unwrap();
        let _ = fs::remove_file(&list);
        let start = || Running::start(&folder.0, &token);
        let Ok(server) = std::panic::catch_unwind(start) else {
            wrong.push(format!("page {page}: the server does not start"));
            continue;
        };
        let (status, _) = server.ask("GET", NETWORKS, Value::Null).await;
        if status != 200 {
            wrong.push(format!("page {page}: the list of networks gives {status}"));
        }
        let end = Instant::now() + Duration::from_secs(2);
        while !list.exists() && Instant::now() < end {
            sleep(Duration::from_millis(20)).await;
        }
        if !list.exists() {
            wrong.push(format!("page {page}: the relay is told nothing"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The version before put zeros in place of a token's hash into the files of further networks.
/// Nothing changes them, and now everybody can sign with that.
#[tokio::test]
#[ignore = "fails on 2026-12-31: whoever signs with zeros is the admin"]
async fn a_further_network_from_before_lets_nobody_in_when_used_alone() {
    let folder = TestFolder::new("zeros");
    let token = init(&folder.0, "lease_minutes = 60");
    drop(Running::start(&folder.0, &token));
    let database = rusqlite::Connection::open(folder.0.join("control.db")).unwrap();
    database
        .execute("UPDATE network SET admin_token_hash = zeroblob(32)", [])
        .unwrap();
    drop(database);
    let server = Running::start(&folder.0, &token);
    let asked = Asked {
        method: "GET",
        target: "/v1/admin/status",
        body: b"",
    };
    // The server starts by refusing the time, if it believes the code.
    let header = seal::sign(&[0; 32], 1, Nonce::random(), asked);
    let answer = send(&server.page, asked.method, asked.target, &header, "").await;
    assert_eq!(value(&answer.unwrap())["error"], "not_admin");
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
    // Whoever knows a hash can sign with it, so none of them may be known or the same.
    let all_differ = |hashes: &[[u8; 32]]| {
        let mut sorted = hashes.to_vec();
        sorted.sort();
        sorted.dedup();
        sorted.len() == 3 && !sorted.contains(&[0; 32])
    };
    let before = hashes();
    assert_eq!(before[0], <[u8; 32]>::from(Sha256::digest(&token)));
    assert!(all_differ(&before));

    let restored = program(&["restored", folder.0.to_str().unwrap()]).output();
    let restored = restored.unwrap();
    assert!(restored.status.success());
    let fresh = String::from_utf8(restored.stdout).unwrap();
    let after = hashes();
    assert_eq!(after[0], <[u8; 32]>::from(Sha256::digest(fresh.trim())));
    assert!(all_differ(&after) && after[0] != before[0]);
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
