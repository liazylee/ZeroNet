use crate::{DeviceId, Prefix};
use std::{
    collections::{BTreeMap, HashMap},
    fmt,
    net::Ipv4Addr,
    time::SystemTime,
};

/// The virtual addresses of one network.
///
/// The network and broadcast addresses are never handed out, and the first
/// remaining address is reserved as the gateway. A /31 has no network or
/// broadcast address (RFC 3021), so it holds a gateway and one device.
#[derive(Debug, Clone)]
pub struct Pool {
    prefix: Prefix,
    gateway: Ipv4Addr,
    by_device: HashMap<DeviceId, Ipv4Addr>,
    /// Every address ever handed out. One missing here has never been used.
    by_address: BTreeMap<Ipv4Addr, Slot>,
}

#[derive(Debug, Clone, Copy)]
enum Slot {
    Assigned,
    Quarantined { until: SystemTime },
}

/// A /32 has one address, which the gateway takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolTooSmall(pub Prefix);

/// No address can be handed out right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Exhausted {
    pub pool: Prefix,
    pub assigned: usize,
    pub quarantined: usize,
    /// When the first quarantined address becomes usable.
    pub next_free: Option<SystemTime>,
}

impl Pool {
    pub fn new(prefix: Prefix) -> Result<Self, PoolTooSmall> {
        // For /31 and /32, `hosts` yields every address, not none.
        let mut hosts = prefix.net().hosts();
        match (hosts.next(), hosts.next()) {
            (Some(gateway), Some(_)) => Ok(Self {
                prefix,
                gateway,
                by_device: HashMap::new(),
                by_address: BTreeMap::new(),
            }),
            _ => Err(PoolTooSmall(prefix)),
        }
    }

    /// The pool as it was saved. The caller vouches for the lists: every address lies in
    /// `prefix` and has one owner. An address in both lists counts as assigned.
    pub fn restore(
        prefix: Prefix,
        assigned: impl IntoIterator<Item = (DeviceId, Ipv4Addr)>,
        quarantined: impl IntoIterator<Item = (Ipv4Addr, SystemTime)>,
    ) -> Result<Self, PoolTooSmall> {
        let mut pool = Self::new(prefix)?;
        for (address, until) in quarantined {
            pool.by_address.insert(address, Slot::Quarantined { until });
        }
        for (device, address) in assigned {
            pool.by_device.insert(device, address);
            pool.by_address.insert(address, Slot::Assigned);
        }
        Ok(pool)
    }

    pub fn prefix(&self) -> Prefix {
        self.prefix
    }

    pub fn gateway(&self) -> Ipv4Addr {
        self.gateway
    }

    pub fn address_of(&self, device: DeviceId) -> Option<Ipv4Addr> {
        self.by_device.get(&device).copied()
    }

    /// Gives `device` an address, or returns the one it already has.
    ///
    /// Never-used addresses go first, then the one whose quarantine ended
    /// longest ago, so an address rests as long as possible before reuse.
    pub fn allocate(&mut self, device: DeviceId, now: SystemTime) -> Result<Ipv4Addr, Exhausted> {
        if let Some(address) = self.address_of(device) {
            return Ok(address);
        }
        let never_used = self
            .prefix
            .net()
            .hosts()
            .skip(1) // the gateway
            .find(|address| !self.by_address.contains_key(address));
        let address = match never_used {
            Some(address) => address,
            None => match self.longest_rested() {
                Some((until, address)) if until <= now => address,
                rested => {
                    return Err(Exhausted {
                        pool: self.prefix,
                        assigned: self.by_device.len(),
                        quarantined: self.by_address.len() - self.by_device.len(),
                        next_free: rested.map(|(until, _)| until),
                    });
                }
            },
        };
        self.by_device.insert(device, address);
        self.by_address.insert(address, Slot::Assigned);
        Ok(address)
    }

    /// Takes the device's address back and keeps it unused until `until`.
    /// Returns `None` if the device had no address.
    ///
    /// Choose `until` so that every peer has dropped its old configuration.
    pub fn release(&mut self, device: DeviceId, until: SystemTime) -> Option<Ipv4Addr> {
        let address = self.by_device.remove(&device)?;
        self.by_address.insert(address, Slot::Quarantined { until });
        Some(address)
    }

    fn longest_rested(&self) -> Option<(SystemTime, Ipv4Addr)> {
        self.by_address
            .iter()
            .filter_map(|(&address, slot)| match *slot {
                Slot::Quarantined { until } => Some((until, address)),
                Slot::Assigned => None,
            })
            .min()
    }
}

impl fmt::Display for PoolTooSmall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} has no room for a gateway and a device", self.0)
    }
}

impl fmt::Display for Exhausted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "pool {} is full: {} assigned, {} resting after release",
            self.pool, self.assigned, self.quarantined
        )
    }
}

impl std::error::Error for PoolTooSmall {}
impl std::error::Error for Exhausted {}
