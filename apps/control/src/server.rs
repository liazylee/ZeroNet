//! Joins the web server to the databases.

use std::{
    collections::{BTreeSet, HashMap},
    fmt::Display,
    ops::Deref,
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
    ClientTls, DeviceId, DeviceName, ErrorAnswer, Identity, Join, JoinSecret, PeerId, Prefix,
    SpaceKey, snapshot::Device,
};
use meshnet_storage::{self as storage, Access, Account, AccountId, Refusal, Role, Store};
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
    caller::{Caller, Limit},
    connections::{self, Limits, Listener},
    device,
    folder::{Entrance, LockedFolder, LockedStore, check_prefix},
    guard::{Guard, MOST_REQUESTS, Stale},
    page,
};

/// Nothing that we expect is nearly this long.
const LARGEST_BODY: usize = 16 * 1024;

/// A stranger's request is compared with the key of each network, so there must be an end.
const MOST_NETWORKS: usize = 32;

/// For an account that is no admin.
const MOST_OF_ONE_USER: usize = 5;
const MOST_MADE_IN_A_DAY: u32 = 20;

/// Wrong keys for one account in a minute.
const MOST_TRIES: u32 = 10;

/// The admin's page is for a few people.
const ADMIN_CONNECTIONS: usize = 64;

/// In about a minute. One click can make a rule for each pair of devices.
const MOST_ADMIN_REQUESTS: usize = 10_000;

pub type Shared = Arc<Server>;

pub struct Server {
    folder: LockedFolder,
    /// The first one is always there, and knows who the admin is.
    networks: RwLock<Vec<Arc<Network>>>,
    /// Why others are missing.
    pub(crate) left_out: Vec<String>,
    /// Held while a network is made or deleted, so nobody uses a name meanwhile.
    adding: AsyncMutex<()>,
    /// Says that any network has changed, or that there is a new one.
    pub(crate) changes: watch::Sender<()>,
    pub(crate) guard: Mutex<Guard>,
    /// The same for the requests that the admin's page has signed.
    admin_guard: Mutex<Guard>,
    /// Wrong keys for an account.
    tries: Mutex<Limit>,
    /// Networks that an account has made. What it deletes is kept aside, so this needs an end too.
    made: Mutex<Limit>,
    pub(crate) limits: Limits,
    /// Asked each time, because a certificate can be replaced while we run.
    entrance: Box<dyn Fn() -> Entrance + Send + Sync>,
}

