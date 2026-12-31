//! What another program on this computer may ask of the service, and what it hears back.
//! `contracts/local-ipc/README.md#commands` describes the same for programs in other languages.
//!
//! The service decides who may ask for what. Nothing here is a permission.

use serde::{Deserialize, Serialize};

use crate::{Status, Text};

/// One line of JSON, such as `{"do": "join", "key": "mesh.example.org/AbC..."}`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    /// Only tell me how things are.
    Look,
    /// Takes the place of the space that this computer is in.
    Join {
        /// A space key, or a join line from before there were keys.
        key: String,
        /// A wish. Without one, the name of this computer.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// Forgets the space. The device's own keys stay.
    Leave,
    /// Nothing passes until `Resume`, or until the service starts again.
    Pause,
    Resume,
}

/// Never the key: whoever has it can enter.
impl std::fmt::Debug for Command {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Look => "Look",
            Self::Join { .. } => "Join(..)",
            Self::Leave => "Leave",
            Self::Pause => "Pause",
            Self::Resume => "Resume",
        })
    }
}

/// The answer to every command. `state` is how things are after it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    /// Why the command was not carried out.
    pub refused: Option<Refused>,
    pub state: State,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refused {
    pub kind: RefusedKind,
    /// For people.
    pub text: Text,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefusedKind {
    /// Whoever asks may only look.
    NotAllowed,
    /// The key is not a whole one, or its server has no TLS.
    BadKey,
    BadName,
    /// `leave`, `pause` or `resume` without a space.
    NoSpace,
    /// The line is no command that this service knows.
    NotUnderstood,
    /// It could not be written down, so nothing was changed.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct State {
    /// Of the service, such as `0.2.0`.
    pub release: Text,
    /// Whether whoever asks may do more than look.
    pub may_change: bool,
    pub phase: Phase,
    /// How long it has been in this phase.
    pub for_seconds: u64,
    /// For people: what is wrong, or what it waits for.
    pub why: Option<Text>,
    /// `None` if this computer is in no space.
    pub space: Option<Space>,
    pub device: ThisDevice,
    /// Only while the phase is `connected`, and shortly after its beginning still `None`.
    pub status: Option<Status>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Nobody has joined a space yet, or somebody has left it.
    NoSpace,
    /// Asks the control server for the first time since it started or since the last command.
    Connecting,
    /// The admin has to approve this device. They compare its fingerprint.
    Waiting,
    /// Packets can pass. Whether other devices answer is in `status`.
    Connected,
    Paused,
    /// The control server has not answered for so long that the lease ended. Nothing passes.
    CutOff,
    /// The admin has rejected or removed this device. `why` has the word.
    Refused,
    /// Something on this computer is in the way, such as another network with the same
    /// addresses. It tries again by itself.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Space {
    /// Known after the first answer of the control server.
    pub name: Option<Text>,
    /// `host:port` of the control server.
    pub server: Text,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThisDevice {
    pub name: Text,
    /// `None` until the keys are made, which happens at the first start.
    pub fingerprint: Option<Text>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_is_one_short_line() {
        for (line, command) in [
            (r#"{"do":"look"}"#, Command::Look),
            (
                r#"{"do":"join","key":"h/AQ"}"#,
                Command::Join {
                    key: "h/AQ".into(),
                    name: None,
                },
            ),
            (
                r#"{"do":"join","key":"h/AQ","name":"desk"}"#,
                Command::Join {
                    key: "h/AQ".into(),
                    name: Some("desk".into()),
                },
            ),
            (r#"{"do":"pause"}"#, Command::Pause),
        ] {
            assert_eq!(serde_json::to_string(&command).unwrap(), line);
            assert_eq!(serde_json::from_str::<Command>(line).unwrap(), command);
        }
        for bad in [
            r#"{"do":"format"}"#,
            r#"{"do":"join"}"#,
            r#"{"do":"join","key":"h/AQ","as":"root"}"#,
            "{}",
        ] {
            assert!(serde_json::from_str::<Command>(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_key_never_reaches_a_log() {
        let join = Command::Join {
            key: "h/SECRET".into(),
            name: None,
        };
        assert!(!format!("{join:?}").contains("SECRET"));
    }
}
