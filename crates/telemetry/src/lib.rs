//! What a running agent says about itself, and how another program on the same computer asks.
//!
//! - [`Status`]: the document. The agent fills it in, `meshnet` reads it.
//! - [`Listener`] and [`serve`]: the agent's side of the local connection.
//! - [`fetch`]: the other side.
//! - [`Command`] and [`Reply`]: what the service can be told to do, on a connection of its own,
//!   with [`CommandListener`] and [`serve_commands`] at its side and [`command()`] at the other.
//! - [`Text`]: words from elsewhere that are safe to print.
//! - [`Lines`]: a log that never makes a program wait for its reader.
//!
//! The first conversation is as short as possible: whoever connects gets the document, then the
//! connection closes. The agent never reads, so there is no input that could attack it. The
//! second one reads a single short line.
//! `contracts/local-ipc/README.md` describes the same for programs in other languages.

mod command;
mod document;
mod lines;
mod local;
mod text;

pub use command::{Command, Joining, Phase, Refused, RefusedKind, Reply, Space, State, ThisDevice};
pub use document::{
    Agent, Clash, Device, Direction, Dropped, Lan, LanState, MappingProtocol, Overlap, Packets,
    Path, Peer, PortMapping, Relay, RelayProblem, RelayProblemKind, RelayState, SILENT_AFTER,
    Session, Status, Traffic, Version,
};
pub use lines::Lines;
pub use local::{
    Asked, BindError, CommandListener, Document, FetchError, Listener, Location, command, fetch,
    serve, serve_commands,
};
pub use text::{Text, printable, printable_json};
