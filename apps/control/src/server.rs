//! Joins the web server to the databases.

use std::{
    collections::{BTreeSet, HashMap},
    fmt::Display,
    sync::{Arc, LazyLock, Mutex, PoisonError, RwLock},
    time::{Duration, Instant, SystemTime},
};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, FromRequest, FromRequestParts, Query, RawPathParams, Request},
    http::{StatusCode, request::Parts},
    response::{IntoResponse, Response},
};
use meshnet_control_domain::{
    DeviceId, DeviceName, ErrorAnswer, Identity, Join, PeerId, Prefix, snapshot::Device,
};
use meshnet_storage::{self as storage, Refusal, Store};
use meshnet_telemetry::Lines;
use meshnet_tls::Acceptor;
use serde::de::DeserializeOwned;
use tokio::{
    net::TcpListener,
    sync::{Mutex as AsyncMutex, watch},
    task::spawn_blocking,
    time::timeout,
};

use crate::{
    admin,
    connections::{self, Limits},
    device,
    folder::{Entrance, LockedFolder, LockedStore, check_prefix},
    guard::{Guard, MOST_REQUESTS, Stale},
    page,
};

/// Nothing that we expect is nearly this long.
const LARGEST_BODY: usize = 16 * 1024;

/// A stranger's request is compared with the key of each network, so there must be an end.
const MOST_NETWORKS: usize = 32;

/// The admin's page is for one or two people.
const ADMIN_CONNECTIONS: usize = 64;

/// In about a minute. One click can make a rule for each pair of devices.
const MOST_ADMIN_REQUESTS: usize = 10_000;

pub type Shared = Arc<Server>;

pub struct Server {
    folder: LockedFolder,
    /// The first one is always there, and knows who the admin is. None is ever taken away.
    networks: RwLock<Vec<Arc<Network>>>,
    /// Why others are missing.
    pub(crate) left_out: Vec<String>,
    /// Held while a network is made.
    adding: AsyncMutex<()>,
    /// Says that any network has changed, or that there is a new one.
    pub(crate) changes: watch::Sender<()>,
    pub(crate) guard: Mutex<Guard>,
    /// The same for the requests that the admin's page has signed.
    admin_guard: Mutex<Guard>,
    pub(crate) limits: Limits,
    /// Asked each time, because a certificate can be replaced while we run.
    entrance: Box<dyn Fn() -> Entrance + Send + Sync>,
}

pub struct Network {
    pub(crate) name: DeviceName,
    store: Arc<AsyncMutex<LockedStore>>,
    /// The version of the network that is in the database. Waiting devices watch it.
    pub(crate) version: watch::Sender<u64>,
    /// The same one as in [`Server`].
    changes: watch::Sender<()>,
    /// Signs the snapshots. Each network has its own, so a device's signature also says which
    /// network it means.
    pub(crate) key: Identity,
    /// Members that have a newer version than this database ever had.
    ahead: Mutex<BTreeSet<DeviceId>>,
    /// When each registered device last asked for something.
    seen: Mutex<HashMap<PeerId, Instant>>,
}

impl Server {
    /// The stores are locked ones, because two servers on one database would not notice each
    /// other's changes.
    pub fn new(
        folder: LockedFolder,
        stores: Vec<LockedStore>,
        left_out: Vec<String>,
        limits: Limits,
        entrance: impl Fn() -> Entrance + Send + Sync + 'static,
    ) -> Result<Shared, storage::Error> {
        let changes = watch::Sender::new(());
        let networks = stores
            .into_iter()
            .map(|store| Network::new(store, changes.clone()))
            .collect::<Result<_, _>>()?;
        let (started, clock) = (Instant::now(), SystemTime::now());
        Ok(Arc::new(Self {
            folder,
            networks: RwLock::new(networks),
            left_out,
            adding: AsyncMutex::default(),
            changes,
            guard: Mutex::new(Guard::new(started, clock, MOST_REQUESTS)),
            admin_guard: Mutex::new(Guard::new(started, clock, MOST_ADMIN_REQUESTS)),
            limits,
            entrance: Box::new(entrance),
        }))
    }

