//! What the admin may do. The contract is `contracts/admin-api/README.md`.

use std::{
    collections::BTreeMap,
    net::Ipv4Addr,
    sync::Arc,
    time::{Instant, SystemTime},
};

use axum::{
    Json, Router,
    body::to_bytes,
    extract::{Request, State},
    http::{StatusCode, header::AUTHORIZATION},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{delete, get, patch, post},
};
use meshnet_control_domain::{
    Destination, DeviceId, DeviceState, PeerId, Prefix, Proof, request::Asked, snapshot::Relay,
    text,
};
use meshnet_storage::{AuditEntry, Device, Published, Rule};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    seal,
    server::{Body, Failure, Id, Network, Params, Shared, Within, read_body},
};

/// Makes a leaked token easy to recognise, for people and for programs that look for them.
const TOKEN_PREFIX: &str = "meshnet-admin-";
const AUDIT_PAGE: u32 = 100;

/// Whoever knows this text is the admin. The server keeps only its hash, so it is shown
/// once and cannot be looked up again.
pub struct AdminToken(String);

impl AdminToken {
    pub fn generate() -> Self {
        let mut secret = [0; 32];
        getrandom::fill(&mut secret).expect("the operating system must provide random bytes");
        let digits: String = secret.iter().map(|byte| format!("{byte:02x}")).collect();
        Self(format!("{TOKEN_PREFIX}{digits}"))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }

    pub fn hash(&self) -> [u8; 32] {
        hash(&self.0)
    }
}

/// A fast hash is right here. Slow ones protect passwords that people invent; 256 random
/// bits cannot be guessed at any speed.
fn hash(token: &str) -> [u8; 32] {
    Sha256::digest(token).into()
}

/// For whoever comes through TLS and sends the token.
pub(crate) fn for_token(server: &Shared) -> Router<Shared> {
    // Around all routes, so that a new one cannot forget it.
    routes().route_layer(middleware::from_fn_with_state(server.clone(), only_token))
}

/// For the web page, which has no TLS. The token itself is not accepted there, so that nobody
/// gets used to sending it.
pub(crate) fn for_page(server: &Shared) -> Router<Shared> {
    routes().route_layer(middleware::from_fn_with_state(server.clone(), only_signed))
}

/// Nobody may use this alone: it asks nobody who they are.
fn routes() -> Router<Shared> {
    let of_a_network = Router::new()
        .route("/status", get(status))
        .route("/devices", get(devices))
        .route("/devices/{id}", patch(rename).delete(remove))
        .route("/devices/{id}/approve", post(approve))
        .route("/devices/{id}/reject", post(reject))
        .route("/published", get(published).post(publish))
        .route("/published/{id}", delete(withdraw))
        .route("/rules", get(rules).post(add_rule))
        .route("/rules/{id}", delete(remove_rule))
        .route("/audit", get(audit));
    Router::new()
        .route("/v1/admin/networks", get(networks).post(add_network))
        .nest("/v1/admin/networks/{network}", of_a_network.clone())
        // Without a name: the first one.
        .nest("/v1/admin", of_a_network)
}

/// Read each time: a command on the server can replace the token while we run.
async fn token_hash(server: &Shared) -> Result<[u8; 32], Failure> {
    let first = server.first();
    first.store(|store| store.admin_token_hash()).await
}

fn authorization(request: &Request) -> Option<&str> {
    request.headers().get(AUTHORIZATION)?.to_str().ok()
}

fn not_admin(how: &str) -> Failure {
    Failure::new(StatusCode::UNAUTHORIZED, "not_admin", how)
}

async fn only_token(
    State(server): State<Shared>,
    request: Request,
    next: Next,
) -> Result<Response, Failure> {
    let presented = authorization(&request)
        .and_then(|header| header.strip_prefix("Bearer "))
        .map(hash);
    let expected = token_hash(&server).await?;
    // An ordinary comparison is good enough. How long it takes says something about a hash,
    // and from a hash nobody gets back to the token.
    if presented != Some(expected) {
        return Err(not_admin(
            "send the admin token as: authorization: Bearer meshnet-admin-...",
        ));
    }
    Ok(next.run(request).await)
}

