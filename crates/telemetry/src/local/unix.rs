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
pub const USUAL_PLACE_FOR_COMMANDS: &str = if cfg!(target_os = "macos") {
    "/var/run/meshnet/control.sock"
} else {
    "/run/meshnet/control.sock"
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
        let made = Made::find(path, FileType::is_socket).map_err(failed)?;
        // From here on, an error takes the file away as well.
        let listener = Self {
            socket,
            path: path.to_owned(),
            file: made.id,
        };
        // Connecting needs the right to write. Until this line only we have it. What
        // others write is never read, or judged by who they are.
        made.set_mode(0o666).map_err(failed)?;
        Ok(listener)
    }

    /// The same: here the client's user decides, see [`may_change`].
    pub(super) fn bind_for_commands(location: &Location) -> Result<Self, BindError> {
        Self::bind(location)
    }

    pub(super) async fn accept(&mut self) -> io::Result<Client> {
        self.socket.accept().await.map(|(client, _)| client)
    }
}

/// Whether whoever connected may do more than look. The system says who it is, and nobody can
/// pretend to be somebody else.
pub fn may_change(client: &Client) -> bool {
    client.peer_cred().is_ok_and(|who| {
        is_in_charge(
            who.uid(),
            rustix::process::geteuid().as_raw(),
            at_the_computer(),
        )
    })
}

/// `ours` is who runs the service. That is root, except in a test, and could change everything
/// without asking us.
fn is_in_charge(user: u32, ours: u32, at_the_computer: Option<u32>) -> bool {
    const ROOT: u32 = 0;
    user == ROOT || user == ours || Some(user) == at_the_computer
}

/// macOS gives the console to whoever is logged in at the screen, and to root if nobody is.
/// On Linux nobody but root is in charge.
fn at_the_computer() -> Option<u32> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let console = fs::metadata("/dev/console").ok()?;
    Some(console.uid())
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

/// What we have just made at a path, and nothing that somebody else has put there since.
///
/// We are root, but the folder may belong to somebody else, who can put a link to any file of
/// this computer in its place at any moment. `chmod` would follow it. So the file is opened
/// first, without following a link, then looked at, and what is open is changed.
#[cfg(target_os = "linux")]
struct Made {
    file: fs::File,
    id: FileId,
}

#[cfg(target_os = "linux")]
impl Made {
    fn find(path: &Path, is_ours: fn(&FileType) -> bool) -> io::Result<Self> {
        use std::os::unix::fs::OpenOptionsExt;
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
        let id = file_id(&found);
        Ok(Self { file, id })
    }

    fn set_mode(&self, mode: u32) -> io::Result<()> {
        use std::os::fd::AsRawFd;
        let opened = format!("/proc/self/fd/{}", self.file.as_raw_fd());
        fs::set_permissions(opened, fs::Permissions::from_mode(mode))
    }
}

/// Here the standard library can only change what is at the path at that moment. Between the
/// look and the change, whoever owns the folder can still put a link there. So on these
/// systems, the socket belongs in a folder that only root can change, such as the usual one.
#[cfg(not(target_os = "linux"))]
struct Made {
    path: PathBuf,
    id: FileId,
}

#[cfg(not(target_os = "linux"))]
impl Made {
    fn find(path: &Path, is_ours: fn(&FileType) -> bool) -> io::Result<Self> {
        let found = fs::symlink_metadata(path)?;
        if !is_ours(&found.file_type()) {
            return Err(replaced());
        }
        Ok(Self {
            path: path.to_owned(),
            id: file_id(&found),
        })
    }

