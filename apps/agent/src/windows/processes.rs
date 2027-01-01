//! Makes sure that nobody runs a program any more, so that its file can be replaced. Stopping a
//! task does not always end its program, and a service says that it has stopped a moment before
//! its process is gone.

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
    others(program)?.iter().try_for_each(end)
}

/// The same for those that are about to end by themselves. They get the time for it.
pub(super) fn let_all_end(program: &Path) -> io::Result<()> {
    let still_there = |process: &&OwnedHandle| !is_gone(process);
    others(program)?
        .iter()
        .filter(still_there)
        .try_for_each(end)
}

fn others(program: &Path) -> io::Result<Vec<OwnedHandle>> {
    let ours = std::process::id();
    let ids = ids()?.into_iter().filter(|&id| id != ours);
    // One that has ended in the meantime, or that we may not even look at, is not it.
    let runs_it = |process: &OwnedHandle| image(process).is_ok_and(|path| is_same(&path, program));
    Ok(ids.filter_map(|id| open(id).ok()).filter(runs_it).collect())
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
    // SAFETY: the process is open, with the right to do this.
    unsafe { TerminateProcess(process.as_raw_handle(), 1) };
    match is_gone(process) {
        true => Ok(()),
        false => Err(io::Error::other("the old agent does not end")),
    }
}

/// Waits a while for it.
#[allow(unsafe_code)]
fn is_gone(process: &OwnedHandle) -> bool {
    // SAFETY: the process is open, with the right to wait for it.
    unsafe { WaitForSingleObject(process.as_raw_handle(), PATIENCE_MS) == WAIT_OBJECT_0 }
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        io::Write,
        process::{Child, Command, Stdio},
        thread,
        time::Duration,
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
        // One that ends by itself is not disturbed.
        let its_program = folder.join("b").join("meshnet-agent.exe");
        let mut input = other.stdin.take().unwrap();
        let answer = thread::spawn(move || {
            thread::sleep(Duration::from_millis(300));
            input.write_all(b"\r\n").unwrap();
        });
        let_all_end(&its_program).unwrap();
        assert_eq!(other.try_wait().unwrap().unwrap().code(), Some(0));
        answer.join().unwrap();
        // Nobody to end is fine, too.
        end_all(&ours).unwrap();
        fs::remove_dir_all(&folder).unwrap();
    }
}
