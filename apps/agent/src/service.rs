//! The service: it is always there, also without a space, and does what somebody tells it at
//! the place for commands.
//!
//! ```text
//!  meshnet, the app --> place for commands --> Desk --> spaces.json
//!                                               |  ^
//!                                  what to be in|  |how it goes
//!                                               v  |
//!            one membership in use, one that may take its place
//! ```
//!
//! Commands only change what is written down, and are answered at once. The two memberships
//! notice that, and never keep a command waiting. Decision 0015 in
//! `docs/dev/decisions.md` says why it is made like this, and `contracts/local-ipc/README.md`
//! what others may rely on.

mod computer_name;
mod log_file;
pub(crate) mod spaces;

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    io,
    net::Ipv4Addr,
    path::PathBuf,
    rc::Rc,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Instant,
};

use meshnet_agent::keygen::{self, PATH_KEY_FILE, TUNNEL_KEY_FILE};
use meshnet_control_domain::{DeviceName, Fingerprint, PeerId, Position, Registration, Snapshot};
use meshnet_engine::Keys;
use meshnet_telemetry::{
    Asked, Command, CommandListener, Document, Joining, Lines, Listener, Location, Phase, Refused,
    RefusedKind, Reply, Space, State, Status, ThisDevice, serve, serve_commands,
};
use tokio::{
    runtime::Runtime,
    sync::{Notify, watch},
    time::sleep,
};

use crate::control::{
    Client, Error, introduction,
    managed::{ASK_EVERY, CardKind, Member, Membership, News, Owner, StatusPlace},
    usable_key,
};
use log_file::LogFile;
use spaces::{Entry, Missing, Spaces};

pub(crate) struct Options {
    /// Has `node` with the device's keys, and `spaces.json`.
    pub(crate) folder: PathBuf,
    pub(crate) card: CardKind,
    pub(crate) status: Location,
    pub(crate) commands: Location,
    /// Instead of the standard output.
    pub(crate) log: Option<PathBuf>,
}

/// If nobody says how this device should be called.
pub(crate) fn default_name() -> DeviceName {
    computer_name::device_name(None)
}

/// Runs until `stop` completes. `ready` is called when both places answer. An error means that
/// they do not: from then on, whatever is wrong is a phase, and no reason to end.
pub(crate) fn run<S: Future<Output = ()>>(
    options: Options,
    ready: impl FnOnce(),
    stop: impl FnOnce() -> io::Result<S>,
) -> Result<(), String> {
    let log = match &options.log {
        None => Lines::new(io::stdout()),
        Some(path) => Lines::new(
            LogFile::open(path, log_file::LIMIT)
                .map_err(|error| format!("cannot write the log {}: {error}", path.display()))?,
        ),
    };
    let started = Instant::now();
    let say = {
        let log = log.clone();
        move |line: String| log.say(crate::log_line(started.elapsed(), &line))
    };
    say(format!(
        "MeshNet {} starts, folder {}",
        env!("CARGO_PKG_VERSION"),
        options.folder.display()
    ));
    let runtime = Runtime::new().map_err(|error| format!("cannot start: {error}"))?;
    let result = runtime.block_on(async {
        let stop = stop().map_err(|error| format!("cannot listen for a signal: {error}"))?;
        serve_until(options, started, &say, ready, stop).await
    });
    runtime.shutdown_background();
    match &result {
        Ok(()) => say("stopped".into()),
        Err(error) => say(format!("error: {error}")),
    }
    log.flush();
    result
}

