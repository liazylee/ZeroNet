//! What only Windows needs: a service that Windows starts, the installation around it, and a
//! door in the firewall.

pub(crate) mod firewall;
pub(crate) mod host;
pub(crate) mod install;
mod processes;
mod security;

use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    ptr,
};

use windows_sys::{
    Win32::{
        System::{Com::CoTaskMemFree, SystemInformation::GetSystemDirectoryW},
        UI::Shell::{FOLDERID_ProgramData, FOLDERID_ProgramFiles, SHGetKnownFolderPath},
    },
    core::GUID,
};

/// The name under which Windows knows our service.
pub(crate) const SERVICE: &str = "MeshNet";

/// Of the service: the keys of this device, its spaces, and the log.
fn data_folder() -> Result<PathBuf, String> {
    Ok(known_folder(&FOLDERID_ProgramData)?.join("MeshNet"))
}

fn program_folder() -> Result<PathBuf, String> {
    Ok(known_folder(&FOLDERID_ProgramFiles)?.join("MeshNet"))
}

/// Asked from Windows, because a user can change what the environment says.
#[allow(unsafe_code)]
fn known_folder(which: &GUID) -> Result<PathBuf, String> {
    let mut text = ptr::null_mut();
    // SAFETY: `text` is ours, and no user is named.
    let result = unsafe { SHGetKnownFolderPath(which, 0, ptr::null_mut(), &mut text) };
    let folder = (result == 0).then(|| {
        // SAFETY: on success it is a text with a zero at its end.
        let units = unsafe {
            let length = (0..).take_while(|&at| *text.add(at) != 0).count();
            std::slice::from_raw_parts(text, length)
        };
        String::from_utf16(units).ok()
    });
    // SAFETY: Windows made it for us, also after an error, when it is null.
    unsafe { CoTaskMemFree(text.cast()) };
    folder
        .flatten()
        .map(PathBuf::from)
        .ok_or_else(|| format!("Windows does not say where its folders are ({result:#x})"))
}

/// A program of the system by its whole path. A search could find somebody else's first, and
/// run it with all our rights.
#[allow(unsafe_code)]
fn system_program(name: &str) -> PathBuf {
    let mut folder = [0; 260];
    // SAFETY: the buffer is as long as we say.
    let length = unsafe { GetSystemDirectoryW(folder.as_mut_ptr(), folder.len() as u32) };
    let folder = String::from_utf16_lossy(&folder[..length as usize]);
    PathBuf::from(folder).join(name)
}

fn run(program: &str, arguments: &[impl AsRef<OsStr>]) -> Result<(), String> {
    let output = Command::new(system_program(program))
        .args(arguments)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("cannot run {program}: {error}"))?;
    match output.status.success() {
        true => Ok(()),
        // Its words are in the language and the letters of this Windows.
        false => Err(format!(
            "{program} ends with {}: {}{}",
            output.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&output.stdout).trim(),
            String::from_utf8_lossy(&output.stderr).trim()
        )),
    }
}

/// Whether both lead to the same place. Windows does not look at capitals.
fn is_same(a: &Path, b: &Path) -> bool {
    a.as_os_str().eq_ignore_ascii_case(b)
}