/// Checks the code of the request, and gives the answer one too, also if it is a refusal.
async fn only_signed(
    State(server): State<Shared>,
    request: Request,
    next: Next,
) -> Result<Response, Failure> {
    let hash = token_hash(&server).await?;
    let header = authorization(&request).unwrap_or_default().to_owned();
    let answer = open_sealed(&server, &hash, &header, request, next).await;
    let Some(nonce) = seal::nonce(&header) else {
        return Ok(answer.into_response());
    };
    let (mut parts, body) = answer.into_response().into_parts();
    let body = to_bytes(body, usize::MAX)
        .await
        .map_err(|error| Failure::internal(&error))?;
    let proof = seal::proof(&hash, nonce, parts.status.as_u16(), &body);
    let proof = proof.parse().expect("hexadecimal digits");
    parts.headers.insert(seal::PROOF, proof);
    Ok(Response::from_parts(parts, body.into()))
}

async fn open_sealed(
    server: &Shared,
    hash: &[u8; 32],
    header: &str,
    request: Request,
    next: Next,
) -> Result<Response, Failure> {
    let (parts, body) = request.into_parts();
    let body = read_body(Request::from_parts(parts.clone(), body), server).await?;
    let asked = Asked {
        method: parts.method.as_str(),
        target: parts.uri.path_and_query().map_or("/", |all| all.as_str()),
        body: &body,
    };
    let (time, nonce) = seal::verify(hash, header, asked).ok_or_else(|| {
        not_admin("this page wants signed requests, and never the token itself. See the contract")
    })?;
    let proof = Proof {
        // There is one admin, who is no device.
        device: PeerId([0; PeerId::LEN]),
        time,
        nonce,
    };
    server.admin_guard().admit(&proof, true, Instant::now())?;
    Ok(next.run(Request::from_parts(parts, body.into())).await)
}

#[derive(Serialize)]
struct StatusAnswer {
    network: String,
    prefix: String,
    /// The line that a device needs before its first contact.
    join: String,
    /// Devices need this to recognise the server.
    server_key: String,
    generation: String,
    version: u64,
    devices: BTreeMap<&'static str, u64>,
    rules: u64,
    /// Networks behind gateways.
    published: u64,
    resting_addresses: u64,
    lease_seconds: u32,
    stun_server: Option<String>,
    relay: Option<Relay>,
    /// Members with a newer version than this server knows. If there are any, an old backup
    /// was put back and `restored` was forgotten.
    devices_ahead: Vec<u64>,
}

async fn status(
    State(server): State<Shared>,
    Within(network): Within,
) -> Result<Json<StatusAnswer>, Failure> {
    describe(&server, &network).await.map(Json)
}

async fn describe(server: &Shared, network: &Arc<Network>) -> Result<StatusAnswer, Failure> {
    let overview = network
        .store(|store| store.overview(SystemTime::now()))
        .await?;
    Ok(StatusAnswer {
        network: overview.name.to_string(),
        prefix: overview.prefix.to_string(),
        join: server.join(network).to_string(),
        server_key: network.key.id().to_string(),
        generation: overview.position.generation.to_string(),
        version: overview.position.version,
        devices: overview
            .devices
            .map(|(state, number)| (state.name(), number))
            .into(),
        rules: overview.rules,
        published: overview.published,
        resting_addresses: overview.resting_addresses,
        lease_seconds: overview.settings.lease_seconds,
        stun_server: overview.settings.stun_server.map(|a| a.to_string()),
        relay: overview.settings.relay,
        devices_ahead: network.devices_ahead(),
    })
}

#[derive(Serialize)]
struct Networks {
    networks: Vec<StatusAnswer>,
    /// Why others are missing, in words for the admin.
    left_out: Vec<String>,
}

