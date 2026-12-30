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

use client::{Answer, Device, News, send};
use meshnet_control::{admin::AdminToken, folder::Folder, server::Server};
use meshnet_control_domain::{Fingerprint, Identity, PeerId, Position, Snapshot};
use meshnet_engine::PrivateKey;
use meshnet_storage::Settings;
use serde_json::{Value, json};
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
    pub address: String,
    pub key: PeerId,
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

impl TestServer {
    pub fn start(name: &str, prefix: &str) -> Self {
        Self::start_with(name, prefix, &Settings::default())
    }

    pub fn start_with(name: &str, prefix: &str, settings: &Settings) -> Self {
        let folder = TestFolder::new(name);
        let files = Folder::new(&folder.0);
        let token = files
            .init(&"home".parse().unwrap(), prefix.parse().unwrap())
            .unwrap();
        let (lock, mut store) = files.open().unwrap();
        store.apply_settings(settings, SystemTime::now()).unwrap();
        let key = store.server_key().unwrap().id();
        let server = Server::new(store, WAIT).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let (stop, stopped) = oneshot::channel();
        let thread = thread::spawn(move || {
            let _lock = lock;
            let runtime = runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async {
                let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                tokio::select! {
                    result = server.serve(listener) => result.unwrap(),
                    _ = stopped => {}
                }
            });
        });
        Self {
            address,
            key,
            token,
            folder,
            stop: Some(stop),
            thread: Some(thread),
        }
    }

    pub fn device(&self) -> TestDevice {
        TestDevice::new(&self.address, self.key)
    }

    pub async fn admin(&self, method: &str, target: &str, body: Value) -> (u16, Value) {
        admin(&self.address, &self.token, method, target, body).await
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
    address: &str,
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
    let answer = send(address, method, target, &authorization, &body)
        .await
        .unwrap();
    (answer.status, value(&answer))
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
    pub fn new(address: &str, server: PeerId) -> Self {
        let tunnel = PrivateKey::generate();
        let client = Device {
            address: address.into(),
            server,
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
        let (status, answer) = admin(&self.client.address, token, "POST", &target, body).await;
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
