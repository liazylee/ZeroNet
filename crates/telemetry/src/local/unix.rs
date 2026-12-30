use std::{
    ffi::OsStr,
    fs, io,
    os::unix::{
        fs::{FileTypeExt, PermissionsExt},
        net::UnixStream as BlockingStream,
    },
    path::{Path, PathBuf},
};

use tokio::net::{UnixListener, UnixStream};

use super::{BindError, Location};

/// This folder belongs to root and is empty after every start of the computer.
pub const USUAL_PLACE: &str = if cfg!(target_os = "macos") {
    "/var/run/meshnet/agent.sock"
} else {
    "/run/meshnet/agent.sock"
};

/// What the system's address structure can hold, without the zero at the end.
const LONGEST_PATH: usize = if cfg!(target_os = "linux") { 107 } else { 103 };

pub type Client = UnixStream;

pub fn check_place(place: &OsStr) -> Result<(), String> {
    match place.len() {
        0 => Err("the path of the socket is empty".into()),
        length if length > LONGEST_PATH => Err(format!(
            "the path of the socket has {length} bytes; the system allows {LONGEST_PATH}"
        )),
        _ => Ok(()),
    }
}

/// The agent's end. The socket file disappears when this is dropped.
pub struct Listener {
    socket: UnixListener,
    path: PathBuf,
}

impl Listener {
    /// Must be called inside a Tokio runtime. A socket left behind by an agent that was
    /// killed is replaced; one that somebody answers on, and any other file, is not touched.
    pub fn bind(location: &Location) -> Result<Self, BindError> {
        let path = Path::new(&location.0);
        let failed = |error| BindError::Io(location.clone(), error);
        create_folder(path).map_err(failed)?;
        let socket = match UnixListener::bind(path) {
            Err(error) if error.kind() == io::ErrorKind::AddrInUse => {
                remove_abandoned(location)?;
                UnixListener::bind(path)
            }
            result => result,
        }
        .map_err(failed)?;
        let listener = Self {
            socket,
            path: path.to_owned(),
        };
        // Connecting needs the right to write. Until this line only we have it. What
        // others write is never read.
        fs::set_permissions(path, fs::Permissions::from_mode(0o666)).map_err(failed)?;
        Ok(listener)
    }

    pub(super) async fn accept(&mut self) -> io::Result<Client> {
        self.socket.accept().await.map(|(client, _)| client)
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Only a folder that we make gets our permissions: others may enter, but not change it.
fn create_folder(socket: &Path) -> io::Result<()> {
    let Some(folder) = socket.parent().filter(|f| !f.as_os_str().is_empty()) else {
        return Ok(());
    };
    match fs::create_dir(folder) {
        Ok(()) => fs::set_permissions(folder, fs::Permissions::from_mode(0o755)),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
    }
}

/// Removes a socket on which nobody listens any more.
fn remove_abandoned(location: &Location) -> Result<(), BindError> {
    let path = Path::new(&location.0);
    let failed = |error| BindError::Io(location.clone(), error);
    // Not following links: we would judge one file and delete another.
    let file = fs::symlink_metadata(path).map_err(failed)?;
    if !file.file_type().is_socket() {
        return Err(BindError::NotOurs(location.clone()));
    }
    match BlockingStream::connect(path) {
        Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
            fs::remove_file(path).map_err(failed)
        }
        Ok(_) => Err(BindError::InUse(location.clone())),
        Err(error) => Err(failed(error)),
    }
}

pub async fn connect(place: &OsStr) -> io::Result<UnixStream> {
    UnixStream::connect(place).await
}

/// The waiting line of the socket is full.
pub fn is_busy(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::WouldBlock
}

pub fn nobody_there(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
    )
}

/// Closing is enough: the system throws away what was not read.
pub fn give_up(client: Client) {
    drop(client);
}
