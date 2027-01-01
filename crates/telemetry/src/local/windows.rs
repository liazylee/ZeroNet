use std::{
    ffi::{OsStr, c_void},
    fs::OpenOptions,
    io,
    os::windows::{fs::OpenOptionsExt, io::IntoRawHandle},
    ptr,
};

use tokio::net::windows::named_pipe::{
    ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::{
        Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
        PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
    },
    Storage::FileSystem::{FILE_FLAG_OVERLAPPED, SECURITY_IDENTIFICATION},
    UI::Shell::IsUserAnAdmin,
};

use super::{BindError, Location};

/// Only administrators can create names under this prefix. Elsewhere any user could take
/// ours first and tell lies.
pub const USUAL_PLACE: &str = r"\\.\pipe\ProtectedPrefix\Administrators\MeshNet\agent";
pub const USUAL_PLACE_FOR_COMMANDS: &str =
    r"\\.\pipe\ProtectedPrefix\Administrators\MeshNet\control";

const PIPES: &str = r"\\.\pipe\";
/// Every existing end of the pipe is taken.
const ERROR_PIPE_BUSY: i32 = 231;

/// What people who are logged in may do with the pipe for commands: read and write. Windows'
/// own "write" (`GENERIC_WRITE`) has one right more, to make another end of the pipe. Whoever
/// has that could answer in the place of the service and collect keys.
const READ_AND_WRITE: u32 = 0x12019B;

/// Who may do what with the pipe for commands: everything for the system and administrators,
/// [`READ_AND_WRITE`] for whoever is logged in at this computer, nothing for anybody else, and
/// nothing taken over from elsewhere (`P`).
const RIGHTS: &str = "D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;0x12019B;;;IU)";

/// The same, and everything for whoever makes the pipe. Without administrator rights, as in a
/// test, the service could not make a second end otherwise. It is no secret way in: the maker
/// of a pipe may change its rights anyway.
const RIGHTS_IN_A_TEST: &str = "D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;0x12019B;;;IU)(A;;FA;;;OW)";

pub type Client = NamedPipeServer;

pub fn check_place(place: &OsStr) -> Result<(), String> {
    match place.to_str() {
        Some(name) if name.len() > PIPES.len() && name.starts_with(PIPES) => Ok(()),
        _ => Err(format!(
            "on Windows this must be the name of a pipe, such as {PIPES}meshnet-test"
        )),
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Status,
    Commands { rights: &'static str },
}

/// The agent's end. The name disappears when this and the last client are gone.
pub struct Listener {
    location: Location,
    kind: Kind,
    /// Waits for the next client. `None` only after the system refused us one.
    next: Option<NamedPipeServer>,
}

impl Listener {
    /// Must be called inside a Tokio runtime.
    pub fn bind(location: &Location) -> Result<Self, BindError> {
        Self::bind_kind(location, Kind::Status)
    }

    pub(super) fn bind_for_commands(location: &Location) -> Result<Self, BindError> {
        let rights = if is_administrator() {
            RIGHTS
        } else {
            RIGHTS_IN_A_TEST
        };
        Self::bind_kind(location, Kind::Commands { rights })
    }

    fn bind_kind(location: &Location, kind: Kind) -> Result<Self, BindError> {
        let next = create(location, kind, true).map_err(|error| {
            // The same "access denied" for a name in use and for one we may not use.
            match ClientOptions::new().write(false).open(&location.0) {
                Ok(_) => BindError::InUse(location.clone()),
                Err(other) if is_busy(&other) => BindError::InUse(location.clone()),
                Err(_) => BindError::Io(location.clone(), error),
            }
        })?;
        Ok(Self {
            location: location.clone(),
            kind,
            next: Some(next),
        })
    }

    pub(super) async fn accept(&mut self) -> io::Result<Client> {
        let waiting = match self.next.take() {
            Some(waiting) => waiting,
            None => create(&self.location, self.kind, false)?,
        };
        waiting.connect().await?;
        // Before this client is served, or others would find no pipe at all and believe
        // that the agent is not running.
        self.next = create(&self.location, self.kind, false).ok();
        Ok(waiting)
    }
}

/// Clients on other computers are refused.
fn create(location: &Location, kind: Kind, first: bool) -> io::Result<NamedPipeServer> {
    let mut options = ServerOptions::new();
    options.first_pipe_instance(first);
    match kind {
        // Without rights of our own choice, Windows gives full control to administrators and
        // the system, and reading to everyone.
        Kind::Status => options.access_inbound(false).create(&location.0),
        Kind::Commands { rights } => create_with(&options, &location.0, rights),
    }
}

#[allow(unsafe_code)]
fn create_with(
    options: &ServerOptions,
    place: &OsStr,
    rights: &str,
) -> io::Result<NamedPipeServer> {
    let text: Vec<u16> = rights.encode_utf16().chain([0]).collect();
    let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: the text ends with a zero, and the place for the answer is ours.
    let converted = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            text.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            ptr::null_mut(),
        )
    };
    if converted == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    // SAFETY: this is a complete SECURITY_ATTRIBUTES, and its descriptor lives until below.
    let pipe = unsafe {
        options.create_with_security_attributes_raw(place, (&raw mut attributes).cast::<c_void>())
    };
    // SAFETY: the system made it for us with LocalAlloc, and nobody uses it any more.
    unsafe { LocalFree(descriptor) };
    pipe
}