async fn networks(State(server): State<Shared>) -> Result<Json<Networks>, Failure> {
    let mut networks = Vec::new();
    for network in server.networks() {
        networks.push(describe(&server, &network).await?);
    }
    let left_out = server.left_out.clone();
    Ok(Json(Networks { networks, left_out }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewNetwork {
    name: String,
    prefix: String,
}

async fn add_network(
    State(server): State<Shared>,
    Body(NewNetwork { name, prefix }): Body<NewNetwork>,
) -> Result<Response, Failure> {
    let name = name.parse().map_err(Failure::bad_request)?;
    let prefix = prefix.parse().map_err(Failure::bad_request)?;
    let network = server.add(name, prefix).await?;
    Ok(added(true, describe(&server, &network).await?))
}

#[derive(Serialize)]
struct DeviceAnswer {
    id: u64,
    name: String,
    state: &'static str,
    address: Option<Ipv4Addr>,
    fingerprint: String,
    path_id: String,
    tunnel_key: String,
    registered_at: u64,
    /// `null` if it has not asked since the server started.
    seconds_since_asked: Option<u64>,
}

impl DeviceAnswer {
    fn new(network: &Network, device: Device) -> Self {
        let silence = network.silence(device.path_id);
        Self {
            seconds_since_asked: silence.map(|silence| silence.as_secs()),
            id: device.id.0,
            state: device.state.name(),
            address: device.address,
            fingerprint: device.fingerprint().to_string(),
            path_id: device.path_id.to_string(),
            tunnel_key: device.tunnel_key.to_string(),
            registered_at: device.registered_at,
            name: device.name.to_string(),
        }
    }
}

#[derive(Serialize)]
struct Devices {
    devices: Vec<DeviceAnswer>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Which {
    state: Option<String>,
}

async fn devices(
    Within(network): Within,
    Params(Which { state }): Params<Which>,
) -> Result<Json<Devices>, Failure> {
    let state: Option<DeviceState> = state
        .map(|text| text.parse())
        .transpose()
        .map_err(Failure::bad_request)?;
    let devices = network.store(move |store| store.devices(state)).await?;
    Ok(Json(Devices {
        devices: devices
            .into_iter()
            .map(|device| DeviceAnswer::new(&network, device))
            .collect(),
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Approval {
    /// What the device shows on its own screen.
    fingerprint: String,
}

async fn approve(
    Within(network): Within,
    Id(id): Id,
    Body(Approval { fingerprint }): Body<Approval>,
) -> Result<Json<DeviceAnswer>, Failure> {
    let fingerprint = fingerprint.parse().map_err(Failure::bad_request)?;
    let device = network
        .store(move |store| store.approve(DeviceId(id), fingerprint, SystemTime::now()))
        .await?;
    Ok(Json(DeviceAnswer::new(&network, device)))
}

async fn reject(Within(network): Within, Id(id): Id) -> Result<Json<DeviceAnswer>, Failure> {
    let device = network
        .store(move |store| store.reject(DeviceId(id), SystemTime::now()))
        .await?;
    Ok(Json(DeviceAnswer::new(&network, device)))
}

async fn remove(Within(network): Within, Id(id): Id) -> Result<Json<DeviceAnswer>, Failure> {
    let device = network
        .store(move |store| store.remove(DeviceId(id), SystemTime::now()))
        .await?;
    Ok(Json(DeviceAnswer::new(&network, device)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewName {
    name: String,
}

async fn rename(
    Within(network): Within,
    Id(id): Id,
    Body(NewName { name }): Body<NewName>,
) -> Result<Json<DeviceAnswer>, Failure> {
    let name = name.parse().map_err(Failure::bad_request)?;
    let device = network
        .store(move |store| store.rename(DeviceId(id), &name, SystemTime::now()))
        .await?;
    Ok(Json(DeviceAnswer::new(&network, device)))
}

#[derive(Serialize)]
struct PublishedAnswer {
    id: u64,
    gateway: u64,
    #[serde(with = "text")]
    prefix: Prefix,
}

impl From<Published> for PublishedAnswer {
    fn from(published: Published) -> Self {
        Self {
            id: published.id,
            gateway: published.gateway.0,
            prefix: published.prefix,
        }
    }
}

#[derive(Serialize)]
struct AllPublished {
    published: Vec<PublishedAnswer>,
}

async fn published(Within(network): Within) -> Result<Json<AllPublished>, Failure> {
    let published = network.store(|store| store.published()).await?;
    Ok(Json(AllPublished {
        published: published.into_iter().map(PublishedAnswer::from).collect(),
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewPublished {
    gateway: u64,
    /// As text, so that a mistake is explained in our own words.
    prefix: String,
}

async fn publish(
    Within(network): Within,
    Body(new): Body<NewPublished>,
) -> Result<Response, Failure> {
    let prefix = Prefix::of_machines(&new.prefix).map_err(Failure::bad_request)?;
    let (published, is_new) = network
        .store(move |store| store.publish(DeviceId(new.gateway), prefix, SystemTime::now()))
        .await?;
    Ok(added(is_new, PublishedAnswer::from(published)))
}

#[derive(Serialize)]
struct Withdrawn {
    #[serde(flatten)]
    published: PublishedAnswer,
    /// They went with it. Whoever publishes the network again, elsewhere or wider, may want
    /// to add them again.
    rules: Vec<RuleAnswer>,
}

async fn withdraw(Within(network): Within, Id(id): Id) -> Result<Json<Withdrawn>, Failure> {
    let (published, rules) = network
        .store(move |store| store.withdraw(id, SystemTime::now()))
        .await?;
    Ok(Json(Withdrawn {
        published: published.into(),
        rules: rules.into_iter().map(RuleAnswer::from).collect(),
    }))
}

/// 201 for something new, 200 for what was there already.
fn added(is_new: bool, answer: impl Serialize) -> Response {
    let status = if is_new {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    (status, Json(answer)).into_response()
}

#[derive(Serialize)]
struct RuleAnswer {
    id: u64,
    source: u64,
    #[serde(with = "text::destination")]
    destination: Destination,
    service: String,
}

impl From<Rule> for RuleAnswer {
    fn from(rule: Rule) -> Self {
        Self {
            id: rule.id,
            source: rule.source.0,
            destination: rule.destination,
            service: rule.service.to_string(),
        }
    }
}

#[derive(Serialize)]
struct Rules {
    rules: Vec<RuleAnswer>,
}

async fn rules(Within(network): Within) -> Result<Json<Rules>, Failure> {
    let rules = network.store(|store| store.rules()).await?;
    Ok(Json(Rules {
        rules: rules.into_iter().map(RuleAnswer::from).collect(),
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewRule {
    source: u64,
    #[serde(with = "text::destination")]
    destination: Destination,
    service: String,
}

async fn add_rule(Within(network): Within, Body(new): Body<NewRule>) -> Result<Response, Failure> {
    let service = new.service.parse().map_err(Failure::bad_request)?;
    let (source, destination) = (DeviceId(new.source), new.destination);
    let (rule, is_new) = network
        .store(move |store| store.add_rule(source, destination, service, SystemTime::now()))
        .await?;
    Ok(added(is_new, RuleAnswer::from(rule)))
}

async fn remove_rule(Within(network): Within, Id(id): Id) -> Result<StatusCode, Failure> {
    network
        .store(move |store| store.remove_rule(id, SystemTime::now()))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
struct AuditAnswer {
    id: u64,
    at: u64,
    actor: String,
    action: String,
    detail: String,
    version: u64,
}

#[derive(Serialize)]
struct Audit {
    entries: Vec<AuditAnswer>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    before: Option<u64>,
}

async fn audit(
    Within(network): Within,
    Params(Page { before }): Params<Page>,
) -> Result<Json<Audit>, Failure> {
    let entries = network
        .store(move |store| store.audit(before, AUDIT_PAGE))
        .await?;
    let answer = |entry: AuditEntry| AuditAnswer {
        id: entry.id,
        at: entry.at,
        actor: entry.actor,
        action: entry.action,
        detail: entry.detail,
        version: entry.version,
    };
    Ok(Json(Audit {
        entries: entries.into_iter().map(answer).collect(),
    }))
}
