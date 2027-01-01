//! `meshnet`: tells the service on this computer to join, leave or pause, and asks it, or an
//! agent without a service, how things are.
//!
//! This program has no rights of its own. The service decides who may change something.

// They panic if the text cannot be written, and the exit code is lost: see `print`, `complain`.
#![deny(clippy::print_stdout, clippy::print_stderr)]

mod diagnose;
mod phase;
mod shell;
mod spaces;
mod view;

use std::{
    ffi::OsString,
    io::{self, Write},
    process::ExitCode,
};

use meshnet_telemetry::{
    Command as Order, FetchError, Location, State, Status, command, fetch, printable,
    printable_json,
};

const USAGE: &str = "usage:
  meshnet join <key> [--name <name>]
                       join the space that this key is for. The admin's page shows the key.
                       A space that is in use already stays until the new one lets you in
  meshnet spaces       the spaces that this device remembers
  meshnet use <space>  go back to one of them, by its name, id or address
  meshnet leave [<space>]
                       forget the space in use, or another one
  meshnet pause        nothing passes until you resume, or restart the computer
  meshnet resume
  meshnet port-mapping [on|off]
                       on: ask the router here to pass on one UDP port to this device (PCP,
                       NAT-PMP), so that more devices can reach it directly. Without a word:
                       whether it is on, and what came of it. It is off until you say on

  meshnet status       what this device is doing
  meshnet peers        each other device: how it is reached, and whether it answers
  meshnet diagnose     what is wrong, and what to do about it

options:
  --json               for programs: with status, peers and diagnose the status document,
                       with the others the state of the service
  --socket <place>     where the agent answers, if it was started with the same option
  --commands <place>   where the service takes commands, if it was started with the same option
  --version, --help

On Linux only root can change something. Put sudo before join, use, leave, pause, resume
and port-mapping on or off.

exit code: 0 good, 1 a problem, 2 wrong usage, 3 nobody answers: MeshNet is not running,
           4 it runs, but is not connected, such as while it waits for the admin";

const VERSION: &str = concat!("meshnet ", env!("CARGO_PKG_VERSION"));

/// Scripts rely on these numbers.
mod exit {
    pub const GOOD: u8 = 0;
    pub const PROBLEM: u8 = 1;
    pub const USAGE: u8 = 2;
    pub const NOT_RUNNING: u8 = 3;
    pub const NOT_CONNECTED: u8 = 4;
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Command {
    Status,
    Peers,
    Diagnose,
    Join {
        key: String,
        name: Option<String>,
    },
    Spaces,
    Use {
        space: String,
    },
    Leave {
        space: Option<String>,
    },
    Pause,
    Resume,
    /// Without `on`, only how it is.
    PortMapping {
        on: Option<bool>,
    },
}

#[derive(Debug, PartialEq, Eq)]
struct Request {
    command: Command,
    json: bool,
    places: Places,
}

/// Where to ask. `None` is the usual place.
#[derive(Debug, Default, PartialEq, Eq)]
struct Places {
    status: Option<Location>,
    commands: Option<Location>,
}

impl Places {
    /// Whoever names one place means the agent there, and not another one at the usual place.
    fn status(&self) -> Option<Location> {
        let usual = self.commands.is_none().then(Location::default);
        self.status.clone().or(usual)
    }

