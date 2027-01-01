//! The spaces that somebody has joined on this computer, and the file with them. It has their
//! keys, and whoever has a key can enter. So only administrators and the system may read it.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

use meshnet_control_domain::{DeviceName, SpaceKey, text};
use serde::{Deserialize, Serialize};

pub(crate) const FILE: &str = "spaces.json";
const UNFINISHED: &str = "spaces.json.new";
/// Another number means that a later program has written it, with another meaning.
const VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Entry {
    #[serde(with = "text")]
    pub(crate) key: SpaceKey,
    /// What this device would like to be called there.
    #[serde(with = "text")]
    pub(crate) name: DeviceName,
    /// What the space is called. Known after the first answer of its server.
    pub(crate) space: Option<String>,
}

impl Entry {
    /// The first 16 digits of the space's public key: enough to tell spaces apart.
    pub(crate) fn id(&self) -> String {
        let mut id = self.key.join.server.to_string();
        id.truncate(16);
        id
    }
}

/// `joining` is there only if `in_use` is: without one in use, a new space is that from the
/// beginning. Both can be the same space, if its server has moved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Spaces {
    version: u32,
    in_use: Option<Entry>,
    joining: Option<Entry>,
    others: Vec<Entry>,
    /// Whether the router is asked to pass on a port. Not in files from before there was this.
    #[serde(default)]
    map_port: bool,
}

