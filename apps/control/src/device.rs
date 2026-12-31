//! What a device may ask: "let me in" and "what is new?"
//! The contract is `contracts/device-sync/README.md`.

use std::{
    fmt::Display,
    sync::Arc,
    time::{Duration, SystemTime},
};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{FromRequest, Request, State},
    http::{
        StatusCode,
        header::{AUTHORIZATION, CONTENT_TYPE},
    },
    response::{IntoResponse, Response},
    routing::{get, post},
};
use meshnet_control_domain::{
    Position, Proof, RegistrationAnswer,
    request::{self, Asked, RequestError},
};
use meshnet_storage::Store;
use serde::Deserialize;
use tokio::time::{sleep, timeout};

use crate::{
    guard::{AHEAD, BEHIND, MOST_REQUESTS},
    server::{Failure, Network, Params, Shared, parse, read_body},
};

/// The server's signature over the exact bytes of the body.
const SIGNATURE: &str = "meshnet-signature";

/// How long news are held back, counted from the moment they were noticed. Many changes
/// often come together. Without this, each would cost every device an answer and a new
/// question, and soon the guard would find that they ask too often.
const GATHER: Duration = Duration::from_millis(500);

// So a device that follows the network stays far below that limit, whatever the admin does.
const _: () = assert!((BEHIND + AHEAD) / (GATHER.as_millis() as u64) < MOST_REQUESTS as u64);

pub(crate) fn routes() -> Router<Shared> {
    Router::new()
        .route("/v1/device/register", post(register))
        .route("/v1/device/snapshot", get(snapshot))
}

/// A request whose sender is proved. A handler can only learn who asks through this, so it
/// cannot forget to check.
struct Signed {
    /// The one whose key the sender signed for.
    network: Arc<Network>,
    proof: Proof,
    /// Whether the device was registered before this request.
    is_known: bool,
    body: Bytes,
}

impl FromRequest<Shared> for Signed {
    type Rejection = Failure;

    async fn from_request(request: Request, server: &Shared) -> Result<Self, Failure> {
        let method = request.method().clone();
        let uri = request.uri().clone();
        let header = request.headers().get(AUTHORIZATION).cloned();
        let body = read_body(request, server).await?;

        let asked = Asked {
            method: method.as_str(),
            target: uri.path_and_query().map_or("/", |target| target.as_str()),
            body: &body,
        };
        let header = header.as_ref().and_then(|header| header.to_str().ok());
        let (network, proof) =
            find(server, header.unwrap_or_default(), asked).map_err(unknown_key)?;
        let is_known = network
            .store(move |store| store.is_registered(proof.device))
            .await
            .map_err(for_device)?;
        admit(server, &proof, is_known)?;
        if is_known {
            network.saw(proof.device);
        }
        Ok(Self {
            network,
            proof,
            is_known,
            body,
        })
    }
}

fn unknown_key(why: impl Display) -> Failure {
    Failure::new(StatusCode::UNAUTHORIZED, "signature", why)
}

/// If the network was deleted since the signature was checked, the device hears what it will hear
/// from now on: nobody here has the key that it signed for.
fn for_device(failure: Failure) -> Failure {
    if failure.is_gone() {
        unknown_key(RequestError::BadSignature)
    } else {
        failure
    }
}

/// A device does not name its network, but signs for the key in its join line.
fn find(
    server: &Shared,
    header: &str,
    asked: Asked<'_>,
) -> Result<(Arc<Network>, Proof), RequestError> {
    let mut result = Err(RequestError::Malformed);
    for network in server.networks() {
        result = request::verify(header, network.key.id(), asked).map(|proof| (network, proof));
        if !matches!(result, Err(RequestError::BadSignature)) {
            break;
        }
    }
    result
}

fn admit(server: &Shared, proof: &Proof, is_known: bool) -> Result<(), Failure> {
    // Read only now: while we waited for the guard, others may have made it forget.
    let mut guard = server.guard();
    Ok(guard.admit(proof, is_known, std::time::Instant::now())?)
}

async fn register(
    State(server): State<Shared>,
    request: Signed,
) -> Result<Json<RegistrationAnswer>, Failure> {
    let wish = parse(&request.body)?;
    let path_id = request.proof.device;
    let network = &request.network;
    let device = network
        .store(move |store| store.register(path_id, &wish, SystemTime::now()))
        .await
        .map_err(for_device)?;
    if !request.is_known {
        // It was a stranger a moment ago, so this request was not remembered yet.
        admit(&server, &request.proof, true)?;
        network.saw(path_id);
    }
    Ok(Json(RegistrationAnswer {
        device: device.id,
        state: device.state,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct After {
    after: Option<String>,
}

/// A device that has nothing gets the present state at once. Otherwise the answer comes when
/// there is something else than what it has, or "nothing new" after a while.
async fn snapshot(
    State(server): State<Shared>,
    Params(After { after }): Params<After>,
    request: Signed,
) -> Result<Response, Failure> {
    let held: Option<Position> = after
        .map(|text| text.parse())
        .transpose()
        .map_err(Failure::bad_request)?;
    let Proof { device, nonce, .. } = request.proof;
    // Reads anew each time: the device may have been removed while it waited.
    let network = &request.network;
    let look = async || {
        let work = move |store: &mut Store| store.snapshot(device, nonce, SystemTime::now());
        network.store(work).await.map_err(for_device)
    };
    let mut snapshot = look().await?;

    if let Some(held) = held {
        let here = snapshot.position();
        if held.generation == here.generation && held.version > here.version {
            return Err(network.went_back(&snapshot.device, held.version, here.version));
        }
        if held == here {
            let mut version = network.version.subscribe();
            // Not "wake me at the next change": one could have come since we looked. This
            // compares first, so it returns at once if we are already behind.
            let news = version.wait_for(|version| *version != held.version);
            if !matches!(timeout(server.limits.question, news).await, Ok(Ok(_))) {
                return Ok(StatusCode::NO_CONTENT.into_response());
            }
        }
        // Never prolonged, however much still happens.
        sleep(GATHER).await;
        snapshot = look().await?;
    }

    let signed = snapshot.sign(&network.key);
    let headers = [
        (CONTENT_TYPE.as_str(), "application/json".to_owned()),
        (SIGNATURE, signed.signature.to_string()),
    ];
    Ok((headers, signed.document).into_response())
}
