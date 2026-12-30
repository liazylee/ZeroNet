//! Notices when the config file changes.

use std::{io, path::PathBuf, time::Duration};

use meshnet_engine::Config;
use tokio::{sync::mpsc, time::sleep};

/// How often to look. Asking again and again works the same on every operating
/// system and with every editor, and reading one small file costs nothing.
pub const LOOK_EVERY: Duration = Duration::from_millis(500);

/// What a changed file says, or why it cannot be used.
pub type Reload = Result<Config, String>;

/// Reports every change of `path` after `current`, the text already in use.
///
/// An editor may still be writing when we look. So a change counts only once two
/// looks in a row saw the same text. If a program pauses longer than that halfway
/// through, the beginning of the file is used until the rest arrives. That can
/// take access away for a moment, but never give any: rules only ever allow.
pub async fn watch(path: PathBuf, current: String, every: Duration, reloads: mpsc::Sender<Reload>) {
    let mut handled = Ok(current);
    let mut previous = handled.clone();
    loop {
        sleep(every).await;
        let seen = tokio::fs::read_to_string(&path)
            .await
            .map_err(|error| describe(&error));
        if seen == previous && seen != handled {
            handled = seen.clone();
            let reload = seen
                .as_deref()
                .map_err(String::clone)
                .and_then(|text| text.parse::<Config>().map_err(|error| error.to_string()));
            if reloads.send(reload).await.is_err() {
                return;
            }
        }
        previous = seen;
    }
}

fn describe(error: &io::Error) -> String {
    format!("cannot read the file: {error}")
}
