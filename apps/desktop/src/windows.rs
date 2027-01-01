//! Windows: the service manager, one window for each person, and messages without a window.

use std::{io, path::PathBuf, ptr, thread::sleep, time::Duration};

use windows_sys::{
    Win32::{
        Foundation::{
            ERROR_ALREADY_EXISTS, ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_DOES_NOT_EXIST,
            GetLastError,
        },
        System::{
            Services::{
                CloseServiceHandle, OpenSCManagerW, OpenServiceW, SC_HANDLE, SC_MANAGER_CONNECT,
                SERVICE_START, StartServiceW,
            },
            Threading::CreateMutexW,
        },
        UI::WindowsAndMessaging::{
            FindWindowW, IsIconic, MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MessageBoxW, SW_RESTORE,
            SetForegroundWindow, ShowWindowAsync,
        },
    },
    core::{PCWSTR, w},
};

use crate::CannotStart;

const SERVICE: PCWSTR = w!("MeshNet");
/// The installer looks for windows with this name, too.
pub const WINDOW_CLASS: &str = "MeshNetApp";
const WINDOW_CLASS_W: PCWSTR = w!("MeshNetApp");
/// `Local`: another person who is logged in at the same time has a window of their own.
const FIRST: PCWSTR = w!("Local\\MeshNetApp");

/// Closes the handle when it is no longer needed.
struct Handle(SC_HANDLE);

impl Handle {
    fn new(handle: SC_HANDLE) -> io::Result<Self> {
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(handle))
    }
}

impl Drop for Handle {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // SAFETY: the handle is open, and nobody has it but us.
        unsafe { CloseServiceHandle(self.0) };
    }
}

/// Asks the service manager to start the service. The installer has given everybody who is
/// logged in the right to do that, so Windows does not ask for an administrator.
pub fn start_service(_: &str) -> Result<(), CannotStart> {
    let is = |error: &io::Error, code: u32| error.raw_os_error() == Some(code as i32);
    match try_to_start() {
        Err(error) if is(&error, ERROR_SERVICE_ALREADY_RUNNING) => Ok(()),
        Err(error) if is(&error, ERROR_SERVICE_DOES_NOT_EXIST) => Err(CannotStart::NotInstalled),
        result => result.map_err(|error| CannotStart::Failed(error.to_string())),
    }
}

#[allow(unsafe_code)]
fn try_to_start() -> io::Result<()> {
    // SAFETY: the texts are constants that end with a zero, null means "this computer" and "no
    // arguments", and the handles are open until the end of this function.
    unsafe {
        let manager = Handle::new(OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_CONNECT))?;
        let service = Handle::new(OpenServiceW(manager.0, SERVICE, SERVICE_START))?;
        if StartServiceW(service.0, 0, ptr::null()) == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Whether this is the first window of whoever is logged in. If not, the first one comes to
/// the front. Windows takes the mark away when this program ends, however that happens.
#[allow(unsafe_code)]
pub fn is_first() -> bool {
    // SAFETY: the name is a constant that ends with a zero, and null means the usual rights.
    let error = unsafe {
        CreateMutexW(ptr::null(), 0, FIRST);
        GetLastError()
    };
    if error != ERROR_ALREADY_EXISTS {
        return true;
    }
    // It may have been opened a moment ago and have no window yet.
    for _ in 0..50 {
        if show_first() {
            break;
        }
        sleep(Duration::from_millis(100));
    }
    false
}

#[allow(unsafe_code)]
fn show_first() -> bool {
    // SAFETY: the name is a constant that ends with a zero. A window that closes meanwhile makes
    // the later calls fail, nothing more.
    unsafe {
        let window = FindWindowW(WINDOW_CLASS_W, ptr::null());
        if window.is_null() {
            return false;
        }
        if IsIconic(window) != 0 {
            ShowWindowAsync(window, SW_RESTORE);
        }
        SetForegroundWindow(window);
    }
    true
}

/// For what the web view keeps. Beside the program, where it would put it, only administrators
/// may write.
pub fn data_folder() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map_or_else(std::env::temp_dir, PathBuf::from)
        .join("MeshNet")
}

/// For what goes wrong before there is a window.
#[allow(unsafe_code)]
pub fn tell(text: &str) {
    let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
    // SAFETY: both texts end with a zero and live until the call returns.
    unsafe {
        let style = MB_OK | MB_ICONERROR | MB_SETFOREGROUND;
        MessageBoxW(ptr::null_mut(), text.as_ptr(), w!("MeshNet"), style);
    }
}
