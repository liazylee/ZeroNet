//! Ends the agent of an installation from before. Stopping its task does not always do that.

use std::{
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::{Path, PathBuf},
};

use windows_sys::Win32::{
    Foundation::{INVALID_HANDLE_VALUE, WAIT_OBJECT_0},
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        },
        Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
            QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject,
        },
    },
};

use super::is_same;

const PATIENCE_MS: u32 = 10_000;

/// Ends every other process that runs exactly this file, and waits until it is gone. A program
/// of the same name in another folder is left alone.
pub(super) fn end_all(program: &Path) -> io::Result<()> {
    let ours = std::process::id();
    for id in ids()?.into_iter().filter(|&id| id != ours) {
        // One that has ended in the meantime, or that we may not even look at, is not it.
        if let Ok(process) = open(id)
            && image(&process).is_ok_and(|path| is_same(&path, program))
        {
            end(&process)?;
        }
    }
    Ok(())
}

#[allow(unsafe_code)]
fn ids() -> io::Result<Vec<u32>> {
    // SAFETY: this only makes a list, whose handle we own from here on.
    let list = unsafe {
        let list = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if list == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        OwnedHandle::from_raw_handle(list)
    };
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut ids = Vec::new();
    // SAFETY: the list is open, and the entry knows its own size.
    let mut found = unsafe { Process32FirstW(list.as_raw_handle(), &mut entry) };
    while found != 0 {
        ids.push(entry.th32ProcessID);
        // SAFETY: as above.
        found = unsafe { Process32NextW(list.as_raw_handle(), &mut entry) };
    }
    Ok(ids)
}

#[allow(unsafe_code)]
fn open(id: u32) -> io::Result<OwnedHandle> {
    let rights = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | PROCESS_SYNCHRONIZE;
    // SAFETY: a handle that is not null is open, and ours.
    unsafe {
        let process = OpenProcess(rights, 0, id);
        match process.is_null() {
            true => Err(io::Error::last_os_error()),
            false => Ok(OwnedHandle::from_raw_handle(process)),
        }
    }
}

#[allow(unsafe_code)]
fn image(process: &OwnedHandle) -> io::Result<PathBuf> {
    let mut path = vec![0; 32_768];
    let mut length = path.len() as u32;
    // SAFETY: the process is open, and the buffer is as long as we say.
    let found = unsafe {
        QueryFullProcessImageNameW(process.as_raw_handle(), 0, path.as_mut_ptr(), &mut length)
    };
    match found {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(String::from_utf16_lossy(&path[..length as usize]).into()),
    }
}

#[allow(unsafe_code)]
fn end(process: &OwnedHandle) -> io::Result<()> {
    // SAFETY: the process is open, with the right to do both.
    let ended = unsafe {
        TerminateProcess(process.as_raw_handle(), 1);
        WaitForSingleObject(process.as_raw_handle(), PATIENCE_MS)
    };
    match ended {
        WAIT_OBJECT_0 => Ok(()),
        _ => Err(io::Error::other("the old agent does not end")),
    }
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        process::{Child, Command, Stdio},
    };

    use super::*;
    use crate::windows::system_program;

    /// A program that waits for ever, under the name of ours.
    fn start(folder: &Path) -> (PathBuf, Child) {
        fs::create_dir_all(folder).unwrap();
        let program = folder.join("meshnet-agent.exe");
        fs::copy(system_program("cmd.exe"), &program).unwrap();
        let mut command = Command::new(&program);
        command.args(["/d", "/c", "pause"]).stdin(Stdio::piped());
        let child = command.stdout(Stdio::null()).spawn().unwrap();
        (program, child)
    }

    #[test]
    fn only_the_same_file_is_ended() {
        let folder = std::env::temp_dir().join(format!("st15-processes-{}", std::process::id()));
        let (ours, mut old) = start(&folder.join("a"));
        let (_, mut other) = start(&folder.join("b"));
        let in_capitals = PathBuf::from(ours.to_str().unwrap().to_uppercase());
        end_all(&in_capitals).unwrap();
        assert_eq!(old.try_wait().unwrap().unwrap().code(), Some(1));
        assert_eq!(other.try_wait().unwrap(), None);
        other.kill().unwrap();
        other.wait().unwrap();
        // Nobody to end is fine, too.
        end_all(&ours).unwrap();
        fs::remove_dir_all(&folder).unwrap();
    }
}
