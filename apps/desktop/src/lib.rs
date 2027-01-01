//! The app: a window that shows how this computer is connected, and that can join, leave and
//! pause. It holds no connection itself. It asks the service, as `meshnet` does, on the way
//! that `contracts/local-ipc/README.md` describes, and starts the service if it does not run.
//!
//! - [`page`]: the files of the page in the window, and what the page may ask for.
//! - [`Window`]: the window around it, which lets the page do nothing else.
//! - [`system`]: what is different on Windows and macOS.
//!
//! On Linux there is no app, and this is empty.
#![cfg(any(windows, target_os = "macos"))]

pub mod page;
#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(target_os = "macos", path = "macos.rs")]
pub mod system;
mod window;

use std::fmt;

use meshnet_telemetry::Location;

pub use window::Window;

/// Where the window's page finds the service, and how it is started.
pub struct Service {
    /// Where the service takes commands.
    pub commands: Location,
    /// Starts it if it does not run. This may take as long as somebody needs to type a
    /// password. The text is for the dialog that asks for it.
    pub start: fn(&str) -> Result<(), CannotStart>,
}

/// Why the service could not be started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CannotStart {
    NotInstalled,
    /// Somebody closed the dialog that asks for the password.
    Cancelled,
    /// In the words of the system.
    Failed(String),
}

impl fmt::Display for CannotStart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotInstalled => f.write_str("the service is not installed"),
            Self::Cancelled => f.write_str("nobody gave the permission"),
            Self::Failed(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for CannotStart {}
