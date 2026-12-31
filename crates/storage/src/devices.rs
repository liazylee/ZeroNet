//! Registering, and the admin's decisions about devices.

use std::{net::Ipv4Addr, time::SystemTime};

use meshnet_control_domain::{
    Admission as Code, DeviceId, DeviceName, DeviceState, Fingerprint, Identity, PeerId, PublicKey,
    Registration, registration::is_usable_tunnel_key,
};
use meshnet_ipam::Pool;
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};

use crate::{
    Actor, Admission, Change, Error, Refusal, Store, access, network, published, seconds, text,
    time,
};

/// Anybody can ask to join, so the waiting list must have an end.
pub const MAX_PENDING: u32 = 100;

/// So many devices can enter within an hour because they have the key. Otherwise somebody with a
/// stolen one could use up all addresses in a night.
pub const MOST_BY_KEY: u32 = 20;
const HOUR: u64 = 3600;

/// What the log says about them. Together with "device approved", these are all who ever became
/// members.
pub(crate) const ENTERED: &str = "device entered with the key";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub id: DeviceId,
    pub name: DeviceName,
    pub path_id: PeerId,
    pub tunnel_key: PublicKey,
    pub state: DeviceState,
    /// The schema makes sure: there is one exactly if the state is "approved".
    pub address: Option<Ipv4Addr>,
    /// Seconds since 1970.
    pub registered_at: u64,
}

/// The columns that [`Device::read`] expects.
pub(crate) const COLUMNS: &str = "id, name, path_id, tunnel_key, state, address, registered_at";

impl Device {
    pub fn fingerprint(&self) -> Fingerprint {
        Fingerprint::of(self.path_id, self.tunnel_key)
    }

    pub(crate) fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        let address: Option<String> = row.get(5)?;
        Ok(Self {
            id: DeviceId(row.get(0)?),
            name: text(row, 1)?,
            path_id: text(row, 2)?,
            tunnel_key: text(row, 3)?,
            state: text(row, 4)?,
            address: address.map(|_| text(row, 5)).transpose()?,
            registered_at: row.get(6)?,
        })
    }

    /// For the audit log: `laptop (device 3)`.
    pub(crate) fn label(&self) -> String {
        format!("{} ({})", self.name, self.id)
    }
}

impl Store {
    /// Lets a device in that shows the space's key, or puts it on the waiting list. The same
    /// device again gets its present state. A device that is not waiting changes nothing by
    /// asking: not its name, which the admin may have corrected, and not its tunnel key, which
    /// the admin may be comparing at this moment.
    ///
    /// The caller has checked that the owner of `path_id` asks for this.
    pub fn register(
        &mut self,
        path_id: PeerId,
        wish: &Registration,
        now: SystemTime,
    ) -> Result<Device, Error> {
        self.change(now, |tx| {
            let known = by_path_id(tx, path_id)?;
            let is_new = known.is_none();
            let device = match known {
                Some(device) if device.tunnel_key != wish.tunnel_key => {
                    return Err(Refusal::OtherTunnelKey.into());
                }
                Some(device) => device,
                None => insert(tx, path_id, wish, now)?,
            };
            // Whoever was rejected or removed needs the admin, whatever they show.
            let key = match device.state {
                DeviceState::Pending => look_at_key(tx, &device, wish.admission.as_ref(), now)?,
                _ => return Ok((device, None)),
            };
            let without_a_place = match key {
                Key::Opens => match enter(tx, &device, now) {
                    Ok(change) => return Ok((by_id(tx, device.id)?, Some(change))),
                    Err(Error::Refused(refusal)) => Some(refusal.to_string()),
                    Err(error) => return Err(error),
                },
                Key::TooMany => Some(format!("{MOST_BY_KEY} others came with it within an hour")),
                Key::None => None,
            };
            if !is_new {
                return Ok((device, None));
            }
            // Only now: strangers who fill the list must not keep out whoever has the key.
            let pending: u32 = tx.query_row(
                "SELECT count(*) FROM device WHERE state = 'pending'",
                [],
                |row| row.get(0),
            )?;
            if pending > MAX_PENDING {
                return Err(Refusal::TooManyPending.into());
            }
            let mut detail = format!("{}, fingerprint {}", device.label(), device.fingerprint());
            if let Some(why) = without_a_place {
                detail += &format!(". It has the key, but {why}");
            }
            let change = Change {
                actor: Actor::Device(device.id),
                action: "asked to join",
                detail,
                // Members do not hear of strangers, or a stranger could wake them all.
                for_devices: false,
            };
            Ok((device, Some(change)))
        })
    }

