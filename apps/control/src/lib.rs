//! The MeshNet control server: the one place that knows who is in the network.
//!
//! Reading order: [`device`], what devices may ask; [`admin`], what the admin may do;
//! [`guard`], which refuses old and repeated requests; [`server`], which joins them to the
//! database; [`connections`], who gets to ask at all; [`folder`], the files on the server. `main.rs` holds the commands.
//!
//! The database itself is in `crates/storage`, and what travels between server and device
//! in `crates/control-domain`.

pub mod admin;
pub mod connections;
pub mod device;
pub mod folder;
pub mod guard;
pub mod server;
