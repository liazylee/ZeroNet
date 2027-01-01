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
    /// The space in use stays until the new one lets this device in.
    Join {
        /// A space key, or a join line from before there were keys.
        key: String,
        /// A wish. Without one, the name of this computer.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// The same with a space that this device remembers, by its [`Space::id`].
    Use {
        space: String,
    },
    /// Forgets a space, the one in use if none is named. The device's own keys stay.
    Leave {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        space: Option<String>,
    },
    /// Nothing passes until `Resume`, or until the service starts again.
    Pause,
    Resume,
    /// Whether the service asks the router to pass on a port to this device. It remembers that.
    MapPort {
        on: bool,
    },
}

/// Never the key: whoever has it can enter.
impl std::fmt::Debug for Command {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Look => "Look",
            Self::Join { .. } => "Join(..)",
            Self::Use { .. } => "Use",
            Self::Leave { .. } => "Leave",
            Self::Pause => "Pause",
            Self::Resume => "Resume",
            Self::MapPort { on: true } => "MapPort(on)",
            Self::MapPort { on: false } => "MapPort(off)",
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
    /// `use` or `leave` with a space that this device does not remember.
    UnknownSpace,
    /// The line is no command that this service knows.
    NotUnderstood,
    /// It could not be written down, so nothing was changed.
    Failed,
    /// One that a later service has and this program does not know. `text` has the words.
    #[serde(other)]
    Unknown,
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
    /// The one in use. `None` if there is none.
    pub space: Option<Space>,
    /// Takes the place of the one in use as soon as it lets this device in.
    pub joining: Option<Joining>,
    /// All that this device remembers.
    pub spaces: Vec<Space>,
    pub device: ThisDevice,
    /// Whether the router is asked to pass on a port. What came of it is in `status`. A service
    /// from before this never asks, and does not say so.
    #[serde(default)]
    pub map_port: bool,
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
    /// One that a later service has and this program does not know. `why` has the words.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Joining {
    pub space: Space,
    /// Only `Connecting`, `Waiting`, `Refused` or `Failed`.
    pub phase: Phase,
    pub for_seconds: u64,
    pub why: Option<Text>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Space {
    /// The first 16 digits of the space's public key.
    pub id: Text,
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

    /// So that the contract and this program cannot drift apart.
    #[test]
    fn the_example_in_the_contract_is_a_reply() {
        let contract = include_str!("../../../contracts/local-ipc/README.md");
        let (_, commands) = contract.split_once("\n# Commands\n").unwrap();
        let (_, example) = commands.split_once("```json\n").unwrap();
        let (example, _) = example.split_once("```").unwrap();
        let reply: Reply = serde_json::from_str(example).unwrap();
        assert_eq!(reply.state.phase, Phase::Waiting);
        let again = serde_json::to_value(&reply).unwrap();
        let mut example: serde_json::Value = serde_json::from_str(example).unwrap();
        assert_eq!(again, example);

        // A service from before there was `map_port`.
        let state = example["state"].as_object_mut().unwrap();
        state.remove("map_port").unwrap();
        assert_eq!(serde_json::from_value::<Reply>(example).unwrap(), reply);
    }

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
            (r#"{"do":"leave"}"#, Command::Leave { space: None }),
            (r#"{"do":"pause"}"#, Command::Pause),
            (
                r#"{"do":"map_port","on":true}"#,
                Command::MapPort { on: true },
            ),
        ] {
            assert_eq!(serde_json::to_string(&command).unwrap(), line);
            assert_eq!(serde_json::from_str::<Command>(line).unwrap(), command);
        }
        for bad in [
            r#"{"do":"format"}"#,
            r#"{"do":"join"}"#,
            r#"{"do":"map_port"}"#,
            r#"{"do":"join","key":"h/AQ","as":"root"}"#,
            "{}",
        ] {
            assert!(serde_json::from_str::<Command>(bad).is_err(), "{bad}");
        }
    }

    /// A program that is older than the service must still show what is wrong.
    #[test]
    fn a_phase_from_later_is_no_reason_to_understand_nothing() {
        let phase: Phase = serde_json::from_str(r#""asleep""#).unwrap();
        assert_eq!(phase, Phase::Unknown);
        let kind: RefusedKind = serde_json::from_str(r#""too_early""#).unwrap();
        assert_eq!(kind, RefusedKind::Unknown);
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