    /// Makes a device a member and gives it an address. Works from every state, so a
    /// mistake can be corrected. A device that comes back finds no old rules.
    ///
    /// `fingerprint` is what the admin has compared.
    pub fn approve(
        &mut self,
        id: DeviceId,
        fingerprint: Fingerprint,
        now: SystemTime,
    ) -> Result<Device, Error> {
        self.change(now, |tx| {
            let device = by_id(tx, id)?;
            if device.fingerprint() != fingerprint {
                return Err(Refusal::WrongFingerprint(id).into());
            }
            if device.state == DeviceState::Approved {
                return Ok((device, None));
            }
            if let Some(other) = member_where(tx, "name", device.name.as_str())? {
                let name = device.name;
                return Err(Refusal::NameTaken { name, other }.into());
            }
            if let Some(other) = member_where(tx, "tunnel_key", &device.tunnel_key.to_string())? {
                return Err(Refusal::TunnelKeyTaken(other).into());
            }
            let address = free_address(tx, id, now)?;
            make_member(tx, id, address, now)?;
            let device = by_id(tx, id)?;
            let change = Change {
                actor: Actor::Admin,
                action: "device approved",
                detail: format!(
                    "{}, fingerprint {fingerprint}, address {address}",
                    device.label()
                ),
                for_devices: true,
            };
            Ok((device, Some(change)))
        })
    }

    /// Turns away a device that waits.
    pub fn reject(&mut self, id: DeviceId, now: SystemTime) -> Result<Device, Error> {
        self.change(now, |tx| {
            let device = by_id(tx, id)?;
            match device.state {
                DeviceState::Pending => {}
                DeviceState::Rejected => return Ok((device, None)),
                state => {
                    return Err(Refusal::WrongState {
                        device: id,
                        state,
                        advice: "Only a waiting device can be rejected; a member is removed",
                    }
                    .into());
                }
            }
            tx.execute("UPDATE device SET state = 'rejected' WHERE id = ?1", [id.0])?;
            let device = by_id(tx, id)?;
            let change = Change {
                actor: Actor::Admin,
                action: "device rejected",
                detail: device.label(),
                for_devices: false,
            };
            Ok((device, Some(change)))
        })
    }

    /// Ends a membership, with every rule about the device and every network behind it. Its
    /// address rests until no snapshot that mentions it can be in use any more.
    pub fn remove(&mut self, id: DeviceId, now: SystemTime) -> Result<Device, Error> {
        self.change(now, |tx| {
            let device = by_id(tx, id)?;
            let address = match (device.state, device.address) {
                (DeviceState::Approved, Some(address)) => address,
                (DeviceState::Removed, _) => return Ok((device, Vec::new())),
                (state, _) => {
                    return Err(Refusal::WrongState {
                        device: id,
                        state,
                        advice: "Only a member can be removed; a waiting device is rejected",
                    }
                    .into());
                }
            };
            let mut changes = published::delete_all_of(tx, id)?;
            let rules = tx.execute("DELETE FROM rule WHERE ?1 IN (source, destination)", [id.0])?;
            tx.execute(
                "UPDATE device SET state = 'removed', address = NULL WHERE id = ?1",
                [id.0],
            )?;
            tx.execute(
                // One second more, because `now` was rounded down.
                "INSERT INTO resting_address (address, free_at)
                 SELECT ?1, 1 + max(?2 + lease_seconds, older_leases_end) FROM network",
                params![address.to_string(), seconds(now)],
            )?;
            changes.push(Change {
                actor: Actor::Admin,
                action: "device removed",
                detail: format!("{}, address {address}, rules: {rules}", device.label()),
                for_devices: true,
            });
            Ok((by_id(tx, id)?, changes))
        })
    }

