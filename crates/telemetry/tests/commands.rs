//! The second place, with real sockets and pipes, at places that need no special rights.

use std::{
    ffi::OsString,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use meshnet_telemetry::{
    Asked, BindError, Command, CommandListener, FetchError, Location, Phase, Refused, RefusedKind,
    Reply, State, ThisDevice, command, serve_commands,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    task::JoinHandle,
    time::timeout,
};

#[cfg(unix)]
type Raw = tokio::net::UnixStream;
#[cfg(windows)]
type Raw = tokio::net::windows::named_pipe::NamedPipeClient;

/// What the service got to hear.
type Heard = Arc<Mutex<Vec<Result<Command, Refused>>>>;

struct Service {
    place: OsString,
    location: Location,
    heard: Heard,
    server: JoinHandle<()>,
}

impl Service {
    fn start() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!("st15-{}-{}", std::process::id(), NEXT.fetch_add(1, Relaxed));
        let place = if cfg!(windows) {
            format!(r"\\.\pipe\meshnet-{name}").into()
        } else {
            std::env::temp_dir().join(name).into_os_string()
        };
        let location = Location::try_from(place.clone()).unwrap();
        let listener = CommandListener::bind(&location).unwrap();
        let heard = Heard::default();
        let hears = Arc::clone(&heard);
        let server = tokio::spawn(serve_commands(listener, move |asked| {
            hears.lock().unwrap().push(asked.command.clone());
            reply(asked)
        }));
        Self {
            place,
            location,
            heard,
            server,
        }
    }

    async fn ask(&self, wanted: &Command) -> Reply {
        command(&self.location, wanted).await.unwrap()
    }

    /// As a hostile program would.
    async fn open(&self) -> Raw {
        #[cfg(unix)]
        return Raw::connect(&self.place).await.unwrap();
        #[cfg(windows)]
        loop {
            use tokio::net::windows::named_pipe::ClientOptions;
            match ClientOptions::new().open(&self.place) {
                Err(error) if error.raw_os_error() == Some(231) => {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                result => return result.unwrap(),
            }
        }
    }

    /// Sends these bytes, whatever they are, and reads the answer to its end.
    async fn tell(&self, bytes: &[u8]) -> String {
        let mut client = self.open().await;
        client.write_all(bytes).await.unwrap();
        let mut answer = Vec::new();
        // Unix says "reset" at the end if the service has not read everything.
        let _ = client.read_to_end(&mut answer).await;
        String::from_utf8(answer).unwrap()
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.server.abort();
    }
}

fn reply(asked: Asked) -> Reply {
    Reply {
        refused: asked.command.err(),
        state: State {
            release: "test".into(),
            may_change: asked.may_change,
            phase: Phase::NoSpace,
            for_seconds: 0,
            // Larger than any buffer of the system, so that somebody must really read it.
            why: Some("0123456789abcdef".repeat(20_000).into()),
            space: None,
            joining: None,
            spaces: Vec::new(),
            device: ThisDevice {
                name: "desk".into(),
                fingerprint: None,
            },
            map_port: false,
            status: None,
        },
    }
}

fn join(key: &str) -> Command {
    Command::Join {
        key: key.into(),
        name: None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_arrives_whole_and_so_does_the_answer() {
    let service = Service::start();
    let longest = "x".repeat(4096 - r#"{"do":"join","key":""}"#.len() - 1);
    for wanted in [Command::Look, join("h/AQ"), Command::Pause, join(&longest)] {
        let reply = service.ask(&wanted).await;
        assert_eq!(reply.refused, None);
        assert!(reply.state.may_change, "whoever runs the service may");
        assert_eq!(reply.state.why.unwrap().to_string().len(), 320_000);
        assert_eq!(service.heard.lock().unwrap().pop(), Some(Ok(wanted)));
    }
    let one_more = join(&format!("{longest}x"));
    let error = command(&service.location, &one_more).await.unwrap_err();
    assert!(matches!(error, FetchError::CommandTooLong), "{error}");
    assert!(service.heard.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crowd_is_served_and_nobody_hears_that_nobody_is_there() {
    let service = Service::start();
    let clients: Vec<_> = (0..50)
        .map(|_| {
            let location = service.location.clone();
            tokio::spawn(async move {
                for _ in 0..5 {
                    command(&location, &Command::Look).await.unwrap();
                }
            })
        })
        .collect();
    for client in clients {
        client.await.unwrap();
    }
}

/// Every mistake is answered with the same words, because the parser's own could quote a key.
#[tokio::test(flavor = "multi_thread")]
async fn what_is_no_command_is_refused_without_repeating_it() {
    let service = Service::start();
    let too_long = [&br#"{"do":"join","key":""#[..], &[b'x'; 5000]].concat();
    for bytes in [
        &b"\n"[..],
        b"stop\n",
        b"{\"do\":\"SECRET\"}\n",
        b"{\"do\":\"join\",\"key\":\"h/AQ\",\"SECRET\":1}\n",
        b"{\"do\":[\"SECRET\"]}\n",
        b"\xff\xfe\n",
        &too_long,
    ] {
        let answer = service.tell(bytes).await;
        let reply: Reply = serde_json::from_str(&answer).unwrap();
        assert_eq!(reply.refused.unwrap().kind, RefusedKind::NotUnderstood);
        assert!(!answer.contains("SECRET"), "{}", &answer[..200]);
    }
    // Only the first line counts.
    let answer = service
        .tell(b"{\"do\":\"look\"}\n{\"do\":\"pause\"}\n")
        .await;
    assert!(answer.starts_with(r#"{"refused":null"#));
    let heard = service.heard.lock().unwrap().pop();
    assert_eq!(heard, Some(Ok(Command::Look)));
}

#[tokio::test(flavor = "multi_thread")]
async fn whoever_says_nothing_is_sent_away_and_others_go_on() {
    let service = Service::start();
    let start = Instant::now();
    let mut silent = service.open().await;
    let mut halfway = service.open().await;
    halfway.write_all(br#"{"do":"pa"#).await.unwrap();
    service.ask(&Command::Look).await;
    for client in [&mut silent, &mut halfway] {
        let mut answer = Vec::new();
        let patience = Duration::from_secs(60); // two seconds, on a computer that is not busy
        let end = timeout(patience, client.read_to_end(&mut answer)).await;
        let _ = end.expect("the service goes on waiting");
        assert_eq!(answer, b"");
    }
    assert!(start.elapsed() >= Duration::from_secs(2));
    assert_eq!(*service.heard.lock().unwrap(), [Ok(Command::Look)]);
}

#[tokio::test]
async fn a_second_service_is_refused() {
    let service = Service::start();
    let second = CommandListener::bind(&service.location).err().unwrap();
    assert!(matches!(second, BindError::InUse(_)), "{second}");
}

#[tokio::test]
async fn without_a_service_nobody_answers() {
    let place = if cfg!(windows) {
        r"\\.\pipe\meshnet-st15-nobody"
    } else {
        "/tmp/meshnet-st15-nobody"
    };
    let nobody = Location::try_from(OsString::from(place)).unwrap();
    let error = command(&nobody, &Command::Look).await.unwrap_err();
    assert!(matches!(error, FetchError::NotRunning), "{error}");
}

/// The system tells the service who is at the other end. For this test, one thread becomes
/// somebody else, which only root can do.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn an_ordinary_user_may_look_and_nothing_else() {
    use std::io::{Read, Write};

    if !rustix::process::geteuid().is_root() {
        eprintln!("NOT TESTED: only root can become somebody else");
        return;
    }
    let service = Service::start();
    let place = service.place.clone();
    let as_nobody = move |line: &'static str| {
        let place = place.clone();
        tokio::task::spawn_blocking(move || {
            let thread = std::thread::spawn(move || {
                let nobody = rustix::process::Uid::from_raw(65534);
                rustix::thread::set_thread_res_uid(nobody, nobody, nobody).unwrap();
                let mut client = std::os::unix::net::UnixStream::connect(place).unwrap();
                client.write_all(line.as_bytes()).unwrap();
                let mut answer = String::new();
                client.read_to_string(&mut answer).unwrap();
                serde_json::from_str::<Reply>(&answer).unwrap()
            });
            thread.join().unwrap()
        })
    };
    let look = as_nobody("{\"do\":\"look\"}\n").await.unwrap();
    assert_eq!((look.refused, look.state.may_change), (None, false));
    for line in [
        "{\"do\":\"join\",\"key\":\"h/AQ\"}\n",
        "{\"do\":\"use\",\"space\":\"00\"}\n",
        "{\"do\":\"leave\"}\n",
        "{\"do\":\"pause\"}\n",
        "{\"do\":\"resume\"}\n",
        "{\"do\":\"map_port\",\"on\":true}\n",
    ] {
        let reply = as_nobody(line).await.unwrap();
        let refused = reply.refused.expect(line);
        assert_eq!(refused.kind, RefusedKind::NotAllowed, "{line}");
    }
    let heard = service.heard.lock().unwrap();
    assert_eq!(heard.iter().filter(|command| command.is_ok()).count(), 1);
}
