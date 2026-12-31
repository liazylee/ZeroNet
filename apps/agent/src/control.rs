//! Signing in, previewing a grant, and keeping a managed connection current.

mod managed;

use std::{
    ffi::OsStr,
    fmt,
    io::{self, Write},
    path::Path,
    process::ExitCode,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use http_body_util::{BodyExt, Full};
use hyper::{
    Request, Response, StatusCode,
    body::{Body, Bytes},
    client::conn::http1,
    header::{AUTHORIZATION, CONTENT_TYPE, HOST},
};
use hyper_util::rt::TokioIo;
use meshnet_agent::keygen::{self, PATH_KEY_FILE, TUNNEL_KEY_FILE};
use meshnet_control_domain::{
    ClientTls, DeviceId, DeviceName, DeviceState, ErrorAnswer, Fingerprint, Identity, Join, Nonce,
    Position, Registration, RegistrationAnswer, SignedSnapshot, Snapshot, SnapshotError,
    request::{self, Asked},
    snapshot::snapshot_target,
};
use meshnet_engine::Keys;
use meshnet_telemetry::printable;
use meshnet_tls::Connector;
use tokio::{
    net::TcpStream,
    runtime,
    task::JoinSet,
    time::{sleep, timeout},
};

type Error = Box<dyn std::error::Error + Send + Sync>;

/// The server says no: this device is no member, or its keys do not fit together. Every other
/// failed question can have passing causes, and then the lease decides how long the last
/// answer holds.
#[derive(Debug)]
struct Refused(String);

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

const PATIENCE: Duration = Duration::from_secs(30);
const SMALL_ANSWER: usize = 16 * 1024;
const MAX_SNAPSHOT: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Mode {
    Preview,
    Card,
    Probe,
}

pub(super) fn join(
    folder: &Path,
    line: &OsStr,
    name: &OsStr,
    mode: Mode,
) -> Result<ExitCode, Error> {
    let server: Join = line.to_str().ok_or("invalid join line")?.parse()?;
    if server.tls == ClientTls::None {
        return Err("join requires an https:// line from the control server".into());
    }
    let name: DeviceName = name.to_str().ok_or("invalid device name")?.parse()?;
    let files = [folder.join(TUNNEL_KEY_FILE), folder.join(PATH_KEY_FILE)];
    let [tunnel, path] = files.clone();
    // Somebody who connects for the first time should need one command, not two.
    if mode != Mode::Preview && !tunnel.exists() && !path.exists() {
        keygen::keygen(folder)?;
        super::say_where_keys_are(folder);
    }
    let keys = Keys::from_files(tunnel, path)?;
    super::warn_exposed(keygen::exposed(files));
    let wish = Registration {
        name,
        tunnel_key: keys.tunnel.public_key(),
        admission: None,
    };
    let fingerprint = Fingerprint::of(keys.path.id(), wish.tunnel_key);
    let client = Client {
        server,
        path: keys.path,
    };
    let runtime = runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let result = runtime.block_on(async {
        let mut said = String::new();
        let (device, first) = loop {
            let news = match client.sign_in(&wish).await {
                Ok((device, Some(first))) => break (device, first),
                Ok((device, None)) if mode == Mode::Preview => {
                    writeln!(
                        io::stdout().lock(),
                        "device fingerprint: {fingerprint}\n{device} is pending. Compare the fingerprint with the admin and repeat after approval."
                    )?;
                    return Ok(ExitCode::from(3));
                }
                Ok((device, None)) => format!(
                    "device fingerprint: {fingerprint}\n{device} is pending. Compare the fingerprint with the admin. Waiting for approval"
                ),
                Err(error) if mode == Mode::Preview || error.is::<Refused>() => return Err(error),
                // After a start of the computer, the network may take a while.
                Err(error) => format!("cannot sign in yet, trying again: {}", printable(&error.to_string())),
            };
            if news != said {
                writeln!(io::stdout().lock(), "{news}")?;
                said = news;
            }
            sleep(managed::ASK_EVERY).await;
        };
        writeln!(io::stdout().lock(), "device fingerprint: {fingerprint}\n{device} is approved")?;
        if mode == Mode::Preview {
            writeln!(io::stdout().lock(), "{}", preview(&first.snapshot))?;
        } else {
            managed::connect(&client, keys.tunnel, first, mode).await?;
        }
        Ok(ExitCode::SUCCESS)
    });
    // A name lookup may continue long after we have given up.
    runtime.shutdown_background();
    result
}

fn preview(snapshot: &Snapshot) -> String {
    format!(
        "verified snapshot {} (preview only, not applied)\n\
         {} {} in {} {}, peers: {}, rules: {}, published networks: {}, lease: {} seconds",
        snapshot.position(),
        snapshot.device.name,
        snapshot.device.address,
        snapshot.network.name,
        snapshot.network.prefix,
        snapshot.peers.len(),
        snapshot.rules.len(),
        snapshot.device.publishes.len(),
        snapshot.lease_seconds
    )
}

/// A proxy in front of the server can answer 403 for reasons of its own. So the server's own
/// word must be there too, or a guard against robots could end every agent at once.
fn refuses(status: StatusCode, word: &str) -> bool {
    match status {
        StatusCode::FORBIDDEN => {
            matches!(word, "not_registered" | "pending" | "rejected" | "removed")
        }
        StatusCode::CONFLICT => word == "other_tunnel_key",
        _ => false,
    }
}

struct Grant {
    snapshot: Snapshot,
    expires: Duration,
}

struct Client {
    server: Join,
    path: Identity,
}

impl Client {
    /// The device's number, and what it may do if it is a member already.
    async fn sign_in(&self, wish: &Registration) -> Result<(DeviceId, Option<Grant>), Error> {
        let RegistrationAnswer { device, state } =
            timeout(PATIENCE, self.register(wish))
                .await
                .map_err(|_| "the control server took too long")??;
        match state {
            DeviceState::Pending => Ok((device, None)),
            DeviceState::Approved => Ok((device, Some(self.snapshot(device, None).await?))),
            DeviceState::Rejected | DeviceState::Removed => {
                Err(Refused(format!("{device} is {state}")).into())
            }
        }
    }

    async fn register(&self, wish: &Registration) -> Result<RegistrationAnswer, Error> {
        // Even a member registers again. A snapshot identifies only the path key.
        // Registration also checks that the tunnel key is still the same.
        let (_, answer) = self
            .ask(
                Asked {
                    method: "POST",
                    target: "/v1/device/register",
                    body: &serde_json::to_vec(wish)?,
                },
                SMALL_ANSWER,
            )
            .await?;
        serde_json::from_slice(answer.body()).map_err(|_| "invalid registration answer".into())
    }

    async fn snapshot(&self, device: DeviceId, held: Option<Position>) -> Result<Grant, Error> {
        // Count from before the first attempt, also when the server corrects our clock.
        let started = managed::now();
        let (nonce, answer) = timeout(
            PATIENCE,
            self.ask(
                Asked {
                    method: "GET",
                    target: &snapshot_target(None),
                    body: &[],
                },
                MAX_SNAPSHOT,
            ),
        )
        .await
        .map_err(|_| "the control server took too long")??;
        let snapshot = self.verify(nonce, answer, held)?;
        if snapshot.device.id != device {
            return Err("registration and snapshot disagree about the device number".into());
        }
        let expires = started + Duration::from_secs(snapshot.lease_seconds.into());
        if managed::now() >= expires {
            return Err("snapshot lease already ended".into());
        }
        Ok(Grant { snapshot, expires })
    }

    fn verify(
        &self,
        nonce: Nonce,
        answer: Response<Vec<u8>>,
        held: Option<Position>,
    ) -> Result<Snapshot, Error> {
        let (head, document) = answer.into_parts();
        let mut signatures = head.headers.get_all("meshnet-signature").iter();
        let (Some(signature), None) = (signatures.next(), signatures.next()) else {
            return Err("expected exactly one snapshot signature".into());
        };
        let signed = SignedSnapshot {
            signature: signature.to_str()?.parse()?,
            document,
        };
        match signed.open_answer(self.server.server, self.path.id(), nonce, held) {
            Ok(snapshot) => Ok(snapshot),
            // A parser error can quote arbitrary parts of the document.
            Err(SnapshotError::Malformed(_)) => Err("malformed snapshot".into()),
            Err(error) => Err(error.into()),
        }
    }

    async fn ask(
        &self,
        asked: Asked<'_>,
        limit: usize,
    ) -> Result<(Nonce, Response<Vec<u8>>), Error> {
        let mut time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let mut retried = false;
        loop {
            let nonce = Nonce::random();
            let header = request::sign(&self.path, self.server.server, time, nonce, asked);
            let answer = self.send(asked, header, limit).await?;
            let status = answer.status();
            if status == StatusCode::OK {
                return Ok((nonce, answer));
            }
            let problem = serde_json::from_slice::<ErrorAnswer>(answer.body()).ok();
            if !retried
                && status == StatusCode::UNAUTHORIZED
                && let Some(error) = &problem
                && error.error == "clock"
                && let Some(server_time) = error.server_time
            {
                // Only for the next signature. Never set a clock by an unsigned answer.
                time = server_time;
                retried = true;
                continue;
            }
            // Only a short error word can reach the terminal, never the server's message.
            let word = problem
                .as_ref()
                .map(|p| p.error.as_str())
                .filter(|word| {
                    (1..=64).contains(&word.len())
                        && word.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
                })
                .unwrap_or("unexpected_response");
            let message = format!("{} returned HTTP {status} ({word})", asked.target);
            return Err(if refuses(status, word) {
                Refused(message).into()
            } else {
                message.into()
            });
        }
    }

    async fn send(
        &self,
        asked: Asked<'_>,
        header: String,
        limit: usize,
    ) -> Result<Response<Vec<u8>>, Error> {
        let tcp = TcpStream::connect(&self.server.address).await?;
        tcp.set_nodelay(true)?;
        let stream = Connector::new(&self.server.tls)
            .connect(self.server.host(), tcp)
            .await?;
        let (mut sender, connection) = http1::Builder::new()
            .max_buf_size(SMALL_ANSWER)
            .handshake(TokioIo::new(stream))
            .await?;
        // Dropping the set also closes a stalled connection on cancellation.
        let mut driver = JoinSet::new();
        driver.spawn(connection);
        let request = Request::builder()
            .method(asked.method)
            .uri(asked.target)
            .header(HOST, &self.server.address)
            .header(AUTHORIZATION, header)
            .header(CONTENT_TYPE, "application/json")
            .body(Full::new(Bytes::copy_from_slice(asked.body)))?;
        let (head, mut body) = sender.send_request(request).await?.into_parts();
        let limit = if head.status == StatusCode::OK {
            limit
        } else {
            SMALL_ANSWER
        };
        if body.size_hint().lower() > limit as u64 {
            return Err("control server answer too large".into());
        }
        let mut bytes = Vec::new();
        while let Some(frame) = body.frame().await {
            let data = frame?.into_data().map_err(|_| "unexpected HTTP trailers")?;
            if data.len() > limit - bytes.len() {
                return Err("control server answer too large".into());
            }
            bytes.extend_from_slice(&data);
        }
        Ok(Response::from_parts(head, bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_servers_own_words_end_a_membership() {
        assert!(refuses(StatusCode::FORBIDDEN, "removed"));
        assert!(refuses(StatusCode::CONFLICT, "other_tunnel_key"));
        // Such as the page of a proxy that takes us for a robot.
        assert!(!refuses(StatusCode::FORBIDDEN, "unexpected_response"));
        assert!(!refuses(StatusCode::BAD_GATEWAY, "removed"));
    }
}
