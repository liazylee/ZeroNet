//! A service that says whatever the test wants, at a place of its own. The way to it is the
//! real one.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
    thread::sleep,
    time::{Duration, Instant},
};

use meshnet_desktop::CannotStart;
use meshnet_telemetry::{
    Asked, Command, CommandListener, Location, Refused, Reply, State, serve_commands,
};
use serde_json::{Value, json};
use tokio::{runtime::Runtime, task::JoinHandle};

/// How often somebody wanted to start the service, and what became of it.
pub static STARTS: AtomicUsize = AtomicUsize::new(0);
pub static START: Mutex<Result<(), CannotStart>> = Mutex::new(Ok(()));

pub fn start(_: &str) -> Result<(), CannotStart> {
    STARTS.fetch_add(1, Relaxed);
    START.lock().unwrap().clone()
}

pub fn place() -> Location {
    let id = std::process::id();
    let place = if cfg!(windows) {
        format!(r"\\.\pipe\meshnet-app-test-{id}")
    } else {
        format!("/tmp/meshnet-app-test-{id}.sock")
    };
    Location::try_from(std::ffi::OsString::from(place)).unwrap()
}

struct Said {
    state: State,
    refused: Option<Refused>,
    delay: Duration,
    asked: Vec<(Instant, Command)>,
}

pub struct Fake {
    runtime: Runtime,
    said: Arc<Mutex<Said>>,
    running: Mutex<Option<JoinHandle<()>>>,
}

impl Fake {
    /// It does not run yet.
    pub fn new() -> Self {
        Self {
            runtime: Runtime::new().unwrap(),
            said: Arc::new(Mutex::new(Said {
                state: serde_json::from_value(no_space()).unwrap(),
                refused: None,
                delay: Duration::ZERO,
                asked: Vec::new(),
            })),
            running: Mutex::new(None),
        }
    }

    pub fn run(&self) {
        let said = Arc::clone(&self.said);
        let answer = move |asked: Asked| {
            let delay = said.lock().unwrap().delay;
            sleep(delay);
            let mut said = said.lock().unwrap();
            said.asked.push((Instant::now(), asked.command.unwrap()));
            Reply {
                refused: said.refused.clone(),
                state: said.state.clone(),
            }
        };
        let _inside = self.runtime.enter();
        // On Windows the name is free only a moment after the last end of the pipe is closed.
        let listener = loop {
            match CommandListener::bind(&place()) {
                Ok(listener) => break listener,
                Err(_) => sleep(Duration::from_millis(20)),
            }
        };
        let running = self.runtime.spawn(serve_commands(listener, answer));
        *self.running.lock().unwrap() = Some(running);
    }

    pub fn end(&self) {
        if let Some(running) = self.running.lock().unwrap().take() {
            running.abort();
        }
    }

    pub fn say(&self, state: Value) {
        self.said.lock().unwrap().state = serde_json::from_value(state).unwrap();
    }

    pub fn refuse(&self, kind: Option<&str>) {
        self.said.lock().unwrap().refused = kind.map(|kind| {
            serde_json::from_value(json!({ "kind": kind, "text": "the disk is full" })).unwrap()
        });
    }

    pub fn wait_before_each_answer(&self, delay: Duration) {
        self.said.lock().unwrap().delay = delay;
    }

    /// What it was asked since the last call, without the looks.
    pub fn commands(&self) -> Vec<Command> {
        let mut said = self.said.lock().unwrap();
        let asked = std::mem::take(&mut said.asked).into_iter();
        asked
            .map(|(_, command)| command)
            .filter(|command| *command != Command::Look)
            .collect()
    }

    pub fn looks_since(&self, start: Instant) -> usize {
        let said = self.said.lock().unwrap();
        said.asked.iter().filter(|(at, _)| *at >= start).count()
    }
}

/// `changes` over the state of a device that has joined nothing.
pub fn state(changes: Value) -> Value {
    let mut state = json!({
        "release": "0.2.0",
        "may_change": true,
        "phase": "no_space",
        "for_seconds": 3,
        "why": null,
        "space": null,
        "joining": null,
        "spaces": [],
        "device": { "name": "office-pc", "fingerprint": "0bfc-3b74-63db-366b-49de" },
        "status": null,
    });
    for (field, value) in changes.as_object().unwrap() {
        state[field] = value.clone();
    }
    state
}

pub fn no_space() -> Value {
    state(json!({}))
}

pub fn home() -> Value {
    json!({ "id": "0101010101010101", "name": "home", "server": "mesh.example.org:443" })
}

/// Known only by its server, as before the first answer.
pub fn club() -> Value {
    json!({ "id": "0202020202020202", "name": null, "server": "club.example.org:8443" })
}

/// In `home`, with `changes`.
pub fn at_home(phase: &str, changes: Value) -> Value {
    let mut state = state(json!({ "phase": phase, "space": home(), "spaces": [home()] }));
    for (field, value) in changes.as_object().unwrap() {
        state[field] = value.clone();
    }
    state
}

pub fn peer(name: &str, last: u8, path: Value, ms: Value, seconds: Value) -> Value {
    json!({
        "name": name,
        "address": format!("10.77.0.{last}"),
        "path": path,
        "path_reason": "",
        "round_trip_ms": ms,
        "last_answer_seconds": seconds,
        "session": { "state": "ready", "age_seconds": 9 },
        "sent": { "packets": 1, "bytes": 1 },
        "received": { "packets": 1, "bytes": 1 },
    })
}

pub fn status(peers: Vec<Value>, relay: Value, clashes: Value) -> Value {
    let none = json!({ "passed": 0, "refused": 0 });
    json!({
        "version": 1,
        "agent": { "release": "0.2.0", "uptime_seconds": 9, "config_refused": false },
        "device": {
            "name": "office-pc-2", "address": "10.77.0.2", "network": "10.77.0.0/24",
            "card": "meshnet0", "listen": "0.0.0.0:41000", "stun_server": null,
            "public_address": null,
        },
        "relay": relay,
        "peers": peers,
        "lans": [],
        "packets": {
            "outgoing": none, "incoming": none,
            "dropped": {
                "no_path": 0, "sending_too_fast": 0, "arriving_too_fast": 0, "card_refused": 0,
                "unknown_address": 0, "not_for_this_device": 0, "not_decryptable": 0,
                "unreadable": 0, "ipv6": 0,
            },
        },
        "clashes": clashes,
    })
}
