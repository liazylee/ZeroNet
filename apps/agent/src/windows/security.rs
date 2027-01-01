//! Who may do what, in the short text form that Windows has for it (SDDL).

use std::{
    fs, io,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    ptr,
};

use windows_service::service::Service;
use windows_sys::Win32::{
    Foundation::{ERROR_SUCCESS, LocalFree},
    Security::{
        Authorization::{
            ConvertSecurityDescriptorToStringSecurityDescriptorW,
            ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW,
            SDDL_REVISION_1, SE_FILE_OBJECT, SetNamedSecurityInfoW,
        },
        DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, OBJECT_SECURITY_INFORMATION,
        OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
        SECURITY_ATTRIBUTES, UNPROTECTED_DACL_SECURITY_INFORMATION,
    },
    Storage::FileSystem::{CreateDirectoryW, FILE_ATTRIBUTE_REPARSE_POINT},
    System::Services::SetServiceObjectSecurity,
};

/// Full control for the system and administrators, nothing for anybody else, and nothing taken
/// over from the folder above (`P`).
const PRIVATE_FOLDER: &str = "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";
/// Nothing of its own, only what the folder above says.
const LIKE_THE_FOLDER: &str = "D:";

/// Reading, running, and looking at the attributes and rights (`FR` and `FX` together), and the
/// general words for the same.
const ONLY_READING: u32 = 0x0012_00a9 | 0x8000_0000 | 0x2000_0000;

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

/// What there is where our folder belongs, and what others may do with it. "Others" are neither
/// administrators nor the system.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Found {
    Nothing,
    Private,
    /// Others may look into it. Explorer does that when an administrator wants to see the log
    /// and presses "Continue".
    Readable,
    /// Others could have changed what is in it.
    Open,
    /// A link could lead anywhere, and tomorrow somewhere else. We never make one.
    NoFolder,
}

/// Every user may create folders in ProgramData. So ours gets its rights as it is made, and one
/// that is there already is used only if nobody else could have changed what is in it.
pub(super) fn private_folder(path: &Path) -> Result<(), String> {
    make_folder(path, PRIVATE_FOLDER)
        .map_err(|error| format!("cannot create {}: {error}", path.display()))?;
    match look(path)? {
        Found::Private => return Ok(()),
        Found::Readable => {
            protect(path).map_err(|error| format!("cannot protect {}: {error}", path.display()))?
        }
        found => return Err(advice(path, found)),
    }
    match look(path)? {
        Found::Private => Ok(()),
        found => Err(advice(path, found)),
    }
}

/// The keys in it are what makes this computer the same device, so nobody should just throw it
/// away.
fn advice(path: &Path, found: Found) -> String {
    let path = path.display();
    if found == Found::NoFolder {
        return format!(
            "{path} is a link or a file, and MeshNet never makes one there. Remove it and try again"
        );
    }
    format!(
        "other users could have changed what is in {path}. Do not just delete it: it may have \
         the keys with which this computer is known. This shows what everybody may do there:\n\
         icacls \"{path}\" /T\n\
         If nothing in it is strange, these three keep everybody else out. After that, try again:\n\
         icacls \"{path}\" /setowner \"*S-1-5-32-544\" /T\n\
         icacls \"{path}\" /reset /T\n\
         icacls \"{path}\" /inheritance:r /grant:r \"*S-1-5-18:(OI)(CI)F\" \"*S-1-5-32-544:(OI)(CI)F\""
    )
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

/// The folder and all that is in it. The worst that is found counts.
pub(super) fn look(path: &Path) -> Result<Found, String> {
    let failed = |error| format!("cannot look at {}: {error}", path.display());
    match is_folder(path) {
        Ok(true) => {}
        Ok(false) => return Ok(Found::NoFolder),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Found::Nothing),
        Err(error) => return Err(failed(error)),
    }
    let rights = rights_of(path).map_err(failed)?;
    // What it takes over from ProgramData can change with ProgramData.
    let mut worst = others_may(&rights);
    if worst == Found::Open || !is_closed(&rights) {
        return Ok(Found::Open);
    }
    for inside in all_inside(path).map_err(failed)? {
        let of_this = |error| format!("cannot look at {}: {error}", inside.display());
        let found = fs::symlink_metadata(&inside).map_err(of_this)?;
        worst = worst.max(match is_link(&found) {
            true => Found::Open,
            false => others_may(&rights_of(&inside).map_err(of_this)?),
        });
    }
    Ok(worst)
}

