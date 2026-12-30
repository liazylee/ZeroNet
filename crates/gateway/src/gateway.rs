//! Puts the rules in force, switches forwarding on, and puts everything back.
//!
//! Before the first change, how things were is written to a file. Whoever finds that file
//! at the next start knows that the last run was killed, and puts things back first.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Write},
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
    let mut child = Command::new(program)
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

/// Where the kernel's settings are, and where to note how they were.
#[derive(Debug, Clone)]
pub struct Places {
    /// Holds `ip_forward` and `conf/<card>/forwarding`.
    pub settings: PathBuf,
    pub note: PathBuf,
}

impl Places {
    pub fn system() -> Self {
        // Settings belong to a network namespace, while all of them share /run. The name
        // looks like `net:[4026531840]`.
        let namespace = fs::read_link("/proc/self/ns/net").unwrap_or_default();
        let number: String = namespace
            .to_string_lossy()
            .chars()
            .filter(char::is_ascii_digit)
            .collect();
        Self {
            settings: "/proc/sys/net/ipv4".into(),
            // Emptied at every boot, like the settings themselves.
            note: format!("/run/meshnet/forwarding-{number}").into(),
        }
    }
}

/// Forwarding, for the whole computer and per card, before we changed anything.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Before {
    everywhere: bool,
    cards: BTreeMap<CardName, bool>,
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
    places: Places,
    mesh: Mesh,
    /// `None` while nothing is changed.
    before: Option<Before>,
    in_force: Option<String>,
}

impl<N: Nft> Gateway<N> {
    /// Changes nothing, except to undo what a killed process left behind. Returns whether
    /// there was such a thing.
    ///
    /// Create the virtual card first. That fails if another agent is running, which would
    /// lose its rules here.
    pub fn open(nft: N, places: Places, mesh: Mesh) -> Result<(Self, bool), Error> {
        let mut gateway = Self {
            nft,
            places,
            mesh,
            before: None,
            in_force: None,
        };
        let note = match fs::read_to_string(&gateway.places.note) {
            Ok(note) => note,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok((gateway, false)),
            Err(error) => return Err(cannot("read", &gateway.places.note)(error)),
        };
        gateway.before = Some(read_note(&note, gateway.forwards_everywhere()?));
        gateway.withdraw()?;
        Ok((gateway, true))
    }

    /// Forwards to exactly these LANs. Call it again when they change, and from time to
    /// time: it repairs what others changed.
    pub fn publish(&mut self, lans: &[Lan]) -> Result<Report, Error> {
        if lans.is_empty() {
            self.withdraw()?;
            return Ok(Report {
                restored: false,
                blockers: Ok(Vec::new()),
            });
        }
        let seen = self.nft.list().and_then(|listing| {
            foreign::read(&listing, &self.mesh.card).map_err(|e| Error::Nft(e.to_string()))
        });
        let mut restored = false;
        if self.in_force.is_some() && seen.as_ref().is_ok_and(|seen| !seen.own_table) {
            self.in_force = None;
            restored = true;
        }

        let everywhere = self.forwards_everywhere()?;
        let mut before = self.before.clone().unwrap_or_else(|| Before {
            everywhere,
            cards: BTreeMap::new(),
        });
        before.follow(everywhere);
        let used: BTreeSet<_> = lans.iter().map(|lan| &lan.card).collect();
        let used_or_ours = |card: &CardName| used.contains(card) || *card == self.mesh.card;
        // Take away before adding. The rules in force until now still guard these cards.
        for (card, old) in &before.cards {
            if !used_or_ours(card) {
                self.set_forwarding(card, *old)?;
            }
        }
        before.cards.retain(|card, _| used_or_ours(card));
        for card in used.iter().copied().chain([&self.mesh.card]) {
            if !before.cards.contains_key(card) {
                before.cards.insert(card.clone(), self.forwards(card)?);
            }
        }
        if self.before.as_ref() != Some(&before) {
            write_note(&self.places.note, &before)?;
        }
        let cards = &before.cards;
        let guarded: Vec<_> = used.iter().copied().filter(|card| !cards[card]).collect();
        let text = ruleset::render(&self.mesh, lans, &guarded);
        self.before = Some(before);

        // Never forward without the rules.
        if self.in_force.as_ref() != Some(&text) {
            self.nft.apply(&text)?;
            self.in_force = Some(text);
        }
        for card in used.into_iter().chain([&self.mesh.card]) {
            self.set_forwarding(card, true)?;
        }
        Ok(Report {
            restored,
            blockers: seen.map(|seen| seen.blockers),
        })
    }

