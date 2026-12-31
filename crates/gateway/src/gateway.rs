//! Puts the rules in force, switches forwarding on, and puts everything back.
//!
//! How things were before is noted where the change is made: every network card has a
//! number, `tag`, that the kernel keeps for whoever needs one and does not use itself. So
//! the note cannot outlive the card, or be taken for a note about another one. Whoever
//! finds such a note at the start knows that the last run was killed, and puts things back.
//! Only the note for all cards together can come from elsewhere, see [`Gateway::withdraw`].
//!
//! ```text
//! publish:   note --> rules --> forwarding on
//! withdraw:  forwarding as before --> rules away --> note away
//! ```
//!
//! After a kill at any point, what is still there is enough to finish the second line.
//!
//! Somebody else may use such a number. Then nothing of ours is changed, and if it happens
//! while we run, everything is put back: without a note, the next kill would leave a mess.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use thiserror::Error;

use crate::{
    foreign::{self, Blocker},
    ruleset::{self, CardName, Lan, Mesh},
};

#[derive(Debug, Error)]
pub enum Error {
    #[error("the program nft is missing. Install it, for example with: sudo apt install nftables")]
    NftMissing,
    #[error("nft failed: {0}")]
    Nft(String),
    #[error("cannot {verb} {path}: {error}", path = path.display())]
    File {
        verb: &'static str,
        path: PathBuf,
        error: io::Error,
    },
    #[error(
        "{path} is {number}. MeshNet needs this place to note how forwarding was, but another program uses it. If that is not so, write 0 there",
        path = path.display()
    )]
    TagInUse { path: PathBuf, number: i32 },
}

/// The program that talks to the kernel's packet filter.
pub trait Nft {
    /// Puts all of `text` in force, or nothing.
    fn apply(&mut self, text: &str) -> Result<(), Error>;
    /// All rules of this computer, as JSON.
    fn list(&mut self) -> Result<String, Error>;
}

/// The real one.
#[derive(Debug, Clone, Copy)]
pub struct SystemNft;

impl Nft for SystemNft {
    fn apply(&mut self, text: &str) -> Result<(), Error> {
        run_nft(&["-f", "-"], text).map(drop)
    }

    fn list(&mut self) -> Result<String, Error> {
        // `--terse` leaves out the contents of sets, which can be huge.
        run_nft(&["--json", "--terse", "list", "ruleset"], "")
    }
}

fn run_nft(arguments: &[&str], input: &str) -> Result<String, Error> {
    // By full path: a service may be started with a PATH that lacks these.
    let program = ["/usr/sbin/nft", "/sbin/nft", "/usr/bin/nft"]
        .into_iter()
        .find(|path| Path::new(path).exists())
        .ok_or(Error::NftMissing)?;
    let failed = |error: io::Error| Error::Nft(error.to_string());
    let mut command = Command::new(program);
    // Ctrl-C reaches every program of the terminal's process group. It is meant for the
    // agent, which needs nft to clean up.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = command
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(failed)?;
    let mut stdin = child.stdin.take().expect("it is piped");
    // If nft gave up early, its own message says why.
    let _ = stdin.write_all(input.as_bytes());
    drop(stdin);
    let output = child.wait_with_output().map_err(failed)?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        let message = String::from_utf8_lossy(&output.stderr);
        Err(Error::Nft(message.trim().to_owned()))
    }
}

/// The kernel's settings for IPv4: `ip_forward`, and for each card `conf/<card>/forwarding`
/// and `conf/<card>/tag`.
#[derive(Debug, Clone)]
pub struct Settings(pub PathBuf);

impl Settings {
    pub fn system() -> Self {
        Self("/proc/sys/net/ipv4".into())
    }
}

/// The settings for all cards together. They exist as long as the computer runs, so their
/// tag says that our rules may be there, even if every card is gone.
const ALL_CARDS: &str = "all";

/// "MNG" and room for two answers.
const MARK: i32 = 0x4D4E_4700;

/// Forwarding before we changed it: of one card, and of the whole computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Before {
    card: bool,
    everywhere: bool,
}

