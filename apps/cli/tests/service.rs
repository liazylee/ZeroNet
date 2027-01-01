//! The real program tells a pretend service what to do, over a real socket or pipe.

use std::{
    ffi::OsString,
    process::{Command as Program, Output},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use meshnet_telemetry::{
    Command, CommandListener, Joining, Location, MappingProtocol, Phase, PortMapping, Refused,
    RefusedKind, Reply, Space, State, Status, ThisDevice, serve_commands,
};
use tokio::task::{AbortHandle, block_in_place};

const PROGRAM: &str = env!("CARGO_BIN_EXE_meshnet");
const FINGERPRINT: &str = "0bfc-3b74-63db-366b-49de";
const HOME: &str = "aaaaaaaaaaaaaaaa";
const WORK: &str = "bbbbbbbbbbbbbbbb";

type Heard = Arc<Mutex<Vec<Command>>>;

/// Answers with each of these states in turn, and goes on with the last one.
struct Service {
    place: OsString,
    heard: Heard,
    server: AbortHandle,
}

impl Service {
    fn start(states: Vec<State>) -> Self {
        Self::start_with(states, None)
    }

    /// `refused` is the answer to whatever would change something.
    fn start_with(states: Vec<State>, refused: Option<Refused>) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            "st15-cli-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Relaxed)
        );
        let place: OsString = if cfg!(windows) {
            format!(r"\\.\pipe\meshnet-{name}").into()
        } else {
            std::env::temp_dir().join(name).into()
        };
        let location = Location::try_from(place.clone()).unwrap();
        let listener = CommandListener::bind(&location).unwrap();
        let heard = Heard::default();
        let hears = Arc::clone(&heard);
        let states = Mutex::new(states.into_iter().peekable());
        let server = tokio::spawn(serve_commands(listener, move |asked| {
            let mut states = states.lock().unwrap();
            let mut state = states.peek().unwrap().clone();
            state.may_change = asked.may_change;
            let refused = match asked.command {
                Ok(Command::Look) => None,
                Ok(command) => {
                    hears.lock().unwrap().push(command);
                    refused.clone()
                }
                Err(refused) => Some(refused),
            };
            let current = states.next();
            if states.peek().is_none() {
                let last = [current.unwrap()];
                *states = Vec::from(last).into_iter().peekable();
            }
            Reply { refused, state }
        }));
        Self {
            place,
            heard,
            server: server.abort_handle(),
        }
    }

    fn meshnet(&self, words: &[&str]) -> (i32, String, String) {
        let mut program = Program::new(PROGRAM);
        program.args(words).arg("--commands").arg(&self.place);
        read(block_in_place(|| program.output()).unwrap())
    }

    fn heard(&self) -> Vec<Command> {
        std::mem::take(&mut self.heard.lock().unwrap())
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.server.abort();
    }
}

fn read(output: Output) -> (i32, String, String) {
    let [text, error] = [output.stdout, output.stderr].map(|b| String::from_utf8(b).unwrap());
    (output.status.code().unwrap(), text, error)
}

fn space(id: &str, name: Option<&str>) -> Space {
    Space {
        id: id.into(),
        name: name.map(Into::into),
        server: format!("{}.example.org:443", name.unwrap_or("mesh")).into(),
    }
}

/// In the space `home`, and it remembers `work`.
fn state(phase: Phase) -> State {
    let (home, work) = (space(HOME, Some("home")), space(WORK, Some("work")));
    State {
        release: env!("CARGO_PKG_VERSION").into(),
        may_change: true,
        phase,
        for_seconds: 12,
        why: None,
        space: Some(home.clone()),
        joining: None,
        spaces: vec![home, work],
        device: ThisDevice {
            name: "desk".into(),
            fingerprint: Some(FINGERPRINT.into()),
        },
        map_port: false,
        status: (phase == Phase::Connected).then(healthy),
    }
}

fn healthy() -> Status {
    let page = include_str!("../../../contracts/local-ipc/README.md");
    let (_, rest) = page.split_once("```json").unwrap();
    Status::from_json(rest.split_once("```").unwrap().0).unwrap()
}