async fn serve_until(
    options: Options,
    started: Instant,
    say: &(impl Fn(String) + Clone + Send + Sync + 'static),
    ready: impl FnOnce(),
    stop: impl Future<Output = ()>,
) -> Result<(), String> {
    let refused = |error: meshnet_telemetry::BindError| error.to_string();
    // An empty document says that nothing passes. Clients would wait for a missing one.
    let (status, latest_status) = watch::channel(Some(Document::from("")));
    let status_place = Listener::bind(&options.status).map_err(refused)?;
    let command_place = CommandListener::bind(&options.commands).map_err(refused)?;
    let desk = Arc::new(Desk::new(
        options.folder,
        latest_status.clone(),
        Box::new(say.clone()),
    ));
    let keys = desk.open();
    let at_the_desk = Arc::clone(&desk);
    let servers = [
        tokio::spawn(serve(status_place, latest_status)),
        tokio::spawn(serve_commands(command_place, move |asked| {
            at_the_desk.answer(asked)
        })),
    ];
    ready();
    say("the service runs".into());

    let work = async {
        let Some(keys) = desk.open_patiently(keys).await else {
            return;
        };
        let work = Work {
            desk: &desk,
            keys,
            card: options.card,
            status,
            started,
            say,
            our_address: Cell::new(None),
            seen: RefCell::default(),
        };
        tokio::join!(work.stay_connected(), work.join_the_next());
    };
    let ask_to_stop = async {
        stop.await;
        desk.over.send_replace(true);
    };
    // The work ends only after the card and everything else is put back.
    tokio::join!(work, ask_to_stop);
    for server in servers {
        server.abort();
        // The place is free when this returns, so before the next service needs it.
        let _ = server.await;
    }
    Ok(())
}

/// Where commands arrive, and where the memberships look what they should do.
struct Desk {
    folder: PathBuf,
    state: Mutex<Inside>,
    /// What this device should be in, and what may take its place. Both change only while
    /// `state` is locked, and so does what is known about them.
    in_use: watch::Sender<Option<Arc<Target>>>,
    joining: watch::Sender<Option<Arc<Target>>>,
    /// Whether the router should be asked to pass on a port, in whatever space.
    map_port: watch::Sender<bool>,
    /// Somebody has asked the service to stop.
    over: watch::Sender<bool>,
    status: watch::Receiver<Option<Document>>,
    say: Box<dyn Fn(String) + Send + Sync>,
}

struct Inside {
    /// `None` while the file cannot be read. Then nothing may be written either: the keys in it
    /// would be lost.
    spaces: Option<Spaces>,
    paused: bool,
    fingerprint: Option<Fingerprint>,
    /// If nobody says how the device should be called.
    default_name: DeviceName,
    /// What the control server calls it in the space in use.
    called: Option<String>,
    here: View,
    next: View,
}

/// How it goes with one membership.
struct View {
    phase: Phase,
    since: Instant,
    why: Option<String>,
}

impl View {
    fn new(phase: Phase) -> Self {
        Self {
            phase,
            since: Instant::now(),
            why: None,
        }
    }

    /// Returns whether that was news.
    fn turn(&mut self, phase: Phase, why: Option<String>) -> bool {
        let news = (self.phase, &self.why) != (phase, &why);
        if self.phase != phase {
            self.since = Instant::now();
        }
        (self.phase, self.why) = (phase, why);
        news
    }

    fn for_seconds(&self) -> u64 {
        self.since.elapsed().as_secs()
    }
}

/// One space, for as long as this device should be in it.
struct Target {
    entry: Mutex<Entry>,
    /// Somebody has brought a new key, or does not want to wait.
    hurry: Notify,
    /// If the space has let this device in already.
    member: Mutex<Option<Member>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // Every change is a single step, so what is inside is always intact.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Desk {
    fn new(
        folder: PathBuf,
        status: watch::Receiver<Option<Document>>,
        say: Box<dyn Fn(String) + Send + Sync>,
    ) -> Self {
        Self {
            folder,
            state: Mutex::new(Inside {
                spaces: None,
                paused: false,
                fingerprint: None,
                default_name: computer_name::device_name(None),
                called: None,
                here: View::new(Phase::NoSpace),
                next: View::new(Phase::Connecting),
            }),
            in_use: watch::Sender::new(None),
            joining: watch::Sender::new(None),
            map_port: watch::Sender::new(false),
            over: watch::Sender::new(false),
            status,
            say,
        }
    }

    async fn is_over(&self) {
        let mut over = self.over.subscribe();
        // The sender lives as long as we do.
        let _ = over.wait_for(|over| *over).await;
    }

    /// Reads the spaces and the keys, and makes the keys at the first start. If something is
    /// wrong with them, that is the phase.
    fn open(&self) -> Option<Keys> {
        let mut inside = lock(&self.state);
        match self.read(&mut inside) {
            Ok(keys) => {
                self.direct(&mut inside, None);
                Some(keys)
            }
            Err(why) => {
                if inside.here.turn(Phase::Failed, Some(why.clone())) {
                    (self.say)(why);
                }
                None
            }
        }
    }

    fn read(&self, inside: &mut Inside) -> Result<Keys, String> {
        if inside.spaces.is_none() {
            spaces::forget_unfinished(&self.folder);
            inside.spaces = Some(Spaces::read(&self.folder)?.unwrap_or_default());
        }
        let node = self.folder.join("node");
        let files = [node.join(TUNNEL_KEY_FILE), node.join(PATH_KEY_FILE)];
        if !files.iter().any(|file| file.exists()) {
            keygen::keygen(&node)?;
        }
        let [tunnel, path] = files.clone();
        let keys = Keys::from_files(tunnel, path).map_err(|error| error.to_string())?;
        for file in keygen::exposed(files) {
            (self.say)(format!(
                "warning: other users can read {}. Fix it with chmod 600",
                file.display()
            ));
        }
        let fingerprint = Fingerprint::of(keys.path.id(), keys.tunnel.public_key());
        (self.say)(format!("device fingerprint: {fingerprint}"));
        inside.fingerprint = Some(fingerprint);
        inside.default_name = computer_name::device_name(Some(fingerprint));
        Ok(keys)
    }

    /// The keys, as soon as they can be read. `None` if the service should stop before that.
    async fn open_patiently(&self, keys: Option<Keys>) -> Option<Keys> {
        let mut found = keys;
        while found.is_none() {
            tokio::select! {
                () = self.is_over() => return None,
                () = sleep(ASK_EVERY) => found = self.open(),
            }
        }
        found
    }

    fn answer(&self, asked: Asked) -> Reply {
        let mut inside = lock(&self.state);
        let carried_out = asked
            .command
            .and_then(|command| self.carry_out(&mut inside, command));
        Reply {
            refused: carried_out.err(),
            state: self.state(&inside, asked.may_change),
        }
    }

    fn carry_out(&self, inside: &mut Inside, command: Command) -> Result<(), Refused> {
        if command == Command::Look {
            return Ok(());
        }
        // Without the key: only the kind of a command is printed.
        (self.say)(format!("somebody on this computer says: {command:?}"));
        if inside.spaces.is_none() {
            // Nobody knows in which space this device is. "In none" would be a lie.
            let why = inside.here.why.clone().unwrap_or_default();
            return Err(refused(RefusedKind::Failed, why));
        }
        match command {
            Command::Look => {}
            Command::Join { key, name } => {
                let key = usable_key(&key).map_err(|e| refused(RefusedKind::BadKey, e))?;
                let name = name.map(|name| name.parse()).transpose();
                let name: Option<DeviceName> =
                    name.map_err(|e| refused(RefusedKind::BadName, e))?;
                let default_name = inside.default_name.clone();
                let mut id = String::new();
                self.change(inside, |spaces| {
                    let server = key.join.server;
                    let known = spaces.all().find(|entry| entry.key.join.server == server);
                    let name = name
                        .or_else(|| known.map(|entry| entry.name.clone()))
                        .unwrap_or(default_name);
                    let entry = Entry {
                        key,
                        name,
                        space: None,
                    };
                    id = entry.id();
                    spaces.join(entry);
                    Ok(())
                })?;
                self.hurry(inside, &id);
            }
            Command::Use { space } => {
                self.change(inside, |spaces| spaces.use_again(&space))?;
                self.hurry(inside, &space);
            }
            Command::Leave { space } => {
                let before = in_use(inside).map(Entry::id);
                self.change(inside, |spaces| spaces.leave(space.as_deref()))?;
                if in_use(inside).map(Entry::id) != before {
                    // The pause was about the space that is gone.
                    self.pause(inside, false);
                }
            }
            Command::Pause | Command::Resume => {
                if in_use(inside).is_none() {
                    return Err(missing(Missing::NoSpace));
                }
                self.pause(inside, command == Command::Pause);
            }
            Command::MapPort { on } => self.change(inside, |spaces| {
                spaces.set_map_port(on);
                Ok(())
            })?,
        }
        Ok(())
    }

    /// Whoever chooses a space that waits, or was refused, wants to know how it is now.
    fn hurry(&self, inside: &mut Inside, id: &str) {
        for (place, view) in [
            (&self.in_use, &mut inside.here),
            (&self.joining, &mut inside.next),
        ] {
            let asks_later = match view.phase {
                Phase::Waiting | Phase::Refused => true,
                Phase::Connecting => view.why.is_some(),
                _ => false,
            };
            if asks_later
                && let Some(target) = &*place.borrow()
                && lock(&target.entry).id() == id
            {
                *view = View::new(Phase::Connecting);
                target.hurry.notify_one();
            }
        }
    }

    fn pause(&self, inside: &mut Inside, paused: bool) {
        inside.paused = paused;
        self.direct(inside, None);
    }

    /// Writes the change down first. If that fails, nothing has changed.
    fn change(
        &self,
        inside: &mut Inside,
        change: impl FnOnce(&mut Spaces) -> Result<(), Missing>,
    ) -> Result<(), Refused> {
        let spaces = inside.spaces.as_mut().expect("looked at in `carry_out`");
        let mut new = spaces.clone();
        change(&mut new).map_err(missing)?;
        if new != *spaces {
            new.write(&self.folder)
                .map_err(|error| refused(RefusedKind::Failed, error))?;
            *spaces = new;
        }
        self.direct(inside, None);
        Ok(())
    }

    /// The new space has let this device in, and it would work here. Unless somebody has
    /// decided otherwise in the meantime.
    fn take_over(&self, target: &Arc<Target>, member: Member) {
        let mut inside = lock(&self.state);
        if !is_current(&self.joining, target) {
            return;
        }
        let Some(spaces) = &mut inside.spaces else {
            return;
        };
        spaces.take_over();
        if let Err(error) = spaces.write(&self.folder) {
            // After a restart it takes over once more. That is no reason to stay outside now.
            (self.say)(error);
        }
        self.direct(&mut inside, Some(member));
    }

    /// Tells the memberships where they should be now.
    fn direct(&self, inside: &mut Inside, member: Option<Member>) {
        let Some(spaces) = &inside.spaces else {
            return;
        };
        self.map_port.send_replace(spaces.map_port());
        let in_use = spaces.in_use().filter(|_| !inside.paused);
        match in_use {
            Some(entry) => {
                if aim(&self.in_use, entry, member) {
                    inside.here = View::new(Phase::Connecting);
                    inside.called = None;
                }
            }
            None => {
                let quiet = match spaces.in_use() {
                    Some(_) => Phase::Paused,
                    None => Phase::NoSpace,
                };
                inside.here.turn(quiet, None);
                inside.called = None;
                self.in_use.send_replace(None);
            }
        }
        match spaces.joining() {
            Some(entry) => {
                if aim(&self.joining, entry, None) {
                    inside.next = View::new(Phase::Connecting);
                }
            }
            None => drop(self.joining.send_replace(None)),
        }
    }

    fn state(&self, inside: &Inside, may_change: bool) -> State {
        let spaces = inside.spaces.as_ref();
        let entry = spaces.and_then(Spaces::in_use);
        let joining = spaces.and_then(Spaces::joining);
        let called = inside.called.clone();
        let wish = entry.or(joining).map(|entry| entry.name.to_string());
        let status = (inside.here.phase == Phase::Connected)
            .then(|| self.status.borrow().clone())
            .flatten()
            .and_then(|document| Status::from_json(&document).ok());
        State {
            release: env!("CARGO_PKG_VERSION").into(),
            may_change,
            phase: inside.here.phase,
            for_seconds: inside.here.for_seconds(),
            why: inside.here.why.clone().map(Into::into),
            space: entry.map(describe),
            joining: joining.map(|entry| Joining {
                space: describe(entry),
                phase: inside.next.phase,
                for_seconds: inside.next.for_seconds(),
                why: inside.next.why.clone().map(Into::into),
            }),
            spaces: spaces
                .into_iter()
                .flat_map(Spaces::all)
                .map(describe)
                .collect(),
            device: ThisDevice {
                name: called
                    .or(wish)
                    .unwrap_or_else(|| inside.default_name.to_string())
                    .into(),
                fingerprint: inside.fingerprint.map(|f| f.to_string().into()),
            },
            map_port: spaces.is_some_and(Spaces::map_port),
            status,
        }
    }
}

fn in_use(inside: &Inside) -> Option<&Entry> {
    inside.spaces.as_ref()?.in_use()
}

fn describe(entry: &Entry) -> Space {
    Space {
        id: entry.id().into(),
        name: entry.space.clone().map(Into::into),
        server: entry.key.join.address.clone().into(),
    }
}

fn refused(kind: RefusedKind, why: impl ToString) -> Refused {
    Refused {
        kind,
        text: why.to_string().into(),
    }
}

fn missing(missing: Missing) -> Refused {
    match missing {
        Missing::NoSpace => refused(RefusedKind::NoSpace, "this device is in no space"),
        Missing::Unknown => refused(
            RefusedKind::UnknownSpace,
            "this device does not remember such a space",
        ),
    }
}

fn is_current(place: &watch::Sender<Option<Arc<Target>>>, target: &Arc<Target>) -> bool {
    let current = place.borrow();
    current
        .as_ref()
        .is_some_and(|current| Arc::ptr_eq(current, target))
}

/// Returns whether that is a new target. A membership in the same space at the same server goes
/// on, maybe with another key.
fn aim(place: &watch::Sender<Option<Arc<Target>>>, entry: &Entry, member: Option<Member>) -> bool {
    if let Some(target) = &*place.borrow()
        && lock(&target.entry).key.join == entry.key.join
    {
        *lock(&target.entry) = entry.clone();
        return false;
    }
    place.send_replace(Some(Arc::new(Target {
        entry: Mutex::new(entry.clone()),
        hurry: Notify::new(),
        member: Mutex::new(member),
    })));
    true
}

/// What both memberships need.
struct Work<'a, S> {
    desk: &'a Desk,
    keys: Keys,
    card: CardKind,
    status: watch::Sender<Option<Document>>,
    started: Instant,
    say: &'a S,
    our_address: Cell<Option<Ipv4Addr>>,
    /// The newest snapshot of each space, by the key of its server. Whoever leaves a space and
    /// comes back must not be given an older one, which may allow more.
    seen: RefCell<HashMap<PeerId, Rc<Cell<Option<Position>>>>>,
}

