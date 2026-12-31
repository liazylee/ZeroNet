//! A control server that can say what the real one never would, and a way to a server that can
//! be cut.
#![allow(dead_code)] // each test program uses a part of this

use std::{
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering::Relaxed},
    },
    time::Duration,
};

use meshnet_control_domain::{
    ClientTls, Identity, Join, PeerId, Registration, Snapshot, SpaceKey, snapshot::FORMAT,
};
use meshnet_tls::{Acceptor, Certificate, Stream};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional},
    net::{TcpListener, TcpStream},
};

use crate::common::TestFolder;

pub const PREFIX: &str = "10.77.0.0/24";

/// What the fake server says differently from its usual snapshot. Not in the snapshot are
/// `answer_after_ms`, and `state`, which is `approved` if it is missing.
pub type Changes = Arc<Mutex<Value>>;

/// The real server gives no lease below five minutes and never goes back. This one speaks
/// the same way, and knows a single device.
pub struct FakeServer {
    pub join: Join,
    pub changes: Changes,
    /// What devices have sent to introduce themselves.
    pub registrations: Arc<Mutex<Vec<String>>>,
}

pub async fn fake_server(seconds: u32, changes: Changes) -> Join {
    FakeServer::start(seconds, changes).await.join
}

impl FakeServer {
    pub async fn start(seconds: u32, changes: Changes) -> Self {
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
        let registrations = Arc::default();
        let (says, hears) = (Arc::clone(&changes), Arc::clone(&registrations));
        tokio::spawn(async move {
            loop {
                let (tcp, _) = listener.accept().await.unwrap();
                // Whoever cuts the line can end this at any point.
                if let Ok(stream) = acceptor.accept(tcp).await {
                    let changes = says.lock().unwrap().clone();
                    let _ = answer(stream, &key, seconds, changes, &hears).await;
                }
            }
        });
        Self {
            join,
            changes,
            registrations,
        }
    }

    /// From now on it says this.
    pub fn say(&self, changes: Value) {
        *self.changes.lock().unwrap() = changes;
    }

    /// Whether the last registration showed that the device has the secret in `key`.
    pub fn was_shown(&self, key: &SpaceKey, path_id: PeerId) -> bool {
        let registrations = self.registrations.lock().unwrap();
        let last: Registration = serde_json::from_str(registrations.last().unwrap()).unwrap();
        last.admission.is_some_and(|admission| {
            let secret = key.secret.expect("a key with a secret");
            secret.admits(&admission, key.join.server, path_id, last.tunnel_key)
        })
    }
}

async fn answer(
    mut stream: Stream,
    key: &Identity,
    lease_seconds: u32,
    mut changes: Value,
    registrations: &Mutex<Vec<String>>,
) -> io::Result<()> {
    let mut asked = Vec::new();
    let head = loop {
        if let Some(end) = asked.windows(4).position(|end| end == b"\r\n\r\n") {
            break end + 4;
        }
        if stream.read_buf(&mut asked).await? == 0 {
            return Ok(());
        }
    };
    let body = asked.split_off(head);
    let asked = String::from_utf8_lossy(&asked).to_lowercase();
    let (_, proof) = asked.split_once("meshnet ").unwrap();
    let proof: Vec<_> = proof.split('.').collect();
    let take = |changes: &mut Value, field| changes.as_object_mut()?.remove(field);
    let state = take(&mut changes, "state").unwrap_or(json!("approved"));
    let wait = take(&mut changes, "answer_after_ms").and_then(|wait| wait.as_u64());
    let (status, signature, document) = if asked.starts_with("post") {
        let registration = read_body(&mut stream, &asked, body).await?;
        registrations.lock().unwrap().push(registration);
        let registered = json!({"device": 1, "state": state});
        (200, "none".into(), registered.to_string().into_bytes())
    } else if state != "approved" {
        let refused = json!({"error": state, "message": "in other words"});
        (403, "none".into(), refused.to_string().into_bytes())
    } else {
        tokio::time::sleep(Duration::from_millis(wait.unwrap_or_default())).await;
        let mut snapshot = json!({
            "format": FORMAT, "generation": "9f3c5a0b7d21e846", "version": 1,
            "request": proof[2], "issued_at": 1, "lease_seconds": lease_seconds,
            "network": {"name": "home", "prefix": PREFIX},
            "device": {"id": 1, "name": "laptop", "path_id": proof[0],
                "address": "10.77.0.2", "publishes": []},
            "stun_server": null, "relay": null, "peers": [], "rules": []
        });
        for (field, value) in changes.as_object().into_iter().flatten() {
            match (snapshot[field].as_object_mut(), value) {
                // Such as only another address of the device.
                (Some(old), Value::Object(new)) => old.extend(new.clone()),
                _ => snapshot[field] = value.clone(),
            }
        }
        let snapshot: Snapshot = serde_json::from_value(snapshot).unwrap();
        let signed = snapshot.sign(key);
        (200, signed.signature.to_string(), signed.document)
    };
    let head = format!(
        "HTTP/1.1 {status} So\r\nconnection: close\r\nmeshnet-signature: {signature}\r\ncontent-length: {}\r\n\r\n",
        document.len()
    );
    stream
        .write_all(&[head.as_bytes(), &document].concat())
        .await?;
    stream.shutdown().await
}

async fn read_body(stream: &mut Stream, head: &str, mut body: Vec<u8>) -> io::Result<String> {
    let (_, length) = head.split_once("content-length: ").unwrap();
    let length: usize = length.lines().next().unwrap().parse().unwrap();
    while body.len() < length {
        if stream.read_buf(&mut body).await? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
    }
    Ok(String::from_utf8(body).unwrap())
}

/// The way to a server, which can be cut.
pub struct Line {
    pub join: Join,
    cut: Arc<AtomicBool>,
}

impl Line {
    pub async fn to(server: &Join) -> Self {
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

    pub fn cut(&self, cut: bool) {
        self.cut.store(cut, Relaxed);
    }
}
