//! A server of our own for each test, on this computer only.
#![allow(dead_code)] // each test program uses a part of this

pub mod client;

use std::{
    fs,
    net::TcpListener,
    path::PathBuf,
    thread,
    time::{Duration, SystemTime},
};

use client::{Answer, Device, News, now, send};
use meshnet_control::{
    admin::AdminToken,
    connections::Limits,
    folder::{Entrance, Folder},
    seal,
    server::Server,
};
use meshnet_control_domain::{
    ClientTls, Fingerprint, Identity, Join, Nonce, Position, Snapshot, request::Asked,
};
use meshnet_engine::PrivateKey;
use meshnet_storage::Settings;
use meshnet_tls::Acceptor;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::{runtime, sync::oneshot, task::JoinHandle};

/// Deleted at the end.
pub struct TestFolder(pub PathBuf);

impl TestFolder {
    pub fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("ct6-control-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        Self(path)
    }
}

impl Drop for TestFolder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub struct TestServer {
    pub join: Join,
    pub token: AdminToken,
    pub folder: TestFolder,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Drop for TestServer {
    /// Waits until the database is closed. Windows does not delete files in use.
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// How long a question stays open here. Short, so that "nothing new" can be waited for.
pub const WAIT: Duration = Duration::from_secs(3);

/// What a server for a test is like, if the test does not care.
pub fn limits() -> Limits {
    Limits {
        question: WAIT,
        ..Limits::default()
    }
}

impl TestServer {
    pub fn start(name: &str, prefix: &str) -> Self {
        Self::start_with(name, prefix, &Settings::default())
    }

    /// Without TLS, like behind a proxy. What TLS changes is in `tls.rs`, and in
    /// `program.rs`, which starts the program as people do.
    pub fn start_with(name: &str, prefix: &str, settings: &Settings) -> Self {
        Self::start_as(name, prefix, settings, limits(), false)
    }

    pub fn start_as(
        name: &str,
        prefix: &str,
        settings: &Settings,
        limits: Limits,
        with_tls: bool,
    ) -> Self {
        let folder = TestFolder::new(name);
        let files = Folder::new(&folder.0);
        let token = files
            .init(&"home".parse().unwrap(), prefix.parse().unwrap())
            .unwrap();
        let locked = files.lock_all().unwrap();
        let mut networks = locked.networks().unwrap();
        networks[0]
            .apply_settings(settings, SystemTime::now())
            .unwrap();
        let key = networks[0].server_key().unwrap().id();
        let (acceptor, tls) = if with_tls {
            let certificate = files.certificate().unwrap();
            let pins = vec![certificate.fingerprint()];
            (Acceptor::tls(&certificate), ClientTls::Pinned(pins))
        } else {
            (Acceptor::plain(), ClientTls::None)
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let entrance = Entrance::direct(listener.local_addr().unwrap(), tls);
        let join = entrance.to(key);
        let server = Server::new(locked, networks, Vec::new(), limits, move || {
            entrance.clone()
        })
        .unwrap();
        let (stop, stopped) = oneshot::channel();
        let thread = thread::spawn(move || {
            let runtime = runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async {
                let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                tokio::select! {
                    never = server.serve(listener, acceptor) => never,
                    _ = stopped => {}
                }
            });
        });
        Self {
            join,
            token,
            folder,
            stop: Some(stop),
            thread: Some(thread),
        }
    }

    pub fn device(&self) -> TestDevice {
        TestDevice::new(&self.join)
    }

    pub async fn admin(&self, method: &str, target: &str, body: Value) -> (u16, Value) {
        admin(&self.join, &self.token, method, target, body).await
    }

    /// Registers and approves, as a careful admin does.
    pub async fn join(&self, name: &str) -> TestDevice {
        let mut device = self.device();
        device.join(&self.token, name).await;
        device
    }

    pub async fn allow(&self, source: &TestDevice, destination: &TestDevice, service: &str) -> u64 {
        let rule = json!({"source": source.id, "destination": destination.id, "service": service});
        let (status, answer) = self.admin("POST", "/v1/admin/rules", rule).await;
        assert_eq!(status, 201, "{answer}");
        answer["id"].as_u64().unwrap()
    }
}

pub async fn admin(
    server: &Join,
    token: &AdminToken,
    method: &str,
    target: &str,
    body: Value,
) -> (u16, Value) {
    let authorization = format!("Bearer {}", token.expose());
    let body = if body.is_null() {
        String::new()
    } else {
        body.to_string()
    };
    let answer = send(server, method, target, &authorization, &body)
        .await
        .unwrap();
    (answer.status, value(&answer))
}

/// The time that the page's listener goes by. In its first seconds it is not the clock's.
pub async fn page_time(page: &Join, token: &str) -> u64 {
    let asked = Asked {
        method: "GET",
        target: "/v1/admin/status",
        body: b"",
    };
    let header = seal::sign(&Sha256::digest(token).into(), 1, Nonce::random(), asked);
    let answer = send(page, asked.method, asked.target, &header, "").await;
    let error = answer.unwrap().error().unwrap();
    error.server_time.expect("1970 is too long ago")
}

/// As the admin's page asks: signed, never with the token, and with a look at the answer's code.
pub async fn ask_page(page: &Join, token: &str, method: &str, target: &str, body: &str) -> Answer {
    let hash = Sha256::digest(token).into();
    let mut time = now();
    loop {
        let nonce = Nonce::random();
        let asked = Asked {
            method,
            target,
            body: body.as_bytes(),
        };
        let header = seal::sign(&hash, time, nonce, asked);
        let answer = send(page, method, target, &header, body).await.unwrap();
        let proof = seal::proof(&hash, nonce, answer.status, &answer.body);
        assert_eq!(answer.proof, Some(proof), "{method} {target}");
        match answer.error().and_then(|error| error.server_time) {
            Some(server_time) => time = server_time,
            None => return answer,
        }
    }
}

pub fn value(answer: &Answer) -> Value {
    serde_json::from_slice(&answer.body).unwrap_or(Value::Null)
}

/// A device with its secret keys, and what the server called it.
#[derive(Clone)]
pub struct TestDevice {
    pub client: Device,
    pub tunnel: PrivateKey,
    pub id: u64,
}

impl TestDevice {
    pub fn new(server: &Join) -> Self {
        let tunnel = PrivateKey::generate();
        let client = Device {
            server: server.clone(),
            path: Identity::generate(),
            tunnel_key: tunnel.public_key(),
            clock_difference: 0,
        };
        Self {
            client,
            tunnel,
            id: 0,
        }
    }

    pub fn fingerprint(&self) -> String {
        Fingerprint::of(self.client.path.id(), self.client.tunnel_key).to_string()
    }

    pub async fn register(&mut self, name: &str) {
        self.id = self.client.register(name).await.unwrap().device.0;
    }

    pub async fn join(&mut self, token: &AdminToken, name: &str) {
        self.register(name).await;
        let target = format!("/v1/admin/devices/{}/approve", self.id);
        let body = json!({"fingerprint": self.fingerprint()});
        let (status, answer) = admin(&self.client.server, token, "POST", &target, body).await;
        assert_eq!(status, 200, "{answer}");
    }

    pub async fn snapshot(&mut self) -> Snapshot {
        match self.client.news(None).await.unwrap() {
            News::Snapshot(snapshot, _) => *snapshot,
            other => panic!("expected a snapshot, got {other:?}"),
        }
    }

    /// Asks for something newer than `held` in the background.
    pub fn wait_for_news(&self, held: Position) -> JoinHandle<News> {
        let mut client = self.client.clone();
        tokio::spawn(async move { client.news(Some(held)).await.unwrap() })
    }
}
