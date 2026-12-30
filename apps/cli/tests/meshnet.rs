//! The real program asks over a real socket or pipe. Only the agent is pretend.

use std::{
    ffi::OsString,
    io,
    path::Path,
    process::{Command, Output, Stdio},
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering::Relaxed},
    },
};

use meshnet_telemetry::{Listener, Location, Status, serve};
use tokio::{
    sync::watch,
    task::{AbortHandle, block_in_place},
};

const EVIL: &str = "ser\x1b[2Jver\r\n\u{9b}1mgood     server";

/// A place that no other test uses. Needs no special rights.
fn new_place() -> OsString {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let name = format!(
        "st9-cli-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Relaxed)
    );
    if cfg!(windows) {
        format!(r"\\.\pipe\meshnet-{name}").into()
    } else {
        std::env::temp_dir().join(name).into()
    }
}

/// The example in the contract is a device without problems.
fn healthy() -> Status {
    let page = include_str!("../../../contracts/local-ipc/README.md");
    let (_, rest) = page.split_once("```json").unwrap();
    Status::from_json(rest.split_once("```").unwrap().0).unwrap()
}

fn answer(document: String) -> (OsString, AbortHandle) {
    let place = new_place();
    let location = Location::try_from(place.clone()).unwrap();
    let (latest, receiver) = watch::channel(Some(Arc::from(document)));
    let listener = Listener::bind(&location).unwrap();
    let server = tokio::spawn(async move {
        let _latest = latest;
        serve(listener, receiver).await;
    });
    (place, server.abort_handle())
}

const PROGRAM: &str = env!("CARGO_BIN_EXE_meshnet");

fn command(words: &[&str], place: &OsString) -> Command {
    let mut command = Command::new(PROGRAM);
    command.args(words).arg("--socket").arg(place);
    command
}

/// Runs it and returns what it wrote, too.
fn run(mut command: Command) -> (Output, String) {
    let output = block_in_place(|| command.output()).unwrap();
    let text = String::from_utf8(output.stdout.clone()).unwrap();
    (output, text)
}

fn meshnet(words: &[&str], place: &OsString) -> (Output, String) {
    run(command(words, place))
}

