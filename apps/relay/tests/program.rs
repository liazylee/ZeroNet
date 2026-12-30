//! The program `meshnet-relay` itself. The library cannot check these: to it, a relay
//! without TLS is as good as any other.

mod common;

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream},
    path::Path,
    process::{Child, ChildStdout, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

use common::{Folder, people};
use meshnet_tls::{CERTIFICATE_FILE, Certificate, ClientTls, Connector, KEY_FILE};

/// What a device says first. A relay without TLS answers it.
const REQUEST: &[u8] = b"GET / HTTP/1.1\r\nHost: r\r\nConnection: Upgrade\r\n\
    Upgrade: websocket\r\nSec-WebSocket-Version: 13\r\n\
    Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n";

/// Ends with the test, also when the test fails.
struct Program(Child);

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(flags: &[&str]) -> Program {
    start_with(
        &mut Command::new(env!("CARGO_BIN_EXE_meshnet-relay")),
        flags,
    )
}

fn start_with(command: &mut Command, flags: &[&str]) -> Program {
    let child = command
        .args(flags)
        .args(["--listen", "127.0.0.1:0", "--stun", "127.0.0.1:0"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    Program(child.unwrap())
}

/// Waits until the relay runs. Returns its address, and what it prints from then on.
fn running(program: &mut Program) -> (SocketAddr, BufReader<ChildStdout>) {
    let mut output = BufReader::new(program.0.stdout.take().unwrap());
    let mut line = String::new();
    while !line.starts_with("relay = ") {
        line.clear();
        assert_ne!(output.read_line(&mut line).unwrap(), 0, "it ended");
    }
    let address = line.split('"').nth(1).unwrap();
    (address.parse().unwrap(), output)
}

fn text(path: &Path) -> &str {
    path.to_str().unwrap()
}

#[test]
fn it_demands_a_decision_about_tls() {
    let folder = Folder::new("decision");
    for flags in [&[][..], &["--no-tls", "--tls", text(&folder)]] {
        let mut program = start(flags);
        let begin = Instant::now();
        let status = loop {
            if let Some(status) = program.0.try_wait().unwrap() {
                break status;
            }
            assert!(begin.elapsed().as_secs() < 10, "with {flags:?} it runs");
            sleep(Duration::from_millis(10));
        };
        assert!(!status.success());
        let mut error = String::new();
        let mut stderr = program.0.stderr.take().unwrap();
        stderr.read_to_string(&mut error).unwrap();
        assert!(error.contains("--tls <folder> or --no-tls"), "{error}");
        assert!(!folder.exists(), "it made a certificate all the same");
    }
}

#[test]
fn it_speaks_tls_exactly_when_told_to() {
    let folder = Folder::new("speaks");
    for (flags, answers) in [
        (&["--tls", text(&folder)][..], false),
        (&["--no-tls"], true),
    ] {
        let mut program = start(flags);
        let (address, _output) = running(&mut program);
        let mut tcp = TcpStream::connect(address).unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        tcp.write_all(REQUEST).unwrap();
        let mut answer = [0; 4];
        let _ = tcp.read_exact(&mut answer);
        assert_eq!(&answer == b"HTTP", answers, "{flags:?}: {answer:?}");
    }
}

/// For example after `meshnet-relay ... | head`. The log is lost then, but a replaced
/// certificate must still be used, and not only the first one.
#[tokio::test]
async fn it_follows_certificate_changes_after_its_output_is_closed() {
    let folder = Folder::new("closed-output");
    let mut program = start(&["--tls", text(&folder)]);
    let (address, output) = running(&mut program);
    drop(output);

    for name in ["next", "after-next", "last"] {
        let next = Folder::new(&format!("closed-output-{name}"));
        let certificate = Certificate::make(&next).unwrap();
        for file in [KEY_FILE, CERTIFICATE_FILE] {
            std::fs::copy(next.join(file), folder.join(file)).unwrap();
        }
        let connector = Connector::new(&ClientTls::Pinned(vec![certificate.fingerprint()]));
        let begin = Instant::now();
        loop {
            let tcp = tokio::net::TcpStream::connect(address).await.unwrap();
            if connector.connect("127.0.0.1", tcp).await.is_ok() {
                break;
            }
            assert!(begin.elapsed().as_secs() < 10, "it ignores the {name} one");
            sleep(Duration::from_millis(100));
        }
    }
    assert!(program.0.try_wait().unwrap().is_none(), "it stopped");
}

/// Ctrl-S in a terminal, or a stalled program at the other end of a pipe. A small server may
/// have one processor, and then a single task that waits holds up all others.
#[test]
fn it_serves_everybody_while_nobody_reads_its_output() {
    // Its report on so many pairs is more than a pipe holds. On Windows a pipe holds less,
    // and so does a command line.
    const PAIRS: usize = if cfg!(windows) { 100 } else { 1500 };
    let mut command = Command::new(env!("CARGO_BIN_EXE_meshnet-relay"));
    command.env("TOKIO_WORKER_THREADS", "1");
    for _ in 0..PAIRS {
        let [one, other] = people().map(|identity| identity.id());
        command.args(["--allow", &format!("{one}:{other}")]);
    }
    let mut program = start_with(&mut command, &["--no-tls"]);
    let (address, output) = running(&mut program);

    // The report comes after two seconds.
    let begin = Instant::now();
    while begin.elapsed() < Duration::from_secs(4) {
        let mut tcp = TcpStream::connect(address).unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        tcp.write_all(REQUEST).unwrap();
        let mut answer = [0; 4];
        tcp.read_exact(&mut answer).expect("no answer");
        assert_eq!(&answer, b"HTTP");
        sleep(Duration::from_millis(100));
    }

    // Whoever reads again has missed nothing.
    let lines = output.lines().map(Result::unwrap);
    let counted = lines
        .filter(|line| line.contains(" frames, "))
        .take(2 * PAIRS);
    assert_eq!(counted.count(), 2 * PAIRS);
}

/// Linux lets a program have 1,024 files and connections open, unless told otherwise. If the
/// relay ran into that first, newcomers would wait for a place instead of being sent away.
#[cfg(target_os = "linux")]
#[test]
fn it_runs_out_of_places_before_it_runs_out_of_files() {
    let limit = |arguments: &[&str]| {
        let mut command = Command::new("prlimit");
        command.args(arguments);
        command
    };
    // This test may well have the same limit, and needs more.
    let own = std::process::id().to_string();
    let _ = limit(&["--nofile=4096:", "--pid", &own]).status();

    let mut command = limit(&["--nofile=1024:1024", env!("CARGO_BIN_EXE_meshnet-relay")]);
    let mut program = start_with(&mut command, &["--no-tls"]);
    let (address, _output) = running(&mut program);
    let connect = || {
        let tcp = TcpStream::connect(address).unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        tcp
    };
    let mut guests = Vec::new();
    for number in 1..=1020 {
        let mut guest = connect();
        if number % 100 == 0 {
            // Its answer means that all before it were let in as well. Without waiting for
            // that, there would soon be more at the door than the system lets stand there.
            guest.write_all(REQUEST).unwrap();
            guest.read_exact(&mut [0; 4]).unwrap();
        }
        guests.push(guest);
    }
    let mut last = connect();
    assert!(!matches!(last.read(&mut [0]), Ok(1..)), "it was let in");
    // Silent guests are sent away after 5 seconds, so this counts only while one that did
    // get a place still has it.
    let guest = &mut guests[990];
    guest.set_nonblocking(true).unwrap();
    let still_there = guest.read(&mut [0]).unwrap_err();
    assert_eq!(still_there.kind(), std::io::ErrorKind::WouldBlock);
}