impl Default for Spaces {
    fn default() -> Self {
        Self {
            version: VERSION,
            in_use: None,
            joining: None,
            others: Vec::new(),
            map_port: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Missing {
    /// Nothing is in use.
    NoSpace,
    /// This device does not remember it.
    Unknown,
}

impl Spaces {
    pub(crate) fn in_use(&self) -> Option<&Entry> {
        self.in_use.as_ref()
    }

    pub(crate) fn joining(&self) -> Option<&Entry> {
        self.joining.as_ref()
    }

    pub(crate) fn map_port(&self) -> bool {
        self.map_port
    }

    pub(crate) fn set_map_port(&mut self, on: bool) {
        self.map_port = on;
    }

    /// Each space once.
    pub(crate) fn all(&self) -> impl Iterator<Item = &Entry> {
        let in_use = self.in_use.as_ref().map(Entry::id);
        let joining = self.joining.iter();
        let joining = joining.filter(move |entry| Some(entry.id()) != in_use);
        self.in_use.iter().chain(joining).chain(&self.others)
    }

    /// The one in use stays until [`Self::take_over`], unless there is none.
    pub(crate) fn join(&mut self, mut new: Entry) {
        let id = new.id();
        let known = self.all().find(|entry| entry.id() == id);
        new.space = known.and_then(|entry| entry.space.clone());
        self.others.retain(|entry| entry.id() != id);
        match &mut self.in_use {
            // Somebody brings a new key of the same space, or decides to stay.
            Some(current) if current.key.join == new.key.join => {
                *current = new;
                self.put_joining_aside();
            }
            Some(_) => {
                self.put_joining_aside();
                self.others.retain(|entry| entry.id() != id);
                self.joining = Some(new);
            }
            None => self.in_use = Some(new),
        }
    }

    /// Goes back to a space of the list. Whoever names the one in use decides to stay as it is,
    /// also if it is the same space that is joining, by another way.
    pub(crate) fn use_again(&mut self, id: &str) -> Result<(), Missing> {
        let is = |place: &Option<Entry>| place.as_ref().is_some_and(|entry| entry.id() == id);
        if is(&self.in_use) {
            self.put_joining_aside();
        } else if !is(&self.joining) {
            let found = self.others.iter().find(|entry| entry.id() == id).cloned();
            self.join(found.ok_or(Missing::Unknown)?);
        }
        Ok(())
    }

    /// Without an id, the one in use. A space that waits to take its place does so.
    pub(crate) fn leave(&mut self, id: Option<&str>) -> Result<(), Missing> {
        let id = match (id, &self.in_use) {
            (Some(id), _) => id.to_owned(),
            (None, Some(entry)) => entry.id(),
            (None, None) => return Err(Missing::NoSpace),
        };
        if !self.all().any(|entry| entry.id() == id) {
            return Err(Missing::Unknown);
        }
        for place in [&mut self.in_use, &mut self.joining] {
            place.take_if(|entry| entry.id() == id);
        }
        self.others.retain(|entry| entry.id() != id);
        if self.in_use.is_none() {
            self.in_use = self.joining.take();
        }
        Ok(())
    }

    /// The new space has let this device in.
    pub(crate) fn take_over(&mut self) {
        if let Some(new) = self.joining.take() {
            let id = new.id();
            let old = self.in_use.replace(new);
            self.others.extend(old.filter(|old| old.id() != id));
        }
    }

    /// Returns whether that was news.
    pub(crate) fn learn_name(&mut self, id: &str, name: &str) -> bool {
        let mut news = false;
        let places = [&mut self.in_use, &mut self.joining].into_iter().flatten();
        for entry in places.chain(&mut self.others) {
            if entry.id() == id && entry.space.as_deref() != Some(name) {
                entry.space = Some(name.to_owned());
                news = true;
            }
        }
        news
    }

    fn put_joining_aside(&mut self) {
        let in_use = self.in_use.as_ref().map(Entry::id);
        let aside = self.joining.take();
        self.others
            .extend(aside.filter(|entry| Some(entry.id()) != in_use));
    }

    /// `None` if there is no file yet.
    pub(crate) fn read(folder: &Path) -> Result<Option<Self>, String> {
        let file = folder.join(FILE);
        let bytes = match fs::read(&file) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            result => result.map_err(|error| format!("cannot read {}: {error}", file.display()))?,
        };
        // The parser's own words could quote a key.
        let spaces: Self = serde_json::from_slice(&bytes).map_err(|error| {
            format!(
                "{} is damaged at line {}, column {}",
                file.display(),
                error.line(),
                error.column()
            )
        })?;
        if spaces.version != VERSION {
            return Err(format!(
                "{} comes from a later version of MeshNet",
                file.display()
            ));
        }
        Ok(Some(spaces))
    }

    /// All or nothing: whoever reads it, also after a crash, finds the old or the new one.
    pub(crate) fn write(&self, folder: &Path) -> Result<(), String> {
        let file = folder.join(FILE);
        let new = folder.join(UNFINISHED);
        self.replace(folder, &file, &new).map_err(|error| {
            let _ = fs::remove_file(&new);
            format!("cannot write {}: {error}", file.display())
        })
    }

    fn replace(&self, folder: &Path, file: &Path, new: &Path) -> io::Result<()> {
        // Left behind by a crash. Its permissions may not be ours.
        match fs::remove_file(new) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let mut output = create_private(new)?;
        output.write_all(&serde_json::to_vec_pretty(self)?)?;
        output.sync_all()?;
        drop(output);
        fs::rename(new, file)?;
        // Without this, the new name may not survive a power cut.
        #[cfg(unix)]
        File::open(folder)?.sync_all()?;
        #[cfg(not(unix))]
        let _ = folder;
        Ok(())
    }
}

/// What a power cut has left halfway. It has the same secrets as the file, and nobody would ever
/// look at it again.
pub(crate) fn forget_unfinished(folder: &Path) {
    let _ = fs::remove_file(folder.join(UNFINISHED));
}

/// On Windows, the folder decides who may read it.
fn create_private(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

/// Makes the file for an installation from before there was one. Refuses if it is there: what
/// somebody has done since counts more.
pub(crate) fn adopt(folder: &Path, entry: Entry) -> Result<PathBuf, String> {
    let file = folder.join(FILE);
    if fs::symlink_metadata(&file).is_ok() {
        return Err(format!(
            "{} is there already; nothing was changed",
            file.display()
        ));
    }
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder
        .create(folder)
        .map_err(|error| format!("cannot create {}: {error}", folder.display()))?;
    let mut spaces = Spaces::default();
    spaces.join(entry);
    spaces.write(folder)?;
    Ok(file)
}

#[cfg(test)]
pub(crate) mod tests {
    use meshnet_control_domain::{ClientTls, Identity, Join, JoinSecret};

    use super::*;

    pub(crate) fn entry(host: &str) -> Entry {
        let join = Join {
            address: format!("{host}:443"),
            server: Identity::generate().id(),
            tls: ClientTls::PublicCa,
        };
        Entry {
            key: SpaceKey {
                join,
                secret: Some(JoinSecret::generate()),
            },
            name: "desk".parse().unwrap(),
            space: None,
        }
    }

    /// Hosts of the one in use, the one that is joining, and the others.
    fn hosts(spaces: &Spaces) -> (Option<&str>, Option<&str>, Vec<&str>) {
        (
            spaces.in_use().map(|entry| entry.key.join.host()),
            spaces.joining().map(|entry| entry.key.join.host()),
            spaces.others.iter().map(|e| e.key.join.host()).collect(),
        )
    }

    #[test]
    fn a_new_space_waits_until_it_takes_over_and_the_old_one_is_remembered() {
        let (a, b, c) = (entry("a"), entry("b"), entry("c"));
        let mut spaces = Spaces::default();
        spaces.join(a.clone());
        assert_eq!(hosts(&spaces), (Some("a"), None, vec![]));
        spaces.join(b.clone());
        assert_eq!(hosts(&spaces), (Some("a"), Some("b"), vec![]));
        spaces.join(c);
        assert_eq!(hosts(&spaces), (Some("a"), Some("c"), vec!["b"]));
        spaces.take_over();
        assert_eq!(hosts(&spaces), (Some("c"), None, vec!["b", "a"]));
        spaces.use_again(&a.id()).unwrap();
        assert_eq!(hosts(&spaces), (Some("c"), Some("a"), vec!["b"]));
        // Whoever joins the one in use again wants to stay there.
        spaces.use_again(&spaces.in_use().unwrap().id()).unwrap();
        assert_eq!(hosts(&spaces), (Some("c"), None, vec!["b", "a"]));
        assert_eq!(spaces.all().count(), 3);
        assert_eq!(spaces.use_again("0000"), Err(Missing::Unknown));
    }

    #[test]
    fn whoever_waits_takes_the_place_of_the_one_that_is_left() {
        let (a, b, c) = (entry("a"), entry("b"), entry("c"));
        let mut spaces = Spaces::default();
        assert_eq!(spaces.leave(None), Err(Missing::NoSpace));
        for entry in [&c, &a, &b] {
            spaces.join(entry.clone());
        }
        assert_eq!(hosts(&spaces), (Some("c"), Some("b"), vec!["a"]));
        spaces.leave(Some(&a.id())).unwrap();
        assert_eq!(spaces.leave(Some(&a.id())), Err(Missing::Unknown));
        spaces.leave(None).unwrap();
        assert_eq!(hosts(&spaces), (Some("b"), None, vec![]));
        spaces.leave(Some(&b.id())).unwrap();
        assert_eq!(spaces, Spaces::default());
    }

    #[test]
    fn a_new_key_of_the_same_space_replaces_the_old_one() {
        let old = entry("a");
        let mut new = old.clone();
        new.key.secret = Some(JoinSecret::generate());
        let mut spaces = Spaces::default();
        spaces.join(old.clone());
        spaces.learn_name(&old.id(), "home");
        spaces.join(new.clone());
        assert_eq!(hosts(&spaces), (Some("a"), None, vec![]));
        let kept = spaces.in_use().unwrap();
        assert_eq!(kept.key, new.key);
        assert_eq!(kept.space.as_deref(), Some("home"));

        // Its server has moved. The old way is used until the new one works.
        let mut moved = new.clone();
        moved.key.join.address = "b:443".into();
        spaces.join(moved);
        assert_eq!(hosts(&spaces), (Some("a"), Some("b"), vec![]));
        assert_eq!(spaces.all().count(), 1);
        let mut stayed = spaces.clone();
        stayed.use_again(&old.id()).unwrap();
        assert_eq!(hosts(&stayed), (Some("a"), None, vec![]));
        let mut left = spaces.clone();
        left.leave(None).unwrap();
        assert_eq!(left, Spaces::default());
        spaces.take_over();
        assert_eq!(hosts(&spaces), (Some("b"), None, vec![]));
    }

    #[test]
    fn the_file_is_private_whole_and_never_quoted() {
        let folder = std::env::temp_dir().join(format!("st15-spaces-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        assert_eq!(Spaces::read(&folder), Ok(None));
        let entry = entry("mesh.example.org");
        let file = adopt(&folder, entry.clone()).unwrap();
        let mut spaces = Spaces::read(&folder).unwrap().unwrap();
        assert_eq!(spaces.in_use(), Some(&entry));
        let refused = adopt(&folder, entry.clone()).unwrap_err();
        assert!(refused.contains("nothing was changed"), "{refused}");

        // A crash left something half written behind, for everybody to read.
        fs::write(folder.join("spaces.json.new"), "{").unwrap();
        spaces.learn_name(&entry.id(), "home");
        spaces.write(&folder).unwrap();
        assert_eq!(Spaces::read(&folder), Ok(Some(spaces)));
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!((mode(&folder), mode(&file)), (0o700, 0o600));
        }

        // A file from before there was this setting is a whole one.
        let good = fs::read_to_string(&file).unwrap();
        let older = good.replace(",\n  \"map_port\": false", "");
        assert_ne!(older, good);
        fs::write(&file, older).unwrap();
        let mut spaces = Spaces::read(&folder).unwrap().unwrap();
        assert!(spaces.in_use().is_some() && !spaces.map_port());
        spaces.set_map_port(true);
        spaces.write(&folder).unwrap();
        assert_eq!(Spaces::read(&folder), Ok(Some(spaces)));

        let good = fs::read_to_string(&file).unwrap();
        let key = entry.key.to_string();
        assert!(good.contains(&key));
        for bad in [
            good.replace(&key, &format!("{key}x")),
            good.replace("\"version\": 1", "\"version\": 2"),
            good[..good.len() / 2].into(),
        ] {
            fs::write(&file, &bad).unwrap();
            let error = Spaces::read(&folder).unwrap_err();
            let secret = key.split_once('/').unwrap().1;
            assert!(!error.contains(secret), "{error}");
        }
        fs::remove_dir_all(&folder).unwrap();
    }
}
