//! What the admin chooses for each space: who may enter, and what members may do with each
//! other without a rule. And the secret in the space's key. `control.toml` knows nothing of it.

use std::{fmt, str::FromStr, time::SystemTime};

use meshnet_control_domain::{JoinSecret, Ports, Service};
use rusqlite::{Connection, params};

use crate::{Actor, Change, Error, Store, network, text};

/// Closed, unless the admin says otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Access {
    pub admission: Admission,
    pub members_may: MembersMay,
}

/// What it takes to become a member.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Admission {
    /// The space's key is enough.
    Key,
    /// The admin decides about each device.
    #[default]
    Approval,
}

/// What every member may do with every other one. It becomes rules when a snapshot is made. Not
/// any list of services: each of these is one sentence on the admin's page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MembersMay {
    #[default]
    Nothing,
    Ping,
    Everything,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(r#"admission is "key" or "approval""#)]
pub struct InvalidAdmission;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(r#"members_may is [], ["ping"] or ["ping", "tcp", "udp"]"#)]
pub struct InvalidMembersMay;

impl Admission {
    pub fn name(self) -> &'static str {
        match self {
            Self::Key => "key",
            Self::Approval => "approval",
        }
    }
}

impl fmt::Display for Admission {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for Admission {
    type Err = InvalidAdmission;

    fn from_str(text: &str) -> Result<Self, InvalidAdmission> {
        [Self::Key, Self::Approval]
            .into_iter()
            .find(|admission| admission.name() == text)
            .ok_or(InvalidAdmission)
    }
}

impl MembersMay {
    const ALL: [Self; 3] = [Self::Nothing, Self::Ping, Self::Everything];

    /// Always in this order.
    pub fn services(self) -> &'static [Service] {
        const EVERYTHING: &[Service] = &[
            Service::Ping,
            Service::Tcp(Ports::Any),
            Service::Udp(Ports::Any),
        ];
        match self {
            Self::Nothing => &[],
            Self::Ping => &EVERYTHING[..1],
            Self::Everything => EVERYTHING,
        }
    }

    pub fn from_services(services: &[impl AsRef<str>]) -> Result<Self, InvalidMembersMay> {
        let same = |choice: &Self| {
            let names = choice.services().iter().map(Service::to_string);
            names.eq(services.iter().map(AsRef::as_ref))
        };
        Self::ALL.into_iter().find(same).ok_or(InvalidMembersMay)
    }
}

/// As the database keeps it: `ping,tcp,udp`.
impl fmt::Display for MembersMay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let services: Vec<_> = self.services().iter().map(Service::to_string).collect();
        f.write_str(&services.join(","))
    }
}

impl FromStr for MembersMay {
    type Err = InvalidMembersMay;

    fn from_str(text: &str) -> Result<Self, InvalidMembersMay> {
        let services: Vec<_> = text.split(',').filter(|name| !name.is_empty()).collect();
        Self::from_services(&services)
    }
}

impl Store {
    /// What is `None` stays. Says nothing about devices that are members already.
    pub fn set_access(
        &mut self,
        admission: Option<Admission>,
        members_may: Option<MembersMay>,
        now: SystemTime,
    ) -> Result<(), Error> {
        self.change(now, |tx| {
            let old = read(tx)?;
            let new = Access {
                admission: admission.unwrap_or(old.admission),
                members_may: members_may.unwrap_or(old.members_may),
            };
            if new == old {
                return Ok(((), None));
            }
            tx.execute(
                "UPDATE network SET admission = ?1, members_may = ?2",
                params![new.admission.name(), new.members_may.to_string()],
            )?;
            let change = Change {
                actor: Actor::Admin,
                action: "access changed",
                detail: describe(new),
                // Who may enter is nothing that a member could notice.
                for_devices: new.members_may != old.members_may,
            };
            Ok(((), Some(change)))
        })
    }

    /// The secret in the space's key.
    pub fn join_secret(&self) -> Result<JoinSecret, Error> {
        Ok(join_secret(&self.db)?)
    }

    /// The old key only lets devices ask from now on. Members keep their place.
    pub fn replace_join_secret(&mut self, new: JoinSecret, now: SystemTime) -> Result<(), Error> {
        self.change(now, |tx| {
            set_secret(tx, new)?;
            let change = Change {
                actor: Actor::Admin,
                action: "key replaced",
                detail: String::new(),
                for_devices: false,
            };
            Ok(((), Some(change)))
        })
    }
}

/// For the audit log.
pub(crate) fn describe(access: Access) -> String {
    let may = match access.members_may {
        MembersMay::Nothing => "nothing".into(),
        some => some.to_string(),
    };
    format!(
        "admission by {}, members may do with each other: {may}",
        access.admission
    )
}

pub(crate) fn read(db: &Connection) -> rusqlite::Result<Access> {
    db.query_row("SELECT admission, members_may FROM network", [], |row| {
        Ok(Access {
            admission: text(row, 0)?,
            members_may: text(row, 1)?,
        })
    })
}

pub(crate) fn join_secret(db: &Connection) -> rusqlite::Result<JoinSecret> {
    network(db, "join_secret").map(JoinSecret::from_bytes)
}

pub(crate) fn set_secret(db: &Connection, secret: JoinSecret) -> rusqlite::Result<()> {
    db.execute("UPDATE network SET join_secret = ?1", [secret.expose()])?;
    Ok(())
}

/// A database from before there were keys gets one that nobody has seen.
pub(crate) fn complete(db: &Connection) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE network SET join_secret = ?1 WHERE join_secret IS NULL",
        [JoinSecret::generate().expose()],
    )?;
    Ok(())
}