    pub fn rename(
        &mut self,
        id: DeviceId,
        name: &DeviceName,
        now: SystemTime,
    ) -> Result<Device, Error> {
        self.change(now, |tx| {
            let device = by_id(tx, id)?;
            if device.name == *name {
                return Ok((device, None));
            }
            let is_member = device.state == DeviceState::Approved;
            if is_member && let Some(other) = member_where(tx, "name", name.as_str())? {
                let name = name.clone();
                return Err(Refusal::NameTaken { name, other }.into());
            }
            tx.execute(
                "UPDATE device SET name = ?2 WHERE id = ?1",
                params![id.0, name.as_str()],
            )?;
            let change = Change {
                actor: Actor::Admin,
                action: "device renamed",
                detail: format!("{} is now {name}", device.label()),
                for_devices: is_member,
            };
            Ok((by_id(tx, id)?, Some(change)))
        })
    }

    /// All devices, or those in one state, in the order in which they registered.
    pub fn devices(&self, state: Option<DeviceState>) -> Result<Vec<Device>, Error> {
        let mut query = self.db.prepare_cached(&format!(
            "SELECT {COLUMNS} FROM device WHERE ?1 IS NULL OR state = ?1 ORDER BY id"
        ))?;
        let devices = query.query_map([state.map(DeviceState::name)], Device::read)?;
        Ok(devices.collect::<Result<_, _>>()?)
    }

    pub fn is_registered(&self, path_id: PeerId) -> Result<bool, Error> {
        Ok(by_path_id(&self.db, path_id)?.is_some())
    }
}

pub(crate) fn by_id(db: &Connection, id: DeviceId) -> Result<Device, Error> {
    // Ids come from outside, and the largest ones do not even fit in the database.
    let id_there = i64::try_from(id.0).map_err(|_| Refusal::UnknownDevice(id))?;
    db.prepare_cached(&format!("SELECT {COLUMNS} FROM device WHERE id = ?1"))?
        .query_row([id_there], Device::read)
        .optional()?
        .ok_or(Refusal::UnknownDevice(id).into())
}

pub(crate) fn by_path_id(db: &Connection, path_id: PeerId) -> rusqlite::Result<Option<Device>> {
    db.prepare_cached(&format!("SELECT {COLUMNS} FROM device WHERE path_id = ?1"))?
        .query_row([path_id.to_string()], Device::read)
        .optional()
}

fn member_where(db: &Connection, column: &str, value: &str) -> rusqlite::Result<Option<DeviceId>> {
    db.query_row(
        &format!("SELECT id FROM device WHERE state = 'approved' AND {column} = ?1"),
        [value],
        |row| row.get(0).map(DeviceId),
    )
    .optional()
}

fn insert(
    tx: &Connection,
    path_id: PeerId,
    wish: &Registration,
    now: SystemTime,
) -> Result<Device, Error> {
    if !is_usable_tunnel_key(&wish.tunnel_key) {
        return Err(Refusal::UnusableTunnelKey.into());
    }
    tx.execute(
        "INSERT INTO device (name, path_id, tunnel_key, state, registered_at)
         VALUES (?1, ?2, ?3, 'pending', ?4)",
        params![
            wish.name.as_str(),
            path_id.to_string(),
            wish.tunnel_key.to_string(),
            seconds(now)
        ],
    )?;
    Ok(by_path_id(tx, path_id)?.expect("just written"))
}

/// What the key is good for that a device has shown.
enum Key {
    /// There is none, or it is a wrong one, or this space does not go by it.
    None,
    Opens,
    TooMany,
}

fn look_at_key(
    tx: &Connection,
    device: &Device,
    shown: Option<&Code>,
    now: SystemTime,
) -> rusqlite::Result<Key> {
    let Some(code) = shown else {
        return Ok(Key::None);
    };
    let server = network(tx, "server_secret").map(Identity::from_bytes)?;
    let fits =
        access::join_secret(tx)?.admits(code, server.id(), device.path_id, device.tunnel_key);
    if !fits || access::read(tx)?.admission != Admission::Key {
        return Ok(Key::None);
    }
    // If somebody has set the clock back, later ones count too: then the admin decides.
    let lately: u32 = tx.query_row(
        "SELECT count(*) FROM device WHERE entered_by_key_at > ?1",
        [seconds(now).saturating_sub(HOUR)],
        |row| row.get(0),
    )?;
    Ok(if lately < MOST_BY_KEY {
        Key::Opens
    } else {
        Key::TooMany
    })
}