impl<S: Fn(String) + Clone + Send + Sync + 'static> Work<'_, S> {
    /// In the space in use, until the service stops.
    async fn stay_connected(&self) {
        let mut targets = self.desk.in_use.subscribe();
        while !*self.desk.over.borrow() {
            let Some(target) = targets.borrow_and_update().clone() else {
                tokio::select! {
                    () = self.desk.is_over() => {}
                    _ = targets.changed() => {}
                }
                continue;
            };
            let attempt = self.attempt(&target, false);
            let membership = self.membership(&attempt, StatusPlace::Always(self.status.clone()));
            let member = lock(&target.member).take();
            let other_place = async {
                tokio::select! {
                    () = self.desk.is_over() => {}
                    _ = targets.changed() => {}
                }
            };
            membership
                .keep(member, other_place)
                .await
                .expect("this owner never has enough");
        }
    }

    /// Asks a new space to let this device in, while the old one goes on.
    async fn join_the_next(&self) {
        let mut targets = self.desk.joining.subscribe();
        while !*self.desk.over.borrow() {
            let target = targets.borrow_and_update().clone();
            let let_in = async {
                match &target {
                    Some(target) => self.desk.take_over(target, self.let_in(target).await),
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                () = self.desk.is_over() => {}
                _ = targets.changed() => {}
                () = let_in => {}
            }
        }
    }

    async fn let_in(&self, target: &Arc<Target>) -> Member {
        let attempt = self.attempt(target, true);
        let membership = self.membership(&attempt, StatusPlace::Nowhere);
        loop {
            let asked = membership.ask_to_join().await;
            let member = asked.expect("this owner never has enough");
            match membership.try_on(&member).await {
                Ok(()) => return member,
                Err(error) => attempt.turn(News::InTheWay(error)),
            }
            tokio::select! {
                () = sleep(ASK_EVERY) => {}
                () = target.hurry.notified() => {}
            }
        }
    }

    fn attempt<'a>(&'a self, target: &'a Arc<Target>, next: bool) -> Attempt<'a> {
        Attempt {
            desk: self.desk,
            keys: &self.keys,
            target,
            next,
        }
    }

    fn membership<'a>(
        &'a self,
        attempt: &'a Attempt<'a>,
        status: StatusPlace,
    ) -> Membership<'a, Attempt<'a>, S> {
        let server = lock(&attempt.target.entry).key.join.clone();
        let held = Rc::clone(self.seen.borrow_mut().entry(server.server).or_default());
        Membership {
            client: Client {
                server,
                path: self.keys.path.clone(),
            },
            tunnel: self.keys.tunnel.clone(),
            owner: attempt,
            card: self.card,
            status,
            started: self.started,
            say: self.say.clone(),
            held,
            our_address: &self.our_address,
            map_port: self.desk.map_port.subscribe(),
        }
    }
}