    fn set_mode(&self, mode: u32) -> io::Result<()> {
        fs::set_permissions(&self.path, fs::Permissions::from_mode(mode))
    }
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
        Ok(()) => Made::find(folder, FileType::is_dir)?.set_mode(0o755),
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

pub async fn connect_for_commands(place: &OsStr) -> io::Result<UnixStream> {
    connect(place).await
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
    #[cfg(target_os = "linux")]
    use std::{
        sync::atomic::{AtomicBool, Ordering::Relaxed},
        thread,
        time::Instant,
    };

    use super::*;

    fn new_folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("st9-{}-{name}", std::process::id()));
        fs::create_dir(&folder).unwrap();
        folder
    }

    #[cfg(target_os = "linux")]
    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    fn set(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    /// Somebody else owns the folder, and puts a link there before we look, or after it.
    #[test]
    fn a_link_in_the_place_of_our_file_changes_nothing_elsewhere() {
        let folder = new_folder("links");
        let [place, theirs] = ["agent.sock", "theirs"].map(|name| folder.join(name));
        let _theirs = BlockingListener::bind(&theirs).unwrap();
        set(&theirs, 0o600);
        symlink(&theirs, &place).unwrap();
        for kind in [
            FileType::is_socket as fn(&FileType) -> bool,
            FileType::is_dir,
        ] {
            let error = Made::find(&place, kind).err().unwrap();
            assert!(error.to_string().contains("something else"), "{error}");
        }
        #[cfg(target_os = "linux")]
        {
            let moved = folder.join("moved");
            fs::remove_file(&place).unwrap();
            let _ours = BlockingListener::bind(&place).unwrap();
            let made = Made::find(&place, FileType::is_socket).unwrap();
            fs::rename(&place, &moved).unwrap();
            symlink(&theirs, &place).unwrap();
            made.set_mode(0o666).unwrap();
            assert_eq!((mode(&moved), mode(&theirs)), (0o666, 0o600));
        }
        fs::remove_dir_all(&folder).unwrap();
    }

    /// The same against the real `bind`, with somebody who takes away what appears and puts a
    /// link there as fast as he can: once for the socket, once for the folder that we make.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn nobody_is_fast_enough_to_have_another_file_changed() {
        let base = new_folder("race");
        let [folder, moved, file, private] =
            ["folder", "moved", "file", "private"].map(|name| base.join(name));
        fs::write(&file, "precious").unwrap();
        fs::create_dir(&private).unwrap();
        let place = folder.join("agent.sock");
        let location = Location::try_from(place.clone().into_os_string()).unwrap();
        for (appears, theirs) in [(&place, &file), (&folder, &private)] {
            set(theirs, 0o700);
            let over = AtomicBool::new(false);
            let swap = || {
                while !over.load(Relaxed) {
                    let new = fs::symlink_metadata(appears).is_ok_and(|found| !found.is_symlink());
                    if new && fs::rename(appears, &moved).is_ok() {
                        let _ = symlink(theirs, appears);
                    }
                }
            };
            // He is not faster each time, and when he is, we hear about it.
            let (mut faster, start) = (0, Instant::now());
            thread::scope(|scope| {
                scope.spawn(swap);
                while faster < 20 && mode(theirs) == 0o700 && start.elapsed().as_secs() < 3 {
                    for old in [&folder, &moved, &private.join("agent.sock")] {
                        // Whatever it is. Of a link, only the link.
                        let _ = fs::remove_file(old).or_else(|_| fs::remove_dir_all(old));
                    }
                    let bound = Listener::bind(&location);
                    faster += usize::from(
                        bound.is_err_and(|error| error.to_string().contains("something else")),
                    );
                }
                over.store(true, Relaxed);
            });
            assert_eq!(mode(theirs), 0o700, "{}", theirs.display());
            println!("{}: faster {faster} times", appears.display());
        }
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn only_root_and_whoever_sits_at_a_mac_are_in_charge() {
        const NOBODY: u32 = 65534;
        for (user, at_the_computer, expected) in [
            (0, None, true),
            (NOBODY, None, false),
            (501, Some(501), true),
            (502, Some(501), false),
        ] {
            assert_eq!(is_in_charge(user, 0, at_the_computer), expected, "{user}");
        }
        assert_eq!(at_the_computer().is_some(), cfg!(target_os = "macos"));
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
