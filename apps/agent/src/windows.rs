//! What only Windows needs: a service that Windows starts, the installation around it, and a
//! door in the firewall.

pub(crate) mod firewall;

use std::path::PathBuf;

/// A program of the system by its whole path. A search could find somebody else's first, and
/// run it with all our rights.
#[allow(unsafe_code)]
fn system_program(name: &str) -> PathBuf {
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
    let mut folder = [0; 260];
    // SAFETY: the buffer is as long as we say.
    let length = unsafe { GetSystemDirectoryW(folder.as_mut_ptr(), folder.len() as u32) };
    let folder = String::from_utf16_lossy(&folder[..length as usize]);
    PathBuf::from(folder).join(name)
}