/// Whoever wants this device in one space. Nothing is ever enough to give up.
struct Attempt<'a> {
    desk: &'a Desk,
    keys: &'a Keys,
    target: &'a Arc<Target>,
    /// Whether it should take the place of the one in use.
    next: bool,
}

const WAITS: &str = "the admin has to approve this device";

impl Attempt<'_> {
    fn turn(&self, news: News) {
        let mut inside = lock(&self.desk.state);
        let place = match self.next {
            false => &self.desk.in_use,
            true => &self.desk.joining,
        };
        // Somebody may have decided otherwise. Then this is no longer of interest.
        if !is_current(place, self.target) {
            return;
        }
        match &news {
            News::Connected(snapshot) | News::Changed(snapshot) => {
                inside.called = Some(snapshot.device.name.to_string());
                self.learn_name(&mut inside, snapshot);
            }
            // Also if a pause or something on this computer keeps it from connecting.
            News::Approved(_, snapshot) => self.learn_name(&mut inside, snapshot),
            _ => {}
        }
        let view = match self.next {
            false => &mut inside.here,
            true => &mut inside.next,
        };
        let (phase, why) = match news {
            News::Approved(..) | News::Changed(_) => return,
            News::Pending(_) => (Phase::Waiting, Some(WAITS.into())),
            // Still the last word of the control server.
            News::Silent | News::Unreachable(_) if view.phase == Phase::Refused => return,
            News::Silent if view.phase == Phase::Waiting => return,
            // What became of the last question says more. And a log that changes between the two
            // for days would be full of it.
            News::Silent if view.phase == Phase::Connecting && view.why.is_some() => return,
            News::Silent => (
                Phase::Connecting,
                Some("the control server has not answered yet. It may be off, or unreachable from here".into()),
            ),
            News::Unreachable(error) if view.phase == Phase::Waiting => (
                Phase::Waiting,
                Some(format!("{WAITS}. Right now there is no valid answer: {error}")),
            ),
            News::Unreachable(error) => (
                Phase::Connecting,
                Some(format!("cannot sign in yet, trying again: {error}")),
            ),
            News::Refused(error) => (Phase::Refused, Some(error.to_string())),
            News::Connected(_) => (Phase::Connected, None),
            News::LeaseEnded => (
                Phase::CutOff,
                Some("the lease ended. Nothing passes until the control server answers".into()),
            ),
            News::Unusable(error) => (
                Phase::Failed,
                Some(format!(
                    "this device cannot use what the control server says, so nothing passes: {error}"
                )),
            ),
            News::InTheWay(error) => (Phase::Failed, Some(error.to_string())),
        };
        if view.turn(phase, why.clone()) {
            let server = &lock(&self.target.entry).key.join.address;
            let why = why.map(|why| format!(": {why}")).unwrap_or_default();
            (self.desk.say)(format!("{server}: {}{why}", word(phase)));
        }
    }

    fn learn_name(&self, inside: &mut Inside, snapshot: &Snapshot) {
        let id = lock(&self.target.entry).id();
        if let Some(spaces) = &mut inside.spaces
            && spaces.learn_name(&id, snapshot.network.name.as_str())
            && let Err(error) = spaces.write(&self.desk.folder)
        {
            (self.desk.say)(error);
        }
    }
}