/// Whether this process has the rights of an administrator, as the system itself has.
#[allow(unsafe_code)]
fn is_administrator() -> bool {
    // SAFETY: it has no arguments and only looks at our own process.
    unsafe { IsUserAnAdmin() != 0 }
}

/// Windows has checked it already: whoever could connect for commands may give them.
pub fn may_change(_: &Client) -> bool {
    true
}

pub async fn connect(place: &OsStr) -> io::Result<NamedPipeClient> {
    // Asking for the right to write as well would be refused.
    ClientOptions::new().write(false).open(place)
}

/// Asks for exactly the rights that there are. Tokio would ask for `GENERIC_WRITE`. Windows
/// overlooks the one right too many in it, but does not promise that anywhere.
#[allow(unsafe_code)]
pub async fn connect_for_commands(place: &OsStr) -> io::Result<NamedPipeClient> {
    let pipe = OpenOptions::new()
        .access_mode(READ_AND_WRITE)
        .custom_flags(FILE_FLAG_OVERLAPPED)
        // Whoever answers may see who we are, and not act in our name.
        .security_qos_flags(SECURITY_IDENTIFICATION)
        .open(place)?;
    // SAFETY: this is the open end of a pipe, made for overlapped work, and now Tokio's alone.
    unsafe { NamedPipeClient::from_raw_handle(pipe.into_raw_handle()) }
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

#[cfg(test)]
mod tests {
    use std::os::windows::io::AsRawHandle;

    use windows_sys::Win32::Security::{
        Authorization::{
            ConvertSecurityDescriptorToStringSecurityDescriptorW, GetSecurityInfo, SE_KERNEL_OBJECT,
        },
        DACL_SECURITY_INFORMATION,
    };

    use super::*;

    /// What Windows says about the rights of an open pipe, as in [`RIGHTS`].
    #[allow(unsafe_code)]
    fn rights_of(pipe: &impl AsRawHandle) -> String {
        let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
        let mut text = ptr::null_mut();
        let mut length = 0;
        // SAFETY: the handle is open, unwanted answers may be null, and the rest is ours.
        unsafe {
            let error = GetSecurityInfo(
                pipe.as_raw_handle(),
                SE_KERNEL_OBJECT,
                DACL_SECURITY_INFORMATION,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                &mut descriptor,
            );
            assert_eq!(error, 0);
            let converted = ConvertSecurityDescriptorToStringSecurityDescriptorW(
                descriptor,
                SDDL_REVISION_1,
                DACL_SECURITY_INFORMATION,
                &mut text,
                &mut length,
            );
            assert_ne!(converted, 0);
            let units = std::slice::from_raw_parts(text, length as usize);
            let read = String::from_utf16(units).unwrap();
            LocalFree(text.cast());
            LocalFree(descriptor);
            read.trim_end_matches('\0').to_owned()
        }
    }

    fn location(name: &str) -> Location {
        let place = format!("{PIPES}meshnet-st15-{}-{name}", std::process::id());
        Location::try_from(std::ffi::OsString::from(place)).unwrap()
    }

    const FOR_COMMANDS: Kind = Kind::Commands { rights: RIGHTS };

    /// Not what we have asked for, but what Windows made of it.
    #[tokio::test]
    async fn the_pipe_has_exactly_the_rights_in_the_contract() {
        let place = location("rights");
        let service = create(&place, FOR_COMMANDS, true).unwrap();
        let expected = "D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;0x12019b;;;IU)";
        assert_eq!(rights_of(&service), expected);
        // Our own program needs no more than that.
        let client = connect_for_commands(&place.0).await.unwrap();
        assert_eq!(rights_of(&client), expected);
    }

    /// Whoever could make one would answer in the place of the service, and collect keys.
    #[tokio::test]
    async fn an_ordinary_user_cannot_make_another_end() {
        assert!(!is_administrator(), "run this without administrator rights");
        let place = location("another-end");
        let service = create(&place, FOR_COMMANDS, true).unwrap();
        for kind in [FOR_COMMANDS, Kind::Status] {
            for first in [true, false] {
                let error = create(&place, kind, first).err().unwrap();
                assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
            }
        }
        drop(service);
        // Not because of something else: with the wider rights it works.
        let rights = "D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;0x12019F;;;IU)";
        let kind = Kind::Commands { rights };
        let _service = create(&place, kind, true).unwrap();
        create(&place, kind, false).unwrap();
    }
}
