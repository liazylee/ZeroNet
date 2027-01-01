//! Who may use the admin's page, and the invitations that lead to an account. Like the admin
//! token, all of this is in the first network's database only.
//!
//! A key here is good for signing, so whoever can read the database can act for the account. That
//! is the same as with the token's hash.

use std::{fmt, str::FromStr, time::SystemTime};

use meshnet_control_domain::DeviceName;
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::{Actor, Change, Error, Refusal, Store, seconds, text};

/// How long an invitation is good for, in seconds.
pub const INVITATION_LASTS: u64 = 7 * 24 * 3600;

/// What somebody signs with.
pub type Key = [u8; 32];

/// Never used for a second account, so a space can name its owner by it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AccountId(String);

impl AccountId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What somebody has shown when they asked. Between that and the change it may have been replaced,
/// perhaps because it was stolen. So whatever gives a lasting access looks at it once more, in the
/// same step.
#[derive(Clone)]
pub enum Credential {
    /// The hash of the admin token.
    Token(Key),
    Account(AccountId, Key),
}

impl Credential {
    fn is_good(&self, db: &Connection) -> rusqlite::Result<bool> {
        match self {
            Self::Token(key) => {
                let query = "SELECT admin_token_hash = ?1 FROM network";
                db.query_row(query, [key], |row| row.get(0))
            }
            Self::Account(id, key) => {
                let query = "SELECT EXISTS (SELECT 1 FROM account WHERE id = ?1 AND key = ?2)";
                db.query_row(query, params![id.as_str(), key], |row| row.get(0))
            }
        }
    }

    fn check(&self, db: &Connection) -> Result<(), Error> {
        if self.is_good(db)? {
            Ok(())
        } else {
            Err(Refusal::ReplacedMeanwhile.into())
        }
    }