impl Before {
    fn to_tag(self) -> i32 {
        MARK | i32::from(self.card) | i32::from(self.everywhere) << 1
    }

    /// `None` if we have not written this.
    fn from_tag(tag: i32) -> Option<Self> {
        is_ours(tag).then_some(Self {
            card: tag & 1 != 0,
            everywhere: tag & 2 != 0,
        })
    }

    /// Switching forwarding for the whole computer also sets every card. If somebody did
    /// that while we ran, as Docker does, that is how the card must be left.
    fn followed(self, everywhere: bool) -> Self {
        if self.everywhere == everywhere {
            self
        } else {
            Self {
                card: everywhere,
                everywhere,
            }
        }
    }
}

/// A card that this process has changed.
#[derive(Debug)]
struct Changed {
    before: Before,
    /// Its `tag`, opened when we changed it. The number in it may be somebody else's by now,
    /// but it says whether this is still the same card: once that is gone, the kernel
    /// answers with an error, even if another card has got its name.
    tag: File,
}

impl Changed {
    fn is_there(&mut self) -> bool {
        let mut text = String::new();
        let read = self.tag.rewind();
        read.and_then(|()| self.tag.read_to_string(&mut text))
            .is_ok_and(|_| text.trim().parse::<i32>().is_ok())
    }
}

/// What [`Gateway::publish`] found besides doing its work.
#[derive(Debug)]
pub struct Report {
    /// Somebody had removed our rules. They are back.
    pub restored: bool,
    /// Firewalls that drop our packets, if the list could be read.
    pub blockers: Result<Vec<Blocker>, Error>,
}

/// Forwards between the mesh and some LANs until it is dropped.
#[derive(Debug)]
pub struct Gateway<N: Nft> {
    nft: N,
    settings: Settings,
    mesh: Mesh,
    /// The rules as we last sent them.
    in_force: Option<String>,
    /// The notes are for the next process. This one remembers.
    changed: BTreeMap<CardName, Changed>,
}

impl<N: Nft> Gateway<N> {
    /// Changes nothing, except to undo what a killed process left behind. Returns whether
    /// there was such a thing.
    ///
    /// Two of these at once would undo each other's work. The caller prevents that by
    /// owning the virtual card for as long as this exists: the kernel gives a card to one
    /// process at a time, and takes it back when that process dies.
    pub fn open(nft: N, settings: Settings, mesh: Mesh) -> Result<(Self, bool), Error> {
        let mut gateway = Self {
            nft,
            settings,
            mesh,
            in_force: None,
            changed: BTreeMap::new(),
        };
        let leftovers = gateway.withdraw()?;
        Ok((gateway, leftovers))
    }