    /// Answers requests until the program ends.
    pub async fn serve(self: Shared, listener: TcpListener, acceptor: Acceptor) -> ! {
        let limits = self.limits;
        let router = admin::for_token(&self).merge(device::routes());
        connections::serve(listener, acceptor, finish(router, self), limits).await
    }

    /// Serves the admin's web page, and what it needs. There is no TLS, so the listener must
    /// be one that only this computer can reach.
    pub async fn serve_page(self: Shared, listener: TcpListener) -> ! {
        let limits = Limits {
            connections: ADMIN_CONNECTIONS,
            ..self.limits
        };
        let router = admin::for_page(&self).merge(page::routes());
        connections::serve(listener, Acceptor::plain(), finish(router, self), limits).await
    }

    pub fn networks(&self) -> Vec<Arc<Network>> {
        let networks = self.networks.read();
        networks.unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub(crate) fn first(&self) -> Arc<Network> {
        self.networks().swap_remove(0)
    }

    pub(crate) fn network(&self, name: &str) -> Result<Arc<Network>, Failure> {
        let found = self
            .networks()
            .into_iter()
            .find(|n| n.name.as_str() == name);
        found.ok_or_else(|| {
            Failure::new(
                StatusCode::NOT_FOUND,
                "no_such_network",
                "there is no network with this name",
            )
        })
    }

    /// What a device needs to ask for a place in this network.
    pub(crate) fn join(&self, network: &Network) -> Join {
        (self.entrance)().to(network.key.id())
    }

    /// Makes a network with the same settings as the first one, and serves it from now on.
    pub(crate) async fn add(
        self: &Shared,
        name: DeviceName,
        prefix: Prefix,
    ) -> Result<Arc<Network>, Failure> {
        let settings = self
            .first()
            .store(|store| store.overview(SystemTime::now()))
            .await?
            .settings;
        check_prefix(prefix, &settings).map_err(Failure::bad_request)?;
        // On a task of its own: if the admin hangs up, the network must still not be left
        // half made.
        let server = Arc::clone(self);
        let work = async move {
            let _alone = server.adding.lock().await;
            let networks = server.networks();
            if networks.iter().any(|network| network.name == name) {
                return Err(Failure::new(
                    StatusCode::CONFLICT,
                    "name_taken",
                    format!("there is a network {name} already"),
                ));
            }
            if networks.len() >= MOST_NETWORKS {
                return Err(Failure::new(
                    StatusCode::CONFLICT,
                    "too_many_networks",
                    format!("one server can have {MOST_NETWORKS} networks"),
                ));
            }
            let maker = Arc::clone(&server);
            let made = spawn_blocking(move || {
                let store = maker.folder.add(&name, prefix, &settings)?;
                Network::new(store, maker.changes.clone()).map_err(|error| error.to_string())
            });
            let network = made
                .await
                .map_err(|panic| Failure::internal(&panic))?
                .map_err(|why| Failure::internal(&why))?;
            server
                .networks
                .write()
                .unwrap_or_else(PoisonError::into_inner)
                .push(Arc::clone(&network));
            server.changes.send_replace(());
            Ok(network)
        };
        tokio::spawn(work)
            .await
            .map_err(|panic| Failure::internal(&panic))?
    }

    pub(crate) fn guard(&self) -> std::sync::MutexGuard<'_, Guard> {
        // Every update is a single map operation, so the memory is always intact.
        self.guard.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn admin_guard(&self) -> std::sync::MutexGuard<'_, Guard> {
        let guard = self.admin_guard.lock();
        guard.unwrap_or_else(PoisonError::into_inner)
    }
}

