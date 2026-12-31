//! Who may do what, in the short text form that Windows has for it (SDDL).

use std::{fs, io, os::windows::fs::MetadataExt, path::Path, ptr};

use windows_service::service::Service;
use windows_sys::Win32::{
    Foundation::{ERROR_SUCCESS, LocalFree},
    Security::{
        Authorization::{
            ConvertSecurityDescriptorToStringSecurityDescriptorW,
            ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW,
            SDDL_REVISION_1, SE_FILE_OBJECT,
        },
        DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
        SECURITY_ATTRIBUTES,
    },
    Storage::FileSystem::{CreateDirectoryW, FILE_ATTRIBUTE_REPARSE_POINT},
    System::Services::SetServiceObjectSecurity,
};

/// Full control for the system and administrators, nothing for anybody else, and nothing taken
/// over from the folder above (`P`).
const PRIVATE_FOLDER: &str = "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";

/// The usual rights of a service for the system and administrators. Whoever is logged in at
/// this computer may look and start it (`RP`), but not stop it (`WP`) or change it (`DC`).
const SERVICE_RIGHTS: &str = "D:(A;;CCLCSWRPWPDTLOCRRC;;;SY)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)\
                              (A;;CCLCSWRPLORC;;;IU)";

/// What Windows makes of such a text.
struct Descriptor(PSECURITY_DESCRIPTOR);

impl Descriptor {
    #[allow(unsafe_code)]
    fn new(text: &str) -> io::Result<Self> {
        let mut descriptor = ptr::null_mut();
        // SAFETY: the text ends with a zero, and the place for the answer is ours.
        let converted = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide(text).as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                ptr::null_mut(),
            )
        };
        match converted {
            0 => Err(io::Error::last_os_error()),
            _ => Ok(Self(descriptor)),
        }
    }
}

impl Drop for Descriptor {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // SAFETY: the system made it for us with LocalAlloc, and nobody else has it.
        unsafe { LocalFree(self.0) };
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// Every user may create folders in ProgramData. So ours gets its rights as it is made, and one
/// that is there already is used only if nobody else could change what is in it.
pub(super) fn private_folder(path: &Path) -> Result<(), String> {
    make_folder(path, PRIVATE_FOLDER)
        .map_err(|error| format!("cannot create {}: {error}", path.display()))?;
    if is_private(path)? {
        return Ok(());
    }
    Err(format!(
        "{} is there already, and other users may have changed what is in it. Move it away and \
         try again",
        path.display()
    ))
}

/// One that is there already keeps its rights.
#[allow(unsafe_code)]
fn make_folder(path: &Path, rights: &str) -> io::Result<()> {
    let descriptor = Descriptor::new(rights)?;
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: 0,
    };
    let path = path.to_str().ok_or(io::ErrorKind::InvalidFilename)?;
    // SAFETY: the path ends with a zero, and the descriptor lives until the end.
    let made = unsafe { CreateDirectoryW(wide(path).as_ptr(), &attributes) };
    match made {
        0 => match io::Error::last_os_error() {
            error if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            error => Err(error),
        },
        _ => Ok(()),
    }
}

/// Whether only administrators and the system could ever change what is in this folder.
pub(super) fn is_private(path: &Path) -> Result<bool, String> {
    let failed = |error| format!("cannot look at {}: {error}", path.display());
    let found = fs::symlink_metadata(path).map_err(failed)?;
    // A link could lead anywhere, and tomorrow somewhere else.
    let is_link = found.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0;
    let rights = rights_of(path).map_err(failed)?;
    Ok(found.is_dir() && !is_link && only_for_administrators(&rights))
}

#[allow(unsafe_code)]
fn rights_of(path: &Path) -> io::Result<String> {
    let path = path.to_str().ok_or(io::ErrorKind::InvalidFilename)?;
    let what = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
    let mut descriptor = ptr::null_mut();
    // SAFETY: the path ends with a zero, unwanted answers may be null, and the last one is ours.
    let error = unsafe {
        GetNamedSecurityInfoW(
            wide(path).as_ptr(),
            SE_FILE_OBJECT,
            what,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            &mut descriptor,
        )
    };
    if error != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(error as i32));
    }
    let descriptor = Descriptor(descriptor);
    let (mut text, mut length) = (ptr::null_mut(), 0);
    // SAFETY: the descriptor is a whole one, and the places for the answer are ours. The text
    // is as long as Windows says, and is given back once.
    unsafe {
        let converted = ConvertSecurityDescriptorToStringSecurityDescriptorW(
            descriptor.0,
            SDDL_REVISION_1,
            what,
            &mut text,
            &mut length,
        );
        if converted == 0 {
            return Err(io::Error::last_os_error());
        }
        let units = std::slice::from_raw_parts(text, length as usize);
        let read = String::from_utf16_lossy(units);
        LocalFree(text.cast());
        Ok(read.trim_end_matches('\0').to_owned())
    }
}