pub struct Network {
    pub(crate) name: DeviceName,
    /// The account that has made it. See [`Caller::may_use`].
    pub(crate) owner: Option<AccountId>,
    /// `None` once the network is deleted. Whoever still holds this one finds that out here.
    store: Arc<AsyncMutex<Option<LockedStore>>>,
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
            tries: Mutex::new(Limit::new(MOST_TRIES, Duration::from_secs(60))),
            made: Mutex::new(Limit::new(
                MOST_MADE_IN_A_DAY,
                Duration::from_secs(24 * 3600),
            )),
            limits,
            entrance: Box::new(entrance),
        }))
    }

    /// Answers requests until the program ends.
    pub async fn serve(self: Shared, listener: TcpListener, acceptor: Acceptor) -> ! {
        let limits = self.limits;
        let router = admin::for_token(&self).merge(device::routes());
        let listener = Listener::Tcp(listener, acceptor);
        connections::serve(listener, finish(router, self), limits).await
    }

    /// Serves the admin's web page, and what it needs. There is no TLS, so the listener must
    /// be one that only this computer can reach. Each has places of its own: strangers who come
    /// through a proxy cannot take those of the other.
    pub async fn serve_page(self: Shared, listener: Listener) -> ! {
        let limits = Limits {
            connections: ADMIN_CONNECTIONS,
            ..self.limits
        };
        let router = admin::for_page(&self).merge(page::routes());
        connections::serve(listener, finish(router, self), limits).await
    }

    pub fn networks(&self) -> Vec<Arc<Network>> {
        let networks = self.networks.read();
        networks.unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Those that `caller` may use. Whoever answers a question of somebody takes these.
    pub(crate) fn networks_of(&self, caller: &Caller) -> Vec<Arc<Network>> {
        let mut networks = self.networks();
        networks.retain(|network| caller.may_use(network));
        networks
    }

    pub(crate) fn first(&self) -> Arc<Network> {
        self.networks().swap_remove(0)
    }

    pub(crate) fn network(&self, name: &str) -> Result<Arc<Network>, Failure> {
        let found = self
            .networks()
            .into_iter()
            .find(|n| n.name.as_str() == name);
        found.ok_or_else(Failure::gone)
    }

    /// What a device needs to ask for a place in this network.
    pub(crate) fn join(&self, network: &Network) -> Join {
        (self.entrance)().to(network.key.id())
    }

    /// The space's key, if it is good for anything.
    pub(crate) fn key(&self, network: &Network, secret: JoinSecret) -> Result<String, Failure> {
        let join = self.join(network);
        if join.tls == ClientTls::None {
            return Err(Failure::new(
                StatusCode::CONFLICT,
                "no_tls",
                "devices reach this server without TLS, so there is no key",
            ));
        }
        let key = SpaceKey {
            join,
            secret: Some(secret),
        };
        let text = key.to_string();
        // For example, if nobody has said under which address devices can reach us.
        if text.parse() != Ok(key) {
            return Err(Failure::new(
                StatusCode::CONFLICT,
                "no_join",
                "a key needs the address at which devices reach this server. Write it into \
                 control.toml, as `join`, with at most four fingerprints",
            ));
        }
        Ok(text)
    }

    /// Makes a network with the same settings as the first one, and serves it from now on.
    pub(crate) async fn add(
        self: &Shared,
        name: DeviceName,
        prefix: Prefix,
        access: Access,
        caller: &Caller,
    ) -> Result<Arc<Network>, Failure> {
        let owner = caller.account().cloned();
        let settings = self
            .first()
            .store(|store| store.overview(SystemTime::now()))
            .await?
            .settings;
        check_prefix(prefix, &settings).map_err(Failure::bad_prefix)?;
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
                    format!("there is a space {name} already"),
                ));
            }
            if networks.len() >= MOST_NETWORKS {
                return Err(Failure::new(
                    StatusCode::CONFLICT,
                    "too_many_networks",
                    format!("one server can have {MOST_NETWORKS} spaces"),
                ));
            }
            if let Some(account) = owner.as_ref().filter(|owner| owner.role == Role::User) {
                server.may_make(account, &networks)?;
            }
            let maker = Arc::clone(&server);
            let made = spawn_blocking(move || {
                let store = maker
                    .folder
                    .add(&name, prefix, &settings, access, owner.as_ref())?;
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

    /// Whether an account that is no admin can have one more. Counts it as made.
    fn may_make(&self, account: &Account, networks: &[Arc<Network>]) -> Result<(), Failure> {
        let is_theirs = |network: &&Arc<Network>| network.owner.as_ref() == Some(&account.id);
        if networks.iter().filter(is_theirs).count() >= MOST_OF_ONE_USER {
            return Err(Failure::new(
                StatusCode::CONFLICT,
                "too_many_of_yours",
                format!("an account can have {MOST_OF_ONE_USER} spaces"),
            ));
        }
        let mut made = self.made.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        if made.is_reached(&account.name, now) {
            return Err(Failure::new(
                StatusCode::CONFLICT,
                "too_many_today",
                format!("an account can make {MOST_MADE_IN_A_DAY} spaces in a day"),
            ));
        }
        made.add(&account.name, now);
        Ok(())
    }

    /// Deletes a network that has no members. Whoever asks for something in it at this moment is
    /// either done before we look, or finds it closed: nobody becomes a member of a file that is
    /// on its way out.
    pub(crate) async fn delete(self: &Shared, network: &Arc<Network>) -> Result<(), Failure> {
        let (server, network) = (Arc::clone(self), Arc::clone(network));
        // On a task of its own, as in `add`.
        let work = async move {
            let _alone = server.adding.lock().await;
            // Not looked up by its name again: that could be somebody else's new one by now.
            if Arc::ptr_eq(&network, &server.first()) {
                return Err(Failure::new(
                    StatusCode::CONFLICT,
                    "first_network",
                    "the first space stays: it knows who the admin is",
                ));
            }
            let mut place = Arc::clone(&network.store).lock_owned().await;
            let (closer, closing) = (Arc::clone(&server), Arc::clone(&network));
            let close = move || {
                let overview = place.as_ref().ok_or_else(Failure::gone)?;
                let overview = overview.overview(SystemTime::now())?;
                if overview.members() > 0 {
                    return Err(Failure::new(
                        StatusCode::CONFLICT,
                        "has_members",
                        "this space still has members. Remove them first",
                    ));
                }
                let result = closer.folder.delete(&closing.name, &mut place);
                result.map_err(|why| Failure::internal(&why))
            };
            let done = spawn_blocking(close).await;
            let result = done.unwrap_or_else(|panic| Err(Failure::internal(&panic)));
            if network.store.lock().await.is_none() {
                let networks = server.networks.write();
                networks
                    .unwrap_or_else(PoisonError::into_inner)
                    .retain(|other| !Arc::ptr_eq(other, &network));
                server.changes.send_replace(());
            }
            result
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

    pub(crate) fn tries(&self) -> std::sync::MutexGuard<'_, Limit> {
        self.tries.lock().unwrap_or_else(PoisonError::into_inner)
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
            owner: store.owner()?,
            version: watch::Sender::new(store.version()?),
            changes,
            key: store.server_key()?,
            store: Arc::new(AsyncMutex::new(Some(store))),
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
        self.store_for(None, work).await
    }

    /// The same for an account, which the log names then.
    pub(crate) async fn store_for<T: Send + 'static>(
        self: &Arc<Self>,
        account: Option<DeviceName>,
        work: impl FnOnce(&mut Store) -> Result<T, storage::Error> + Send + 'static,
    ) -> Result<T, Failure> {
        let mut store = Arc::clone(&self.store).lock_owned().await;
        let network = Arc::clone(self);
        let done = spawn_blocking(move || {
            let Some(store) = store.as_deref_mut() else {
                return Err(Failure::gone());
            };
            store.act_for(account);
            let result = work(store);
            let version = store.version()?;
            let is_new = network.version.send_if_modified(|known| {
                let changed = *known != version;
                *known = version;
                changed
            });
            if is_new {
                network.changes.send_replace(());
            }
            result.map_err(Failure::from)
        });
        done.await
            .unwrap_or_else(|panic| Err(Failure::internal(&panic)))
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

const GONE: &str = "no_such_network";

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

    /// There is no such network, or no longer.
    fn gone() -> Self {
        Self::new(
            StatusCode::NOT_FOUND,
            GONE,
            "there is no space with this name",
        )
    }

    pub(crate) fn is_gone(&self) -> bool {
        self.answer.error == GONE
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

    /// These two have words of their own, because people meet them, and the page can explain them
    /// in another language.
    pub(crate) fn bad_name(problem: impl Display) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "bad_name", problem)
    }

    pub(crate) fn bad_prefix(problem: impl Display) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "bad_prefix", problem)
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
            Refusal::UnknownAccount(_) => (StatusCode::NOT_FOUND, "unknown_account"),
            Refusal::AccountNameTaken(_) => (StatusCode::CONFLICT, "account_name_taken"),
            Refusal::ReplacedMeanwhile => (StatusCode::CONFLICT, "replaced_meanwhile"),
            Refusal::SamePassword => (StatusCode::CONFLICT, "same_password"),
            Refusal::UnknownInvitation(_) => (StatusCode::NOT_FOUND, "unknown_invitation"),
            Refusal::InvitationOfAnother(_) => (StatusCode::CONFLICT, "other_account"),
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

/// The name in `/accounts/{account}`.
pub(crate) struct AccountName(pub DeviceName);

impl<S: Send + Sync> FromRequestParts<S> for AccountName {
    type Rejection = Failure;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Failure> {
        let name = path_part(parts, state, "account").await?;
        let name = name.unwrap_or_default().parse();
        name.map(Self).map_err(Failure::bad_name)
    }
}

/// The network that an admin's request is about: the one in its path, or the first one. Exists
/// only if the caller may use it. Whoever may not hears the same as if there were none.
pub(crate) struct Within {
    network: Arc<Network>,
    account: Option<DeviceName>,
}

impl Within {
    /// [`Network::store`], for whoever asks.
    pub(crate) async fn store<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut Store) -> Result<T, storage::Error> + Send + 'static,
    ) -> Result<T, Failure> {
        self.network.store_for(self.account.clone(), work).await
    }
}

