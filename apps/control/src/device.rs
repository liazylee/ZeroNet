//! What a device may ask: "let me in" and "what is new?"
//! The contract is `contracts/device-sync/README.md`.

use std::time::SystemTime;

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
    request::{self, Asked},
};
use serde::Deserialize;
use tokio::time::{Instant, timeout_at};

use crate::{
    guard::Stale,
    server::{Failure, Params, Shared, parse, read_body},
};

/// The server's signature over the exact bytes of the body.
const SIGNATURE: &str = "meshnet-signature";

pub(crate) fn routes() -> Router<Shared> {
    Router::new()
        .route("/v1/device/register", post(register))
        .route("/v1/device/snapshot", get(snapshot))
}

/// A request whose sender is proved. A handler can only learn who asks through this, so it
/// cannot forget to check.
struct Signed {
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
        let proof = request::verify(header.unwrap_or_default(), server.key.id(), asked)
            .map_err(|error| Failure::new(StatusCode::UNAUTHORIZED, "signature", error))?;
        let is_known = server
            .store(move |store| store.is_registered(proof.device))
            .await?;
        admit(server, &proof, is_known)?;
        Ok(Self {
            proof,
            is_known,
            body,
        })
    }
}

fn admit(server: &Shared, proof: &Proof, is_known: bool) -> Result<(), Failure> {
    let mut guard = server.guard();
    guard
        // Read only now: while we waited for the guard, others may have made it forget.
        .admit(proof, is_known, std::time::Instant::now())
        .map_err(|stale| match stale {
            Stale::Clock { use_time } => Failure::clock(use_time),
            Stale::Repeated => Failure::new(
                StatusCode::UNAUTHORIZED,
                "repeated",
                "this very request was here before. Each one needs a new nonce",
            ),
            Stale::TooMany => Failure::new(
                StatusCode::TOO_MANY_REQUESTS,
                "too_many_requests",
                "this device asks too often. Wait a minute",
            ),
        })
}

async fn register(
    State(server): State<Shared>,
    request: Signed,
) -> Result<Json<RegistrationAnswer>, Failure> {
    let wish = parse(&request.body)?;
    let path_id = request.proof.device;
    let device = server
        .store(move |store| store.register(path_id, &wish, SystemTime::now()))
        .await?;
    if !request.is_known {
        // It was a stranger a moment ago, so this request was not remembered yet.
        admit(&server, &request.proof, true)?;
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

/// Answers at once if the device has something else than the present version. Otherwise it
/// waits for a change, and says "nothing new" in the end.
async fn snapshot(
    State(server): State<Shared>,
    Params(After { after }): Params<After>,
    request: Signed,
) -> Result<Response, Failure> {
    let held: Option<Position> = after
        .map(|text| text.parse())
        .transpose()
        .map_err(Failure::bad_request)?;
    let deadline = Instant::now() + server.longest_wait;
    let Proof { device, nonce, .. } = request.proof;
    let mut version = server.version.subscribe();
    loop {
        // Every time anew: the device may have been removed while it waited.
        let snapshot = server
            .store(move |store| store.snapshot(device, nonce, SystemTime::now()))
            .await?;
        if held != Some(snapshot.position()) {
            let signed = snapshot.sign(&server.key);
            let headers = [
                (CONTENT_TYPE.as_str(), "application/json".to_owned()),
                (SIGNATURE, signed.signature.to_string()),
            ];
            return Ok((headers, signed.document).into_response());
        }
        // Not "wake me at the next change": one could have come since we looked. This compares
        // first, so it returns at once if we are already behind.
        let news = version.wait_for(|version| *version != snapshot.version);
        if !matches!(timeout_at(deadline, news).await, Ok(Ok(_))) {
            return Ok(StatusCode::NO_CONTENT.into_response());
        }
    }
}
