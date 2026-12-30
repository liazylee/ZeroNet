//! `meshnet status | peers | diagnose`: asks the agent on this computer how things are.
//!
//! All three show the same document. This program changes nothing and needs no special rights.

mod diagnose;
mod view;

use std::{
    ffi::OsString,
    io::{self, Write},
    process::ExitCode,
    time::Duration,
};

use diagnose::Reach;
use meshnet_telemetry::{FetchError, Location, RelayState, Status, fetch, printable_json};
use tokio::{net::TcpStream, time::timeout};

const USAGE: &str = "usage:
  meshnet status      what the agent on this computer is doing
  meshnet peers       each other device: how it is reached, and whether it answers
  meshnet diagnose    what is wrong, and what to do about it

options:
  --json              print the agent's own answer, for programs
  --socket <place>    where the agent answers, if it was started with the same option

exit code: 0 good, 1 a problem was found, 2 wrong usage, 3 the agent is not running";

/// Scripts rely on these numbers.
mod exit {
    pub const GOOD: u8 = 0;
    pub const PROBLEM: u8 = 1;
    pub const USAGE: u8 = 2;
    pub const NOT_RUNNING: u8 = 3;
}

const RELAY_PATIENCE: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Command {
    Status,
    Peers,
    Diagnose,
}

#[derive(Debug, PartialEq, Eq)]
struct Request {
    command: Command,
    json: bool,
    place: Location,
}

fn main() -> ExitCode {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    if arguments
        .iter()
        .any(|word| word == "--help" || word == "-h")
    {
        print(USAGE);
        return exit::GOOD.into();
    }
    let request = match parse(arguments) {
        Ok(request) => request,
        Err(mistake) => {
            eprintln!("error: {mistake}\n\n{USAGE}");
            return exit::USAGE.into();
        }
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    let runtime = match runtime {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("error: {error}");
            return exit::PROBLEM.into();
        }
    };
    let code = runtime.block_on(run(&request));
    // Looking up a name can hang for much longer than we want to wait for it.
    runtime.shutdown_background();
    code.into()
}

fn parse(arguments: Vec<OsString>) -> Result<Request, String> {
    let (mut command, mut json, mut place) = (None, false, Location::default());
    let mut words = arguments.into_iter();
    while let Some(word) = words.next() {
        let chosen = match word.to_str() {
            Some("--json") => {
                json = true;
                continue;
            }
            Some("--socket") => {
                place = words.next().ok_or("--socket needs a place")?.try_into()?;
                continue;
            }
            Some("status") => Command::Status,
            Some("peers") => Command::Peers,
            Some("diagnose") => Command::Diagnose,
            _ => return Err(format!("{word:?} is not something this program knows")),
        };
        if command.replace(chosen).is_some() {
            return Err("only one command at a time".into());
        }
    }
    Ok(Request {
        command: command.ok_or("what do you want to know?")?,
        json,
        place,
    })
}

async fn run(request: &Request) -> u8 {
    let text = match fetch(&request.place).await {
        Ok(text) => text,
        Err(FetchError::NotRunning) => {
            if request.command == Command::Diagnose && !request.json {
                print(&diagnose::report(&[diagnose::not_running(&request.place)]));
            } else {
                eprintln!(
                    "the agent is not running (nobody answers at {})",
                    request.place
                );
            }
            return exit::NOT_RUNNING;
        }
        Err(error) => {
            eprintln!("error: {error}");
            return exit::PROBLEM;
        }
    };
    let status = match Status::from_json(&text) {
        Ok(status) => status,
        Err(error) => {
            eprintln!("error: cannot understand the agent's answer: {error}");
            return exit::PROBLEM;
        }
    };
    let findings = match request.command {
        Command::Diagnose => diagnose::findings(&status, reach_relay(&status).await),
        _ => Vec::new(),
    };
    match request.command {
        _ if request.json => print(printable_json(&text).trim_end()),
        Command::Status => print(&view::status(&status)),
        Command::Peers => print(&view::peers(&status)),
        Command::Diagnose => print(&diagnose::report(&findings)),
    }
    if diagnose::problems(&findings) > 0 {
        exit::PROBLEM
    } else {
        exit::GOOD
    }
}

/// If the agent has no connection to the relay, finds out whether anything answers there.
async fn reach_relay(status: &Status) -> Option<Reach> {
    let relay = status.relay.as_ref()?;
    if !matches!(relay.state, RelayState::NotConnected { .. }) {
        return None;
    }
    let connect = TcpStream::connect(relay.address.to_string());
    Some(match timeout(RELAY_PATIENCE, connect).await {
        Ok(Ok(_)) => Reach::Answers,
        Ok(Err(_)) | Err(_) => Reach::Silent,
    })
}

/// Unlike `println!`, does not mind if the reader has gone, as in `meshnet peers | head -1`.
fn print(text: &str) {
    let _ = writeln!(io::stdout(), "{text}");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(words: &[&str]) -> Result<Request, String> {
        super::parse(words.iter().map(OsString::from).collect())
    }

    #[test]
    fn options_may_stand_anywhere() {
        let place = if cfg!(windows) {
            r"\\.\pipe\st9"
        } else {
            "/tmp/st9"
        };
        let expected = Request {
            command: Command::Peers,
            json: true,
            place: OsString::from(place).try_into().unwrap(),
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
        assert_eq!((plain.json, plain.place), (false, Location::default()));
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
