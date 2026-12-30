//! `meshnet status | peers | diagnose`: asks the agent on this computer how things are.
//!
//! All three show the same document. This program changes nothing and needs no special rights.

// They panic if the text cannot be written, and the exit code is lost: see `print`, `complain`.
#![deny(clippy::print_stdout, clippy::print_stderr)]

mod diagnose;
mod shell;
mod view;

use std::{
    ffi::OsString,
    io::{self, Write},
    process::ExitCode,
};

use meshnet_telemetry::{FetchError, Location, Status, fetch, printable, printable_json};

const USAGE: &str = "usage:
  meshnet status      what the agent on this computer is doing
  meshnet peers       each other device: how it is reached, and whether it answers
  meshnet diagnose    what is wrong, and what to do about it

options:
  --json              print the agent's own answer, for programs
  --socket <place>    where the agent answers, if it was started with the same option

exit code: 0 good, 1 a problem, 2 wrong usage, 3 the agent is not running";

/// Scripts rely on these numbers.
mod exit {
    pub const GOOD: u8 = 0;
    pub const PROBLEM: u8 = 1;
    pub const USAGE: u8 = 2;
    pub const NOT_RUNNING: u8 = 3;
}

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

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    if arguments
        .iter()
        .any(|word| word == "--help" || word == "-h")
    {
        return print(USAGE, exit::GOOD).into();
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
            let place = &request.place;
            if request.command == Command::Diagnose && !request.json {
                let report = diagnose::report(&[diagnose::not_running(place)]);
                return print(&report, exit::NOT_RUNNING);
            }
            complain(&format!(
                "the agent is not running (nobody answers at {}). What to do: {}",
                printable(&place.to_string()),
                shell::meshnet_diagnose(place)
            ));
            return exit::NOT_RUNNING;
        }
        Err(error) => {
            complain(&format!("error: {error}"));
            return exit::PROBLEM;
        }
    };
    let status = match Status::from_json(&text) {
        Ok(status) => status,
        Err(error) => {
            // It may quote what it could not understand.
            let error = error.to_string();
            let error = printable(&error);
            complain(&format!(
                "error: cannot understand the agent's answer: {error}"
            ));
            return exit::PROBLEM;
        }
    };
    let findings = match request.command {
        Command::Diagnose => diagnose::findings(&status),
        _ => Vec::new(),
    };
    let code = if diagnose::problems(&findings) > 0 {
        exit::PROBLEM
    } else {
        exit::GOOD
    };
    match request.command {
        _ if request.json => print(printable_json(&text).trim_end(), code),
        Command::Status => print(&view::status(&status, &request.place), code),
        Command::Peers => print(&view::peers(&status), code),
        Command::Diagnose => print(&diagnose::report(&findings), code),
    }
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