impl Deref for Within {
    type Target = Arc<Network>;

    fn deref(&self) -> &Arc<Network> {
        &self.network
    }
}

impl FromRequestParts<Shared> for Within {
    type Rejection = Failure;

    async fn from_request_parts(parts: &mut Parts, server: &Shared) -> Result<Self, Failure> {
        let caller = Caller::from_request_parts(parts, server).await?;
        let network = match path_part(parts, server, "network").await? {
            Some(name) => server.network(&name)?,
            None => server.first(),
        };
        if !caller.may_use(&network) {
            return Err(Failure::gone());
        }
        Ok(Self {
            network,
            account: caller.name(),
        })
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
pub(crate) mod tests {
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

    /// Windows deletes no database that is open, and an answer on its way may need it a little
    /// longer than the test.
    pub(crate) async fn remove(folder: &std::path::Path) {
        for _ in 0..200 {
            if std::fs::remove_dir_all(folder).is_ok() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("somebody still uses {}", folder.display());
    }

    /// A server of a new folder, which devices reach by `entrance`.
    pub(crate) fn server(name: &str, entrance: Entrance) -> (std::path::PathBuf, Shared) {
        let path = std::env::temp_dir().join(format!("ct12-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        let folder = Folder::new(&path);
        let prefix = "10.77.0.0/24".parse().unwrap();
        folder.init(&"home".parse().unwrap(), prefix).unwrap();
        let locked = folder.lock_all().unwrap();
        let networks = locked.networks().unwrap();
        let entrance = move || entrance.clone();
        let server = Server::new(locked, networks, Vec::new(), Limits::default(), entrance);
        (path, server.unwrap())
    }

    /// A key in which something is missing would be sent around, and no device could use it.
    #[tokio::test]
    async fn there_is_a_key_only_if_devices_can_use_it() {
        let pins = |n: u8| (0..n).map(|n| meshnet_tls::Fingerprint::of(&[n])).collect();
        for (address, tls, expected) in [
            ("mesh.example.org:443", ClientTls::PublicCa, None),
            ("192.0.2.1:8070", ClientTls::Pinned(pins(4)), None),
            (
                "192.0.2.1:8070",
                ClientTls::Pinned(pins(5)),
                Some("no_join"),
            ),
            ("192.0.2.1:8070", ClientTls::None, Some("no_tls")),
            // It listens on every address, and nobody said which one others can reach.
            ("0.0.0.0:8070", ClientTls::Pinned(pins(1)), Some("no_join")),
        ] {
            let entrance = match address.parse() {
                Ok(listen) => Entrance::direct(listen, tls),
                Err(_) => Entrance {
                    address: address.into(),
                    tls,
                },
            };
            let (path, server) = server("key", entrance);
            let key = server.key(&server.first(), JoinSecret::generate());
            assert_eq!(key.err().map(|no| no.answer.error).as_deref(), expected);
            drop(server);
            std::fs::remove_dir_all(&path).unwrap();
        }
    }

    /// Whoever waits for the database gets it in the order in which they asked. So a device that
    /// asks to enter right behind the admin who deletes comes into every gap that there is.
    #[tokio::test]
    async fn looking_for_members_and_closing_is_one_step() {
        let access = Access {
            admission: meshnet_storage::Admission::Key,
            ..Access::default()
        };
        let entrance = Entrance::direct("127.0.0.1:1".parse().unwrap(), ClientTls::None);
        let (path, server) = server("closing", entrance);
        for device_comes_first in [false, true] {
            let prefix = "10.78.0.0/24".parse().unwrap();
            let lab = server
                .add(
                    "lab".parse().unwrap(),
                    prefix,
                    access,
                    &Caller::holder_of_token([0; 32]),
                )
                .await;
            let lab = lab.unwrap();
            let secret = lab.store(|store| store.join_secret()).await.unwrap();
            let (path_id, tunnel_key) = (Identity::generate().id(), usable_key());
            let wish = meshnet_control_domain::Registration {
                name: "d".parse().unwrap(),
                tunnel_key,
                admission: Some(secret.admission(lab.key.id(), path_id, tunnel_key)),
            };

            let place = lab.store.clone().lock_owned().await;
            let device = async {
                let work =
                    move |store: &mut Store| store.register(path_id, &wish, SystemTime::now());
                lab.store(work).await
            };
            let deleting = server.delete(&lab);
            // The one that is asked first waits first.
            let release = async {
                tokio::time::sleep(Duration::from_millis(100)).await;
                drop(place);
            };
            let later = tokio::time::sleep(Duration::from_millis(50));
            if device_comes_first {
                let deleting = async {
                    later.await;
                    deleting.await
                };
                let (entered, deleted, ()) = tokio::join!(device, deleting, release);
                assert!(entered.unwrap().address.is_some());
                assert_eq!(deleted.unwrap_err().answer.error, "has_members");
            } else {
                let device = async {
                    later.await;
                    device.await
                };
                let (deleted, entered, ()) = tokio::join!(deleting, device, release);
                deleted.unwrap();
                assert!(
                    entered.unwrap_err().is_gone(),
                    "it is in a space that is gone"
                );
            }
        }
        drop(server);
        remove(&path).await;
    }

    /// Any key that gives protection.
    fn usable_key() -> meshnet_control_domain::PublicKey {
        meshnet_engine::PrivateKey::generate().public_key()
    }

    /// The page can be reached from the internet. Whoever sends anything there must not make us
    /// look into the database, which has one place for all.
    #[tokio::test]
    async fn an_unreadable_request_never_reaches_the_database() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let entrance = Entrance::direct("127.0.0.1:1".parse().unwrap(), ClientTls::None);
        let (path, server) = server("unreadable", entrance);
        let (tcp, page) = (listener().await, listener().await);
        let addresses = [tcp.local_addr().unwrap(), page.local_addr().unwrap()];
        let page = Listener::Tcp(page, Acceptor::plain());
        let devices = tokio::spawn(server.clone().serve(tcp, Acceptor::plain()));
        let page = tokio::spawn(server.clone().serve_page(page));

        // Somebody has the database, and does not let go of it.
        let place = server.first().store.clone().lock_owned().await;
        let ask = async |address, authorization: &str| {
            let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
            let request = format!(
                "GET /v1/admin/status HTTP/1.1\r\nhost: x\r\nauthorization: {authorization}\r\n\r\n"
            );
            stream.write_all(request.as_bytes()).await.unwrap();
            let mut answer = String::new();
            let read = stream.read_to_string(&mut answer);
            timeout(Duration::from_secs(1), read)
                .await
                .is_ok()
                .then_some(answer)
        };
        let code = "0".repeat(64);
        for bad in [
            "",
            "Basic YTpi",
            "meshnet-admin-x",
            "MeshNetPage",
            "MeshNetPage 1.2.3",
            &format!("MeshNetPage x.{}.{code}", &code[..32]),
        ] {
            for address in addresses {
                let answer = ask(address, bad).await.expect("an answer without waiting");
                assert!(answer.starts_with("HTTP/1.1 401"), "{bad}: {answer}");
            }
        }
        // These could be right, so somebody has to look.
        let signed = format!("MeshNetPage 1.{}.{code}", &code[..32]);
        assert_eq!(ask(addresses[0], "Bearer x").await, None);
        assert_eq!(ask(addresses[1], &signed).await, None);
        drop(place);
        assert!(ask(addresses[1], &signed).await.is_some());
        devices.abort();
        page.abort();
        drop(server);
        remove(&path).await;
    }

    async fn listener() -> TcpListener {
        TcpListener::bind("127.0.0.1:0").await.unwrap()
    }
}
