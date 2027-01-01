//! The MeshNet control server: the one place that knows who is in the network.
//!
//! Reading order: [`device`], what devices may ask; [`admin`], what the admin may do; `caller`, who
//! that is, and `accounts`, how others become one; [`guard`], which refuses old and repeated
//! requests; [`server`], which joins them to the databases, one for each network;
//! [`connections`], who gets to ask at all; `socket`, a door for a proxy; [`folder`], the files on
//! the server; [`relay_pairs`], what the relay needs to know; [`stun`], a STUN server with a name;
//! `page`, the admin's web page, whose files are in `apps/web-admin`; [`seal`], how that page talks
//! to us. `main.rs` holds the commands.
//!
//! People call a network a space. Here, in the files and in the interface it is a network.
//!
//! The database itself is in `crates/storage`, and what travels between server and device
//! in `crates/control-domain`.

mod accounts;
pub mod admin;
mod caller;
pub mod connections;
pub mod device;
pub mod folder;
pub mod guard;
mod page;
pub mod relay_pairs;
pub mod seal;
pub mod server;
#[cfg(unix)]
pub mod socket;
pub mod stun;
