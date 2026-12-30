use std::{ffi::OsStr, io};

use tokio::net::windows::named_pipe::{
    ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
};

use super::{BindError, Location};

/// Only administrators can create names under this prefix. Elsewhere any user could take
/// ours first and tell lies.
pub const USUAL_PLACE: &str = r"\\.\pipe\ProtectedPrefix\Administrators\MeshNet\agent";

const PIPES: &str = r"\\.\pipe\";
/// Every existing end of the pipe is taken.
const ERROR_PIPE_BUSY: i32 = 231;

pub type Client = NamedPipeServer;

pub fn check_place(place: &OsStr) -> Result<(), String> {
    match place.to_str() {
        Some(name) if name.len() > PIPES.len() && name.starts_with(PIPES) => Ok(()),
        _ => Err(format!(
            "on Windows this must be the name of a pipe, such as {PIPES}meshnet-test"
        )),
    }
}

/// The agent's end. The name disappears when this and the last client are gone.
pub struct Listener {
    location: Location,
    /// Waits for the next client. `None` only after the system refused us one.
    next: Option<NamedPipeServer>,
}

impl Listener {
    /// Must be called inside a Tokio runtime.
    pub fn bind(location: &Location) -> Result<Self, BindError> {
        let next = create(location, true).map_err(|error| {
            // The same "access denied" for a name in use and for one we may not use.
            match ClientOptions::new().write(false).open(&location.0) {
                Ok(_) => BindError::InUse(location.clone()),
                Err(other) if is_busy(&other) => BindError::InUse(location.clone()),
                Err(_) => BindError::Io(location.clone(), error),
            }
        })?;
        Ok(Self {
            location: location.clone(),
            next: Some(next),
        })
    }

    pub(super) async fn accept(&mut self) -> io::Result<Client> {
        let waiting = match self.next.take() {
            Some(waiting) => waiting,
            None => create(&self.location, false)?,
        };
        waiting.connect().await?;
        // Before this client is served, or others would find no pipe at all and believe
        // that the agent is not running.
        self.next = create(&self.location, false).ok();
        Ok(waiting)
    }
}

/// Without rights of our own choice, Windows gives full control to administrators and the
/// system, and reading to everyone. Clients on other computers are refused.
fn create(location: &Location, first: bool) -> io::Result<NamedPipeServer> {
    ServerOptions::new()
        .first_pipe_instance(first)
        .access_inbound(false)
        .create(&location.0)
}

pub async fn connect(place: &OsStr) -> io::Result<NamedPipeClient> {
    // Asking for the right to write as well would be refused.
    ClientOptions::new().write(false).open(place)
}

pub fn is_busy(error: &io::Error) -> bool {
    error.raw_os_error() == Some(ERROR_PIPE_BUSY)
}

pub fn nobody_there(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::NotFound
}

/// Just closing would let the unfinished write go on for as long as the client likes.
pub fn give_up(client: Client) {
    let _ = client.disconnect();
}
