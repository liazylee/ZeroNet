//! A small HTTP client, and a device that uses it the way the contract asks for. Shared by
//! the tests and `examples/device.rs`.

use std::{
    sync::LazyLock,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use http_body_util::{BodyExt, Full};
use hyper::{Request, body::Bytes, client::conn::http1, header::AUTHORIZATION};
use hyper_util::rt::TokioIo;
use meshnet_control_domain::{
    ErrorAnswer, Identity, Join, JoinSecret, Nonce, Position, PublicKey, Registration,
    RegistrationAnswer, SignedSnapshot, Snapshot,
    request::{self, Asked},
    snapshot::snapshot_target,
};
use meshnet_tls::{Connector, Stream};
use tokio::{net::TcpStream, task::JoinHandle};

pub type Error = Box<dyn std::error::Error + Send + Sync>;

#[derive(Debug, Clone)]
pub struct Answer {
    pub status: u16,
    pub signature: Option<String>,
    /// On the admin's page, the code of this answer.
    pub proof: Option<String>,
    pub body: Bytes,
}

impl Answer {
    /// The word for programs in an answer that is not a success.
    pub fn error(&self) -> Option<ErrorAnswer> {
        serde_json::from_slice(&self.body).ok()
    }
}

/// Ends the connection when the answer is no longer wanted.
struct Connection(JoinHandle<()>);

impl Drop for Connection {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Returns only once the server is known to be the right one.
pub async fn connect(server: &Join) -> Result<Stream, Error> {
    let tcp = TcpStream::connect(&server.address).await?;
    // Otherwise the system holds the request back until the server has confirmed the end of
    // the TLS handshake, and that takes 40 ms.
    tcp.set_nodelay(true)?;
    let connector = Connector::new(&server.tls);
    Ok(connector.connect(server.host(), tcp).await?)
}

/// One request on a connection of its own.
pub async fn send(
    server: &Join,
    method: &str,
    target: &str,
    authorization: &str,
    body: &str,
) -> Result<Answer, Error> {
    let stream = connect(server).await?;
    let (mut sender, connection) = http1::handshake(TokioIo::new(stream)).await?;
    let _connection = Connection(tokio::spawn(async {
        let _ = connection.await;
    }));
    let request = Request::builder()
        .method(method)
        .uri(target)
        .header("host", &server.address)
        .header(AUTHORIZATION, authorization)
        .body(Full::new(Bytes::from(body.to_owned())))?;
    let answer = sender.send_request(request).await?;
    let header = |name| match answer.headers().get(name) {
        Some(value) => value.to_str().map(|value| Some(value.to_owned())),
        None => Ok(None),
    };
    Ok(Answer {
        status: answer.status().as_u16(),
        signature: header("meshnet-signature")?,
        proof: header("meshnet-proof")?,
        body: answer.into_body().collect().await?.to_bytes(),
    })
}

/// Milliseconds since 1970. The clock is read once, and after that only the passing of time
/// is measured, as the server does it. A device may simply ask again when its clock was
/// corrected. But a test that prepares a request must be able to rely on its time, and the
/// clock of our lab is set back by half a second every few seconds.
pub fn now() -> u64 {
    static START: LazyLock<(Instant, Duration)> = LazyLock::new(|| {
        let clock = SystemTime::now().duration_since(UNIX_EPOCH);
        (Instant::now(), clock.expect("after 1970"))
    });
    (START.1 + START.0.elapsed()).as_millis() as u64
}

/// The device's side of the contract.
#[derive(Clone)]
pub struct Device {
    /// Known before the first contact, from the admin.
    pub server: Join,
    pub path: Identity,
    pub tunnel_key: PublicKey,
    /// What the server's clock shows more than ours. We use it for signing and never set
    /// a clock by it.
    pub clock_difference: i64,
}

/// What came back when asking for a snapshot.
#[derive(Debug)]
pub enum News {
    Snapshot(Box<Snapshot>, SignedSnapshot),
    Nothing,
    /// Not a member: the error word and the sentence.
    Refused(String, String),
}

impl Device {
    pub fn authorization(&self, method: &str, target: &str, body: &str) -> (Nonce, String) {
        let nonce = Nonce::random();
        let time = now().saturating_add_signed(self.clock_difference);
        let asked = Asked {
            method,
            target,
            body: body.as_bytes(),
        };
        let header = request::sign(&self.path, self.server.server, time, nonce, asked);
        (nonce, header)
    }

    /// Signs and sends. If the server finds our clock wrong, asks again with its time.
    pub async fn ask(
        &mut self,
        method: &str,
        target: &str,
        body: &str,
    ) -> Result<(Nonce, Answer), Error> {
        for _ in 0..3 {
            let (nonce, header) = self.authorization(method, target, body);
            let answer = send(&self.server, method, target, &header, body).await?;
            match answer.error().and_then(|error| error.server_time) {
                Some(server_time) => self.clock_difference = server_time as i64 - now() as i64,
                None => return Ok((nonce, answer)),
            }
        }
        Err("the server keeps refusing our clock".into())
    }

    pub async fn register(&mut self, name: &str) -> Result<RegistrationAnswer, Error> {
        self.register_with(name, None).await
    }

    /// Shows that this device has the secret of the space's key.
    pub async fn register_with(
        &mut self,
        name: &str,
        secret: Option<JoinSecret>,
    ) -> Result<RegistrationAnswer, Error> {
        let (server, path_id) = (self.server.server, self.path.id());
        let wish = Registration {
            name: name.parse()?,
            tunnel_key: self.tunnel_key,
            admission: secret.map(|secret| secret.admission(server, path_id, self.tunnel_key)),
        };
        let body = serde_json::to_string(&wish)?;
        let (_, answer) = self.ask("POST", "/v1/device/register", &body).await?;
        match answer.error() {
            Some(error) => Err(error.message.into()),
            None => Ok(serde_json::from_slice(&answer.body)?),
        }
    }

    /// Asks for something newer than `held`, and accepts nothing that is not proved.
    pub async fn news(&mut self, held: Option<Position>) -> Result<News, Error> {
        let (request, answer) = self.ask("GET", &snapshot_target(held), "").await?;
        match (answer.status, answer.error()) {
            (200, _) => {
                let signed = SignedSnapshot {
                    signature: answer.signature.ok_or("no signature")?.parse()?,
                    document: answer.body.to_vec(),
                };
                let snapshot =
                    signed.open_answer(self.server.server, self.path.id(), request, held)?;
                Ok(News::Snapshot(Box::new(snapshot), signed))
            }
            (204, _) => Ok(News::Nothing),
            (403, Some(error)) => Ok(News::Refused(error.error, error.message)),
            (status, error) => Err(format!("status {status}: {error:?}").into()),
        }
    }
}