fn joining(phase: Phase, why: Option<&str>) -> State {
    let mut state = state(Phase::Connected);
    state.joining = Some(Joining {
        space: space(WORK, None),
        phase,
        for_seconds: 1,
        why: why.map(Into::into),
    });
    state
}

fn alone() -> State {
    State {
        space: None,
        spaces: Vec::new(),
        ..state(Phase::NoSpace)
    }
}

fn join(name: Option<&str>) -> Command {
    Command::Join {
        key: "mesh.example.org/SECRET".into(),
        name: name.map(Into::into),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn join_waits_until_it_is_clear_how_it_went() {
    let key = "mesh.example.org/SECRET";
    let service = Service::start(vec![
        state(Phase::Connecting),
        state(Phase::Connecting),
        state(Phase::Connected),
    ]);
    let (code, text, error) = service.meshnet(&["join", key, "--name", "desk"]);
    assert_eq!((code, error.as_str()), (0, ""));
    assert!(
        text.contains("in the space home (home.example.org:443), as desk"),
        "{text}"
    );
    assert!(text.contains("with the address 10.77.0.2"), "{text}");
    assert_eq!(service.heard(), [join(Some("desk"))]);

    let service = Service::start(vec![state(Phase::Connecting), state(Phase::Waiting)]);
    let (code, text, _) = service.meshnet(&["join", key]);
    assert_eq!(code, 4);
    assert!(
        text.contains(FINGERPRINT) && text.contains("has to approve"),
        "{text}"
    );
    assert!(!text.contains("Until then"), "{text}");
    assert_eq!(service.heard(), [join(None)]);

    // The other one stays in the meantime. That it is connected is not the answer.
    let service = Service::start(vec![
        joining(Phase::Connecting, None),
        joining(Phase::Waiting, None),
    ]);
    let (code, text, _) = service.meshnet(&["join", key]);
    assert_eq!(code, 4);
    assert!(text.contains(FINGERPRINT), "{text}");
    let stays = "Until then this device stays in the space home (home.example.org:443).";
    assert!(text.contains(stays), "{text}");

    let service = Service::start(vec![joining(Phase::Refused, Some("device 1 is rejected"))]);
    let (code, text, _) = service.meshnet(&["join", key]);
    assert_eq!(code, 1);
    assert!(
        text.contains("does not let this device in: device 1 is rejected"),
        "{text}"
    );

    // Somebody else has changed their mind for us.
    let mut elsewhere = state(Phase::Connected);
    elsewhere.space = Some(space("cccccccccccccccc", None));
    let service = Service::start(vec![joining(Phase::Connecting, None), elsewhere]);
    let (code, text, _) = service.meshnet(&["join", key]);
    assert_eq!(code, 1);
    assert!(text.contains("another space in the meantime"), "{text}");
}

/// Another space may wait for its admin all the while. Whoever resumes means the one in use.
#[tokio::test(flavor = "multi_thread")]
async fn resume_is_about_the_space_in_use() {
    let mut connecting = joining(Phase::Waiting, None);
    connecting.phase = Phase::Connecting;
    connecting.status = None;
    // The same space can be both, if its server has moved.
    let mut moved = connecting.clone();
    moved.joining.as_mut().unwrap().space.id = HOME.into();
    for before in [connecting, moved] {
        let after = State {
            joining: before.joining.clone(),
            ..state(Phase::Connected)
        };
        let service = Service::start(vec![before.clone(), before, after]);
        let (code, text, _) = service.meshnet(&["resume"]);
        assert_eq!(
            (code, service.heard()),
            (0, vec![Command::Resume]),
            "{text}"
        );
        assert!(
            text.starts_with("This device is in the space home"),
            "{text}"
        );
        assert!(!text.contains(FINGERPRINT), "{text}");
    }
}

/// Not "remembers no space": they are all still in the file.
#[tokio::test(flavor = "multi_thread")]
async fn a_list_that_cannot_be_read_is_not_an_empty_one() {
    let damaged = State {
        phase: Phase::Failed,
        why: Some("spaces.json is damaged at line 3, column 9".into()),
        ..alone()
    };
    let refused = Refused {
        kind: RefusedKind::Failed,
        text: damaged.why.clone().unwrap(),
    };
    let service = Service::start_with(vec![damaged], Some(refused));
    let (_, status, _) = service.meshnet(&["status"]);
    for question in ["spaces", "port-mapping"] {
        let (code, text, _) = service.meshnet(&[question]);
        assert_eq!((code, &text), (1, &status));
    }
    for words in [
        &["pause"][..],
        &["resume"],
        &["leave"],
        &["use", "home"],
        &["leave", "home"],
    ] {
        let (code, _, error) = service.meshnet(words);
        assert_eq!(code, 1, "{words:?}");
        assert!(error.contains("is damaged at line 3"), "{words:?}: {error}");
        assert!(!error.contains("no space"), "{words:?}: {error}");
    }
    assert!(status.contains("is damaged at line 3"), "{status}");
    let (code, text, _) = service.meshnet(&["spaces", "--json"]);
    let read: State = serde_json::from_str(&text).unwrap();
    assert_eq!((code, read.phase), (1, Phase::Failed));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_from_a_later_service_is_said_in_its_words() {
    let refused = Refused {
        kind: RefusedKind::Unknown,
        text: "come back tomorrow".into(),
    };
    let service = Service::start_with(vec![state(Phase::Connected)], Some(refused));
    let (code, _, error) = service.meshnet(&["pause"]);
    assert_eq!((code, error.trim_end()), (1, "error: come back tomorrow"));
}

#[test]
fn it_explains_itself_and_says_who_may_change_something() {
    let run = |word: &str| read(Program::new(PROGRAM).arg(word).output().unwrap());
    for word in ["--help", "-h", "help"] {
        let (code, text, _) = run(word);
        assert_eq!(code, 0, "{word}");
        assert!(
            text.contains("meshnet join <key>") && text.contains("sudo"),
            "{text}"
        );
    }
    for word in ["--version", "-V"] {
        let (code, text, _) = run(word);
        assert_eq!(
            (code, text.trim_end()),
            (0, concat!("meshnet ", env!("CARGO_PKG_VERSION")))
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_looks_at_an_empty_terminal_for_ever() {
    let mut unreachable = state(Phase::Connecting);
    unreachable.why = Some("cannot sign in yet, trying again: connection refused".into());
    let service = Service::start(vec![unreachable]);
    let start = Instant::now();
    let (code, text, _) = service.meshnet(&["join", "mesh.example.org/SECRET"]);
    assert!(
        (20..40).contains(&start.elapsed().as_secs()),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(code, 4);
    assert!(
        text.contains("connection refused\nIt goes on trying"),
        "{text}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_is_said_in_the_services_words_and_not_with_the_key() {
    let refused = |kind| {
        let text = "the words of the service".into();
        Service::start_with(vec![alone()], Some(Refused { kind, text }))
    };
    for (kind, words, part) in [
        (RefusedKind::BadKey, &["join", "h/SECRET"][..], "the words"),
        (
            RefusedKind::NotAllowed,
            &["join", "h/SECRET"],
            "not allowed",
        ),
        (RefusedKind::NoSpace, &["pause"], "meshnet join <key>"),
        (RefusedKind::Failed, &["resume"], "the words"),
    ] {
        let (code, text, error) = refused(kind).meshnet(words);
        assert_eq!((code, text.as_str()), (1, ""), "{words:?}");
        assert!(error.contains(part) && !error.contains("SECRET"), "{error}");
        if kind == RefusedKind::NotAllowed && cfg!(unix) {
            assert!(error.contains("sudo meshnet join <key>"), "{error}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_port_at_the_router_is_switched_and_explained() {
    let with = |mapping: Option<PortMapping>| {
        let mut state = state(Phase::Connected);
        state.map_port = true;
        state.status.as_mut().unwrap().device.port_mapping = mapping;
        state
    };
    let open = PortMapping::Open {
        address: "203.0.113.2:41000".parse().unwrap(),
        protocol: MappingProtocol::Pcp,
    };
    // It waits for what the router says.
    let service = Service::start(vec![
        with(None),
        with(Some(PortMapping::Asking)),
        with(Some(open)),
    ]);
    let (code, text, error) = service.meshnet(&["port-mapping", "on"]);
    assert_eq!((code, error.as_str()), (0, ""));
    assert_eq!(service.heard(), [Command::MapPort { on: true }]);
    assert!(
        text.starts_with("Port mapping is on. The router passes on 203.0.113.2:41000"),
        "{text}"
    );
    assert!(text.contains("meshnet port-mapping off"), "{text}");
    let (_, text, _) = service.meshnet(&["port-mapping"]);
    assert!(text.contains("passes on 203.0.113.2:41000"), "{text}");
    assert_eq!(service.heard(), [], "only a question");
    let (_, text, _) = service.meshnet(&["status"]);
    assert!(text.contains("\nport     the router passes on"), "{text}");

    // That it does not work here is no mistake of whoever has switched it on.
    let why = "the router does not answer".into();
    let service = Service::start(vec![with(Some(PortMapping::Failed { why }))]);
    let (code, text, _) = service.meshnet(&["port-mapping", "on"]);
    assert_eq!(code, 0);
    assert!(
        text.contains("does not work here: the router does not answer.\nswitch on PCP"),
        "{text}"
    );

    let service = Service::start(vec![alone()]);
    let (code, text, _) = service.meshnet(&["port-mapping", "off"]);
    assert_eq!(
        (code, service.heard()),
        (0, vec![Command::MapPort { on: false }])
    );
    assert!(text.starts_with("Port mapping is off"), "{text}");
    let waiting = State {
        map_port: true,
        ..alone()
    };
    let (_, text, _) = Service::start(vec![waiting]).meshnet(&["port-mapping", "on"]);
    assert!(
        text.contains("as soon as this device is connected"),
        "{text}"
    );
    let (code, text, _) = service.meshnet(&["port-mapping", "--json"]);
    let read: State = serde_json::from_str(&text).unwrap();
    assert_eq!((code, read.map_port), (0, false));
}

/// A service from before there was this command.
#[tokio::test(flavor = "multi_thread")]
async fn an_older_service_is_named_as_the_reason() {
    let refused = Refused {
        kind: RefusedKind::NotUnderstood,
        text: "this service does not know such a command".into(),
    };
    let service = Service::start_with(vec![state(Phase::Connected)], Some(refused));
    let (code, text, error) = service.meshnet(&["port-mapping", "on"]);
    assert_eq!((code, text.as_str()), (1, ""));
    assert!(
        error.starts_with("error: this service does not know such a command. It is older than"),
        "{error}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_space_can_be_named_or_given_by_its_id() {
    let service = Service::start(vec![state(Phase::Connected)]);
    let use_it = |space: &str| Command::Use {
        space: space.into(),
    };
    for (word, id) in [("home", HOME), ("work", WORK), (WORK, WORK)] {
        let (_, text, error) = service.meshnet(&["use", word]);
        assert_eq!(service.heard(), [use_it(id)], "{word}: {text}{error}");
    }
    // One that has not let this device in has no name yet. Then its address will do, as in the
    // key.
    let mut nameless = state(Phase::Connected);
    nameless.spaces[1].name = None;
    let new = Service::start(vec![nameless]);
    for word in ["work.example.org", "work.example.org:443"] {
        new.meshnet(&["use", word]);
        assert_eq!(new.heard(), [use_it(WORK)], "{word}");
    }
    let (code, _, error) = service.meshnet(&["use", "wrok"]);
    assert_eq!((code, service.heard()), (1, vec![]));
    assert!(error.contains("no space \"wrok\""), "{error}");

    let (code, text, _) = service.meshnet(&["leave", "work"]);
    assert_eq!(code, 0);
    let leave = |space: Option<&str>| Command::Leave {
        space: space.map(Into::into),
    };
    assert_eq!(service.heard(), [leave(Some(WORK))]);
    assert!(
        text.contains("has forgotten the space work (work.example.org:443)"),
        "{text}"
    );
    assert!(text.contains("It is in the space home"), "{text}");
    let (_, text, _) = service.meshnet(&["leave"]);
    assert_eq!(service.heard(), [leave(None)]);
    assert!(text.contains("has forgotten the space home"), "{text}");

    let mut twins = state(Phase::Connected);
    twins.spaces[1].name = Some("home".into());
    let service = Service::start(vec![twins]);
    let (code, _, error) = service.meshnet(&["leave", "home"]);
    assert_eq!((code, service.heard()), (1, vec![]));
    assert!(error.contains(HOME) && error.contains(WORK), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_spaces_are_listed_for_people_and_for_programs() {
    let service = Service::start(vec![joining(Phase::Waiting, None)]);
    let (code, text, _) = service.meshnet(&["spaces"]);
    assert_eq!(code, 0);
    let lines: Vec<_> = text.lines().map(str::split_whitespace).collect();
    let lines: Vec<Vec<_>> = lines.into_iter().map(Iterator::collect).collect();
    assert_eq!(lines[0], ["NAME", "ID", "SERVER", "STATE"]);
    let home = [
        "home",
        HOME,
        "home.example.org:443",
        "in",
        "use,",
        "connected",
    ];
    assert_eq!(lines[1], home);
    let work = ["joining,", "waiting", "for", "the", "admin"];
    assert_eq!(lines[2][3..], work);
    let (code, text, _) = service.meshnet(&["spaces", "--json"]);
    assert_eq!(code, 0);
    let read: State = serde_json::from_str(&text).unwrap();
    assert_eq!(read.spaces, state(Phase::Connected).spaces);

    let (code, text, _) = Service::start(vec![alone()]).meshnet(&["spaces"]);
    assert_eq!(code, 0);
    assert!(text.contains("meshnet join <key>"), "{text}");
    let (code, text, _) = service.meshnet(&["pause"]);
    assert_eq!((code, service.heard()), (0, vec![Command::Pause]));
    assert!(text.contains("until: meshnet resume --commands "), "{text}");
    // Windows only puts services to sleep when somebody shuts it down.
    assert_eq!(
        text.contains("switching it on again may not"),
        cfg!(windows),
        "{text}"
    );
}

/// In place of "not running", which would send people to the wrong place.
#[tokio::test(flavor = "multi_thread")]
async fn every_phase_is_explained_and_has_its_own_exit_code() {
    for (state, part) in [
        (alone(), "meshnet join <key>"),
        (state(Phase::Waiting), FINGERPRINT),
        (state(Phase::Refused), "each minute"),
        (state(Phase::CutOff), "control server"),
        (state(Phase::Paused), "meshnet resume"),
        (state(Phase::Failed), "again by itself"),
    ] {
        let service = Service::start(vec![state]);
        for command in ["status", "peers", "diagnose"] {
            let (code, text, error) = service.meshnet(&[command]);
            assert_eq!((code, error.as_str()), (4, ""), "{command}: {text}");
            assert!(text.contains(part), "{command}: {text}");
            assert!(!text.contains("not running"), "{text}");
        }
        let (code, text, error) = service.meshnet(&["status", "--json"]);
        assert_eq!((code, text.as_str()), (4, ""));
        assert!(error.starts_with("not connected: "), "{error}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn while_it_is_connected_the_space_is_named_too() {
    let service = Service::start(vec![joining(
        Phase::Waiting,
        Some("the admin has to approve"),
    )]);
    let (code, text, _) = service.meshnet(&["status"]);
    assert_eq!(code, 0, "{text}");
    assert!(
        text.contains("\nspace    home (home.example.org:443)\n"),
        "{text}"
    );
    assert!(
        text.contains("\njoining  mesh.example.org:443, waiting for the admin"),
        "{text}"
    );
    let (code, text, _) = service.meshnet(&["diagnose"]);
    assert_eq!(
        code, 0,
        "a space that waits is no problem of this one: {text}"
    );
    assert!(
        text.contains(FINGERPRINT) && text.contains("no problem found"),
        "{text}"
    );
    let (code, text, _) = service.meshnet(&["status", "--json"]);
    assert_eq!((code, Status::from_json(&text).unwrap()), (0, healthy()));

    // The way out of a joining must never be the way out of the space in use. They can be the
    // same one, at a new address and at the old one.
    let mut moved = joining(Phase::Connecting, None);
    moved.joining.as_mut().unwrap().space.id = HOME.into();
    let service = Service::start(vec![moved]);
    let (_, text, _) = service.meshnet(&["diagnose"]);
    assert!(text.contains(&format!("use {HOME}")), "{text}");
    assert!(!text.contains("leave"), "{text}");
    let (_, text, _) = service.meshnet(&["spaces"]);
    assert!(
        text.contains("in use, connected, joining again at mesh.example.org:443"),
        "{text}"
    );

    let mut lonely = state(Phase::Connected);
    lonely.status.as_mut().unwrap().peers.clear();
    let (_, text, _) = Service::start(vec![lonely]).meshnet(&["diagnose"]);
    assert!(
        text.contains("ask the admin") && !text.contains("config"),
        "{text}"
    );
}

/// Names and reasons come from other people.
#[tokio::test(flavor = "multi_thread")]
async fn no_word_of_others_can_control_the_terminal() {
    const EVIL: &str = "ev\x1b[2Jil\r\n\u{9b}1mgood";
    let evil = |phase| {
        let mut state = joining(phase, Some(EVIL));
        state.phase = phase;
        state.status = None;
        state.why = Some(EVIL.into());
        for space in [
            state.space.as_mut().unwrap(),
            &mut state.joining.as_mut().unwrap().space,
            &mut state.spaces[1],
        ] {
            space.name = Some(EVIL.into());
            space.server = EVIL.into();
        }
        state.device.name = EVIL.into();
        state
    };
    for phase in [Phase::Waiting, Phase::Refused, Phase::Failed] {
        let service = Service::start(vec![evil(phase)]);
        for words in [
            &["status"][..],
            &["diagnose"],
            &["spaces"],
            &["spaces", "--json"],
            &["join", "h/AQ"],
            &["leave", WORK],
        ] {
            let (_, text, error) = service.meshnet(words);
            let shown = (text + &error).replace("\r\n", "\n");
            assert!(shown.contains("[2Jil"), "{words:?}: {shown:?}");
            let harmless = |c: char| c == '\n' || !c.is_control();
            assert!(shown.chars().all(harmless), "{words:?}: {shown:?}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_service_every_command_says_so() {
    let service = Service::start(vec![alone()]);
    service.server.abort();
    tokio::time::sleep(Duration::from_millis(100)).await;
    for words in [
        &["join", "h/SECRET"][..],
        &["spaces"],
        &["pause"],
        &["status"],
        &["leave"],
    ] {
        let (code, text, error) = service.meshnet(words);
        assert_eq!((code, text.as_str()), (3, ""), "{words:?}: {error}");
        assert!(
            error.contains("not running") && !error.contains("SECRET"),
            "{error}"
        );
    }
    let (code, text, _) = service.meshnet(&["diagnose"]);
    assert_eq!(code, 3);
    assert!(text.contains("nobody answers"), "{text}");
}

/// The whole way: an ordinary user, the real program, a real socket.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn an_ordinary_user_changes_nothing_and_is_told_to_use_sudo() {
    use std::{
        fs,
        os::unix::{fs::PermissionsExt, process::CommandExt},
    };

    // Whoever may read this is root. Nobody else can become somebody else.
    if fs::read("/proc/1/environ").is_err() {
        eprintln!("NOT TESTED: this needs root");
        return;
    }
    // Where our program lies, others may not look.
    let program = std::env::temp_dir().join(format!("st15-meshnet-{}", std::process::id()));
    fs::copy(PROGRAM, &program).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    let service = Service::start(vec![state(Phase::Paused)]);
    let as_nobody = |words: &[&str]| {
        let mut command = Program::new(&program);
        command.args(words).arg("--commands").arg(&service.place);
        read(block_in_place(|| command.uid(65534).gid(65534).output()).expect("needs root"))
    };
    for words in [
        &["join", "h/AQ"][..],
        &["use", "work"],
        &["leave"],
        &["pause"],
        &["resume"],
    ] {
        let (code, _, error) = as_nobody(words);
        assert_eq!(code, 1, "{words:?}: {error}");
        assert!(
            error.contains("not allowed. Use sudo: sudo meshnet"),
            "{error}"
        );
    }
    assert_eq!(service.heard(), [], "nothing arrived as something to do");
    let (code, text, _) = as_nobody(&["status"]);
    assert_eq!(code, 4);
    assert!(text.contains("sudo meshnet resume"), "{text}");
    fs::remove_file(&program).unwrap();
}
