use std::{
    ffi::OsStr,
    fs::{self, FileType, Metadata},
    io,
    os::unix::{
        fs::{FileTypeExt, MetadataExt, PermissionsExt},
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
    file: FileId,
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
        // Connecting needs the right to write. Until this line only we have it. What
        // others write is never read.
        let file = set_mode(path, FileType::is_socket, 0o666).map_err(failed)?;
        Ok(Self {
            socket,
            path: path.to_owned(),
            file,
        })
    }

    pub(super) async fn accept(&mut self) -> io::Result<Client> {
        self.socket.accept().await.map(|(client, _)| client)
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        // By now something else may be there, and that stays.
        if fs::symlink_metadata(&self.path).is_ok_and(|now| file_id(&now) == self.file) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// The disk and the number of the file on it. No other file gets that number while we have the
/// socket.
type FileId = (u64, u64);

fn file_id(file: &Metadata) -> FileId {
    (file.dev(), file.ino())
}

/// Changes the permissions of what we have just made at `path`, and of nothing else.
///
/// We are root, but the folder may belong to somebody else, who can put a link to any file of
/// this computer in its place at any moment. `chmod` would follow it. So the file is opened
/// first, without following a link, then looked at, and what is open is changed.
#[cfg(target_os = "linux")]
fn set_mode(path: &Path, is_ours: fn(&FileType) -> bool, mode: u32) -> io::Result<FileId> {
    use std::os::{fd::AsRawFd, unix::fs::OpenOptionsExt};
    // The standard library has no names for these. The second differs between processors.
    const O_PATH: i32 = 0o10000000;
    const O_NOFOLLOW: i32 = if cfg!(any(
        target_arch = "aarch64",
        target_arch = "arm",
        target_arch = "m68k",
        target_arch = "powerpc",
        target_arch = "powerpc64"
    )) {
        0o100000
    } else {
        0o400000
    };
    // Only a handle to the file itself: a socket cannot be opened for reading.
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(O_PATH | O_NOFOLLOW)
        .open(path)?;
    let found = file.metadata()?;
    if !is_ours(&found.file_type()) {
        return Err(replaced());
    }
    let opened = format!("/proc/self/fd/{}", file.as_raw_fd());
    fs::set_permissions(opened, fs::Permissions::from_mode(mode))?;
    Ok(file_id(&found))
}

/// Here the standard library can only change what is at `path` at that moment. Between the
/// look and the change, whoever owns the folder can still put a link there. So on these
/// systems, the socket belongs in a folder that only root can change, such as the usual one.
#[cfg(not(target_os = "linux"))]
fn set_mode(path: &Path, is_ours: fn(&FileType) -> bool, mode: u32) -> io::Result<FileId> {
    let found = fs::symlink_metadata(path)?;
    if !is_ours(&found.file_type()) {
        return Err(replaced());
    }
    fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    Ok(file_id(&found))
}

fn replaced() -> io::Error {
    io::Error::other("another program has put something else in its place")
}

/// Only a folder that we make gets our permissions: others may enter, but not change it.
fn create_folder(socket: &Path) -> io::Result<()> {
    let Some(folder) = socket.parent().filter(|f| !f.as_os_str().is_empty()) else {
        return Ok(());
    };
    match fs::create_dir(folder) {
        Ok(()) => set_mode(folder, FileType::is_dir, 0o755).map(drop),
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

#[cfg(test)]
mod tests {
    use std::os::unix::{fs::symlink, net::UnixListener as BlockingListener};

    use super::*;

    fn new_folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("st9-{}-{name}", std::process::id()));
        fs::create_dir(&folder).unwrap();
        folder
    }

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    /// Somebody else owns the folder, and is faster than we are.
    #[test]
    fn a_link_in_the_place_of_our_file_changes_nothing_elsewhere() {
        let folder = new_folder("links");
        let (precious, private, their_socket) = (
            folder.join("key"),
            folder.join("home"),
            folder.join("other"),
        );
        fs::write(&precious, "secret").unwrap();
        fs::create_dir(&private).unwrap();
        let _socket = BlockingListener::bind(&their_socket).unwrap();
        let link = folder.join("link");
        for (target, kind) in [
            (&precious, FileType::is_socket as fn(&FileType) -> bool),
            (&their_socket, FileType::is_socket),
            (&private, FileType::is_dir),
        ] {
            fs::set_permissions(target, fs::Permissions::from_mode(0o700)).unwrap();
            symlink(target, &link).unwrap();
            let error = set_mode(&link, kind, 0o777).unwrap_err();
            assert!(error.to_string().contains("something else"), "{error}");
            assert_eq!(mode(target), 0o700, "{}", target.display());
            fs::remove_file(&link).unwrap();
        }
        // Without a link it does work.
        set_mode(&their_socket, FileType::is_socket, 0o666).unwrap();
        assert_eq!(mode(&their_socket), 0o666);
        fs::remove_dir_all(&folder).unwrap();
    }

    #[tokio::test]
    async fn only_our_own_socket_is_removed_at_the_end() {
        let folder = new_folder("end");
        let place = folder.join("agent.sock");
        let location = Location::try_from(place.clone().into_os_string()).unwrap();
        let ours = Listener::bind(&location).unwrap();
        fs::rename(&place, folder.join("moved")).unwrap();
        let _theirs = BlockingListener::bind(&place).unwrap();
        drop(ours);
        assert!(BlockingStream::connect(&place).is_ok(), "theirs is gone");
        fs::remove_dir_all(&folder).unwrap();
    }
}