/// Reads a text such as [`PRIVATE_FOLDER`]. Whatever is unclear is not private.
fn only_for_administrators(rights: &str) -> bool {
    let trusted = |who: &str| matches!(who, "SY" | "BA" | "S-1-5-18" | "S-1-5-32-544");
    let Some((owner, list)) = rights.strip_prefix("O:").and_then(|r| r.split_once("D:")) else {
        return false;
    };
    // The group in between decides nothing.
    let owner = owner.split_once("G:").map_or(owner, |(owner, _)| owner);
    let Some((flags, entries)) = list.split_once('(') else {
        return false;
    };
    let entries = entries.strip_suffix(')').unwrap_or_default();
    trusted(owner)
        && flags.contains('P')
        && entries.split(")(").all(|entry| {
            let fields: Vec<_> = entry.split(';').collect();
            fields.len() == 6 && (fields[0] == "D" || trusted(fields[5]))
        })
}

#[allow(unsafe_code)]
pub(super) fn protect_service(service: &Service) -> io::Result<()> {
    let descriptor = Descriptor::new(SERVICE_RIGHTS)?;
    // SAFETY: the handle is open, and the descriptor lives until the end.
    let set = unsafe {
        SetServiceObjectSecurity(
            service.raw_handle(),
            DACL_SECURITY_INFORMATION,
            descriptor.0,
        )
    };
    match set {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_that_others_could_have_filled_is_refused() {
        for good in [
            PRIVATE_FOLDER,
            "O:SYG:SYD:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)",
            "O:BAG:S-1-5-21-1-2-3-513D:P(D;;FA;;;BU)(A;OICI;FA;;;S-1-5-18)",
        ] {
            assert!(only_for_administrators(good), "{good}");
        }
        for bad in [
            // Of a user, who may give himself rights at any time.
            "O:S-1-5-21-1-2-3-1001D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)",
            // Takes over what the folder above allows.
            "O:BAD:AI(A;OICIID;FA;;;SY)(A;OICIID;FA;;;BA)",
            "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)",
            "O:BAD:P(A;OICI;FA;;;SY)(A;CI;LC;;;WD)",
            "O:BAD:NO_ACCESS_CONTROL",
            "O:BA",
            "D:P(A;OICI;FA;;;BA)",
            "",
        ] {
            assert!(!only_for_administrators(bad), "{bad}");
        }
    }

    /// Without administrator rights we can make neither the real folder nor a folder of an
    /// administrator. But Windows must understand our words, and we its.
    #[test]
    fn windows_and_we_mean_the_same() {
        let folder = std::env::temp_dir().join(format!("st15-private-{}", std::process::id()));
        // Ours, and only for us.
        make_folder(
            &folder,
            "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;OW)",
        )
        .unwrap();
        let rights = rights_of(&folder).unwrap();
        assert!(rights.starts_with("O:S-1-5-21-"), "{rights}");
        assert!(
            rights.contains("(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)"),
            "{rights}"
        );
        assert!(!is_private(&folder).unwrap());
        let error = private_folder(&folder).unwrap_err();
        assert!(error.contains("other users"), "{error}");
        fs::remove_dir(&folder).unwrap();
        for text in [PRIVATE_FOLDER, SERVICE_RIGHTS] {
            assert!(Descriptor::new(text).is_ok(), "{text}");
        }
        // A folder that belongs to the system.
        assert!(!is_private(&std::env::temp_dir()).unwrap());
    }

    #[test]
    fn people_may_start_the_service_and_neither_stop_nor_change_it() {
        let people = SERVICE_RIGHTS
            .split(['(', ')'])
            .find_map(|entry| entry.strip_suffix(";;;IU"))
            .and_then(|entry| entry.strip_prefix("A;;"))
            .unwrap();
        let rights: Vec<_> = people.as_bytes().chunks(2).collect();
        assert!(rights.contains(&&b"RP"[..]) && rights.contains(&&b"LC"[..]));
        for never in [b"WP", b"DC", b"DT", b"SD", b"WD", b"WO"] {
            assert!(!rights.contains(&&never[..]), "{people}");
        }
    }
}
