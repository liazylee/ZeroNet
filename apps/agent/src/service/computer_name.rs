//! What a device is called if nobody has said so.

use meshnet_control_domain::{DeviceName, Fingerprint};

/// The name of this computer in letters that a device name can have. `OFFICE_PC.example.org`
/// becomes `office-pc`. If nothing is left of it, such as of a Chinese name, a word for the
/// system and the first digits of the fingerprint, which the admin compares anyway.
pub(crate) fn device_name(fingerprint: Option<Fingerprint>) -> DeviceName {
    from(&computer_name(), fingerprint)
}

fn from(computer: &str, fingerprint: Option<Fingerprint>) -> DeviceName {
    let first = computer.split('.').next().unwrap_or_default();
    let mut name = String::new();
    for c in first.chars() {
        match c.to_ascii_lowercase() {
            c if c.is_ascii_lowercase() || c.is_ascii_digit() => name.push(c),
            _ if name.is_empty() || name.ends_with('-') => {}
            _ => name.push('-'),
        }
    }
    name.truncate(63);
    // A number alone, or one letter that survived, says nothing about the computer.
    let letters = name.bytes().filter(u8::is_ascii_lowercase).count();
    if letters >= 2 && name != "localhost" {
        name.truncate(name.trim_end_matches('-').len());
    } else {
        name = match std::env::consts::OS {
            "macos" => "mac".into(),
            system => system.into(),
        };
        if let Some(fingerprint) = fingerprint {
            name += &format!("-{}", &fingerprint.to_string()[..4]);
        }
    }
    name.parse().expect("made of what a name may have")
}

#[cfg(unix)]
fn computer_name() -> String {
    let system = rustix::system::uname();
    system.nodename().to_string_lossy().into_owned()
}

/// Not from the environment, which a user can change.
#[cfg(windows)]
#[allow(unsafe_code)]
fn computer_name() -> String {
    use windows_sys::Win32::System::SystemInformation::{
        ComputerNamePhysicalDnsHostname, GetComputerNameExW,
    };
    let mut name = [0; 256];
    let mut length = name.len() as u32;
    // SAFETY: the buffer is as long as we say.
    let found = unsafe {
        GetComputerNameExW(
            ComputerNamePhysicalDnsHostname,
            name.as_mut_ptr(),
            &mut length,
        )
    };
    match found {
        0 => String::new(),
        _ => String::from_utf16_lossy(&name[..length as usize]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_computers_name_becomes_a_device_name() {
        let long = "x".repeat(80);
        for (computer, name) in [
            ("OFFICE_PC", "office-pc"),
            ("Office-Mac.local", "office-mac"),
            ("--a  B--.example.org", "a-b"),
            ("DESKTOP-4F2K9", "desktop-4f2k9"),
            ("小李的pc", "pc"),
            (&long, &long[..63]),
        ] {
            assert_eq!(from(computer, None).as_str(), name, "{computer}");
        }
    }

    #[test]
    fn a_name_without_usable_letters_is_replaced() {
        let fingerprint: Fingerprint = "0bfc-3b74-63db-366b-49de".parse().unwrap();
        for computer in ["", "办公室电脑", "小李的X", "电脑-7", ".", "localhost"] {
            let name = from(computer, Some(fingerprint));
            assert!(name.as_str().ends_with("-0bfc"), "{computer}: {name}");
            assert!(!from(computer, None).as_str().is_empty());
        }
    }

    #[test]
    fn this_computer_has_a_name() {
        assert!(!computer_name().is_empty());
    }
}