    /// Forwards to exactly these LANs. Call it again when they change, and from time to
    /// time: it repairs what others changed.
    ///
    /// After [`Error::TagInUse`], nothing is changed and nothing is forwarded. Nor is it if the
    /// rules cannot be sent and the old ones may be gone.
    pub fn publish(&mut self, lans: &[Lan]) -> Result<Report, Error> {
        if lans.is_empty() {
            self.withdraw()?;
            return Ok(Report {
                restored: false,
                blockers: Ok(Vec::new()),
            });
        }
        let lan_cards: BTreeSet<_> = lans.iter().map(|lan| &lan.card).collect();
        let mesh_card = self.mesh.card.clone();
        let used: BTreeSet<_> = lan_cards.iter().copied().chain([&mesh_card]).collect();
        if let Err(error) = self.check_tags(&used) {
            self.withdraw()?;
            return Err(error);
        }

        let seen = self.look();
        let mut restored = false;
        if self.in_force.is_some() && seen.as_ref().is_ok_and(|seen| !seen.own_table) {
            self.in_force = None;
            restored = true;
        }

        let everywhere = self.forwards_everywhere()?;
        let mut noted = self.all_changed()?;
        // Take away before adding. The rules in force until now still guard these cards.
        for (card, before) in &noted {
            if !used.contains(card) {
                self.set_forwarding(card, before.followed(everywhere).card)?;
                self.clear_tag(&card.to_string())?;
                self.changed.remove(card);
            }
        }
        // Also those of a killed process that nobody could look for so far.
        let may_be_there = match &seen {
            Ok(seen) => seen.own_table,
            Err(_) => self.in_force.is_some() || self.tag(ALL_CARDS)? == MARK | 1,
        };
        self.set_tag(ALL_CARDS, MARK | i32::from(may_be_there))?;
        let mut guarded = Vec::new();
        for card in &used {
            // A card that was pulled out and put back is another one, as it comes.
            let before = match noted.remove(card) {
                Some(before) => before.followed(everywhere),
                None => Before {
                    card: self.forwards(card)?,
                    everywhere,
                },
            };
            self.set_tag(&card.to_string(), before.to_tag())?;
            let path = self.path(&card.to_string(), "tag");
            let tag = File::open(&path).map_err(cannot("read", &path))?;
            self.changed
                .insert((*card).clone(), Changed { before, tag });
            if !before.card && lan_cards.contains(card) {
                guarded.push(*card);
            }
        }

        // Never forward without the rules. If nobody can tell whether they are still there,
        // they are sent again: an nft without JSON cannot list them.
        let text = ruleset::render(&self.mesh, lans, &guarded);
        if seen.is_err() || self.in_force.as_ref() != Some(&text) {
            if let Err(error) = self.nft.apply(&text) {
                if !seen.is_ok_and(|seen| seen.own_table) {
                    // What fails here fails again at the next look, or at the end.
                    let _ = self.withdraw();
                }
                return Err(error);
            }
            self.in_force = Some(text);
            self.set_tag(ALL_CARDS, MARK | 1)?;
        }
        for card in used {
            self.set_forwarding(card, true)?;
        }
        Ok(Report {
            restored,
            blockers: seen.map(|seen| seen.blockers),
        })
    }

    /// Puts everything back as it was. Returns whether there was anything to put back.
    pub fn withdraw(&mut self) -> Result<bool, Error> {
        let state = match self.tag(ALL_CARDS) {
            // A system without these settings, so nobody changed them.
            Err(Error::File { error, .. }) if is_gone(&error) => return Ok(false),
            state => state?,
        };
        // Any trace of ours will do. Somebody may have overwritten one of them.
        let changed = self.all_changed()?;
        let mut put_back = true;
        if changed.is_empty() && self.in_force.is_none() {
            if !is_ours(state) {
                return Ok(false);
            }
            // Only the tag for all cards. A new network namespace begins with a copy of what
            // the first one has there, so it may be about a gateway in that one. Whether
            // there is anything of ours here, only the rules can tell.
            put_back = match self.look().map(|seen| seen.own_table) {
                Ok(false) => {
                    self.clear_tag(ALL_CARDS)?;
                    return Ok(false);
                }
                // The tag stays for a start that can look.
                Err(Error::NftMissing) => return Ok(false),
                found => found.is_ok(),
            };
        }
        let everywhere = self.forwards_everywhere()?;
        for (card, before) in &changed {
            self.set_forwarding(card, before.followed(everywhere).card)?;
        }
        let removed = self.nft.apply(ruleset::removal());
        // These notes have done their work. The one for all cards stays until the rules are
        // certainly gone.
        for card in changed.keys() {
            self.clear_tag(&card.to_string())?;
        }
        self.changed.clear();
        // If they never were in force, that may be because nft is missing or does not work.
        // Then there is nothing to remove either.
        if state != MARK || self.in_force.is_some() {
            removed?;
        }
        self.in_force = None;
        self.clear_tag(ALL_CARDS)?;
        Ok(put_back)
    }

    fn look(&mut self) -> Result<foreign::Seen, Error> {
        let listing = self.nft.list()?;
        foreign::read(&listing, &self.mesh.card).map_err(|error| Error::Nft(error.to_string()))
    }