/// And no link to one.
pub(super) fn is_folder(path: &Path) -> io::Result<bool> {
    let found = fs::symlink_metadata(path)?;
    Ok(found.is_dir() && !is_link(&found))
}

fn is_link(found: &fs::Metadata) -> bool {
    found.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

/// Without going through links.
fn all_inside(folder: &Path) -> io::Result<Vec<PathBuf>> {
    let mut all = Vec::new();
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        if is_folder(&path)? {
            all.extend(all_inside(&path)?);
        }
        all.push(path);
    }
    Ok(all)
}

/// Takes away what others were given, in the folder and in everything inside.
fn protect(folder: &Path) -> io::Result<()> {
    let inside = all_inside(folder)?;
    set_rights(folder, PRIVATE_FOLDER, PROTECTED_DACL_SECURITY_INFORMATION)?;
    inside.iter().try_for_each(|path| {
        set_rights(path, LIKE_THE_FOLDER, UNPROTECTED_DACL_SECURITY_INFORMATION)
    })
}

/// Only the list of who may do what. The owner stays.
#[allow(unsafe_code)]
fn set_rights(path: &Path, rights: &str, how: OBJECT_SECURITY_INFORMATION) -> io::Result<()> {
    let descriptor = Descriptor::new(rights)?;
    let path = path.to_str().ok_or(io::ErrorKind::InvalidFilename)?;
    let (mut is_there, mut list, mut by_default) = (0, ptr::null_mut(), 0);
    // SAFETY: the descriptor is a whole one and lives until the end, `list` points into it, the
    // path ends with a zero, and what we do not want to change may be null.
    let error = unsafe {
        if GetSecurityDescriptorDacl(descriptor.0, &mut is_there, &mut list, &mut by_default) == 0 {
            return Err(io::Error::last_os_error());
        }
        // Null would mean that everybody may do everything.
        if is_there == 0 || list.is_null() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        SetNamedSecurityInfoW(
            wide(path).as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | how,
            ptr::null_mut(),
            ptr::null_mut(),
            list,
            ptr::null(),
        )
    };
    match error {
        ERROR_SUCCESS => Ok(()),
        error => Err(io::Error::from_raw_os_error(error as i32)),
    }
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

/// The parts of a text such as [`PRIVATE_FOLDER`]: the owner, the flags, and the entries.
fn parts(rights: &str) -> Option<(&str, &str, impl Iterator<Item = &str>)> {
    let (owner, list) = rights.strip_prefix("O:")?.split_once("D:")?;
    // The group in between decides nothing.
    let owner = owner.split_once("G:").map_or(owner, |(owner, _)| owner);
    let (flags, entries) = list.split_once('(')?;
    Some((owner, flags, entries.strip_suffix(')')?.split(")(")))
}

/// Takes over nothing from the folder above.
fn is_closed(rights: &str) -> bool {
    parts(rights).is_some_and(|(_, flags, _)| flags.contains('P'))
}

/// Whatever is unclear counts as the worst.
fn others_may(rights: &str) -> Found {
    let trusted = |who: &str| matches!(who, "SY" | "BA" | "S-1-5-18" | "S-1-5-32-544");
    match parts(rights) {
        // An owner can give himself rights at any time.
        Some((owner, _, entries)) if trusted(owner) => entries
            .map(|entry| match entry.split(';').collect::<Vec<_>>()[..] {
                ["D", ..] => Found::Private,
                [_, _, _, _, _, who] if trusted(who) => Found::Private,
                ["A", _, rights, "", "", _] if only_reads(rights) => Found::Readable,
                _ => Found::Open,
            })
            .max()
            .unwrap_or(Found::Open),
        _ => Found::Open,
    }
}

/// Windows writes rights as a number, or in words of two letters.
fn only_reads(rights: &str) -> bool {
    if let Some(digits) = rights.strip_prefix("0x") {
        return u32::from_str_radix(digits, 16).is_ok_and(|bits| bits & !ONLY_READING == 0);
    }
    !rights.is_empty()
        && rights.as_bytes().chunks(2).all(|word| {
            // The last ones are the names for single bits of the reading rights.
            matches!(
                word,
                b"FR" | b"FX" | b"GR" | b"GX" | b"RC" | b"CC" | b"SW" | b"WP" | b"LO"
            )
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
    fn what_others_may_do_is_read_from_the_rights() {
        let ours = "(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";
        for private in [
            PRIVATE_FOLDER,
            "O:SYG:SYD:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)",
            "O:BAG:S-1-5-21-1-2-3-513D:P(D;;FA;;;BU)(A;OICI;FA;;;S-1-5-18)",
            // Of a file inside.
            "O:SYG:SYD:AI(A;ID;FA;;;SY)(A;ID;FA;;;BA)",
        ] {
            assert_eq!(others_may(private), Found::Private, "{private}");
        }
        for reads in [
            "0x1200a9",
            "FR",
            "FRFX",
            "GRGX",
            "0x120089",
            "CCLO",
            "0x80000000",
        ] {
            let rights = format!("O:BAD:PAI{ours}(A;OICI;{reads};;;S-1-5-21-1-2-3-1001)");
            assert_eq!(others_may(&rights), Found::Readable, "{rights}");
        }
        for changes in [
            "FA",
            "FW",
            "GA",
            "GW",
            "0x1301bf",
            "0x1200ab",
            "0x40000000",
            "FRSD",
            "RCWD",
            "WO",
            "DC",
            "LC",
            "",
            "FRX",
            "0x",
            "?",
        ] {
            let rights = format!("O:BAD:P{ours}(A;OICI;{changes};;;BU)");
            assert_eq!(others_may(&rights), Found::Open, "{rights}");
        }
        for open in [
            // Of a user, who may give himself rights at any time.
            "O:S-1-5-21-1-2-3-1001D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)",
            // One reads, and another one writes.
            "O:BAD:P(A;;FR;;;BU)(A;;FA;;;WD)(A;;FR;;;AU)",
            // Something with a condition.
            "O:BAD:P(XA;OICI;FR;;;BU;(@User.x == 1))",
            "O:BAD:NO_ACCESS_CONTROL",
            "O:BA",
            "D:P(A;OICI;FA;;;BA)",
            "",
        ] {
            assert_eq!(others_may(open), Found::Open, "{open}");
        }
        assert!(is_closed(PRIVATE_FOLDER));
        // Takes over what the folder above allows.
        assert!(!is_closed("O:BAD:AI(A;OICIID;FA;;;SY)(A;OICIID;FA;;;BA)"));
    }

    #[test]
    fn whoever_is_refused_hears_how_to_keep_the_device() {
        let path = Path::new(r"C:\ProgramData\MeshNet");
        let said = advice(path, Found::Open);
        assert_eq!(said.lines().filter(|l| l.starts_with("icacls ")).count(), 4);
        assert!(said.contains("Do not just delete it"), "{said}");
        // There, nothing of ours can be lost.
        assert!(!advice(path, Found::NoFolder).contains("icacls"));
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
        assert_eq!(look(&folder), Ok(Found::Open));
        let error = private_folder(&folder).unwrap_err();
        assert!(error.contains("other users"), "{error}");
        // Taking entries away works on everything that is ours, also a level deeper.
        let deeper = folder.join("node");
        fs::create_dir(&deeper).unwrap();
        fs::write(deeper.join("key"), "x").unwrap();
        for path in [&folder, &deeper.join("key")] {
            let everybody = "D:(A;OICI;FA;;;WD)(A;OICI;FA;;;OW)";
            set_rights(path, everybody, UNPROTECTED_DACL_SECURITY_INFORMATION).unwrap();
            assert!(rights_of(path).unwrap().contains(";;;WD)"));
        }
        for path in all_inside(&folder).unwrap() {
            let how = UNPROTECTED_DACL_SECURITY_INFORMATION;
            set_rights(&path, LIKE_THE_FOLDER, how).unwrap();
        }
        let only_us = "D:(A;OICI;FA;;;OW)";
        set_rights(&folder, only_us, PROTECTED_DACL_SECURITY_INFORMATION).unwrap();
        for path in all_inside(&folder).unwrap().iter().chain([&folder]) {
            let rights = rights_of(path).unwrap();
            assert!(!rights.contains(";;;WD)"), "{rights}");
        }
        fs::remove_dir_all(&folder).unwrap();
        assert_eq!(look(&folder), Ok(Found::Nothing));
        for text in [PRIVATE_FOLDER, SERVICE_RIGHTS] {
            assert!(Descriptor::new(text).is_ok(), "{text}");
        }
        // A folder in which every user may make others.
        let shared = std::env::var_os("ProgramData").unwrap();
        assert_eq!(look(Path::new(&shared)), Ok(Found::Open));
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
