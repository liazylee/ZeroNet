//! The program `meshnet-relay` itself. The library cannot check these: to it, a relay
//! without TLS is as good as any other.

mod common;

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream},
    path::Path,
    process::{Child, ChildStdout, Command, Stdio},
    sync::mpsc,
    thread::sleep,
    time::{Duration, Instant},
};

use common::{Folder, NAME, login, people, receive, send};
use meshnet_connectivity::Identity;
use meshnet_tls::{CERTIFICATE_FILE, Certificate, ClientTls, Connector, KEY_FILE, LOOK_EVERY};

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

/// Reads what the relay prints, so that a test can wait for a line, or for none.
fn lines_of(output: BufReader<ChildStdout>) -> mpsc::Receiver<String> {
    let (line, lines) = mpsc::channel();
    std::thread::spawn(move || {
        let mut output = output.lines().map_while(Result::ok);
        output.try_for_each(|text| line.send(text))
    });
    lines
}

/// Everything up to the first line with `text` in it.
fn read_until(lines: &mpsc::Receiver<String>, text: &str) -> Vec<String> {
    let mut read = Vec::new();
    while !read.last().is_some_and(|line: &String| line.contains(text)) {
        let line = lines.recv_timeout(Duration::from_secs(20));
        read.push(line.unwrap_or_else(|_| panic!("no {text:?} after {read:#?}")));
    }
    read
}

#[tokio::test]
async fn its_report_names_only_what_changed() {
    let [alice, bob, carol, dave] = people();
    let mut command = Command::new(env!("CARGO_BIN_EXE_meshnet-relay"));
    for (one, other) in [(&alice, &bob), (&carol, &dave)] {
        command.args(["--allow", &format!("{}:{}", one.id(), other.id())]);
    }
    let mut program = start_with(&mut command, &["--no-tls", "--name", NAME]);
    let (address, output) = running(&mut program);
    let lines = lines_of(output);
    let way = |from: &Identity, to: &Identity| format!("{:?} -> {:?}: ", from.id(), to.id());

    let mut a = login(address, &alice, NAME).await.unwrap();
    let _b = login(address, &bob, NAME).await.unwrap();
    let mut c = login(address, &carol, NAME).await.unwrap();
    send(&mut a, &bob, b"hello").await;
    let mut read = read_until(
        &lines,
        &(way(&alice, &bob) + "1 frames, 5 bytes, 0 dropped"),
    );
    send(&mut a, &bob, b"again").await;
    // The number is a total, so this one line says everything about its pair.
    read.extend(read_until(
        &lines,
        &(way(&alice, &bob) + "2 frames, 10 bytes, 0 dropped"),
    ));
    send(&mut c, &dave, b"anybody?").await;
    let last = read_until(
        &lines,
        &(way(&carol, &dave) + "0 frames, 0 bytes, 1 dropped"),
    );
    assert!(
        last.len() == 2 && last[0].starts_with("3 connected, "),
        "one line about the relay, one about Carol: {last:#?}"
    );
    read.extend(last);
    for (from, to, times) in [(&alice, &bob, 2), (&bob, &alice, 0), (&dave, &carol, 0)] {
        let named = read.iter().filter(|line| line.contains(&way(from, to)));
        assert_eq!(named.count(), times, "{}{read:#?}", way(from, to));
    }

    // Now nothing happens any more.
    let more = lines.recv_timeout(Duration::from_secs(5));
    assert!(more.is_err(), "{more:?}");
}

