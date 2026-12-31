//! The program with the admin's page, as somebody would start it.
#![allow(dead_code)] // each test program uses a part of this

use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader},
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::Duration,
};

use meshnet_control_domain::{ClientTls, Join};
use serde_json::{Value, json};

use crate::{
    common::{TestDevice, value},
    page::ask_page,
};

pub const NETWORKS: &str = "/v1/admin/networks";

/// The program, with the admin's page. Killed at the end, so nothing is ever finished politely.
pub struct Running {
    pub child: Child,
    pub join: Join,
    /// The admin's listener. It has no TLS, and no key of its own.
    pub page: Join,
    pub token: String,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn program(arguments: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_meshnet-control"));
    command.args(arguments);
    command
}

/// What the program says when it refuses to do something. If it does not refuse, a server
/// would run for ever, so the time is limited.
pub fn refusal(arguments: &[&str]) -> String {
    let mut child = program(arguments)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    for _ in 0..200 {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(!status.success(), "{arguments:?} should be refused");
            return String::from_utf8_lossy(&child.wait_with_output().unwrap().stderr).into_owned();
        }
        thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
    panic!("{arguments:?} should be refused, but it runs");
}

/// Returns the admin token.
pub fn init(folder: &Path, more_settings: &str) -> String {
    let made = program(&["init", folder.to_str().unwrap(), "home", "10.77.0.0/24"])
        .output()
        .unwrap();
    assert!(made.status.success());
    set(folder, more_settings);
    String::from_utf8(made.stdout).unwrap().trim().to_owned()
}

pub fn set(folder: &Path, more: &str) {
    let text = format!("listen = \"127.0.0.1:0\"\nadmin_listen = \"127.0.0.1:0\"\n{more}\n");
    fs::write(folder.join("control.toml"), text).unwrap();
}

impl Running {
    pub fn start(folder: &Path, token: &str) -> Self {
        Self::start_with(folder, token, Stdio::inherit())
    }

    pub fn start_with(folder: &Path, token: &str, complaints: impl Into<Stdio>) -> Self {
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

    pub async fn ask(&self, method: &str, target: &str, body: Value) -> (u16, Value) {
        let body = if body.is_null() {
            String::new()
        } else {
            body.to_string()
        };
        let answer = ask_page(&self.page, &self.token, method, target, &body).await;
        (answer.status, value(&answer))
    }

    pub async fn add(&self, name: &str) -> (u16, Value) {
        self.ask("POST", NETWORKS, new(name)).await
    }

    /// The status of each network, by its name.
    pub async fn networks(&self) -> BTreeMap<String, Value> {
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
    pub async fn join(&self, network: &str, device: &TestDevice, name: &str) -> TestDevice {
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

pub fn new(name: &str) -> Value {
    json!({"name": name, "prefix": "10.78.0.0/24"})
}