/// A pipe whose other end is closed.
fn nobody_reads() -> Stdio {
    let (_, writer) = io::pipe().unwrap();
    writer.into()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_exit_code_says_how_things_are() {
    let (place, server) = answer(healthy().to_json());
    for (words, shown) in [
        (&["status"][..], "laptop is 10.77.0.2 in 10.77.0.0/24"),
        (&["peers"], "server  10.77.0.3  relay"),
        (&["diagnose"], "no problem found"),
        (&["status", "--json"], "\"version\": 1"),
    ] {
        let (output, text) = meshnet(words, &place);
        assert_eq!(output.status.code(), Some(0), "{words:?}: {text}");
        assert!(text.contains(shown), "{words:?}: {text}");
    }
    let (output, _) = meshnet(&["restart"], &place);
    assert_eq!(output.status.code(), Some(2));
    server.abort();

    let mut gone = healthy();
    gone.peers[0].last_answer_seconds = Some(60);
    let (place, server) = answer(gone.to_json());
    for (words, code) in [
        (&["status"][..], 0),
        (&["diagnose"], 1),
        (&["diagnose", "--json"], 1),
    ] {
        let (output, text) = meshnet(words, &place);
        assert_eq!(output.status.code(), Some(code), "{words:?}: {text}");
    }
    server.abort();

    for words in [&["status"][..], &["peers", "--json"], &["diagnose"]] {
        let (output, _) = meshnet(words, &new_place());
        assert_eq!(output.status.code(), Some(3), "{words:?}");
    }

    for document in [
        "",
        "{}",
        "not json",
        &healthy()
            .to_json()
            .replace("\"version\": 1", "\"version\": 2"),
    ] {
        let (place, server) = answer(document.into());
        let (output, text) = meshnet(&["status"], &place);
        let expected = if document.is_empty() { 3 } else { 1 };
        assert_eq!(output.status.code(), Some(expected), "{document}");
        assert_eq!(text, "");
        server.abort();
    }
}

/// Names come from configs that others wrote.
#[tokio::test(flavor = "multi_thread")]
async fn no_name_can_control_the_terminal_or_add_a_line() {
    let mut status = healthy();
    let lines = |status: &Status, words: &[&str]| {
        let (place, server) = answer(status.to_json());
        let (_, text) = meshnet(words, &place);
        server.abort();
        text
    };
    let commands = [
        &["status"][..],
        &["peers"],
        &["diagnose"],
        &["diagnose", "--json"],
    ];
    let before = commands.map(|words| lines(&status, words).lines().count());
    status.device.name = EVIL.into();
    status.device.card = EVIL.into();
    status.device.network = EVIL.into();
    status.relay.as_mut().unwrap().address = EVIL.into();
    status.peers[0].name = EVIL.into();
    status.peers[0].path_reason = EVIL.into();
    for (words, before) in commands.into_iter().zip(before) {
        let text = lines(&status, words);
        let shown = text.replace("\r\n", "\n");
        assert!(
            shown.chars().all(|c| c == '\n' || !c.is_control()),
            "{words:?}: {text:?}"
        );
        assert_eq!(shown.lines().count(), before, "{words:?}: {text}");
        assert!(shown.contains("[2Jver"), "{words:?}: {text}");
    }
    assert_eq!(
        Status::from_json(&lines(&status, &["status", "--json"])).unwrap(),
        status
    );
}

/// Whoever answers at a place that the user names could answer anything.
#[tokio::test(flavor = "multi_thread")]
async fn an_answer_that_makes_no_sense_cannot_control_the_terminal_either() {
    let nonsense = r#""not_connected\u001b[2J\n""#;
    let document = healthy().to_json().replacen(r#""connected""#, nonsense, 1);
    assert!(document.contains(nonsense));
    let (place, server) = answer(document);
    let (output, text) = meshnet(&["status"], &place);
    server.abort();
    let error = String::from_utf8(output.stderr).unwrap();
    assert_eq!((output.status.code(), text.as_str()), (Some(1), ""));
    assert!(error.contains(r"\u{1b}[2J"), "{error:?}");
    let line = error.trim_end();
    assert!(!line.contains(char::is_control), "{error:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_exit_code_does_not_depend_on_who_reads() {
    let mut gone = healthy();
    gone.peers[0].last_answer_seconds = Some(60);
    let (good, server) = answer(healthy().to_json());
    let (bad, other_server) = answer(gone.to_json());
    for (words, place, code) in [
        (&["status"][..], &good, 0),
        (&["diagnose"], &bad, 1),
        (&["stop"], &good, 2),
        (&["status"], &new_place(), 3),
        (&["diagnose"], &new_place(), 3),
    ] {
        let mut command = command(words, place);
        command.stdout(nobody_reads()).stderr(nobody_reads());
        let status = block_in_place(|| command.status()).unwrap();
        assert_eq!(status.code(), Some(code), "{words:?}");
    }
    server.abort();
    other_server.abort();
}

/// Such as to a file on a full disk. A script must not take what is there for the answer.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn an_answer_that_cannot_be_written_is_a_problem() {
    let full = || {
        let file = std::fs::File::options().write(true).open("/dev/full");
        Stdio::from(file.unwrap())
    };
    let (place, server) = answer(healthy().to_json());
    for words in [
        &["status"][..],
        &["peers"],
        &["diagnose"],
        &["status", "--json"],
        &["--help"],
    ] {
        let mut told = command(words, &place);
        told.stdout(full());
        let (output, _) = run(told);
        let error = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(1), "{words:?}");
        assert!(error.contains("cannot write"), "{words:?}: {error}");

        let mut untold = command(words, &place);
        untold.stdout(full()).stderr(full());
        let (output, _) = run(untold);
        assert_eq!(output.status.code(), Some(1), "{words:?}");
    }
    server.abort();
}

/// They come from whoever answers at a place that the user names.
#[tokio::test(flavor = "multi_thread")]
async fn senseless_numbers_and_endless_names_are_no_reason_to_crash() {
    let highest = u64::MAX.to_string();
    let enlarge = |line: &str| {
        let value = line.rsplit(' ').next().unwrap().trim_end_matches(',');
        if value.parse::<u64>().is_ok() && !line.contains("version") {
            line.replace(value, &highest)
        } else {
            line.into()
        }
    };
    let document = healthy().to_json();
    let huge: Vec<_> = document.lines().map(enlarge).collect();
    let mut status = Status::from_json(&huge.concat()).unwrap();
    assert_eq!(status.packets.dropped.arriving_too_fast, u64::MAX);
    assert_eq!(status.peers[0].last_answer_seconds, Some(u64::MAX));
    status.peers.push(healthy().peers.remove(0));
    status.peers[1].name = "n".repeat(70_000).into();
    let (place, server) = answer(status.to_json());
    for (words, code, shown) in [
        (&["status"][..], 0, "18446744073709551615 packets passed"),
        (&["peers"], 0, "18446744.1 TB"),
        (&["diagnose"], 1, "18446744073709551615 packets dropped"),
    ] {
        let (output, text) = meshnet(words, &place);
        assert_eq!(output.status.code(), Some(code), "{words:?}");
        assert!(text.contains(shown), "{words:?}");
        // The long name does not make the other lines long.
        let long = text.lines().filter(|line| line.len() > 1000).count();
        assert!(long <= 1, "{words:?}: {long}");
    }
    server.abort();
}

/// Copied into a shell, it does.
#[tokio::test(flavor = "multi_thread")]
async fn the_suggested_command_asks_the_same_agent() {
    let mut place = new_place();
    place.push(" it's");
    let location = Location::try_from(place.clone()).unwrap();
    let mut gone = healthy();
    gone.peers[0].last_answer_seconds = Some(60);

    let (output, _) = meshnet(&["status"], &place);
    let error = String::from_utf8(output.stderr).unwrap();
    let (_, hint) = error.split_once("What to do: ").unwrap();
    follow(hint, &place, 3, "nobody answers at");

    let (_latest, receiver) = watch::channel(Some(Arc::from(gone.to_json())));
    let listener = Listener::bind(&location).unwrap();
    let server = tokio::spawn(serve(listener, receiver)).abort_handle();
    let (_, text) = meshnet(&["status"], &place);
    let (_, hint) = text.split_once("This explains: ").unwrap();
    follow(hint, &place, 1, "last answered 1 min 0 s ago");
    server.abort();
}

/// Types the suggested command into a shell. Windows has several, so there we only read it.
fn follow(hint: &str, place: &OsString, code: i32, shown: &str) {
    if cfg!(windows) {
        let place = place.to_str().unwrap();
        assert_eq!(
            hint.trim_end(),
            format!("meshnet diagnose --socket \"{place}\"")
        );
        return;
    }
    let mut shell = Command::new("/bin/sh");
    shell.arg("-c").arg(hint);
    shell.env("PATH", Path::new(PROGRAM).parent().unwrap());
    let (output, text) = run(shell);
    assert_eq!(output.status.code(), Some(code), "{hint}: {text}");
    assert!(text.contains(shown), "{hint}: {text}");
}

/// A shell finds the agent only where it was installed, and sudo looks in even fewer places.
#[cfg(any(windows, target_os = "linux"))]
#[tokio::test(flavor = "multi_thread")]
async fn the_agent_is_named_by_its_path_if_it_lies_beside_this_program() {
    use std::{env::consts::EXE_SUFFIX, fs};

    let name = format!("st9 beside {}", std::process::id());
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let program = folder.join(format!("meshnet{EXE_SUFFIX}"));
    let agent = folder.join(format!("meshnet-agent{EXE_SUFFIX}"));
    fs::create_dir_all(&folder).unwrap();
    // Not a copy: a program that was just written may still be busy.
    fs::hard_link(PROGRAM, &program).unwrap();
    let place = new_place();
    let advice = || {
        let mut command = Command::new(&program);
        command.arg("diagnose").arg("--socket").arg(&place);
        run(command).1
    };
    let without = advice();
    fs::write(&agent, "").unwrap();
    let with = advice();
    fs::remove_dir_all(&folder).unwrap();

    let (start, quote) = if cfg!(windows) {
        ("administrator\": ", '"')
    } else {
        ("start it: sudo ", '\'')
    };
    let place = place.display();
    let expected = format!("{start}meshnet-agent run <config> --socket {place}");
    assert!(without.contains(&expected), "{without}");
    let agent = agent.display();
    let expected = format!("{start}{quote}{agent}{quote} run <config> --socket {place}");
    assert!(with.contains(&expected), "{with}");
}

/// It is the user's own, but may have been copied from somewhere.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn no_place_can_control_the_terminal() {
    let place = "/tmp/st9\x1b[2J\n\u{202e}".into();
    for command in ["status", "diagnose"] {
        let (output, text) = meshnet(&[command], &place);
        let text = text + &String::from_utf8(output.stderr).unwrap();
        assert!(text.contains(r"\u{1b}[2J\u{a}\u{202e}"), "{text:?}");
        assert!(!text.contains(['\x1b', '\u{202e}']), "{text:?}");
        assert_eq!(output.status.code(), Some(3));
    }
}
