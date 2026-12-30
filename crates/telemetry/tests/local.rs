//! Real sockets and real pipes, at places that need no special rights.

use std::{
    ffi::OsString,
    io,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use meshnet_telemetry::{BindError, Document, FetchError, Listener, Location, fetch, serve};
use tokio::{
    io::AsyncReadExt,
    sync::watch,
    task::JoinHandle,
    time::{sleep, timeout},
};

/// A place that no other test uses, and the raw client that a hostile program would use.
#[cfg(unix)]
mod system {
    use super::*;
    pub type Raw = tokio::net::UnixStream;

    pub fn place(number: u32) -> OsString {
        let name = format!("st9-{}-{number}.sock", std::process::id());
        std::env::temp_dir().join(name).into_os_string()
    }

    pub async fn open(place: &OsString) -> io::Result<Raw> {
        Raw::connect(place).await
    }

    /// Returns once the agent has closed the connection. Reads nothing.
    pub async fn hung_up(client: &mut Raw) {
        let closed = async |client: &Raw| {
            let ready = client.ready(tokio::io::Interest::READABLE).await;
            ready.unwrap().is_read_closed()
        };
        while !closed(client).await {
            sleep(Duration::from_millis(10)).await;
        }
    }
}

#[cfg(windows)]
mod system {
    use super::*;
    use tokio::net::windows::named_pipe::ClientOptions;
    pub type Raw = tokio::net::windows::named_pipe::NamedPipeClient;

    pub fn place(number: u32) -> OsString {
        format!(r"\\.\pipe\meshnet-st9-{}-{number}", std::process::id()).into()
    }

    pub async fn open(place: &OsString) -> io::Result<Raw> {
        loop {
            match ClientOptions::new().write(false).open(place) {
                Err(error) if error.raw_os_error() == Some(231) => {
                    sleep(Duration::from_millis(1)).await;
                }
                result => return result,
            }
        }
    }

    /// Returns once the agent has closed the connection. Only reading can tell, so this
    /// reads a little: not even a thousandth of the document each second.
    pub async fn hung_up(client: &mut Raw) {
        while matches!(client.read(&mut [0; 50]).await, Ok(1..)) {
            sleep(Duration::from_millis(10)).await;
        }
    }
}

fn new_place() -> (OsString, Location) {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let place = system::place(NEXT.fetch_add(1, Relaxed));
    let location = Location::try_from(place.clone()).unwrap();
    (place, location)
}

struct Agent {
    place: OsString,
    location: Location,
    latest: watch::Sender<Option<Document>>,
    server: JoinHandle<()>,
}

impl Agent {
    fn start(document: &str) -> Self {
        let (place, location) = new_place();
        let (latest, receiver) = watch::channel(Some(Arc::from(document)));
        let server = tokio::spawn(serve(Listener::bind(&location).unwrap(), receiver));
        Self {
            place,
            location,
            latest,
            server,
        }
    }

    async fn stop(self) {
        self.server.abort();
        let _ = self.server.await;
    }
}

/// Larger than any buffer of the system, so that somebody must really read it.
fn huge() -> String {
    "0123456789abcdef".repeat(600_000)
}

#[tokio::test(flavor = "multi_thread")]
async fn everyone_gets_the_whole_latest_document() {
    let agent = Agent::start("first");
    assert_eq!(fetch(&agent.location).await.unwrap(), "first");
    let huge = huge();
    agent.latest.send_replace(Some(huge.as_str().into()));
    assert!(fetch(&agent.location).await.unwrap() == huge);

    // Nobody may hear "not running" because the agent is busy with somebody else.
    agent.latest.send_replace(Some("third".into()));
    let clients: Vec<_> = (0..100)
        .map(|_| {
            let location = agent.location.clone();
            tokio::spawn(async move {
                for _ in 0..5 {
                    assert_eq!(fetch(&location).await.unwrap(), "third");
                }
            })
        })
        .collect();
    for client in clients {
        client.await.unwrap();
    }
    agent.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn clients_that_never_read_cost_the_agent_nothing_and_others_only_a_wait() {
    let huge = huge();
    let agent = Agent::start(&huge);
    // As many as are served at once. Whoever has the first byte is being served, and with
    // this document.
    let mut silent = Vec::new();
    for _ in 0..32 {
        silent.push(system::open(&agent.place).await.unwrap());
    }
    for client in &mut silent {
        assert_eq!(client.read_u8().await.unwrap(), b'0');
    }
    // The one who publishes does not notice.
    let publishing = Instant::now();
    for _ in 0..1000 {
        agent.latest.send_replace(Some("small".into()));
    }
    assert!(publishing.elapsed() < Duration::from_millis(500));
    // `fetch` itself waits five seconds at most.
    assert_eq!(fetch(&agent.location).await.unwrap(), "small");

    // Whoever did not read in time does not get the rest any more. Without that, each of
    // them would keep a copy of the document in the agent's memory.
    let mut first = silent.swap_remove(0);
    let patience = Duration::from_secs(60); // two seconds, on a computer that is not busy
    let hung_up = timeout(patience, system::hung_up(&mut first)).await;
    hung_up.expect("the agent goes on waiting for the first client");
    let mut late = Vec::new();
    let _ = first.read_to_end(&mut late).await;
    assert!(late.len() < huge.len() / 2, "got {} bytes", late.len());
    agent.stop().await;
}

/// No agent sends this. But something else could answer at a place that the user names, and
/// never stop.
#[tokio::test(flavor = "multi_thread")]
async fn an_answer_without_end_is_cut_off() {
    let agent = Agent::start(&"x".repeat(17 * 1024 * 1024));
    let answer = fetch(&agent.location).await;
    assert!(matches!(answer, Err(FetchError::TooLarge)));
    agent.stop().await;
}

#[tokio::test]
async fn before_the_first_document_clients_wait() {
    let (_, location) = new_place();
    let (latest, receiver) = watch::channel(None);
    let server = tokio::spawn(serve(Listener::bind(&location).unwrap(), receiver));
    let asking = tokio::spawn(async move { fetch(&location).await });
    sleep(Duration::from_millis(200)).await;
    assert!(!asking.is_finished());
    latest.send_replace(Some("now".into()));
    assert_eq!(asking.await.unwrap().unwrap(), "now");
    server.abort();
}

#[tokio::test]
async fn a_second_agent_is_refused_and_the_first_goes_on() {
    let agent = Agent::start("first");
    let second = Listener::bind(&agent.location).err().unwrap();
    assert!(matches!(second, BindError::InUse(_)), "{second}");
    assert_eq!(fetch(&agent.location).await.unwrap(), "first");
    let location = agent.location.clone();
    agent.stop().await;

    let gone = fetch(&location).await;
    assert!(matches!(gone, Err(FetchError::NotRunning)), "{gone:?}");
    let _third = Listener::bind(&location).unwrap();
}

/// The agent never reads. On Windows nobody can even open the pipe for writing.
#[tokio::test]
async fn what_a_client_says_changes_nothing() {
    let agent = Agent::start("the document");
    #[cfg(windows)]
    {
        use tokio::net::windows::named_pipe::ClientOptions;
        let refused = ClientOptions::new().open(&agent.place).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied);
    }
    #[cfg(unix)]
    {
        use tokio::io::AsyncWriteExt;
        let mut client = system::open(&agent.place).await.unwrap();
        let _ = client.write_all(b"stop\nGET / HTTP/1.1\r\n\r\n").await;
        let mut answer = vec![0; 12];
        client.read_exact(&mut answer).await.unwrap();
        assert_eq!(answer, b"the document");
    }
    assert_eq!(fetch(&agent.location).await.unwrap(), "the document");
    agent.stop().await;
}

#[cfg(unix)]
mod files {
    use std::{
        fs,
        os::unix::{fs::PermissionsExt, net::UnixListener},
    };

    use super::*;

    #[tokio::test]
    async fn an_abandoned_socket_is_replaced_and_later_removed() {
        let (place, location) = new_place();
        // Rust leaves the file behind, like a program that was killed.
        drop(UnixListener::bind(&place).unwrap());
        assert!(fs::exists(&place).unwrap());
        let gone = fetch(&location).await;
        assert!(matches!(gone, Err(FetchError::NotRunning)), "{gone:?}");

        let listener = Listener::bind(&location).unwrap();
        let mode = fs::metadata(&place).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o666);
        drop(listener);
        assert!(!fs::exists(&place).unwrap());
    }

    #[tokio::test]
    async fn other_files_are_never_touched() {
        let (place, location) = new_place();
        let (target, _) = new_place();
        let _living = UnixListener::bind(&target).unwrap();
        let refused = |location: &Location| match Listener::bind(location) {
            Err(BindError::NotOurs(_)) => {}
            Err(other) => panic!("{other}"),
            Ok(_) => panic!("took it"),
        };
        fs::write(&place, "precious").unwrap();
        refused(&location);
        assert_eq!(fs::read_to_string(&place).unwrap(), "precious");
        fs::remove_file(&place).unwrap();
        std::os::unix::fs::symlink(&target, &place).unwrap();
        refused(&location);
        assert!(fs::symlink_metadata(&place).unwrap().is_symlink());
        fs::remove_file(&place).unwrap();
        fs::remove_file(&target).unwrap();
    }

    #[tokio::test]
    async fn only_a_missing_folder_is_made_and_others_may_enter_it() {
        let (folder, _) = new_place();
        let place = std::path::Path::new(&folder).join("agent.sock");
        let location = Location::try_from(place.into_os_string()).unwrap();
        let mode = || fs::metadata(&folder).unwrap().permissions().mode() & 0o777;
        drop(Listener::bind(&location).unwrap());
        assert_eq!(mode(), 0o755);
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
        drop(Listener::bind(&location).unwrap());
        assert_eq!(mode(), 0o700, "not ours to change");
        fs::remove_dir(&folder).unwrap();
    }
}

#[test]
fn impossible_places_are_refused_with_a_reason() {
    let refused = |place: &str| Location::try_from(OsString::from(place)).unwrap_err();
    if cfg!(windows) {
        for place in ["", r"C:\agent", r"\\.\pipe\", r"\\server\pipe\agent"] {
            assert!(refused(place).contains("name of a pipe"));
        }
    } else {
        assert!(refused("").contains("empty"));
        assert!(refused(&"x".repeat(200)).contains("200 bytes"));
    }
}
