//! Commands in our advice: whoever copies one into a shell must get what it says.

use std::env::{consts::EXE_SUFFIX, current_exe};

use meshnet_telemetry::{Location, printable};

/// Asks the same agent as this run of the program did.
pub fn meshnet_diagnose(place: &Location) -> String {
    format!("meshnet diagnose{}", socket_option(place))
}

/// With a space in front. Empty for the usual place, which needs no option.
pub fn socket_option(place: &Location) -> String {
    if *place == Location::default() {
        return String::new();
    }
    let place = word(&place.to_string()).unwrap_or_else(|| "<place>".into());
    format!(" --socket {place}")
}

/// Calls the agent's program by its whole path if it lies beside this one, as after
/// `cargo build`: no shell would find it there, and sudo even less.
pub fn meshnet_agent(arguments: &str) -> String {
    let program = agent_beside_us().unwrap_or_else(|| "meshnet-agent".into());
    // PowerShell takes a quoted word at the start for a text, not for a program.
    let hint = if cfg!(windows) && program.starts_with('"') {
        " (in PowerShell with & in front)"
    } else {
        ""
    };
    format!("{program} {arguments}{hint}")
}

fn agent_beside_us() -> Option<String> {
    let path = current_exe().ok()?;
    let path = path.with_file_name(format!("meshnet-agent{EXE_SUFFIX}"));
    word(path.to_str()?).filter(|_| path.is_file())
}

/// `text` as one word for the shell, quoted if need be. `None` if the terminal or the shell
/// would make something else of it: then the command would be about another file.
fn word(text: &str) -> Option<String> {
    // U+FFFD stands for something that was not text.
    let mut unsafe_to_show = printable(text) != text || text.contains('\u{fffd}');
    let mut plain = String::from("/._-:");
    if cfg!(windows) {
        // They keep their meaning inside double quotes, in cmd or in PowerShell.
        unsafe_to_show |= text.contains(['"', '%', '$', '`']);
        plain.push('\\');
    }
    if unsafe_to_show {
        None
    } else if text
        .chars()
        .all(|c| c.is_alphanumeric() || plain.contains(c))
    {
        Some(text.into())
    } else if cfg!(windows) {
        Some(format!("\"{text}\""))
    } else {
        Some(format!("'{}'", text.replace('\'', r"'\''")))
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::*;

    #[test]
    fn a_word_is_quoted_only_if_a_shell_needs_it() {
        for plain in ["/run/st9-1/agent.sock", "./Büro_3"] {
            assert_eq!(word(plain).unwrap(), plain);
        }
        for (text, quoted) in [
            ("a b", if cfg!(windows) { "\"a b\"" } else { "'a b'" }),
            ("~;&", if cfg!(windows) { "\"~;&\"" } else { "'~;&'" }),
        ] {
            assert_eq!(word(text).unwrap(), quoted);
        }
        if cfg!(windows) {
            assert_eq!(word(r"C:\me\a.exe").unwrap(), r"C:\me\a.exe");
            assert_eq!(word("$HOME"), None);
        } else {
            assert_eq!(word("$HOME").unwrap(), "'$HOME'");
            assert_eq!(word("it's").unwrap(), r"'it'\''s'");
        }
        for not_as_it_is in ["a\x1b[2Jb", "a\nb", "a\u{202e}b", "a\u{fffd}b"] {
            assert_eq!(word(not_as_it_is), None);
        }
    }

    #[test]
    fn only_another_place_than_the_usual_one_is_named() {
        let usual = Location::default();
        assert_eq!(meshnet_diagnose(&usual), "meshnet diagnose");
        let elsewhere = |name: &str| {
            let folder = if cfg!(windows) { r"\\.\pipe\" } else { "/tmp/" };
            let place = OsString::from(format!("{folder}{name}"));
            meshnet_diagnose(&place.try_into().unwrap())
        };
        assert!(elsewhere("st9").ends_with("st9"));
        assert_eq!(elsewhere("\n"), "meshnet diagnose --socket <place>");
    }
}