    /// Puts everything back as it was. Does nothing if nothing was changed.
    pub fn withdraw(&mut self) -> Result<(), Error> {
        let Some(mut before) = self.before.clone() else {
            return Ok(());
        };
        before.follow(self.forwards_everywhere()?);
        for (card, old) in &before.cards {
            self.set_forwarding(card, *old)?;
        }
        self.nft.apply(ruleset::removal())?;
        self.in_force = None;
        fs::remove_file(&self.places.note).map_err(cannot("delete", &self.places.note))?;
        self.before = None;
        Ok(())
    }

    fn forwards_everywhere(&self) -> Result<bool, Error> {
        read_switch(&self.places.settings.join("ip_forward"))
    }

    fn switch(&self, card: &CardName) -> PathBuf {
        let folder = self.places.settings.join("conf").join(card.to_string());
        folder.join("forwarding")
    }

    fn forwards(&self, card: &CardName) -> Result<bool, Error> {
        read_switch(&self.switch(card))
    }

    /// A card that is gone took its setting along.
    fn set_forwarding(&self, card: &CardName, on: bool) -> Result<(), Error> {
        let path = self.switch(card);
        if !path.exists() || read_switch(&path)? == on {
            return Ok(());
        }
        fs::write(&path, if on { "1\n" } else { "0\n" }).map_err(cannot("write", &path))
    }
}

impl<N: Nft> Drop for Gateway<N> {
    fn drop(&mut self) {
        // Whoever wants to know about errors calls `withdraw` first.
        let _ = self.withdraw();
    }
}

impl Before {
    /// Switching forwarding for the whole computer also sets every card. If somebody did
    /// that while we ran, as Docker does, that is how the cards must be left.
    fn follow(&mut self, everywhere: bool) {
        if self.everywhere != everywhere {
            self.everywhere = everywhere;
            self.cards.values_mut().for_each(|old| *old = everywhere);
        }
    }
}

fn read_switch(path: &Path) -> Result<bool, Error> {
    let text = fs::read_to_string(path).map_err(cannot("read", path))?;
    Ok(text.trim() != "0")
}

const EVERYWHERE: &str = "*";

/// One line per setting, `eth0 0`. Written beside the old note and then moved, so that a
/// kill in between leaves a whole one.
fn write_note(path: &Path, before: &Before) -> Result<(), Error> {
    let line = |name: &str, on: bool| format!("{name} {}\n", u8::from(on));
    let mut text = line(EVERYWHERE, before.everywhere);
    for (card, on) in &before.cards {
        text += &line(&card.to_string(), *on);
    }
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder).map_err(cannot("create", folder))?;
    }
    let new = path.with_extension("new");
    fs::write(&new, text).map_err(cannot("write", &new))?;
    fs::rename(&new, path).map_err(cannot("write", path))
}

/// Lines that make no sense are skipped: better to put back the rest than nothing.
fn read_note(text: &str, everywhere_now: bool) -> Before {
    let mut before = Before {
        everywhere: everywhere_now,
        cards: BTreeMap::new(),
    };
    for (name, value) in text.lines().filter_map(|line| line.split_once(' ')) {
        let on = value != "0";
        if name == EVERYWHERE {
            before.everywhere = on;
        } else if let Ok(card) = name.parse() {
            before.cards.insert(card, on);
        }
    }
    before
}

fn cannot(verb: &'static str, path: &Path) -> impl FnOnce(io::Error) -> Error {
    let path = path.to_owned();
    move |error| Error::File { verb, path, error }
}
