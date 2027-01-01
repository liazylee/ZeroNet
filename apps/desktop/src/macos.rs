//! macOS: `launchd`, and the menu without which nobody can paste a key.

use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use objc2::{MainThreadMarker, MainThreadOnly, runtime::Sel, sel};
use objc2_app_kit::{NSApplication, NSMenu, NSMenuItem};
use objc2_foundation::{NSLocale, NSString};

use crate::CannotStart;

const SERVICE: &str = "system/net.meshnet.agent";
const DAEMON: &str = "/Library/LaunchDaemons/net.meshnet.agent.plist";
/// `enable`, because `launchctl disable` outlives a restart. The words come as an argument and
/// not in the script, so nothing in them can become a part of it.
const AS_ADMINISTRATOR: &str = r#"on run texts
do shell script "launchctl enable system/net.meshnet.agent; launchctl bootstrap system /Library/LaunchDaemons/net.meshnet.agent.plist" with prompt (item 1 of texts) with administrator privileges
end run"#;
/// AppleScript's number for "the user cancelled".
const CANCELLED: &str = "(-128)";

/// Loads the daemon if it is not loaded. macOS asks for an administrator's password with a
/// dialog of its own, so this program never sees it.
pub fn start_service(words: &str) -> Result<(), CannotStart> {
    if !Path::new(DAEMON).exists() {
        return Err(CannotStart::NotInstalled);
    }
    let failed = |error: std::io::Error| CannotStart::Failed(error.to_string());
    let loaded = Command::new("/bin/launchctl")
        .args(["print", SERVICE])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(failed)?;
    if loaded.success() {
        // `launchd` starts it again by itself whenever it ends.
        return Ok(());
    }
    let output = Command::new("/usr/bin/osascript")
        .args(["-e", AS_ADMINISTRATOR, words])
        .output()
        .map_err(failed)?;
    if output.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&output.stderr);
    if said.contains(CANCELLED) {
        return Err(CannotStart::Cancelled);
    }
    Err(CannotStart::Failed(said.trim().to_owned()))
}

/// The web view keeps its things in the usual place for this program by itself.
pub fn data_folder() -> PathBuf {
    std::env::temp_dir()
}

pub fn tell(text: &str) {
    eprintln!("error: {text}");
}

/// On macOS, Cmd-V and the like only work if there is a menu that has them. Call this on the
/// first thread, when the event loop exists.
#[allow(unsafe_code)]
pub fn make_menu() {
    let Some(main) = MainThreadMarker::new() else {
        return;
    };
    let chinese = NSLocale::preferredLanguages()
        .firstObject()
        .is_some_and(|language| language.to_string().starts_with("zh"));
    let menu = |title: &str, items: &[(&str, &str, Sel, &str)]| {
        let title = NSString::from_str(title);
        let menu = NSMenu::initWithTitle(NSMenu::alloc(main), &title);
        for (english, other, action, key) in items {
            let title = NSString::from_str(if chinese { other } else { english });
            let key = NSString::from_str(key);
            // SAFETY: AppKit itself has these actions, and calls them on whatever is in front.
            let item = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(main),
                    &title,
                    Some(*action),
                    &key,
                )
            };
            menu.addItem(&item);
        }
        let entry = NSMenuItem::new(main);
        entry.setSubmenu(Some(&menu));
        entry
    };
    let bar = NSMenu::new(main);
    bar.addItem(&menu(
        "MeshNet",
        &[
            ("Hide MeshNet", "隐藏 MeshNet", sel!(hide:), "h"),
            ("Quit MeshNet", "退出 MeshNet", sel!(terminate:), "q"),
        ],
    ));
    bar.addItem(&menu(
        if chinese { "编辑" } else { "Edit" },
        &[
            ("Undo", "撤销", sel!(undo:), "z"),
            ("Cut", "剪切", sel!(cut:), "x"),
            ("Copy", "拷贝", sel!(copy:), "c"),
            ("Paste", "粘贴", sel!(paste:), "v"),
            ("Select All", "全选", sel!(selectAll:), "a"),
        ],
    ));
    bar.addItem(&menu(
        if chinese { "窗口" } else { "Window" },
        &[
            ("Minimize", "最小化", sel!(performMiniaturize:), "m"),
            ("Close", "关闭", sel!(performClose:), "w"),
        ],
    ));
    NSApplication::sharedApplication(main).setMainMenu(Some(&bar));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Running it asks for a password. But `words`, for example, is a word of AppleScript itself,
    /// and then the script fails before anybody is asked.
    #[test]
    fn the_script_that_starts_the_service_is_one() {
        let compiled = std::env::temp_dir().join(format!("app14-{}.scpt", std::process::id()));
        let output = Command::new("/usr/bin/osacompile")
            .arg("-o")
            .arg(&compiled)
            .args(["-e", AS_ADMINISTRATOR])
            .output()
            .unwrap();
        let _ = std::fs::remove_file(&compiled);
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{said}");
    }
}