/// Makes a waiting device a member because it has the key. Refused if there is no place for it.
fn enter(tx: &Transaction<'_>, device: &Device, now: SystemTime) -> Result<Change, Error> {
    let id = device.id;
    if let Some(other) = member_where(tx, "tunnel_key", &device.tunnel_key.to_string())? {
        return Err(Refusal::TunnelKeyTaken(other).into());
    }
    let address = free_address(tx, id, now)?;
    let name = free_name(tx, &device.name)?;
    tx.execute(
        "UPDATE device SET name = ?2, entered_by_key_at = ?3 WHERE id = ?1",
        params![id.0, name.as_str(), seconds(now)],
    )?;
    make_member(tx, id, address, now)?;
    let device = by_id(tx, id)?;
    Ok(Change {
        actor: Actor::Device(id),
        action: ENTERED,
        detail: format!(
            "{}, fingerprint {}, address {address}",
            device.label(),
            device.fingerprint()
        ),
        for_devices: true,
    })
}

/// `laptop`, or if a member is called that, `laptop-2`, `laptop-3` and so on.
fn free_name(tx: &Connection, wish: &DeviceName) -> rusqlite::Result<DeviceName> {
    let mut name = wish.clone();
    let mut number = 1;
    while member_where(tx, "name", name.as_str())?.is_some() {
        number += 1;
        let end = format!("-{number}");
        // Names are ASCII, so every place is one between two characters.
        let kept = wish.as_str().len().min(DeviceName::LONGEST - end.len());
        name = format!("{}{end}", &wish.as_str()[..kept])
            .parse()
            .expect("the same letters, and a digit at the end");
    }
    Ok(name)
}

/// Trusts nobody about `address`: if it still rests, its row stays, and the schema refuses.
fn make_member(
    tx: &Connection,
    id: DeviceId,
    address: Ipv4Addr,
    now: SystemTime,
) -> rusqlite::Result<()> {
    let address = address.to_string();
    tx.execute(
        "DELETE FROM resting_address WHERE address = ?1 AND free_at <= ?2",
        params![address, seconds(now)],
    )?;
    tx.execute(
        "UPDATE device SET state = 'approved', address = ?2 WHERE id = ?1",
        params![id.0, address],
    )?;
    Ok(())
}

/// Lets [`Pool`] choose. It has no memory here, so it gets everything it must know.
fn free_address(tx: &Transaction<'_>, id: DeviceId, now: SystemTime) -> Result<Ipv4Addr, Error> {
    let prefix = tx.query_row("SELECT prefix FROM network", [], |row| text(row, 0))?;
    let assigned = tx
        .prepare("SELECT id, address FROM device WHERE state = 'approved'")?
        .query_map([], |row| Ok((DeviceId(row.get(0)?), text(row, 1)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    let resting = tx
        .prepare("SELECT address, free_at FROM resting_address")?
        .query_map([], |row| Ok((text(row, 0)?, time(row.get(1)?))))?
        .collect::<Result<Vec<_>, _>>()?;
    Pool::restore(prefix, assigned, resting)
        .expect("`create` accepts no prefix without room")
        .allocate(id, now)
        .map_err(|full| Refusal::NoAddress(full).into())
}

#[cfg(test)]
mod tests {
    use rusqlite::ErrorCode;

    use super::*;
    use crate::schema;

    /// The pool never chooses such an address. This is for the day when it has a mistake.
    #[test]
    fn an_address_that_rests_is_refused_whoever_chose_it() {
        let mut db = Connection::open_in_memory().unwrap();
        schema::migrate(&mut db, schema::MIGRATIONS, |_| Ok(())).unwrap();
        db.execute_batch(&format!(
            "INSERT INTO device (id, name, path_id, tunnel_key, state, registered_at)
             VALUES (1, 'a', '{}', '{}', 'pending', 0);
             INSERT INTO resting_address VALUES ('10.77.0.2', 100);",
            "0".repeat(64),
            "0".repeat(44)
        ))
        .unwrap();
        let address = Ipv4Addr::new(10, 77, 0, 2);
        let give = |now| make_member(&db, DeviceId(1), address, time(now));
        let error = give(99).unwrap_err();
        assert_eq!(
            error.sqlite_error_code(),
            Some(ErrorCode::ConstraintViolation),
            "{error}"
        );
        give(100).unwrap();
        let given = member_where(&db, "address", "10.77.0.2").unwrap();
        assert_eq!(given, Some(DeviceId(1)));
    }
}
