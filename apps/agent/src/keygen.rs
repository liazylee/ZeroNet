//! Creates and checks the two secret key files.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

use meshnet_engine::{Config, Identity, PeerId, PrivateKey, PublicKey};

pub const TUNNEL_KEY_FILE: &str = "tunnel.key";
pub const PATH_KEY_FILE: &str = "path.key";

/// Creates both key files in `folder`, which is created if needed. Existing files
/// are never replaced: a lost key cannot be brought back, and every other device
/// would have to be told the new one.
pub fn keygen(folder: &Path) -> Result<(PublicKey, PeerId), String> {
    let (tunnel, path) = (PrivateKey::generate(), Identity::generate());
    create_folder(folder)
        .map_err(|error| format!("cannot create the folder {}: {error}", folder.display()))?;
    let (tunnel_file, path_file) = (folder.join(TUNNEL_KEY_FILE), folder.join(PATH_KEY_FILE));

    write_secret(&tunnel_file, &tunnel.expose_base64())?;
    // PeerId is what prints 32 bytes as the hexadecimal digits this file holds.
    if let Err(error) = write_secret(&path_file, &PeerId(path.to_bytes()).to_string()) {
        // Ours, made a moment ago: half a pair is of no use to anyone.
        let _ = fs::remove_file(&tunnel_file);
        return Err(error);
    }
    Ok((tunnel.public_key(), path.id()))
}

/// The public half of a device, written as another device's config needs it.
pub fn peer_entry(tunnel: PublicKey, path: PeerId) -> String {
    format!("tunnel_key = \"{tunnel}\"\npath_id = \"{path}\"")
}

fn write_secret(path: &Path, secret: &str) -> Result<(), String> {
    let mut file = create_private(path).map_err(|error| match error.kind() {
        io::ErrorKind::AlreadyExists => {
            format!("{} already exists; nothing was changed", path.display())
        }
        _ => format!("cannot create {}: {error}", path.display()),
    })?;
    writeln!(file, "{secret}")
        .and_then(|()| file.sync_all())
        .map_err(|error| {
            let _ = fs::remove_file(path);
            format!("cannot write {}: {error}", path.display())
        })
}

/// Fails if the file exists. It is private from its first moment.
fn create_private(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

fn create_folder(folder: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(folder)
}

/// Key files that other users of this computer may read. Always empty on Windows,
/// where the standard library cannot tell.
pub fn exposed_key_files(config: &Config, base: &Path) -> Vec<PathBuf> {
    let device = config.device();
    exposed([
        base.join(&device.tunnel_key_file),
        base.join(&device.path_key_file),
    ])
}

/// Checks the same permissions before there is a config file.
pub fn exposed(files: [PathBuf; 2]) -> Vec<PathBuf> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        files
            .into_iter()
            .filter(|file| fs::metadata(file).is_ok_and(|m| m.permissions().mode() & 0o077 != 0))
            .collect()
    }
    #[cfg(not(unix))]
    {
        let _ = files;
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn makes_a_usable_pair_once_and_never_overwrites() {
        let folder = std::env::temp_dir().join(format!("ag5-keygen-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        let (tunnel, path) = keygen(&folder.join("new")).unwrap();
        let folder_new = folder.join("new");
        let read = |file| fs::read_to_string(folder_new.join(file)).unwrap();
        let before = (read(TUNNEL_KEY_FILE), read(PATH_KEY_FILE));

        let entry = peer_entry(tunnel, path);
        let config: Config = format!(
            "[device]\nname = \"a\"\nid = 1\naddress = \"10.77.0.2\"\nnetwork = \"10.77.0.0/24\"\n\
             tunnel_key_file = \"{TUNNEL_KEY_FILE}\"\npath_key_file = \"{PATH_KEY_FILE}\"\n\
             [[peers]]\nname = \"b\"\nid = 2\naddress = \"10.77.0.3\"\n{entry}\n"
        )
        .parse()
        .unwrap();
        let keys = config.load_keys(&folder_new).unwrap();
        assert_eq!((keys.tunnel.public_key(), keys.path.id()), (tunnel, path));
        for secret in [&before.0, &before.1] {
            assert!(!entry.contains(secret.trim()));
        }

        // Nothing is touched if either file exists, and no half pair stays behind.
        assert!(keygen(&folder_new).unwrap_err().contains("already exists"));
        assert_eq!((read(TUNNEL_KEY_FILE), read(PATH_KEY_FILE)), before);
        fs::remove_file(folder_new.join(TUNNEL_KEY_FILE)).unwrap();
        assert!(keygen(&folder_new).unwrap_err().contains(PATH_KEY_FILE));
        assert!(!folder_new.join(TUNNEL_KEY_FILE).exists());
        assert_eq!(read(PATH_KEY_FILE), before.1);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file = folder_new.join(PATH_KEY_FILE);
            let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!((mode(&folder_new), mode(&file)), (0o700, 0o600));
            assert_eq!(
                exposed_key_files(&config, &folder_new),
                [""; 0].map(PathBuf::from)
            );
            fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
            assert_eq!(exposed_key_files(&config, &folder_new), [file]);
        }
        fs::remove_dir_all(&folder).unwrap();
    }
}