    fn commands(&self) -> Option<Location> {
        let usual = self.status.is_none().then(Location::commands);
        self.commands.clone().or(usual)
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    let has = |wanted: [&str; 2]| {
        arguments
            .iter()
            .any(|word| wanted.map(|w| word == w).contains(&true))
    };
    if has(["--help", "-h"]) || arguments == ["help"] {
        return print(USAGE, exit::GOOD).into();
    }
    if has(["--version", "-V"]) {
        return print(VERSION, exit::GOOD).into();
    }
    match parse(arguments) {
        Ok(request) => run(&request).await.into(),
        Err(mistake) => {
            complain(&format!("error: {mistake}\n\n{USAGE}"));
            exit::USAGE.into()
        }
    }
}

fn parse(arguments: Vec<OsString>) -> Result<Request, String> {
    let (mut json, mut places, mut name) = (false, Places::default(), None);
    let mut plain = Vec::new();
    let mut words = arguments.into_iter();
    while let Some(word) = words.next() {
        match word.to_str() {
            Some("--json") => json = true,
            Some("--socket") => {
                let place = words.next().ok_or("--socket needs a place")?;
                places.status = Some(place.try_into()?);
            }
            Some("--commands") => {
                let place = words.next().ok_or("--commands needs a place")?;
                places.commands = Some(place.try_into()?);
            }
            Some("--name") => {
                let given = words.next().ok_or("--name needs a name")?;
                // The service says what is wrong with a name.
                name = Some(given.to_string_lossy().into_owned());
            }
            Some(word) if !word.starts_with('-') => plain.push(word.to_owned()),
            _ => return Err(format!("{word:?} is not something this program knows")),
        }
    }
    let mut plain = plain.into_iter();
    let first = plain.next().ok_or("what do you want to know?")?;
    let mut next = |what: &str| plain.next().ok_or(format!("{first} needs {what}"));
    let command = match first.as_str() {
        "status" => Command::Status,
        "peers" => Command::Peers,
        "diagnose" => Command::Diagnose,
        "join" => Command::Join {
            key: next("the key of a space")?,
            name: name.take(),
        },
        "spaces" => Command::Spaces,
        "use" => Command::Use {
            space: next("the name or the id of a space, as `meshnet spaces` shows it")?,
        },
        "leave" => Command::Leave {
            space: next("").ok(),
        },
        "pause" => Command::Pause,
        "resume" => Command::Resume,
        "port-mapping" => Command::PortMapping {
            on: match next("").ok().as_deref() {
                None => None,
                Some("on") => Some(true),
                Some("off") => Some(false),
                Some(word) => return Err(format!("port-mapping is on or off, not {word:?}")),
            },
        },
        _ => return Err(format!("{first:?} is not something this program knows")),
    };
    if plain.next().is_some() {
        return Err("only one command at a time".into());
    }
    if name.is_some() {
        return Err("--name goes with join only".into());
    }
    let asks_the_service = !matches!(
        command,
        Command::Status | Command::Peers | Command::Diagnose
    );
    if asks_the_service && places.status.is_some() && places.commands.is_none() {
        return Err("--socket is the place for questions. This command needs --commands".into());
    }
    Ok(Request {
        command,
        json,
        places,
    })
}

async fn run(request: &Request) -> u8 {
    match &request.command {
        Command::Status | Command::Peers | Command::Diagnose => ask(request).await,
        _ => spaces::run(request).await,
    }
}

/// What the two places have to say together.
enum Found {
    Connected {
        /// As the agent has written it.
        text: String,
        status: Box<Status>,
        /// Only from a service.
        state: Option<Box<State>>,
    },
    /// A service, and nothing passes.
    NotConnected(Box<State>),
    Nobody,
    Failed(String),
}

async fn find(places: &Places) -> Found {
    let text = match places.status() {
        None => None,
        Some(place) => match fetch(&place).await {
            Ok(text) => Some(text),
            Err(FetchError::NotRunning) => None,
            Err(error) => return Found::Failed(error.to_string()),
        },
    };
    // Also if there is a document: the service knows what else is going on.
    let mut state = None;
    if let Some(place) = places.commands() {
        match command(&place, &Order::Look).await {
            Ok(reply) => state = Some(Box::new(reply.state)),
            // An agent that somebody has started without the service.
            Err(FetchError::NotRunning) => {}
            Err(_) if text.is_some() => {}
            Err(error) => return Found::Failed(spaces::explain(&error)),
        }
    }
    let from_the_service = || {
        let status = state.as_ref()?.status.as_ref()?;
        Some(status.to_json())
    };
    match (text.or_else(from_the_service), state) {
        (Some(text), state) => match Status::from_json(&text) {
            Ok(status) => Found::Connected {
                text,
                status: Box::new(status),
                state,
            },
            // It may quote what it could not understand.
            Err(error) => Found::Failed(format!("cannot understand the agent's answer: {error}")),
        },
        (None, Some(state)) => Found::NotConnected(state),
        (None, None) => Found::Nobody,
    }
}

async fn ask(request: &Request) -> u8 {
    let places = &request.places;
    let is_diagnosis = request.command == Command::Diagnose;
    let (text, status, state) = match find(places).await {
        Found::Connected {
            text,
            status,
            state,
        } => (text, status, state),
        Found::NotConnected(state) if request.json => {
            let state = phase::finding(&state, places);
            complain(&format!("not connected: {}", state.seen));
            return exit::NOT_CONNECTED;
        }
        Found::NotConnected(state) => {
            let text = match is_diagnosis {
                true => diagnose::report(&phase::findings(&state, places)),
                false => phase::view(&state, places),
            };
            return print(&text, exit::NOT_CONNECTED);
        }
        Found::Nobody => {
            if is_diagnosis && !request.json {
                let report = diagnose::report(&[diagnose::not_running(places)]);
                return print(&report, exit::NOT_RUNNING);
            }
            complain_nobody(places);
            return exit::NOT_RUNNING;
        }
        Found::Failed(error) => {
            complain(&format!("error: {}", printable(&error)));
            return exit::PROBLEM;
        }
    };
    let findings = match is_diagnosis {
        true => diagnose::findings(&status, state.as_deref(), places),
        false => Vec::new(),
    };
    let code = if diagnose::problems(&findings) > 0 {
        exit::PROBLEM
    } else {
        exit::GOOD
    };
    match request.command {
        _ if request.json => print(printable_json(&text).trim_end(), code),
        Command::Peers => print(&view::peers(&status), code),
        Command::Diagnose => print(&diagnose::report(&findings), code),
        _ => print(&view::status(&status, state.as_deref(), places), code),
    }
}

fn complain_nobody(places: &Places) {
    let place = places.status().or_else(|| places.commands());
    complain(&format!(
        "MeshNet is not running (nobody answers at {}). What to do: {}",
        printable(&place.unwrap_or_default().to_string()),
        shell::meshnet("diagnose", places)
    ));
}

/// Returns `code`, unless the text could not be written.
fn print(text: &str, code: u8) -> u8 {
    let mut output = io::stdout().lock();
    match writeln!(output, "{text}").and_then(|()| output.flush()) {
        // The reader has seen enough, as in `meshnet peers | head -1`.
        Err(error) if error.kind() != io::ErrorKind::BrokenPipe => {
            complain(&format!("error: cannot write the answer: {error}"));
            exit::PROBLEM
        }
        _ => code,
    }
}

/// If nobody can be told, the exit code still says it.
fn complain(text: &str) {
    let _ = writeln!(io::stderr(), "{text}");
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLACE: &str = if cfg!(windows) {
        r"\\.\pipe\st9"
    } else {
        "/tmp/st9"
    };

    fn parse(words: &[&str]) -> Result<Request, String> {
        super::parse(words.iter().map(OsString::from).collect())
    }

    #[test]
    fn options_may_stand_anywhere() {
        let place = PLACE;
        let expected = Request {
            command: Command::Peers,
            json: true,
            places: Places {
                status: Some(OsString::from(place).try_into().unwrap()),
                commands: None,
            },
        };
        assert_eq!(
            parse(&["peers", "--json", "--socket", place]).unwrap(),
            expected
        );
        assert_eq!(
            parse(&["--socket", place, "--json", "peers"]).unwrap(),
            expected
        );
        let plain = parse(&["status"]).unwrap();
        assert_eq!((plain.json, plain.places), (false, Places::default()));
        let join = parse(&["join", "--name", "desk", "h/AQ"]).unwrap();
        let (key, name) = ("h/AQ".into(), Some("desk".into()));
        assert_eq!(join.command, Command::Join { key, name });
        for (words, space) in [(&["leave"][..], None), (&["leave", "a"], Some("a".into()))] {
            assert_eq!(parse(words).unwrap().command, Command::Leave { space });
        }
        for (words, on) in [
            (&["port-mapping"][..], None),
            (&["port-mapping", "on"], Some(true)),
            (&["port-mapping", "off"], Some(false)),
        ] {
            assert_eq!(parse(words).unwrap().command, Command::PortMapping { on });
        }
    }

    /// An agent at another place is another agent. What the usual one says is not about it.
    #[test]
    fn whoever_names_a_place_hears_only_that_one() {
        let usual = Places::default();
        assert_eq!(usual.status(), Some(Location::default()));
        assert_eq!(usual.commands(), Some(Location::commands()));
        let named = Location::commands();
        let status = Places {
            status: Some(named.clone()),
            commands: None,
        };
        assert_eq!((status.status(), status.commands()), (Some(named), None));
    }

    #[test]
    fn mistakes_are_named() {
        for (words, mistake) in [
            (&[][..], "what do you want"),
            (&["stop"], "\"stop\" is not"),
            (&["status", "--jsn"], "\"--jsn\" is not"),
            (&["status", "peers"], "only one"),
            (&["status", "--socket"], "needs a place"),
            (&["status", "--socket", ""], "socket is empty"),
            (&["join"], "needs the key"),
            (&["join", "a", "b"], "only one"),
            (&["use"], "needs the name or the id"),
            (&["join", "a", "--name"], "needs a name"),
            (&["pause", "--name", "a"], "with join only"),
            (&["port-mapping", "yes"], "on or off, not \"yes\""),
            (&["port-mapping", "on", "off"], "only one"),
            (&["pause", "--socket", PLACE], "needs --commands"),
        ] {
            let error = parse(words).unwrap_err();
            let mistake = match mistake {
                "socket is empty" if cfg!(windows) => "name of a pipe",
                _ => mistake,
            };
            assert!(error.contains(mistake), "{words:?}: {error}");
        }
    }
}