/// What both listeners have in common.
fn finish(router: Router<Shared>, server: Shared) -> Router {
    router
        .fallback(async || Failure::new(StatusCode::NOT_FOUND, "no_such_page", "no such page"))
        .method_not_allowed_fallback(async || {
            Failure::new(
                StatusCode::METHOD_NOT_ALLOWED,
                "wrong_method",
                "this page exists, but not for this method",
            )
        })
        .layer(DefaultBodyLimit::max(LARGEST_BODY))
        .with_state(server)
}

impl Network {
    fn new(store: LockedStore, changes: watch::Sender<()>) -> Result<Arc<Self>, storage::Error> {
        Ok(Arc::new(Self {
            name: store.overview(SystemTime::now())?.name,
            version: watch::Sender::new(store.version()?),
            changes,
            key: store.server_key()?,
            store: Arc::new(AsyncMutex::new(store)),
            ahead: Mutex::default(),
            seen: Mutex::default(),
        }))
    }

    /// Runs `work` with the database, one at a time, on a thread that may wait for the disk.
    /// If the version rose, all waiting devices are woken. This is the only way to the
    /// database, so no change can forget them.
    ///
    /// Once started, `work` is finished even if the client hangs up or the server is told to
    /// stop. The folder stays locked until then.
    pub(crate) async fn store<T: Send + 'static>(
        self: &Arc<Self>,
        work: impl FnOnce(&mut Store) -> Result<T, storage::Error> + Send + 'static,
    ) -> Result<T, Failure> {
        let mut store = Arc::clone(&self.store).lock_owned().await;
        let network = Arc::clone(self);
        let done = spawn_blocking(move || {
            let result = work(&mut store);
            let version = store.version()?;
            let is_new = network.version.send_if_modified(|known| {
                let changed = *known != version;
                *known = version;
                changed
            });
            if is_new {
                network.changes.send_replace(());
            }
            result
        });
        match done.await {
            Ok(result) => result.map_err(Failure::from),
            Err(panic) => Err(Failure::internal(&panic)),
        }
    }

    /// `device` has proved who it is, and names a version that this server never gave out.
    /// Said aloud once for each device.
    pub(crate) fn went_back(&self, device: &Device, theirs: u64, ours: u64) -> Failure {
        let is_new = self.lock_ahead().insert(device.id);
        if is_new {
            COMPLAINTS.say(format!(
                "WARNING: {} ({}) has version {theirs} of this network, but this database is only at {ours}.\n\
                 Somebody has probably put an older backup back. Then devices that were removed since are\n\
                 members again, and the others refuse to go back. Stop the server now, and run:\n  \
                 meshnet-control restored <folder>",
                device.name, device.id
            ));
        }
        Failure::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "server_went_back",
            "this server has an older state than you. Keep yours, and ask again later. The admin has to act",
        )
    }

    pub(crate) fn devices_ahead(&self) -> Vec<u64> {
        self.lock_ahead().iter().map(|id| id.0).collect()
    }

    fn lock_ahead(&self) -> std::sync::MutexGuard<'_, BTreeSet<DeviceId>> {
        self.ahead.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Only for registered devices, or strangers could fill the memory.
    pub(crate) fn saw(&self, device: PeerId) {
        self.lock_seen().insert(device, Instant::now());
    }

    /// How long ago the device asked for something, if it has since the server started.
    pub(crate) fn silence(&self, device: PeerId) -> Option<Duration> {
        self.lock_seen().get(&device).map(Instant::elapsed)
    }

    fn lock_seen(&self) -> std::sync::MutexGuard<'_, HashMap<PeerId, Instant>> {
        self.seen.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// For the person who runs the server. Nobody may be reading it, and no request may wait for
/// that or fail because of it. Whoever ends the program should flush this.
pub static COMPLAINTS: LazyLock<Lines> = LazyLock::new(|| Lines::new(std::io::stderr()));

/// Any answer that is not a success. Always JSON, always with a word for programs and a
/// sentence for people.
#[derive(Debug)]
pub struct Failure {
    status: StatusCode,
    answer: ErrorAnswer,
}

