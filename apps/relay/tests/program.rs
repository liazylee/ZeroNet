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

use common::Folder;
use meshnet_tls::{CERTIFICATE_FILE, Certificate, ClientTls, Connector, KEY_FILE};

/// Ends with the test, also when the test fails.
struct Program(Child);

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(flags: &[&str]) -> Program {
    let child = Command::new(env!("CARGO_BIN_EXE_meshnet-relay"))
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
        tcp.write_all(
            b"GET / HTTP/1.1\r\nHost: r\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
              Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n",
        )
        .unwrap();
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
