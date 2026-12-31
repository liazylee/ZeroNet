//! Joins the web server to the database.

use std::{
    collections::BTreeSet,
    error::Error,
    fmt::Display,
    sync::{Arc, LazyLock, Mutex, PoisonError},
    time::{Instant, SystemTime},
};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, FromRequest, FromRequestParts, Path, Query, Request},
    http::{StatusCode, request::Parts},
    response::{IntoResponse, Response},
};
use meshnet_control_domain::{DeviceId, ErrorAnswer, Identity, snapshot::Device};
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
    folder::LockedStore,
    guard::Guard,
};

/// Nothing that we expect is nearly this long.
const LARGEST_BODY: usize = 16 * 1024;

pub type Shared = Arc<Server>;

pub struct Server {
    store: Arc<AsyncMutex<LockedStore>>,
    /// The version of the network that is in the database. Waiting devices watch it.
    pub(crate) version: watch::Sender<u64>,
    pub(crate) guard: Mutex<Guard>,
    /// Signs the snapshots.
    pub(crate) key: Identity,
    pub(crate) limits: Limits,
    /// Members that have a newer version than this database ever had.
    ahead: Mutex<BTreeSet<DeviceId>>,
}

impl Server {
    /// The store is a locked one, because two servers on one database would not notice each
    /// other's changes.
    pub fn new(store: LockedStore, limits: Limits) -> Result<Shared, storage::Error> {
        Ok(Arc::new(Self {
            version: watch::Sender::new(store.version()?),
            guard: Mutex::new(Guard::new(Instant::now(), SystemTime::now())),
            key: store.server_key()?,
            store: Arc::new(AsyncMutex::new(store)),
            limits,
            ahead: Mutex::default(),
        }))
    }

    /// Answers requests until the program ends.
    pub async fn serve(self: Shared, listener: TcpListener, acceptor: Acceptor) -> ! {
        let limits = self.limits;
        let router = Router::new()
            .merge(admin::routes(&self))
            .merge(device::routes())
            .fallback(async || Failure::new(StatusCode::NOT_FOUND, "no_such_page", "no such page"))
            .method_not_allowed_fallback(async || {
                Failure::new(
                    StatusCode::METHOD_NOT_ALLOWED,
                    "wrong_method",
                    "this page exists, but not for this method",
                )
            })
            .layer(DefaultBodyLimit::max(LARGEST_BODY))
            .with_state(self);
        connections::serve(listener, acceptor, router, limits).await
    }

    /// Runs `work` with the database, one at a time, on a thread that may wait for the disk.
    /// If the version rose, all waiting devices are woken. This is the only way to the
    /// database, so no change can forget them.
    ///
    /// Once started, `work` is finished even if the client hangs up or the server is told to
    /// stop. The folder stays locked until then.
    pub(crate) async fn store<T: Send + 'static>(
        self: &Shared,
        work: impl FnOnce(&mut Store) -> Result<T, storage::Error> + Send + 'static,
    ) -> Result<T, Failure> {
        let mut store = Arc::clone(&self.store).lock_owned().await;
        let server = Arc::clone(self);
        let done = spawn_blocking(move || {
            let result = work(&mut store);
            let version = store.version()?;
            server.version.send_if_modified(|known| {
                let changed = *known != version;
                *known = version;
                changed
            });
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

    pub(crate) fn guard(&self) -> std::sync::MutexGuard<'_, Guard> {
        // Every update is a single map operation, so the memory is always intact.
        self.guard.lock().unwrap_or_else(PoisonError::into_inner)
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

    pub(crate) fn clock(use_time: u64) -> Self {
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
    fn internal(cause: &dyn Error) -> Self {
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
        Path::from_request_parts(parts, state)
            .await
            .map(|Path(id)| Self(id))
            .map_err(|error| Failure::bad_request(error.body_text()))
    }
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

        let server = Server::new(folder.open().unwrap(), Limits::default()).unwrap();
        let (has_begun, begun) = mpsc::channel();
        let (finish, may_finish) = mpsc::channel::<()>();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.spawn(async move {
            let work = move |_: &mut Store| {
                has_begun.send(()).unwrap();
                let _ = may_finish.recv();
                Ok(())
            };
            server.store(work).await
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