impl Failure {
    pub(crate) fn new(status: StatusCode, error: &str, message: impl Display) -> Self {
        Self {
            status,
            answer: ErrorAnswer {
                error: error.into(),
                message: message.to_string(),
                server_time: None,
            },
        }
    }

    fn clock(use_time: u64) -> Self {
        let mut failure = Self::new(
            StatusCode::UNAUTHORIZED,
            "clock",
            "the time of this request is not close to the server's. Sign it again with server_time",
        );
        failure.answer.server_time = Some(use_time);
        failure
    }

    pub(crate) fn bad_request(problem: impl Display) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "bad_request", problem)
    }

    /// The cause goes to our own log. It is nobody else's business.
    pub(crate) fn internal(cause: &dyn Display) -> Self {
        COMPLAINTS.say(format!("internal error: {cause}"));
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "the server has a problem. Its own log says more",
        )
    }
}

impl From<storage::Error> for Failure {
    fn from(error: storage::Error) -> Self {
        let storage::Error::Refused(refusal) = error else {
            return Self::internal(&error);
        };
        let (status, word) = match &refusal {
            Refusal::UnknownDevice(_) => (StatusCode::NOT_FOUND, "unknown_device"),
            Refusal::UnknownRule(_) => (StatusCode::NOT_FOUND, "unknown_rule"),
            Refusal::UnknownPublished(_) => (StatusCode::NOT_FOUND, "unknown_network"),
            Refusal::NotRegistered => (StatusCode::FORBIDDEN, "not_registered"),
            Refusal::NotApproved(state) => (StatusCode::FORBIDDEN, state.name()),
            Refusal::WrongFingerprint(_) => (StatusCode::CONFLICT, "wrong_fingerprint"),
            Refusal::WrongState { .. } => (StatusCode::CONFLICT, "wrong_state"),
            Refusal::NameTaken { .. } => (StatusCode::CONFLICT, "name_taken"),
            Refusal::TunnelKeyTaken(_) => (StatusCode::CONFLICT, "tunnel_key_taken"),
            Refusal::OtherTunnelKey => (StatusCode::CONFLICT, "other_tunnel_key"),
            Refusal::NoAddress(_) => (StatusCode::CONFLICT, "no_address"),
            Refusal::OverlapsVirtualNetwork { .. } | Refusal::OverlapsPublished { .. } => {
                (StatusCode::CONFLICT, "overlap")
            }
            Refusal::NotPublished { .. } => (StatusCode::CONFLICT, "not_published"),
            Refusal::HidesServer { .. } => (StatusCode::CONFLICT, "hides_server"),
            Refusal::TooManyPending => (StatusCode::TOO_MANY_REQUESTS, "too_many_pending"),
            Refusal::UnusableTunnelKey
            | Refusal::SourceIsDestination
            | Refusal::NotPrivate(_)
            | Refusal::LeaseOutOfRange => (StatusCode::BAD_REQUEST, "bad_request"),
        };
        Self::new(status, word, refusal)
    }
}

impl From<Stale> for Failure {
    fn from(stale: Stale) -> Self {
        match stale {
            Stale::Clock { use_time } => Self::clock(use_time),
            Stale::Repeated => Self::new(
                StatusCode::UNAUTHORIZED,
                "repeated",
                "this very request was here before. Each one needs a new nonce",
            ),
            Stale::TooMany => Self::new(
                StatusCode::TOO_MANY_REQUESTS,
                "too_many_requests",
                "this device asks too often. Wait a minute",
            ),
        }
    }
}

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        (self.status, Json(self.answer)).into_response()
    }
}

/// A JSON body, whatever its content type says. (`curl -d` says "form".) A browser cannot
/// be tricked into sending one of ours: it has no token and no key.
pub(crate) struct Body<T>(pub T);

impl<T: DeserializeOwned> FromRequest<Shared> for Body<T> {
    type Rejection = Failure;

