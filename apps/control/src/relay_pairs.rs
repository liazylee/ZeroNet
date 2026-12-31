//! Tells the relay which devices may meet there, in a file that it reads again and again.

use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

use tokio::time::sleep;

use crate::server::{COMPLAINTS, Shared};

const TRY_AGAIN: Duration = Duration::from_secs(5);

/// Writes the file now and after each change in any network. Never ends.
pub async fn keep(server: Shared, file: PathBuf) {
    let mut changes = server.changes.subscribe();
    let mut written = None;
    let mut failing = false;
    loop {
        // Before looking, so that a change in the meantime is not missed.
        changes.borrow_and_update();
        let result = match list(&server).await {
            Some(list) if written.as_ref() == Some(&list) => Ok(()),
            Some(list) => write(&file, &list).map(|()| written = Some(list)),
            None => Err(io::Error::other("the database has a problem")),
        };
        match result {
            Ok(()) => {
                failing = false;
                // The server has the other end, and lives as long as this.
                let _ = changes.changed().await;
            }
            Err(error) => {
                if !failing {
                    COMPLAINTS.say(format!(
                        "cannot write {}, trying again: {error}. Until then the relay goes on with \
                         its old list",
                        file.display()
                    ));
                }
                failing = true;
                sleep(TRY_AGAIN).await;
            }
        }
    }
}

/// A device can be in several networks, with the same neighbour.
async fn list(server: &Shared) -> Option<String> {
    let mut pairs = BTreeSet::new();
    for network in server.networks() {
        let of_this = network.store(|store| store.pairs()).await.ok()?;
        pairs.extend(of_this.iter().map(|(a, b)| format!("{a}:{b}\n")));
    }
    Some(pairs.into_iter().collect())
}

/// Whoever reads it sees the old list or the new one, and never a part.
fn write(file: &Path, list: &str) -> io::Result<()> {
    let new = file.with_extension("new");
    fs::write(&new, list)?;
    // The relay has another account. These are public keys, and no secret.
    #[cfg(unix)]
    fs::set_permissions(&new, std::os::unix::fs::PermissionsExt::from_mode(0o644))?;
    fs::rename(&new, file)
}
