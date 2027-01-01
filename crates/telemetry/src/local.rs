//! The connection between programs on one computer: a Unix socket, or a named pipe on Windows.

use std::{ffi::OsString, fmt, future::Future, io, sync::Arc, time::Duration};

use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::watch,
    task::JoinSet,
    time::{sleep, timeout},
};

#[cfg(unix)]
#[path = "local/unix.rs"]
mod system;
#[cfg(windows)]
#[path = "local/windows.rs"]
mod system;

mod commands;

pub use commands::{Asked, CommandListener, command, serve_commands};
pub use system::Listener;

/// Clients served at once. More have to wait, which costs nobody but them.
const MOST_CLIENTS: usize = 32;
/// A client that does not read may keep its place this long.
const WRITE_PATIENCE: Duration = Duration::from_secs(2);
/// For everything together, connecting and reading.
const FETCH_PATIENCE: Duration = Duration::from_secs(5);
/// Windows has no waiting line: a free end of the pipe goes to whoever asks first. Asking
/// often keeps a crowd of others from always being faster.
const KNOCK_EVERY: Duration = Duration::from_millis(10);
/// After the system could not give the agent a new connection.
const ACCEPT_PAUSE: Duration = Duration::from_millis(50);
/// Many times more than the largest network we can imagine needs.
const LARGEST_DOCUMENT: u64 = 16 * 1024 * 1024;

/// Finished text, so that a client costs the agent no more than copying it.
pub type Document = Arc<str>;

/// Where the agent answers: the path of a socket, or the name of a pipe on Windows.
///
/// The usual place can only be filled by an administrator, so nobody else can pretend to be
/// the agent there. Another place is as safe as whoever chose it made it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Location(OsString);

impl Default for Location {
    fn default() -> Self {
        Self(system::USUAL_PLACE.into())
    }
}

impl Location {
    /// The usual place for commands. Only the service answers there.
    pub fn commands() -> Self {
        Self(system::USUAL_PLACE_FOR_COMMANDS.into())
    }
}

impl TryFrom<OsString> for Location {
    type Error = String;

    fn try_from(place: OsString) -> Result<Self, String> {
        system::check_place(&place)?;
        Ok(Self(place))
    }
}

impl fmt::Display for Location {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.display().fmt(f)
    }
}

/// Why the agent cannot answer at a location.
#[derive(Debug)]
pub enum BindError {
    /// Another agent answers there, or on Windows somebody else took the name.
    InUse(Location),
    /// There is something else at this path. It stays.
    NotOurs(Location),
    Io(Location, io::Error),
}

impl fmt::Display for BindError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InUse(at) => write!(f, "another program already answers at {at}"),
            Self::NotOurs(at) => write!(f, "{at} exists and is not a socket; it was not touched"),
            Self::Io(at, error) => write!(f, "cannot answer at {at}: {error}"),
        }
    }
}

impl std::error::Error for BindError {}

/// Why there is no answer.
#[derive(Debug)]
pub enum FetchError {
    NotRunning,
    TooSlow,
    TooLarge,
    /// The service does not take a command of this length, so it was not sent.
    CommandTooLong,
    /// Something answered, but not a service that this program can talk to.
    NotUnderstood(serde_json::Error),
    Io(io::Error),
}

impl fmt::Display for FetchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotRunning => f.write_str("the agent is not running"),
            Self::TooSlow => write!(
                f,
                "the agent did not answer within {} seconds",
                FETCH_PATIENCE.as_secs()
            ),
            Self::TooLarge => f.write_str("the answer is too long to be a status document"),
            Self::CommandTooLong => f.write_str("this is too long for a command"),
            Self::NotUnderstood(error) => {
                write!(f, "cannot understand the agent's answer: {error}")
            }
            Self::Io(error) => write!(f, "cannot ask the agent: {error}"),
        }
    }
}

impl std::error::Error for FetchError {}

/// Answers everyone who connects with the latest document, for as long as it is polled.
///
/// Whoever publishes the document never waits for a client.
pub async fn serve(listener: Listener, latest: watch::Receiver<Option<Document>>) {
    accept_all(listener, |client| answer(client, latest.clone())).await;
}

async fn accept_all<A>(mut listener: Listener, answer: impl Fn(system::Client) -> A)
where
    A: Future<Output = ()> + Send + 'static,
{
    let mut clients = JoinSet::new();
    loop {
        while clients.len() >= MOST_CLIENTS {
            clients.join_next().await;
        }
        match listener.accept().await {
            Ok(client) => {
                clients.spawn(answer(client));
            }
            // Such as too many open files. Trying again at once would keep a CPU busy.
            Err(_) => sleep(ACCEPT_PAUSE).await,
        }
        while clients.try_join_next().is_some() {}
    }
}

async fn answer(mut client: system::Client, mut latest: watch::Receiver<Option<Document>>) {
    let answered = timeout(WRITE_PATIENCE, async {
        let document = match latest.wait_for(Option::is_some).await {
            Ok(document) => document.clone(),
            Err(_) => None, // The agent is stopping.
        };
        write(
            &mut client,
            document.as_deref().unwrap_or_default().as_bytes(),
        )
        .await
    });
    if answered.await.is_err() {
        system::give_up(client);
    }
}

/// Writes everything and waits until the system has taken it.
async fn write(client: &mut (impl AsyncWrite + Unpin), document: &[u8]) -> io::Result<()> {
    // On Windows a write only starts the work, however long it is. But the next one cannot
    // start before it is finished.
    let (most, last) = document.split_at(document.len().saturating_sub(1));
    client.write_all(most).await?;
    client.write_all(last).await
}

/// Asks the agent at `location` for its document.
pub async fn fetch(location: &Location) -> Result<String, FetchError> {
    timeout(FETCH_PATIENCE, connect_and_read(location))
        .await
        .unwrap_or(Err(FetchError::TooSlow))
}

async fn connect_and_read(location: &Location) -> Result<String, FetchError> {
    let connection = knock(|| system::connect(&location.0)).await?;
    read_document(connection).await
}

/// Connects as soon as there is a free end.
async fn knock<C, F>(connect: impl Fn() -> F) -> Result<C, FetchError>
where
    F: Future<Output = io::Result<C>>,
{
    loop {
        match connect().await {
            Ok(connection) => return Ok(connection),
            Err(error) if system::is_busy(&error) => sleep(KNOCK_EVERY).await,
            Err(error) if system::nobody_there(&error) => return Err(FetchError::NotRunning),
            Err(error) => return Err(FetchError::Io(error)),
        }
    }
}

async fn read_document(connection: impl AsyncRead + Unpin) -> Result<String, FetchError> {
    let mut document = String::new();
    connection
        .take(LARGEST_DOCUMENT + 1)
        .read_to_string(&mut document)
        .await
        .map_err(FetchError::Io)?;
    match document.len() as u64 {
        0 => Err(FetchError::NotRunning), // It was just stopping.
        length if length > LARGEST_DOCUMENT => Err(FetchError::TooLarge),
        _ => Ok(document),
    }
}