    async fn from_request(request: Request, server: &Shared) -> Result<Self, Failure> {
        parse(&read_body(request, server).await?).map(Self)
    }
}

pub(crate) async fn read_body(request: Request, server: &Shared) -> Result<Bytes, Failure> {
    match timeout(server.limits.patience, Bytes::from_request(request, server)).await {
        Ok(body) => {
            body.map_err(|error| Failure::new(error.status(), "bad_request", error.body_text()))
        }
        Err(_) => Err(Failure::new(
            StatusCode::REQUEST_TIMEOUT,
            "too_slow",
            "the rest of this request did not come in time",
        )),
    }
}

pub(crate) fn parse<T: DeserializeOwned>(body: &[u8]) -> Result<T, Failure> {
    serde_json::from_slice(body).map_err(Failure::bad_request)
}

/// The number in `/devices/{id}`.
pub(crate) struct Id(pub u64);

impl<S: Send + Sync> FromRequestParts<S> for Id {
    type Rejection = Failure;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Failure> {
        let id = path_part(parts, state, "id").await?.unwrap_or_default();
        id.parse()
            .map(Self)
            .map_err(|_| Failure::bad_request(format!("{id:?} is not the number of anything")))
    }
}

/// The network that an admin's request is about: the one in its path, or the first one.
pub(crate) struct Within(pub Arc<Network>);

impl FromRequestParts<Shared> for Within {
    type Rejection = Failure;

    async fn from_request_parts(parts: &mut Parts, server: &Shared) -> Result<Self, Failure> {
        match path_part(parts, server, "network").await? {
            Some(name) => server.network(&name).map(Self),
            None => Ok(Self(server.first())),
        }
    }
}

async fn path_part(
    parts: &mut Parts,
    state: &(impl Send + Sync),
    name: &str,
) -> Result<Option<String>, Failure> {
    let params = RawPathParams::from_request_parts(parts, state)
        .await
        .map_err(|error| Failure::bad_request(error.body_text()))?;
    let part = params.iter().find(|(key, _)| *key == name);
    Ok(part.map(|(_, value)| value.to_owned()))
}

/// What stands after the question mark.
pub(crate) struct Params<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequestParts<S> for Params<T> {
    type Rejection = Failure;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Failure> {
        Query::from_request_parts(parts, state)
            .await
            .map(|Query(params)| Self(params))
            .map_err(|error| Failure::bad_request(error.body_text()))
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::mpsc, time::Duration};

    use meshnet_control_domain::ClientTls;

    use super::*;
    use crate::folder::Folder;

    /// Work with the database can outlast the server, for example when the disk is slow. The
    /// next server must wait for its end.
    #[test]
    fn the_folder_stays_locked_until_the_last_work_is_done() {
        let path = std::env::temp_dir().join(format!("ct6-server-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        let folder = Folder::new(&path);
        let prefix = "10.77.0.0/24".parse().unwrap();
        folder.init(&"home".parse().unwrap(), prefix).unwrap();

        let locked = folder.lock_all().unwrap();
        let networks = locked.networks().unwrap();
        let entrance = || Entrance::direct("127.0.0.1:1".parse().unwrap(), ClientTls::None);
        let server =
            Server::new(locked, networks, Vec::new(), Limits::default(), entrance).unwrap();
        let (has_begun, begun) = mpsc::channel();
        let (finish, may_finish) = mpsc::channel::<()>();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.spawn(async move {
            let work = move |_: &mut Store| {
                has_begun.send(()).unwrap();
                let _ = may_finish.recv();
                Ok(())
            };
            server.first().store(work).await
        });
        begun.recv().unwrap();
        runtime.shutdown_background();
        assert!(folder.open().err().unwrap().contains("is running with"));

        drop(finish);
        let end = Instant::now() + Duration::from_secs(30);
        while folder.open().is_err() {
            assert!(Instant::now() < end, "it should be free now");
            std::thread::sleep(Duration::from_millis(5));
        }
        std::fs::remove_dir_all(&path).unwrap();
    }
}
