//! A real agent and control server on loopback. No virtual card or system changes.

#[path = "../../control/tests/common/mod.rs"]
mod common;

use std::{
    fs,
    path::Path,
    process::{Child, Command},
    time::Duration,
};

use common::{TestFolder, TestServer, limits};
use meshnet_control_domain::{ClientTls, Join};
use meshnet_engine::PrivateKey;
use meshnet_tls::Fingerprint;
use serde_json::{Value, json};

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
    let logs = TestFolder::new("managed-output");
    fs::create_dir(&logs.0).unwrap();
    let file = logs.0.join("log");
    let log = fs::File::create(&file).unwrap();
    let mut running = Running(
        Command::new(AGENT)
            .current_dir(&laptop.0)
            .args([
                "connect",
                ".",
                &server.join.to_string(),
                "laptop",
                "--probe",
            ])
            .stderr(log.try_clone().unwrap())
            .stdout(log)
            .spawn()
            .unwrap(),
    );
    wait_for(&file, "peers: 1, rules: 1").await;
    let (status, _) = server
        .admin("DELETE", &format!("/v1/admin/rules/{rule_id}"), Value::Null)
        .await;
    assert_eq!(status, 204);
    wait_for(&file, "peers: 0, rules: 0").await;
    let (status, answer) = server
        .admin("DELETE", "/v1/admin/devices/1", Value::Null)
        .await;
    assert_eq!(status, 200, "{answer}");
    wait_for(&file, "403 Forbidden (removed)").await;
    assert_eq!(running.0.wait().unwrap().code(), Some(1));
    let (_, err) = attempt(1);
    assert!(err.contains("removed"), "{err}");
}

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

async fn wait_for(log: &Path, text: &str) {
    tokio::time::timeout(Duration::from_secs(20), async {
        while !fs::read_to_string(log).unwrap().contains(text) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("missing {text}: {}", fs::read_to_string(log).unwrap()));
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