    fn account(&self) -> Option<&AccountId> {
        match self {
            Self::Token(_) => None,
            Self::Account(id, _) => Some(id),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Everything that the admin token can do.
    Admin,
    /// Only the spaces that this account has made.
    User,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(r#"a role is "admin" or "user""#)]
pub struct InvalidRole;

impl Role {
    pub fn name(self) -> &'static str {
        match self {
            Self::Admin => "admin",
            Self::User => "user",
        }
    }
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for Role {
    type Err = InvalidRole;

    fn from_str(text: &str) -> Result<Self, InvalidRole> {
        [Self::Admin, Self::User]
            .into_iter()
            .find(|role| role.name() == text)
            .ok_or(InvalidRole)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub id: AccountId,
    pub name: DeviceName,
    pub role: Role,
    /// Nobody can sign in, until an invitation for a new password was used.
    pub is_locked: bool,
    /// Seconds since 1970.
    pub made_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invitation {
    pub id: u64,
    pub purpose: Purpose,
    /// Seconds since 1970.
    pub expires_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Purpose {
    NewAccount(Role),
    /// For the account with this name.
    NewPassword(DeviceName),
}

impl fmt::Display for Purpose {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NewAccount(role) => write!(f, "for a new account ({role})"),
            Self::NewPassword(name) => write!(f, "for a new password of {name}"),
        }
    }
}

const ACCOUNTS: &str = "SELECT id, name, role, key IS NULL, made_at FROM account";

fn account(row: &Row<'_>) -> rusqlite::Result<Account> {
    Ok(Account {
        id: AccountId(row.get(0)?),
        name: text(row, 1)?,
        role: text(row, 2)?,
        is_locked: row.get(3)?,
        made_at: row.get(4)?,
    })
}

fn account_called(db: &Connection, name: &DeviceName) -> rusqlite::Result<Option<Account>> {
    db.query_row(
        &format!("{ACCOUNTS} WHERE name = ?1"),
        [name.as_str()],
        account,
    )
    .optional()
}

/// Those that have run out are as good as gone.
const INVITATIONS: &str =
    "SELECT invitation.id, invitation.role, account.name, expires_at, invitation.key
     FROM invitation LEFT JOIN account ON account.id = invitation.account
     WHERE expires_at > ?1";

fn invitation(row: &Row<'_>) -> rusqlite::Result<Invitation> {
    let has_account: bool = row.get_ref(1)? == rusqlite::types::ValueRef::Null;
    Ok(Invitation {
        id: row.get(0)?,
        purpose: if has_account {
            Purpose::NewPassword(text(row, 2)?)
        } else {
            Purpose::NewAccount(text(row, 1)?)
        },
        expires_at: row.get(3)?,
    })
}

fn open_invitation(
    db: &Connection,
    id: u64,
    now: SystemTime,
) -> rusqlite::Result<Option<(Invitation, Key)>> {
    // A larger number than the database knows is one that it never gave out.
    let Ok(id) = i64::try_from(id) else {
        return Ok(None);
    };
    db.query_row(
        &format!("{INVITATIONS} AND invitation.id = ?2"),
        params![seconds(now), id],
        |row| Ok((invitation(row)?, row.get(4)?)),
    )
    .optional()
}

impl Store {
    pub fn accounts(&self) -> Result<Vec<Account>, Error> {
        let mut query = self
            .db
            .prepare_cached(&format!("{ACCOUNTS} ORDER BY name"))?;
        let accounts = query.query_map([], account)?;
        Ok(accounts.collect::<Result<_, _>>()?)
    }

    /// `None` if this account is gone.
    pub fn account_name(&self, id: &AccountId) -> Result<Option<DeviceName>, Error> {
        let query = "SELECT name FROM account WHERE id = ?1";
        let name = self.db.query_row(query, [id.as_str()], |row| text(row, 0));
        Ok(name.optional()?)
    }

    /// Whoever signs with this key is this account. `None` if there is no such account, or if it
    /// is locked.
    pub fn account_key(&self, name: &DeviceName) -> Result<Option<(Account, Key)>, Error> {
        let Some(account) = account_called(&self.db, name)? else {
            return Ok(None);
        };
        let key: Option<Key> = self.db.query_row(
            "SELECT key FROM account WHERE id = ?1",
            [account.id.as_str()],
            |row| row.get(0),
        )?;
        Ok(key.map(|key| (account, key)))
    }

    /// Those that can still be used, the oldest first.
    pub fn invitations(&self, now: SystemTime) -> Result<Vec<Invitation>, Error> {
        let mut query = self
            .db
            .prepare_cached(&format!("{INVITATIONS} ORDER BY invitation.id"))?;
        let invitations = query.query_map([seconds(now)], invitation)?;
        Ok(invitations.collect::<Result<_, _>>()?)
    }

    /// Whoever signs with this key has the invitation. `None` if it cannot be used any more.
    pub fn invitation_key(
        &self,
        id: u64,
        now: SystemTime,
    ) -> Result<Option<(Invitation, Key)>, Error> {
        Ok(open_invitation(&self.db, id, now)?)
    }

    /// Nothing is made if what `by` has shown is not good any more.
    pub fn invite(
        &mut self,
        purpose: Purpose,
        key: Key,
        by: &Credential,
        now: SystemTime,
    ) -> Result<Invitation, Error> {
        self.change(now, |tx| {
            by.check(tx)?;
            tx.execute(
                "DELETE FROM invitation WHERE expires_at <= ?1",
                [seconds(now)],
            )?;
            let (role, account) = match &purpose {
                Purpose::NewAccount(role) => (Some(role.name()), None),
                Purpose::NewPassword(name) => {
                    let account = account_called(tx, name)?;
                    let account = account.ok_or_else(|| Refusal::UnknownAccount(name.clone()))?;
                    (None, Some(account.id.0))
                }
            };
            let expires_at = seconds(now) + INVITATION_LASTS;
            let id = tx.query_row(
                "INSERT INTO invitation (key, role, account, made_by, expires_at)
                 VALUES (?1, ?2, ?3, ?4, ?5) RETURNING id",
                params![
                    key,
                    role,
                    account,
                    by.account().map(AccountId::as_str),
                    expires_at
                ],
                |row| row.get(0),
            )?;
            let change = Change {
                actor: Actor::Admin,
                action: "invitation made",
                detail: format!("invitation {id}, {purpose}"),
                for_devices: false,
            };
            let invitation = Invitation {
                id,
                purpose,
                expires_at,
            };
            Ok((invitation, Some(change)))
        })
    }

    pub fn withdraw_invitation(&mut self, id: u64, now: SystemTime) -> Result<(), Error> {
        self.change(now, |tx| {
            let (invitation, _) =
                open_invitation(tx, id, now)?.ok_or(Refusal::UnknownInvitation(id))?;
            tx.execute("DELETE FROM invitation WHERE id = ?1", [id])?;
            let change = Change {
                actor: Actor::Admin,
                action: "invitation withdrawn",
                detail: format!("invitation {id}, {}", invitation.purpose),
                for_devices: false,
            };
            Ok(((), Some(change)))
        })
    }

    /// Uses an invitation up. The caller has made sure that whoever asks has it. `name` is the one
    /// that `key` was made for, so with an invitation for a new password it must be the account's.
    pub fn accept_invitation(
        &mut self,
        id: u64,
        name: &DeviceName,
        key: Key,
        now: SystemTime,
    ) -> Result<Account, Error> {
        self.change(now, |tx| {
            let (invitation, _) =
                open_invitation(tx, id, now)?.ok_or(Refusal::UnknownInvitation(id))?;
            let there = account_called(tx, name)?;
            let (action, detail) = match (invitation.purpose, there) {
                (Purpose::NewAccount(_), Some(_)) => {
                    return Err(Refusal::AccountNameTaken(name.clone()).into());
                }
                (Purpose::NewAccount(role), None) => {
                    tx.execute("DELETE FROM invitation WHERE id = ?1", [id])?;
                    tx.execute(
                        "INSERT INTO account (name, role, key, made_at) VALUES (?1, ?2, ?3, ?4)",
                        params![name.as_str(), role.name(), key, seconds(now)],
                    )?;
                    let detail = format!("{name} ({role}) with invitation {id}");
                    ("account made", detail)
                }
                (Purpose::NewPassword(whose), Some(account)) if whose == *name => {
                    set_key(tx, &account.id, key)?;
                    ("password replaced", format!("{name} with invitation {id}"))
                }
                (Purpose::NewPassword(whose), _) => {
                    return Err(Refusal::InvitationOfAnother(whose).into());
                }
            };
            let account = account_called(tx, name)?.expect("it is there now");
            let change = Change {
                actor: Actor::Account(name.clone()),
                action,
                detail,
                for_devices: false,
            };
            Ok((account, Some(change)))
        })
    }

    /// For somebody who has signed with the key `old`. If a link for a new password was used meanwhile,
    /// that one stays.
    pub fn replace_account_key(
        &mut self,
        account: &Account,
        old: Key,
        new: Key,
        now: SystemTime,
    ) -> Result<(), Error> {
        self.change(now, |tx| {
            Credential::Account(account.id.clone(), old).check(tx)?;
            set_key(tx, &account.id, new)?;
            let change = Change {
                actor: Actor::Account(account.name.clone()),
                action: "password replaced",
                detail: account.name.to_string(),
                for_devices: false,
            };
            Ok(((), Some(change)))
        })
    }

    /// The spaces that it has made stay as they are. From now on only admins may use them.
    pub fn remove_account(&mut self, name: &DeviceName, now: SystemTime) -> Result<(), Error> {
        self.change(now, |tx| {
            let account = account_called(tx, name)?;
            let account = account.ok_or_else(|| Refusal::UnknownAccount(name.clone()))?;
            tx.execute("DELETE FROM account WHERE id = ?1", [account.id.as_str()])?;
            let change = Change {
                actor: Actor::Admin,
                action: "account removed",
                detail: format!("{name} ({})", account.role),
                for_devices: false,
            };
            Ok(((), Some(change)))
        })
    }

    /// The account that has made this space, if one has. It may be gone.
    pub fn owner(&self) -> Result<Option<AccountId>, Error> {
        Ok(self.network::<Option<String>>("owner")?.map(AccountId))
    }
}

/// Links for a new password that are still on their way would undo this one. And whoever knew the old
/// one may have invited somebody with it.
fn set_key(tx: &Connection, account: &AccountId, key: Key) -> Result<(), Error> {
    // That would end nothing, and whoever does this because it was stolen would believe it did.
    if Credential::Account(account.clone(), key).is_good(tx)? {
        return Err(Refusal::SamePassword.into());
    }
    tx.execute(
        "UPDATE account SET key = ?2 WHERE id = ?1",
        params![account.as_str(), key],
    )?;
    tx.execute(
        "DELETE FROM invitation WHERE ?1 IN (account, made_by)",
        [account.as_str()],
    )?;
    Ok(())
}

/// Whoever had the admin token may have made some, so they go with it.
pub(crate) fn withdraw_all(tx: &Connection) -> rusqlite::Result<()> {
    tx.execute("DELETE FROM invitation", [])?;
    Ok(())
}

/// After a backup was put back. A password may have been replaced since, an account removed and an
/// invitation used or withdrawn, and nothing here would tell.
pub(crate) fn lock_all(tx: &Connection) -> rusqlite::Result<()> {
    tx.execute("UPDATE account SET key = NULL", [])?;
    withdraw_all(tx)
}
