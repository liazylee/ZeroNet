//! The MeshNet control server: the one place that knows who is in the network.
//!
//! Reading order: [`device`], what devices may ask; [`admin`], what the admin may do;
//! [`guard`], which refuses old and repeated requests; [`server`], which joins them to the
//! databases, one for each network; [`connections`], who gets to ask at all; [`folder`], the
//! files on the server; [`relay_pairs`], what the relay needs to know; `page`, the admin's web
//! page, whose files are in `apps/web-admin`; [`seal`], how that page talks to us. `main.rs` holds the commands.
//!
//! The database itself is in `crates/storage`, and what travels between server and device
//! in `crates/control-domain`.

pub mod admin;
pub mod connections;
pub mod device;
pub mod folder;
pub mod guard;
mod page;
pub mod relay_pairs;
pub mod seal;
pub mod server;
