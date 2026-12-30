//! Lets the Linux kernel pass packets on between the virtual card and a LAN, and hides the
//! sender behind this computer's own address, so that machines on the LAN can answer.
//!
//! This is not the firewall. The engine has judged every packet before the kernel gets it,
//! and judges every answer. The rules here only limit *where* a forwarded packet can go.
//!
//! - [`ruleset`]: which rules, as text. Pure.
//! - [`foreign`]: other firewalls that would drop our packets, and what to do. Pure.
//! - [`Gateway`]: puts the rules in force, switches forwarding on, and puts everything
//!   back, also what a killed process left behind.
//!
//! Only [`SystemNft`] and the folder in [`Settings::system`] mean Linux. Everything else is
//! tested on any system.

pub mod foreign;
mod gateway;
pub mod ruleset;

pub use foreign::Blocker;
pub use gateway::{Error, Gateway, Nft, Report, Settings, SystemNft};
pub use ruleset::{CardName, Lan, Mesh, UnusualName};