/// For the log.
fn word(phase: Phase) -> &'static str {
    match phase {
        Phase::NoSpace => "no space",
        Phase::Connecting => "connecting",
        Phase::Waiting => "waiting",
        Phase::Connected => "connected",
        Phase::Paused => "paused",
        Phase::CutOff => "cut off",
        Phase::Refused => "refused",
        Phase::Failed => "failed",
        Phase::Unknown => "unknown",
    }
}

impl Owner for Attempt<'_> {
    fn hears(&self, news: News) -> Result<(), Error> {
        self.turn(news);
        Ok(())
    }

    fn wish(&self) -> Registration {
        let entry = lock(&self.target.entry);
        introduction(&entry.key, entry.name.clone(), self.keys)
    }

    async fn hurry(&self) {
        self.target.hurry.notified().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A server that swallows everything can stay away for weeks, and the log of Windows is short.
    #[test]
    fn a_server_that_stays_silent_is_two_lines_in_the_log() {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&lines);
        let say = Box::new(move |line| lock(&log).push(line));
        let (_, status) = watch::channel(None);
        let desk = Desk::new(PathBuf::new(), status, say);
        let keys = Keys {
            tunnel: meshnet_engine::PrivateKey::generate(),
            path: meshnet_control_domain::Identity::generate(),
        };
        assert!(aim(&desk.in_use, &spaces::tests::entry("a"), None));
        let target = desk.in_use.borrow().clone().unwrap();
        let attempt = Attempt {
            desk: &desk,
            keys: &keys,
            target: &target,
            next: false,
        };
        let gone: Error = "took too long".into();
        for _ in 0..5 {
            attempt.turn(News::Silent);
            attempt.turn(News::Unreachable(&gone));
        }
        let lines = lock(&lines);
        assert_eq!(lines.len(), 2, "{lines:#?}");
        assert!(lines[0].contains("has not answered yet") && lines[1].contains("took too long"));
    }
}
