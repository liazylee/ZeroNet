//! A Unix socket for the admin's page, for a proxy such as nginx on the same computer.
//!
//! A port on 127.0.0.1 goes to whoever takes it first. While this server is off, any account
//! could answer there, and through the proxy its page would have our real address, at which
//! browsers keep the admin's key. A socket is a file, so its folder says who can put one there.

use std::{
    fs, io,
    os::unix::{
        fs::{FileTypeExt, MetadataExt, PermissionsExt},
        net::UnixStream,
    },
    path::Path,
};

use tokio::net::UnixListener;

/// Whoever may write into the folder could replace the socket, and its owner always may. So it
/// must be ours, or root's, who can do everything anyway.
pub fn listen(path: &Path) -> Result<UnixListener, String> {
    let describe =
        |error: io::Error| format!("admin_socket: cannot use {}: {error}", path.display());
    let Some(folder) = path.parent() else {
        return Err("admin_socket: this is not the name of a file".into());
    };
    let about = fs::metadata(folder).map_err(describe)?;
    let is_trusted = [0, rustix::process::geteuid().as_raw()].contains(&about.uid());
    if !is_trusted || about.mode() & 0o022 != 0 {
        return Err(format!(
            "admin_socket: others may write into {}, so they could answer there while this server\n\
             is off. Take a folder that only its account can change",
            folder.display()
        ));
    }
    match fs::symlink_metadata(path) {
        Ok(there) if !there.file_type().is_socket() => {
            return Err(format!("admin_socket: {} is another file", path.display()));
        }
        Ok(_) if UnixStream::connect(path).is_ok() => {
            return Err(format!(
                "admin_socket: another program listens at {}",
                path.display()
            ));
        }
        // Left by a server that ended.
        Ok(_) => fs::remove_file(path).map_err(describe)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(describe(error)),
    }
    let listener = UnixListener::bind(path).map_err(describe)?;
    // The proxy has another account. Whoever opens it still has to sign.
    fs::set_permissions(path, PermissionsExt::from_mode(0o666)).map_err(describe)?;
    Ok(listener)
}