#[tokio::test]
async fn it_follows_the_file_with_pairs() {
    let folder = Folder::new("pairs");
    std::fs::create_dir(&*folder).unwrap();
    let file = folder.join("pairs");
    // As the control server does it.
    let write = |text: &str| {
        std::fs::write(folder.join("next"), text).unwrap();
        std::fs::rename(folder.join("next"), &file).unwrap();
    };
    let [alice, bob, carol, dave] = people();
    let pair = |one: &Identity, other: &Identity| format!("{}:{}\n", one.id(), other.id());
    let always = pair(&alice, &bob);
    let mut program = start(&[
        "--no-tls",
        "--name",
        NAME,
        "--allow",
        always.trim_end(),
        "--allow-from",
        text(&file),
    ]);
    let (address, output) = running(&mut program);
    let lines = lines_of(output);

    // It runs without the file, and says so once.
    read_until(&lines, "cannot use the pairs");
    let mut a = login(address, &alice, NAME).await.unwrap();
    let mut b = login(address, &bob, NAME).await.unwrap();
    assert!(login(address, &carol, NAME).await.is_none());
    sleep(2 * LOOK_EVERY);

    write(&format!("# made by a test\n\n{}", pair(&alice, &carol)));
    let read = read_until(&lines, "now using the 1 pairs");
    assert!(!read.iter().any(|line| line.contains("cannot")), "{read:?}");
    let mut c = login(address, &carol, NAME).await.unwrap();
    send(&mut a, &carol, b"hello").await;
    assert_eq!(receive(&mut c).await, Some((alice.id(), b"hello".to_vec())));
    // The report knows her too.
    let way = format!("{:?} -> {:?}: 1 frames, 5 bytes", alice.id(), carol.id());
    read_until(&lines, &way);

    // Neither the good line in it counts, nor that the others are missing.
    write(&(pair(&bob, &dave) + "rubbish\n"));
    read_until(&lines, "so nothing changes: line 2: ");
    assert!(login(address, &dave, NAME).await.is_none());
    send(&mut a, &carol, b"still there?").await;
    let still = Some((alice.id(), b"still there?".to_vec()));
    assert_eq!(receive(&mut c).await, still);

    write(&pair(&bob, &dave));
    read_until(&lines, "now using the 1 pairs");
    assert_eq!(receive(&mut c).await, None, "Carol is in no pair any more");
    let mut d = login(address, &dave, NAME).await.unwrap();
    send(&mut b, &dave, b"welcome").await;
    assert_eq!(receive(&mut d).await, Some((bob.id(), b"welcome".to_vec())));

    std::fs::remove_file(&file).unwrap();
    read_until(&lines, "so nothing changes: ");
    send(&mut b, &dave, b"no file").await;
    assert_eq!(receive(&mut d).await, Some((bob.id(), b"no file".to_vec())));

    write("");
    read_until(&lines, "now using the 0 pairs");
    assert_eq!(receive(&mut d).await, None, "nor is Dave");
    // On the connections from the beginning.
    send(&mut a, &bob, b"all the time").await;
    let all_the_time = Some((alice.id(), b"all the time".to_vec()));
    assert_eq!(receive(&mut b).await, all_the_time);
}

/// Ctrl-S in a terminal, or a stalled program at the other end of a pipe. A small server may
/// have one processor, and then a single task that waits holds up all others.
#[tokio::test]
async fn it_serves_everybody_while_nobody_reads_its_output() {
    // A report on so many devices is more than a pipe holds. On Windows a pipe holds less,
    // and so does a command line.
    const OTHERS: usize = if cfg!(windows) { 100 } else { 1500 };
    let [hub] = people();
    let others: [_; OTHERS] = people();
    let mut command = Command::new(env!("CARGO_BIN_EXE_meshnet-relay"));
    command.env("TOKIO_WORKER_THREADS", "1");
    for other in &others {
        command.args(["--allow", &format!("{}:{}", hub.id(), other.id())]);
    }
    let mut program = start_with(&mut command, &["--no-tls", "--name", NAME]);
    let (address, output) = running(&mut program);

    // Time for four reports, and each has something to say about everybody.
    let mut client = login(address, &hub, NAME).await.unwrap();
    let begin = Instant::now();
    let mut rounds = 0;
    while begin.elapsed() < Duration::from_millis(8_500) {
        for other in &others {
            send(&mut client, other, b"are you there?").await;
        }
        rounds += 1;
        let mut tcp = TcpStream::connect(address).unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        tcp.write_all(REQUEST).unwrap();
        let mut answer = [0; 4];
        tcp.read_exact(&mut answer).expect("no answer");
        assert_eq!(&answer, b"HTTP");
        sleep(Duration::from_millis(100));
    }

    // Whoever reads again learns the present totals. The reports of the meantime did not wait
    // for that in the memory: one was on its way, one follows, and one more may lie between.
    let last = others.last().unwrap().id();
    let read = read_until(
        &lines_of(output),
        &format!("{last:?}: 0 frames, 0 bytes, {rounds} "),
    );
    let reports = read.iter().filter(|line| line.contains(" connected, "));
    assert!(reports.count() <= 3, "they were all kept");
    let present = format!(" 0 frames, 0 bytes, {rounds} dropped");
    let complete = read.iter().filter(|line| line.ends_with(&present));
    assert_eq!(complete.count(), OTHERS);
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
