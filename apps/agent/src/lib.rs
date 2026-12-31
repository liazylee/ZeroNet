//! The MeshNet background program: virtual card <-> engine <-> best path.
//!
//! Reading order: [`agent`], the loop that joins everything; [`card`], the only
//! part that differs per operating system; [`config_file`], which notices edits;
//! [`status`], what other programs may ask; [`lans`], networks behind gateways, and
//! [`clashes`] with those of this computer; [`keygen`]; [`relay_log`], what is said about
//! the relay, and how often; [`report`], the counters in words. `main.rs` puts them
//! together.

pub mod agent;
pub mod card;
pub mod clashes;
pub mod config_file;
pub mod keygen;
pub mod lans;
pub mod local_networks;
pub mod probe_card;
pub mod relay_log;
pub mod report;
pub mod status;