    /// Whether every place for a note is free, or has one of ours.
    fn check_tags(&self, cards: &BTreeSet<&CardName>) -> Result<(), Error> {
        let cards = cards.iter().map(|card| card.to_string());
        for card in cards.chain([ALL_CARDS.to_owned()]) {
            let number = self.tag(&card)?;
            if number != 0 && !is_ours(number) {
                let path = self.path(&card, "tag");
                return Err(Error::TagInUse { path, number });
            }
        }
        Ok(())
    }

    /// Every card that we have changed and that is still there.
    fn all_changed(&mut self) -> Result<BTreeMap<CardName, Before>, Error> {
        let mut all = self.noted()?;
        self.changed.retain(|_, changed| changed.is_there());
        let remembered = self.changed.iter();
        all.extend(remembered.map(|(card, changed)| (card.clone(), changed.before)));
        Ok(all)
    }

    /// Every card with a note of ours.
    fn noted(&self) -> Result<BTreeMap<CardName, Before>, Error> {
        let folder = self.settings.0.join("conf");
        let mut noted = BTreeMap::new();
        for entry in fs::read_dir(&folder).map_err(cannot("read", &folder))? {
            let name = entry.map_err(cannot("read", &folder))?.file_name();
            let Some(name) = name.to_str().filter(|name| *name != ALL_CARDS) else {
                continue;
            };
            let Ok(card) = name.parse() else { continue };
            // It may be gone by now, and took its note along.
            if let Some(before) = self.tag(name).ok().and_then(Before::from_tag) {
                noted.insert(card, before);
            }
        }
        Ok(noted)
    }

    fn path(&self, card: &str, setting: &str) -> PathBuf {
        self.settings.0.join("conf").join(card).join(setting)
    }

    fn tag(&self, card: &str) -> Result<i32, Error> {
        read_number(&self.path(card, "tag"))
    }

    /// Only after [`Self::check_tags`].
    fn set_tag(&self, card: &str, new: i32) -> Result<(), Error> {
        if self.tag(card)? == new {
            return Ok(());
        }
        write_number(&self.path(card, "tag"), new)
    }

    /// Leaves the number of somebody else alone.
    fn clear_tag(&self, card: &str) -> Result<(), Error> {
        match self.tag(card) {
            Ok(number) if is_ours(number) => write_number(&self.path(card, "tag"), 0),
            Err(Error::File { error, .. }) if is_gone(&error) => Ok(()),
            other => other.map(drop),
        }
    }

    fn forwards_everywhere(&self) -> Result<bool, Error> {
        Ok(read_number(&self.settings.0.join("ip_forward"))? != 0)
    }

    fn forwards(&self, card: &CardName) -> Result<bool, Error> {
        Ok(read_number(&self.path(&card.to_string(), "forwarding"))? != 0)
    }

    /// A card that is gone took its setting along.
    fn set_forwarding(&self, card: &CardName, on: bool) -> Result<(), Error> {
        let path = self.path(&card.to_string(), "forwarding");
        match read_number(&path) {
            Ok(number) if (number != 0) == on => Ok(()),
            Ok(_) => write_number(&path, on.into()),
            Err(Error::File { error, .. }) if is_gone(&error) => Ok(()),
            Err(error) => Err(error),
        }
    }
}

impl<N: Nft> Drop for Gateway<N> {
    fn drop(&mut self) {
        // Whoever wants to know about errors calls `withdraw` first.
        let _ = self.withdraw();
    }
}

fn is_ours(tag: i32) -> bool {
    tag & !3 == MARK
}

fn is_gone(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::NotFound
}

fn read_number(path: &Path) -> Result<i32, Error> {
    let text = fs::read_to_string(path).map_err(cannot("read", path))?;
    let number = text.trim().parse();
    number.map_err(|error| cannot("read", path)(io::Error::other(error)))
}

fn write_number(path: &Path, number: i32) -> Result<(), Error> {
    fs::write(path, format!("{number}\n")).map_err(cannot("write", path))
}

fn cannot(verb: &'static str, path: &Path) -> impl FnOnce(io::Error) -> Error {
    let path = path.to_owned();
    move |error| Error::File { verb, path, error }
}
