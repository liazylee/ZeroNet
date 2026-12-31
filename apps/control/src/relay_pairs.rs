//! Tells the relay which devices may meet there, in a file that it reads again and again.

use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

use tokio::time::timeout;

use crate::server::{COMPLAINTS, Shared};

/// How often to look whether the file still says what it should. Somebody may have deleted it,
/// or it could not be written the last time.
const LOOK_AGAIN: Duration = Duration::from_secs(5);

/// Writes the file now and after each change in any network. Never ends.
pub async fn keep(server: Shared, file: PathBuf) {
    let mut changes = server.changes.subscribe();
    let mut failing = false;
    loop {
        // Before looking, so that a change in the meantime is not missed.
        changes.borrow_and_update();
        let result = match list(&server).await {
            Some(list) if fs::read_to_string(&file).is_ok_and(|there| there == list) => Ok(()),
            Some(list) => write(&file, &list),
            None => Err(io::Error::other("the database has a problem")),
        };
        if let Err(error) = &result
            && !failing
        {
            COMPLAINTS.say(format!(
                "cannot write {}, trying again: {error}. Until then the relay goes on with its old list",
                file.display()
            ));
        }
        failing = result.is_err();
        let _ = timeout(LOOK_AGAIN, changes.changed()).await;
    }
}

/// A device can be in several networks, with the same neighbour.
async fn list(server: &Shared) -> Option<String> {
    let mut pairs = BTreeSet::new();
    for network in server.networks() {
        let of_this = match network.store(|store| store.pairs()).await {
            Ok(of_this) => of_this,
            Err(failure) if failure.is_gone() => continue,
            Err(_) => return None,
        };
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
