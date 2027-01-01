//! The service as a program of its own, told what to do through its place for commands. On this
//! computer only, without a virtual card and without special rights.

#[path = "../../control/tests/common/mod.rs"]
mod common;
mod managed;

use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::{Child, Command as Program, Output},
    sync::{
        Mutex,
        atomic::{AtomicU32, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use common::{TestDevice, TestFolder, TestServer, limits};
use managed::{FakeServer, Line, PREFIX};
use meshnet_control_domain::{ClientTls, Identity, Join, JoinSecret, SpaceKey, snapshot::Relay};
use meshnet_engine::{Keys, PrivateKey};
use meshnet_storage::Settings;
use meshnet_telemetry::{
    Command, FetchError, Location, Peer, Phase, RefusedKind, Reply, Session, State, Status,
    command, fetch,
};
use meshnet_tls::{Acceptor, Certificate};
use serde_json::{Value, json};
use tokio::{
    io::copy_bidirectional,
    net::{TcpListener, TcpStream},
    time::sleep,
};

const AGENT: &str = env!("CARGO_BIN_EXE_meshnet-agent");
/// Set only where a network card changes nothing for anybody else, see `mod card`.
const REAL_CARD: &str = "MESHNET_TEST_WITH_A_REAL_CARD";
/// For anything that a slow computer may delay.
const PATIENCE: Duration = Duration::from_secs(40);

struct Service {
    child: Child,
    folder: TestFolder,
    output: TestFolder,
    status: Location,
    commands: Location,
    /// Everything that it has ever answered.
    answers: Mutex<String>,
}

impl Service {
    async fn start(name: &str) -> Self {
        Self::start_in(TestFolder::new(&format!("service-{name}"))).await
    }

    /// Returns when it answers.
    async fn start_in(folder: TestFolder) -> Self {
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        let number = NUMBER.fetch_add(1, Relaxed);
        let id = format!("st15s-{}-{number}", std::process::id());
        let place = |what: &str| {
            let place: OsString = if cfg!(windows) {
                format!(r"\\.\pipe\meshnet-{id}-{what}").into()
            } else {
                std::env::temp_dir().join(format!("{id}-{what}")).into()
            };
            Location::try_from(place).unwrap()
        };
        let output = TestFolder::new(&format!("service-output-{number}"));
        fs::create_dir(&output.0).unwrap();
        let (status, commands) = (place("status"), place("control"));
        let service = Self {
            child: Self::spawn(&folder.0, &output.0, &status, &commands),
            folder,
            output,
            status,
            commands,
            answers: Mutex::default(),
        };
        service.until(|_| true).await;
        service
    }

    fn spawn(folder: &Path, output: &Path, status: &Location, commands: &Location) -> Child {
        let log = fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(output.join("log"))
            .unwrap();
        Program::new(AGENT)
            .arg("service")
            .arg(folder)
            .args(["--socket", &status.to_string()])
            .args(["--commands", &commands.to_string()])
            .args(std::env::var_os(REAL_CARD).is_none().then_some("--probe"))
            .stderr(log.try_clone().unwrap())
            .stdout(log)
            .spawn()
            .unwrap()
    }

    /// As after a power cut.
    async fn restart(&mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
        self.child = Self::spawn(&self.folder.0, &self.output.0, &self.status, &self.commands);
        self.until(|_| true).await;
    }

    async fn tell(&self, command: Command) -> Reply {
        let reply = meshnet_telemetry::command(&self.commands, &command)
            .await
            .unwrap_or_else(|error| panic!("{command:?}: {error}\n{}", self.log()));
        let mut answers = self.answers.lock().unwrap();
        *answers += &serde_json::to_string(&reply).unwrap();
        reply
    }

    /// What must work.
    async fn does(&self, command: Command) -> State {
        let reply = self.tell(command).await;
        assert_eq!(reply.refused, None);
        reply.state
    }

    async fn refuses(&self, command: Command, kind: RefusedKind) {
        let refused = self.tell(command).await.refused.expect("not refused");
        assert_eq!(refused.kind, kind, "{}", refused.text);
    }

    async fn join(&self, key: impl ToString) -> State {
        self.does(join(key)).await
    }

    /// Asks until the state fits.
    async fn until(&self, fits: impl Fn(&State) -> bool) -> State {
        let start = Instant::now();
        loop {
            let found = match command(&self.commands, &Command::Look).await {
                Ok(reply) if fits(&reply.state) => return reply.state,
                Ok(reply) => format!("{:#?}", reply.state),
                Err(FetchError::NotRunning) => "not running".into(),
                Err(error) => panic!("{error}"),
            };
            if start.elapsed() > PATIENCE {
                panic!("never fitted: {found}\n{}", self.log());
            }
            sleep(Duration::from_millis(50)).await;
        }
    }

    async fn phase(&self, phase: Phase) -> State {
        self.until(|state| state.phase == phase).await
    }

    /// With the document for `meshnet status`, which comes a moment later.
    async fn connected(&self) -> (State, Status) {
        let state = self.until(|state| state.status.is_some()).await;
        assert_eq!(state.phase, Phase::Connected);
        let status = state.status.clone().unwrap();
        (state, status)
    }

    fn log(&self) -> String {
        fs::read_to_string(self.output.0.join("log")).unwrap()
    }

    async fn says(&self, text: &str, times: usize) {
        let start = Instant::now();
        while self.log().matches(text).count() < times {
            assert!(
                start.elapsed() < PATIENCE,
                "never {text:?}:\n{}",
                self.log()
            );
            sleep(Duration::from_millis(50)).await;
        }
    }

    fn spaces_file(&self) -> PathBuf {
        self.folder.0.join("spaces.json")
    }

    fn keys(&self) -> Keys {
        let file = |name| self.folder.0.join("node").join(name);
        Keys::from_files(file("tunnel.key"), file("path.key")).unwrap()
    }

    /// Neither the log nor any answer may contain a secret.
    fn has_kept(&self, secrets: &[&SpaceKey]) {
        let said = self.log() + &self.answers.lock().unwrap();
        assert!(said.contains("device fingerprint"));
        let read = |name| fs::read_to_string(self.folder.0.join("node").join(name)).unwrap();
        for own in ["tunnel.key", "path.key"].map(read) {
            assert!(!said.contains(own.trim()));
        }
        for key in secrets {
            let key = key.to_string();
            let (_, letters) = key.split_once('/').expect("a key with a secret");
            assert!(!said.contains(letters), "{said}");
        }
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        for place in [&self.status, &self.commands] {
            let _ = fs::remove_file(place.to_string());
        }
    }
}

fn join(key: impl ToString) -> Command {
    Command::Join {
        key: key.to_string(),
        name: None,
    }
}

fn join_as(name: &str, key: impl ToString) -> Command {
    Command::Join {
        key: key.to_string(),
        name: Some(name.into()),
    }
}

fn with_secret(join: &Join) -> SpaceKey {
    SpaceKey {
        join: join.clone(),
        secret: Some(JoinSecret::generate()),
    }
}

fn json_changes(changes: Value) -> managed::Changes {
    std::sync::Arc::new(Mutex::new(changes))
}

fn real_server(name: &str, settings: &Settings) -> TestServer {
    TestServer::start_as(name, PREFIX, settings, limits(), true)
}

async fn admin(server: &TestServer, method: &str, target: &str, body: Value) -> Value {
    let (status, answer) = server.admin(method, target, body).await;
    assert!((200..300).contains(&status), "{target}: {answer}");
    answer
}

async fn approve(server: &TestServer, id: u64, state: &State) {
    let fingerprint = state.device.fingerprint.as_ref().unwrap().to_string();
    let target = format!("/v1/admin/devices/{id}/approve");
    admin(server, "POST", &target, json!({"fingerprint": fingerprint})).await;
}

fn server_of(space: &Option<meshnet_telemetry::Space>) -> String {
    space.as_ref().expect("no space").server.to_string()
}

#[tokio::test]
async fn it_runs_without_a_space_and_says_what_is_wrong_with_a_command() {
    let mut service = Service::start("alone").await;
    let state = service.does(Command::Look).await;
    assert_eq!((state.phase, state.may_change), (Phase::NoSpace, true));
    assert_eq!(
        (&state.space, &state.joining, &state.why),
        (&None, &None, &None)
    );
    let fingerprint = state.device.fingerprint.clone().expect("no keys");
    assert!(!state.device.name.to_string().is_empty());
    // At the other place somebody is there, but has nothing to tell.
    let nothing = fetch(&service.status).await;
    assert!(
        matches!(nothing, Err(FetchError::NotRunning)),
        "{nothing:?}"
    );

    for command in [
        Command::Pause,
        Command::Resume,
        Command::Leave { space: None },
    ] {
        service.refuses(command, RefusedKind::NoSpace).await;
    }
    let somewhere = || Some("0123456789abcdef".to_string());
    let leave = Command::Leave { space: somewhere() };
    service.refuses(leave, RefusedKind::UnknownSpace).await;
    let space = somewhere().unwrap();
    service
        .refuses(Command::Use { space }, RefusedKind::UnknownSpace)
        .await;
    let nobody = Join {
        address: "127.0.0.1:9".into(),
        server: Identity::generate().id(),
        tls: ClientTls::PublicCa,
    };
    let without_tls = Join {
        tls: ClientTls::None,
        ..nobody.clone()
    };
    for key in [
        "",
        "mesh.example.org",
        &nobody.to_string()[..90],
        &without_tls.to_string(),
    ] {
        service.refuses(join(key), RefusedKind::BadKey).await;
    }
    let badly_named = join_as("Büro", &nobody);
    service.refuses(badly_named, RefusedKind::BadName).await;
    assert!(!service.spaces_file().exists(), "nothing was to be written");

    // The keys are made once.
    service.restart().await;
    let state = service.does(Command::Look).await;
    assert_eq!(state.device.fingerprint, Some(fingerprint));
}

/// In no space, so that the real router of this computer is asked for nothing.
#[tokio::test]
async fn whether_the_router_is_asked_is_remembered() {
    let mut service = Service::start("port").await;
    assert!(!service.does(Command::Look).await.map_port);
    service.does(Command::MapPort { on: false }).await;
    assert!(!service.spaces_file().exists(), "that was no news");
    for on in [true, false] {
        assert_eq!(service.does(Command::MapPort { on }).await.map_port, on);
        service.restart().await;
        let state = service.does(Command::Look).await;
        assert_eq!((state.map_port, state.phase), (on, Phase::NoSpace));
    }
    assert!(service.log().contains("says: MapPort(on)"));
}

/// With the real control server, from the first question to the end.
#[tokio::test]
async fn a_device_joins_waits_connects_pauses_and_leaves() {
    let server = real_server("service-real", &Settings::default());
    let mut service = Service::start("real").await;
    let state = service.does(join_as("desk", &server.join)).await;
    assert_eq!(server_of(&state.space), server.join.address);
    assert_eq!(state.space.unwrap().name, None);
    let state = service.phase(Phase::Waiting).await;
    assert_eq!(
        state.why.unwrap().to_string(),
        "the admin has to approve this device"
    );
    let list = admin(&server, "GET", "/v1/admin/devices", Value::Null).await;
    let device = &list["devices"][0];
    assert_eq!(device["name"], "desk");
    assert_eq!(
        device["fingerprint"],
        state.device.fingerprint.as_ref().unwrap().to_string()
    );

    let rename = json!({"name": "office-desk"});
    approve(&server, 1, &service.does(Command::Look).await).await;
    admin(&server, "PATCH", "/v1/admin/devices/1", rename).await;
    let (state, status) = service.connected().await;
    assert_eq!(state.why, None);
    assert_eq!(state.space.unwrap().name, Some("home".into()));
    assert_eq!(status.device.address.to_string(), "10.77.0.2");
    assert_eq!(status.device.port_mapping, None, "nobody has asked for it");
    let state = service
        .until(|state| state.device.name == "office-desk".into())
        .await;
    assert_eq!(state.phase, Phase::Connected);
    // Whether another network of this computer has the same addresses is looked at all the time.
    let looked = |state: &State| state.status.as_ref().is_some_and(|s| s.clashes.is_some());
    service.until(looked).await;
    let document = fetch(&service.status).await.unwrap();
    assert_eq!(
        Status::from_json(&document).unwrap().device.name,
        "office-desk".into()
    );

    let state = service.does(Command::Pause).await;
    assert_eq!((state.phase, state.status), (Phase::Paused, None));
    let quiet = Instant::now();
    while fetch(&service.status).await.is_ok() {
        assert!(quiet.elapsed() < PATIENCE, "it goes on after a pause");
    }
    service.does(Command::Pause).await;
    assert_eq!(service.does(Command::Resume).await.phase, Phase::Connecting);
    service.connected().await;

    // A pause does not outlive the service, and what it knows does.
    service.does(Command::Pause).await;
    service.restart().await;
    let state = service.does(Command::Look).await;
    assert_eq!(state.space.unwrap().name, Some("home".into()));
    service.connected().await;

    let state = service.does(Command::Leave { space: None }).await;
    assert_eq!((state.phase, state.spaces.len()), (Phase::NoSpace, 0));
    let file = fs::read_to_string(service.spaces_file()).unwrap();
    assert!(!file.contains(&server.join.server.to_string()), "{file}");
    // With the same keys it is still the same device.
    service.join(&server.join).await;
    service.connected().await;

    admin(&server, "DELETE", "/v1/admin/devices/1", Value::Null).await;
    let state = service.phase(Phase::Refused).await;
    assert!(state.why.unwrap().to_string().contains("removed"));
    assert_eq!(state.status, None);
}

/// Whoever pastes a key over remote desktop must not lose the connection.
#[tokio::test]
async fn the_old_space_stays_until_the_new_one_lets_us_in() {
    let old = FakeServer::start(300, Default::default()).await;
    let new = FakeServer::start(300, Default::default()).await;
    let (old_key, new_key) = (with_secret(&old.join), with_secret(&new.join));
    let service = Service::start("two").await;
    service.join(&old_key).await;
    service.connected().await;
    let still_there = |state: &State| {
        assert_eq!(state.phase, Phase::Connected, "{}", service.log());
        assert_eq!(server_of(&state.space), old.join.address);
    };

    // One that nobody answers for.
    let port = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let nobody = with_secret(&Join {
        address: port.local_addr().unwrap().to_string(),
        ..new.join.clone()
    });
    drop(port);
    still_there(&service.join(&nobody).await);
    let state = service
        .until(|s| s.joining.as_ref().is_some_and(|new| new.why.is_some()))
        .await;
    still_there(&state);
    let joining = state.joining.unwrap();
    assert_eq!(joining.phase, Phase::Connecting);
    assert_eq!(joining.space.server.to_string(), nobody.join.address);

    // One that rejects us, then wants us to wait, and that does not work here.
    new.say(json!({"state": "rejected"}));
    still_there(&service.join(&new_key).await);
    let joins =
        |phase| move |state: &State| state.joining.as_ref().is_some_and(|new| new.phase == phase);
    still_there(&service.until(joins(Phase::Refused)).await);
    new.say(json!({"state": "pending"}));
    // Whoever tries again does not have to wait for the minute to end, nor hears the old answer.
    let state = service.join(&new_key).await;
    assert_eq!(state.joining.unwrap().phase, Phase::Connecting);
    still_there(&service.until(joins(Phase::Waiting)).await);
    new.say(json!({"network": {"prefix": "11.0.0.0/24"}, "device": {"address": "11.0.0.2"}}));
    let state = service.until(joins(Phase::Failed)).await;
    still_there(&state);
    let why = state.joining.unwrap().why.unwrap().to_string();
    assert!(why.contains("private"), "{why}");
    let connections = service.log().matches("using signed snapshot").count();
    assert_eq!(connections, 1, "{}", service.log());

    // Only now it takes over.
    new.say(json!({"network": {"name": "work"}, "device": {"address": "10.77.0.9"}}));
    let state = service.until(|state| state.joining.is_none()).await;
    assert_eq!(server_of(&state.space), new.join.address);
    let (state, status) = service.connected().await;
    assert_eq!(status.device.address.to_string(), "10.77.0.9");
    let names: Vec<_> = state.spaces.iter().map(|s| s.name.clone()).collect();
    assert_eq!(names, [Some("work".into()), Some("home".into())]);

    // And back, with what is written down.
    let space = state.spaces[1].id.to_string();
    service
        .does(Command::Use {
            space: space.clone(),
        })
        .await;
    let state = service
        .until(|state| state.joining.is_none() && state.status.is_some())
        .await;
    assert_eq!(server_of(&state.space), old.join.address);
    let gone = service.does(Command::Leave { space: Some(space) }).await;
    assert_eq!(gone.phase, Phase::NoSpace);
    assert_eq!(gone.spaces.len(), 1);
    service.has_kept(&[&old_key, &new_key, &nobody]);
}

/// Nothing passes during a pause, whatever else somebody wants.
#[tokio::test]
async fn joining_during_a_pause_does_not_end_it() {
    let old = FakeServer::start(300, Default::default()).await;
    let new = FakeServer::start(300, Default::default()).await;
    new.say(json!({"network": {"name": "work"}}));
    let service = Service::start("paused").await;
    service.join(&old.join).await;
    service.connected().await;
    service.does(Command::Pause).await;
    assert_eq!(service.join(&new.join).await.phase, Phase::Paused);
    let state = service.until(|state| state.joining.is_none()).await;
    assert_eq!(server_of(&state.space), new.join.address);
    assert_eq!(state.phase, Phase::Paused);
    assert_eq!(service.log().matches("using signed snapshot").count(), 1);
    // `meshnet use work` needs a name, and the server has said it.
    assert_eq!(state.space.unwrap().name, Some("work".into()));
    service.does(Command::Resume).await;
    service.connected().await;
}

/// A server that is somebody else's by now, or an old copy of it, could bring back a right that
/// was taken away. Which way we came from does not matter.
#[tokio::test]
async fn an_older_answer_is_refused_whatever_happened_in_between() {
    let old = FakeServer::start(300, Default::default()).await;
    let new = FakeServer::start(300, Default::default()).await;
    new.say(json!({"version": 9}));
    let service = Service::start("older").await;
    service.join(&old.join).await;
    service.connected().await;
    service.join(&new.join).await;
    service.until(|state| state.joining.is_none()).await;
    service.connected().await;
    let more = json!({"version": 3,
        "peers": [{"id": 2, "name": "desk", "address": "10.77.0.3",
            "path_id": Identity::generate().id().to_string(),
            "tunnel_key": PrivateKey::generate().public_key().to_string()}],
        "rules": [{"source": 2, "destination": 1, "service": "tcp/22"}]});
    new.say(more);
    // Right after the change of space, nobody has asked the new server in vain yet.
    service.says("version 3, older than the version 9", 1).await;

    let old_one = |state: &State| {
        let why = state
            .why
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_default();
        why.contains("version 3, older than the version 9")
    };
    service.does(Command::Pause).await;
    service.does(Command::Resume).await;
    assert_eq!(service.until(old_one).await.phase, Phase::Connecting);
    let state = service.does(Command::Look).await;
    let [here, there] = [0, 1].map(|n| state.spaces[n].id.to_string());
    service.does(Command::Use { space: there }).await;
    service.until(|state| state.joining.is_none()).await;
    service.connected().await;
    service
        .does(Command::Use {
            space: here.clone(),
        })
        .await;
    let refused = |state: &State| {
        let why = state.joining.as_ref().and_then(|new| new.why.as_ref());
        why.is_some_and(|why| why.to_string().contains("older than the version 9"))
    };
    assert_eq!(service.until(refused).await.phase, Phase::Connected);
    // Not even whoever forgets the space and joins it again.
    service.does(Command::Leave { space: Some(here) }).await;
    service.join(&new.join).await;
    service.until(refused).await;
    let log = service.log();
    assert!(!log.contains("peers: 1"), "{log}");
}

/// Such as a firewall that swallows everything.
#[tokio::test]
async fn a_server_that_never_answers_is_a_reason() {
    let server = FakeServer::start(300, Default::default()).await;
    let silent = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let join = Join {
        address: silent.local_addr().unwrap().to_string(),
        ..server.join.clone()
    };
    let service = Service::start("silent").await;
    service.join(&join).await;
    let start = Instant::now();
    let _never_answered = silent.accept().await.unwrap();
    let state = service.until(|state| state.why.is_some()).await;
    // Long before `meshnet join` stops looking, which is after 20 seconds.
    assert!(
        start.elapsed() < Duration::from_secs(15),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(state.phase, Phase::Connecting);
    let why = state.why.unwrap().to_string();
    assert!(why.contains("has not answered yet"), "{why}");

    // Now the way is open. Whoever tries again does not wait until the first question ends.
    tokio::spawn(async move {
        loop {
            let (mut device, _) = silent.accept().await.unwrap();
            let mut there = TcpStream::connect(&server.join.address).await.unwrap();
            tokio::spawn(async move { copy_bidirectional(&mut device, &mut there).await });
        }
    });
    let start = Instant::now();
    assert_eq!(service.join(&join).await.why, None);
    service.connected().await;
    assert!(
        start.elapsed() < Duration::from_secs(10),
        "{:?}",
        start.elapsed()
    );
}

/// The space has moved to another address, and somebody decides to stay with the old one.
#[tokio::test]
async fn whoever_chooses_the_space_in_use_calls_the_other_one_off() {
    let server = FakeServer::start(300, Default::default()).await;
    let line = Line::to(&server.join).await;
    let other = FakeServer::start(300, json_changes(json!({"state": "pending"}))).await;
    let service = Service::start("stays").await;
    service.join(&server.join).await;
    let (state, _) = service.connected().await;
    let here = state.space.unwrap().id.to_string();

    line.cut(true);
    let state = service.join(&line.join).await;
    let joining = state
        .joining
        .expect("the old way stays until the new one works");
    assert_eq!(joining.space.id.to_string(), here);
    assert_eq!(joining.space.server.to_string(), line.join.address);
    let state = service
        .does(Command::Use {
            space: here.clone(),
        })
        .await;
    assert_eq!((state.phase, &state.joining), (Phase::Connected, &None));
    assert_eq!(server_of(&state.space), server.join.address);

    // And another space, which then hears nothing of us any more.
    service.join(&other.join).await;
    let waits = |state: &State| {
        state
            .joining
            .as_ref()
            .is_some_and(|new| new.phase == Phase::Waiting)
    };
    service.until(waits).await;
    let state = service.does(Command::Use { space: here }).await;
    assert_eq!((state.phase, state.joining), (Phase::Connected, None));
    let asked = || other.registrations.lock().unwrap().len();
    // One question may be on its way.
    sleep(Duration::from_secs(1)).await;
    let before = asked();
    other.say(json!({}));
    sleep(Duration::from_secs(7)).await;
    assert_eq!(asked(), before, "it goes on asking");
    let state = service.does(Command::Look).await;
    assert_eq!(server_of(&state.space), server.join.address);
    assert_eq!(service.log().matches("using signed snapshot").count(), 1);
}

#[tokio::test]
async fn the_secret_opens_the_door_and_is_never_sent() {
    let server = FakeServer::start(300, Default::default()).await;
    let service = Service::start("secret").await;
    service.join(&server.join).await;
    service.connected().await;
    let last = || server.registrations.lock().unwrap().last().unwrap().clone();
    assert!(!last().contains("admission"), "there is no secret to show");

    server.say(json!({"state": "pending"}));
    service.does(Command::Pause).await;
    service.does(Command::Resume).await;
    service.phase(Phase::Waiting).await;
    // The same space with its key: no other membership, and nobody waits.
    let key = with_secret(&server.join);
    let state = service.join(&key).await;
    assert_eq!(state.joining, None);
    let start = Instant::now();
    while !server.was_shown(&key, service.keys().path.id()) {
        assert!(start.elapsed() < PATIENCE, "{}", last());
        sleep(Duration::from_millis(50)).await;
    }
    let letters = key.to_string().split_once('/').unwrap().1.to_owned();
    for registration in server.registrations.lock().unwrap().iter() {
        assert!(!registration.contains(&letters));
    }
    service.has_kept(&[&key]);
}

/// The same with the real control server: whoever has the key is in, and an old line only asks.
#[tokio::test]
async fn a_key_opens_a_space_and_a_deleted_one_is_explained() {
    let server = real_server("service-key", &Settings::default());
    let lab = json!({"name": "lab", "prefix": "10.78.0.0/24", "admission": "key",
        "members_may": ["ping"]});
    admin(&server, "POST", "/v1/admin/networks", lab).await;
    let answer = admin(&server, "GET", "/v1/admin/networks/lab/key", Value::Null).await;
    let key: SpaceKey = answer["key"].as_str().unwrap().parse().unwrap();
    let (a, b) = tokio::join!(Service::start("key-a"), Service::start("key-b"));
    a.does(join_as("desk", &key)).await;
    let (state, status) = a.connected().await;
    assert_eq!(state.space.unwrap().name, Some("lab".into()));
    assert_eq!(status.device.name, "desk".into());
    // Somebody has the name already.
    b.does(join_as("desk", &key)).await;
    let (state, _) = b.connected().await;
    assert_eq!(state.device.name, "desk-2".into());
    a.says("peers: 1, rules: 2", 1).await;
    a.has_kept(&[&key]);

    // The line from before has no secret, so the admin decides. A space without members can
    // be deleted, also while somebody waits.
    let empty = json!({"name": "empty", "prefix": "10.79.0.0/24", "admission": "key"});
    admin(&server, "POST", "/v1/admin/networks", empty).await;
    let answer = admin(&server, "GET", "/v1/admin/networks/empty/key", Value::Null).await;
    let key: SpaceKey = answer["key"].as_str().unwrap().parse().unwrap();
    a.does(join_as("desk", &key.join)).await;
    let joins = |state: &State| state.joining.as_ref().map(|new| new.phase);
    a.until(|state| joins(state) == Some(Phase::Waiting)).await;
    admin(&server, "DELETE", "/v1/admin/networks/empty", Value::Null).await;
    let gone = |state: &State| {
        let why = state.joining.as_ref().and_then(|new| new.why.as_ref());
        why.is_some_and(|why| why.to_string().contains("no longer exists there"))
    };
    let state = a.until(gone).await;
    assert_eq!(state.phase, Phase::Connected);
}

#[tokio::test]
async fn a_space_that_is_gone_is_explained() {
    let server = real_server("service-gone", &Settings::default());
    let elsewhere = Join {
        server: Identity::generate().id(),
        ..server.join.clone()
    };
    let service = Service::start("gone").await;
    service.join(&elsewhere).await;
    let state = service.until(|state| state.why.is_some()).await;
    assert_eq!(state.phase, Phase::Connecting);
    let why = state.why.unwrap().to_string();
    assert!(
        why.contains("no longer exists there, or the key is wrong"),
        "{why}"
    );
}

#[tokio::test]
async fn after_a_refusal_it_asks_again_each_minute() {
    let server = FakeServer::start(300, Default::default()).await;
    let service = Service::start("refused").await;
    service.join(&server.join).await;
    service.connected().await;
    server.say(json!({"state": "removed"}));
    let state = service.phase(Phase::Refused).await;
    assert!(state.why.unwrap().to_string().contains("removed"));
    let refused = Instant::now();
    let asked = || server.registrations.lock().unwrap().len();
    sleep(Duration::from_secs(2)).await;
    let before = asked();
    // The admin has changed their mind, and the device is somebody else now.
    server.say(json!({"device": {"address": "10.77.0.7"}, "version": 2}));
    let start = Instant::now();
    while service.does(Command::Look).await.phase == Phase::Refused {
        assert!(
            start.elapsed() < Duration::from_secs(90),
            "{}",
            service.log()
        );
        sleep(Duration::from_millis(200)).await;
    }
    assert!(
        refused.elapsed() > Duration::from_secs(50),
        "{}",
        service.log()
    );
    assert_eq!(asked(), before + 1);
    let (_, status) = service.connected().await;
    assert_eq!(status.device.address.to_string(), "10.77.0.7");
}

#[tokio::test]
async fn without_an_answer_it_is_cut_off_when_the_lease_ends() {
    let server = FakeServer::start(8, Default::default()).await;
    let line = Line::to(&server.join).await;
    let service = Service::start("cut").await;
    service.join(&line.join).await;
    service.connected().await;
    line.cut(true);
    let state = service.phase(Phase::CutOff).await;
    assert_eq!(state.status, None);
    let nothing = fetch(&service.status).await;
    assert!(
        matches!(nothing, Err(FetchError::NotRunning)),
        "{nothing:?}"
    );
    line.cut(false);
    service.connected().await;
}

#[tokio::test]
async fn another_address_and_an_unusable_answer_do_not_end_the_service() {
    let server = FakeServer::start(300, Default::default()).await;
    let service = Service::start("moved").await;
    service.join(&server.join).await;
    service.connected().await;
    server.say(json!({"version": 2, "device": {"address": "10.77.0.5"}}));
    let at = |address: &str| {
        let address = address.to_owned();
        move |state: &State| {
            let status = state.status.as_ref();
            status.is_some_and(|status| status.device.address.to_string() == address)
        }
    };
    service.until(at("10.77.0.5")).await;
    server.say(json!({"version": 3,
        "relay": {"address": "127.0.0.1:9", "name": "relay", "tls": "none"}}));
    let state = service.phase(Phase::Failed).await;
    let why = state.why.unwrap().to_string();
    assert!(
        why.contains("nothing passes: managed connections require a TLS relay"),
        "{why}"
    );
    server.say(json!({"version": 4}));
    service.until(at("10.77.0.2")).await;
}

/// The relay leads from one probe to the other, as if they were in different places.
async fn start_relay() -> (meshnet_relay::Relay, Settings) {
    let folder = TestFolder::new("service-relay");
    let certificate = Certificate::make(&folder.0).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let relay = meshnet_relay::Relay::new(meshnet_relay::Config::new("lab", Vec::new()));
    let server = relay.clone();
    let acceptor = Acceptor::tls(&certificate);
    tokio::spawn(async move { server.serve(listener, acceptor).await });
    let settings = Settings {
        relay: Some(Relay {
            address,
            name: "lab".into(),
            tls: ClientTls::Pinned(vec![certificate.fingerprint()]),
        }),
        ..Settings::default()
    };
    (relay, settings)
}

/// Two devices talk. A third one joins, may talk to both, and goes again. The two do not
/// notice. Then the right of the two is taken away, and that is the end of it.
#[tokio::test]
async fn a_new_member_does_not_end_a_conversation() {
    let (relay, settings) = start_relay().await;
    let server = real_server("service-talk", &settings);
    let (a, b) = tokio::join!(Service::start("a"), Service::start("b"));
    for (id, name, service) in [(1, "a", &a), (2, "b", &b)] {
        service.does(join_as(name, &server.join)).await;
        let waiting = service.phase(Phase::Waiting).await;
        approve(&server, id, &waiting).await;
    }
    let [a_id, b_id] = [&a, &b].map(|service| service.keys().path.id());
    relay.allow(&[(a_id, b_id)]);
    let rule = |source: u64, destination: u64| json!({"source": source, "destination": destination, "service": "ping"});
    let ours = admin(&server, "POST", "/v1/admin/rules", rule(1, 2)).await;
    admin(&server, "POST", "/v1/admin/rules", rule(2, 1)).await;
    let session = |state: &State| {
        let status = state.status.as_ref()?;
        let to: &Peer = status.peers.first()?;
        match to.session {
            Session::Ready { age_seconds } => Some((age_seconds, to.received.packets)),
            Session::Missing { .. } => None,
        }
    };
    for service in [&a, &b] {
        service.until(|state| session(state).is_some()).await;
        service.says("ping reply from", 1).await;
    }
    let talks = Instant::now();
    let (age, received) = session(&a.does(Command::Look).await).unwrap();

    let third: TestDevice = server.join("third").await;
    let two_more = [rule(third.id, 1), rule(third.id, 2)];
    for rule in two_more {
        admin(&server, "POST", "/v1/admin/rules", rule).await;
    }
    for service in [&a, &b] {
        let peers = |state: &State| state.status.as_ref().is_some_and(|s| s.peers.len() == 2);
        service.until(peers).await;
    }
    let target = format!("/v1/admin/devices/{}", third.id);
    admin(&server, "DELETE", &target, Value::Null).await;
    for service in [&a, &b] {
        service.says("peer third removed", 1).await;
        let replies = service.log().matches("ping reply from").count();
        service.says("ping reply from", replies + 1).await;
    }
    // The same session as before, whose counters have never begun again.
    let state = a.does(Command::Look).await;
    let (age_now, received_now) = session(&state).expect("no session any more");
    let passed = talks.elapsed().as_secs();
    assert!(
        age_now + 2 >= age + passed,
        "{age} {age_now} {passed}\n{}",
        a.log()
    );
    assert!(received_now > received);
    for (service, other) in [(&a, "b"), (&b, "a")] {
        let log = service.log();
        assert_eq!(
            log.matches("encrypted session ready").count(),
            1,
            "{other}: {log}"
        );
        assert!(log.contains("peer third added"), "{log}");
    }

    let target = format!("/v1/admin/rules/{}", ours["id"]);
    admin(&server, "DELETE", &target, Value::Null).await;
    a.says("config reloaded: 1 rule removed", 1).await;
    let replies = a.log().matches("ping reply from").count();
    // Whoever asks is `b` now. More than one round, and nothing answers `a` any more.
    sleep(Duration::from_secs(5)).await;
    assert_eq!(a.log().matches("ping reply from").count(), replies);
}

#[tokio::test]
async fn a_damaged_list_is_not_replaced() {
    let server = FakeServer::start(300, Default::default()).await;
    let key = with_secret(&server.join);
    let mut service = Service::start("damaged").await;
    service.join(&key).await;
    service.connected().await;
    let good = fs::read_to_string(service.spaces_file()).unwrap();
    let damaged = good.replace("\"in_use\"", "\"in_use");
    fs::write(service.spaces_file(), &damaged).unwrap();
    // Left behind by a power cut, with the same secrets.
    let unfinished = service.folder.0.join("spaces.json.new");
    fs::write(&unfinished, &good[..good.len() - 2]).unwrap();
    service.restart().await;
    let state = service.does(Command::Look).await;
    assert_eq!(state.phase, Phase::Failed);
    let why = state.why.unwrap().to_string();
    assert!(why.contains("is damaged at line"), "{why}");
    assert!(!unfinished.exists());
    // "In no space" would be a lie.
    for command in [
        join(&key),
        Command::Pause,
        Command::Resume,
        Command::Leave { space: None },
        Command::Use {
            space: "0123456789abcdef".into(),
        },
    ] {
        let refused = service.tell(command).await.refused.expect("not refused");
        assert_eq!(refused.kind, RefusedKind::Failed);
        assert!(refused.text.to_string().contains("is damaged at line"));
    }
    assert_eq!(fs::read_to_string(service.spaces_file()).unwrap(), damaged);
    // Somebody repairs it, and nobody has to start anything again.
    fs::write(service.spaces_file(), &good).unwrap();
    service.connected().await;
    service.has_kept(&[&key]);
}

/// What cannot be written down would be gone after the next start.
#[tokio::test]
async fn what_cannot_be_written_down_is_not_done() {
    let server = FakeServer::start(300, Default::default()).await;
    let service = Service::start("full").await;
    let in_the_way = service.folder.0.join("spaces.json.new");
    fs::create_dir(&in_the_way).unwrap();
    service
        .refuses(join(&server.join), RefusedKind::Failed)
        .await;
    let state = service.does(Command::Look).await;
    assert_eq!((state.phase, state.spaces.len()), (Phase::NoSpace, 0));
    fs::remove_dir(&in_the_way).unwrap();
    service.join(&server.join).await;
    service.connected().await;
}

/// Half a pair of keys is a problem for a person. New ones would be another device.
#[tokio::test]
async fn a_missing_key_is_a_phase_and_no_reason_to_make_new_ones() {
    let mut service = Service::start("half").await;
    let [tunnel, aside] = ["tunnel.key", "aside"].map(|n| service.folder.0.join("node").join(n));
    fs::rename(&tunnel, &aside).unwrap();
    service.restart().await;
    let state = service.does(Command::Look).await;
    assert_eq!(
        (state.phase, state.device.fingerprint),
        (Phase::Failed, None)
    );
    assert!(state.why.unwrap().to_string().contains("tunnel.key"));
    fs::rename(&aside, &tunnel).unwrap();
    let state = service.phase(Phase::NoSpace).await;
    assert!(state.device.fingerprint.is_some());
}

fn agent(arguments: &[&str]) -> Output {
    Program::new(AGENT).args(arguments).output().unwrap()
}

#[tokio::test]
async fn an_installation_from_before_is_adopted_once() {
    let server = FakeServer::start(300, Default::default()).await;
    let folder = TestFolder::new("service-adopted");
    let place = folder.0.to_str().unwrap();
    let line = server.join.to_string();
    let half = &line[..line.len() - 3];
    let plain = format!("http://127.0.0.1:1#{}", server.join.server);
    for nonsense in [
        &["adopt", place, half, "desk"][..],
        &["adopt", place, &plain, "desk"],
        &["adopt", place, "", "desk"],
        &["adopt", place, &line, "Desk 1"],
        &["adopt", place, &line, "%COMPUTERNAME%"],
    ] {
        let output = agent(nonsense);
        assert_eq!(output.status.code(), Some(1), "{nonsense:?}");
    }
    assert!(!folder.0.exists());
    assert_eq!(agent(&["adopt", place]).status.code(), Some(2));

    let adopted = agent(&["adopt", place, &line, "desk"]);
    assert!(adopted.status.success(), "{adopted:?}");
    let file = fs::read_to_string(folder.0.join("spaces.json")).unwrap();
    let other = FakeServer::start(300, Default::default()).await;
    let again = agent(&["adopt", place, &other.join.to_string()]);
    assert_eq!(again.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&again.stderr).contains("nothing was changed"));
    assert_eq!(
        fs::read_to_string(folder.0.join("spaces.json")).unwrap(),
        file
    );

    let service = Service::start_in(folder).await;
    service.connected().await;
    let registration = server.registrations.lock().unwrap()[0].clone();
    assert!(registration.contains("\"desk\""), "{registration}");
}

#[tokio::test]
async fn a_second_service_ends_and_the_first_goes_on() {
    let service = Service::start("first").await;
    let folder = TestFolder::new("service-second");
    let log = folder.0.join("agent.log");
    fs::create_dir(&folder.0).unwrap();
    let second = agent(&[
        "service",
        folder.0.to_str().unwrap(),
        "--probe",
        "--log",
        log.to_str().unwrap(),
        "--socket",
        &service.status.to_string(),
        "--commands",
        &service.commands.to_string(),
    ]);
    assert_eq!(second.status.code(), Some(1));
    let said = fs::read_to_string(&log).unwrap();
    assert!(said.contains("another program already answers"), "{said}");
    assert!(second.stdout.is_empty(), "the log has its own place");
    assert_eq!(service.does(Command::Look).await.phase, Phase::NoSpace);
    for wrong in [
        &["service"][..],
        &["service", "x", "--sockt", "y"],
        &["service", "x", "--log"],
    ] {
        assert_eq!(agent(wrong).status.code(), Some(2), "{wrong:?}");
    }
}

/// A stop puts everything back, and takes no time that a service manager would not give it.
#[cfg(unix)]
#[tokio::test]
async fn a_signal_ends_it_and_its_places_are_gone() {
    let server = FakeServer::start(300, Default::default()).await;
    let mut service = Service::start("signal").await;
    service.join(&server.join).await;
    service.connected().await;
    let start = Instant::now();
    let pid = service.child.id().to_string();
    assert!(Program::new("kill").arg(pid).status().unwrap().success());
    assert!(service.child.wait().unwrap().success());
    assert!(start.elapsed() < Duration::from_secs(5));
    for place in [&service.status, &service.commands] {
        assert!(!Path::new(&place.to_string()).exists());
    }
    assert!(service.log().ends_with("stopped\n"), "{}", service.log());
}

/// What a card does cannot be seen without one. So here the test runs once more, as root and in
/// a network of its own, where nothing leads outside.
#[cfg(target_os = "linux")]
mod card {
    use meshnet_telemetry::PortMapping;

    use super::*;

    fn ip(arguments: &str) -> String {
        let output = Program::new("ip").args(arguments.split(' ')).output();
        let output = output.expect("no program `ip`");
        String::from_utf8(output.stdout).unwrap()
    }

    /// The address of the card, or nothing.
    fn card() -> String {
        let found = ip("-o -4 addr show meshnet0");
        let mut words = found.split_whitespace().skip_while(|word| *word != "inet");
        words.nth(1).unwrap_or_default().to_owned()
    }

    #[test]
    fn it_stays_while_nothing_may_pass() {
        let may_open = |path| {
            fs::File::options()
                .read(true)
                .write(true)
                .open(path)
                .is_ok()
        };
        if std::env::var_os(REAL_CARD).is_some() {
            let runtime = tokio::runtime::Runtime::new().unwrap();
            runtime.block_on(story());
        } else if fs::read("/proc/1/environ").is_err() || !may_open("/dev/net/tun") {
            eprintln!("NOT TESTED: this needs root and /dev/net/tun");
        } else {
            let output = Program::new("unshare")
                .args([
                    "--net",
                    "sh",
                    "-c",
                    "ip link set lo up && exec \"$@\"",
                    "sh",
                ])
                .arg(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "card::it_stays_while_nothing_may_pass",
                    "--nocapture",
                ])
                .env(REAL_CARD, "1")
                .output()
                .unwrap();
            let said =
                String::from_utf8_lossy(&output.stdout) + String::from_utf8_lossy(&output.stderr);
            assert!(
                output.status.success() && said.contains("1 passed"),
                "{said}"
            );
        }
    }

    async fn story() {
        assert_eq!(card(), "", "this is not a network of our own");
        let server = FakeServer::start(8, Default::default()).await;
        let line = Line::to(&server.join).await;
        let service = Service::start("card").await;
        // Another network has our addresses. The space has a name all the same.
        ip("link add st15 type dummy");
        ip("addr add 10.77.0.200/25 dev st15");
        ip("link set st15 up");
        service.join(&line.join).await;
        let state = service.phase(Phase::Failed).await;
        let why = state.why.unwrap().to_string();
        assert!(
            why.starts_with("another network is in the way: 10.77.0.128/25 on card st15 lies"),
            "{why}"
        );
        assert_eq!(state.space.unwrap().name, Some("home".into()));
        assert_eq!(card(), "");
        ip("link del st15");
        service.connected().await;
        assert_eq!(card(), "10.77.0.2/24");

        // At once, and without a new connection. There is no router in this network.
        let connections = || service.log().matches("using signed snapshot").count();
        let before = connections();
        let found = |state: &State| state.status.as_ref()?.device.port_mapping.clone();
        service.does(Command::MapPort { on: true }).await;
        let has_failed = |state: &State| matches!(found(state), Some(PortMapping::Failed { .. }));
        let state = service.until(has_failed).await;
        assert!(state.map_port);
        service.says("port mapping: there is no router", 1).await;
        service.does(Command::MapPort { on: false }).await;
        service.until(|state| found(state).is_none()).await;
        assert_eq!(connections(), before);

        // Without the card, programs would send what is for the space out unencrypted.
        let swallows = || {
            let way = ip("route get 10.77.0.50");
            assert!(way.contains("dev meshnet0"), "{way}\n{}", service.log());
            let socket = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
            socket.send_to(b"secret", "10.77.0.50:9").unwrap();
        };
        line.cut(true);
        service.phase(Phase::CutOff).await;
        swallows();
        line.cut(false);
        service.connected().await;
        server.say(json!({"state": "removed"}));
        service.phase(Phase::Refused).await;
        swallows();
        sleep(Duration::from_secs(2)).await;
        swallows();
        assert_eq!(card(), "10.77.0.2/24");

        // Let in again, with another address. Two cards at once cannot be.
        server.say(json!({"version": 2, "device": {"address": "10.77.0.7"}}));
        service.join(&line.join).await;
        service.connected().await;
        assert_eq!(card(), "10.77.0.7/24");

        // Another space with the same addresses. Our own card is not in its way.
        let twin = FakeServer::start(300, Default::default()).await;
        service.join(&twin.join).await;
        service
            .until(|state| state.joining.is_none() && state.status.is_some())
            .await;
        assert_eq!(card(), "10.77.0.2/24");

        let gone = async |when: &str| {
            let start = Instant::now();
            while !card().is_empty() {
                assert!(start.elapsed() < PATIENCE, "the card stays after {when}");
                sleep(Duration::from_millis(20)).await;
            }
        };
        service.does(Command::Pause).await;
        gone("a pause").await;
        service.does(Command::Resume).await;
        service.connected().await;
        assert_eq!(card(), "10.77.0.2/24");
        service.does(Command::Leave { space: None }).await;
        gone("leaving").await;
    }
}
