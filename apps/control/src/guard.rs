//! Is this request fresh? A signature stays right for ever, so whoever once saw a request
//! could send it again.
//!
//! Each request carries a time and a number used once. We accept only times close to our
//! own, and remember the numbers for exactly as long as their time would be accepted.

use std::collections::HashMap;

use meshnet_control_domain::{Nonce, PeerId, Proof};

/// Accepted times, in milliseconds before and after our own clock. Narrow, because a device
/// with a wrong clock is told the right time and can ask again.
pub const BEHIND: u64 = 60_000;
pub const AHEAD: u64 = 10_000;

/// A device asks about three times in this time. One that repeats itself this often is
/// broken, and only makes trouble for itself.
pub const MOST_REQUESTS: usize = 256;

pub struct Guard {
    /// Nothing from this time or earlier: the program that ran before us may have accepted
    /// it, and its memory is gone.
    floor: u64,
    seen: HashMap<PeerId, HashMap<Nonce, u64>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stale {
    /// Signing again with this time will work.
    Clock {
        use_time: u64,
    },
    Repeated,
    TooMany,
}

impl Guard {
    pub fn new(now: u64) -> Self {
        Self {
            // The program before us accepted times up to this far ahead.
            floor: now + AHEAD,
            seen: HashMap::new(),
        }
    }

    /// Accepts each request once. `is_known` says whether the device is registered. For
    /// strangers only the time is checked, or anybody could fill our memory: they get
    /// nothing that a repetition could be used for.
    pub fn admit(&mut self, proof: &Proof, is_known: bool, now: u64) -> Result<(), Stale> {
        let too_old = now.saturating_sub(BEHIND).max(self.floor);
        if proof.time <= too_old || proof.time > now + AHEAD {
            return Err(Stale::Clock {
                use_time: now.max(self.floor + 1),
            });
        }
        if !is_known {
            return Ok(());
        }
        let seen = self.seen.entry(proof.device).or_default();
        seen.retain(|_, time| *time > too_old);
        if seen.contains_key(&proof.nonce) {
            Err(Stale::Repeated)
        } else if seen.len() >= MOST_REQUESTS {
            Err(Stale::TooMany)
        } else {
            seen.insert(proof.nonce, proof.time);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use meshnet_control_domain::Identity;

    use super::*;

    /// Long after the start.
    const NOW: u64 = 1_000_000;

    fn proof(time: u64) -> Proof {
        Proof {
            device: Identity::from_bytes([1; 32]).id(),
            time,
            nonce: Nonce::random(),
        }
    }

    #[test]
    fn a_request_is_accepted_once_and_never_again() {
        let mut guard = Guard::new(0);
        for time in [NOW - BEHIND + 1, NOW, NOW + AHEAD] {
            let request = proof(time);
            assert_eq!(guard.admit(&request, true, NOW), Ok(()));
            // At every later moment it is either remembered or too old.
            for later in (NOW..NOW + 2 * (AHEAD + BEHIND)).step_by(500) {
                assert!(guard.admit(&request, true, later).is_err());
            }
        }
        // Somebody else may draw the same number.
        let mine = proof(NOW + 200_000);
        let theirs = Proof {
            device: Identity::from_bytes([2; 32]).id(),
            ..mine
        };
        assert_eq!(guard.admit(&mine, true, mine.time), Ok(()));
        assert_eq!(guard.admit(&theirs, true, mine.time), Ok(()));
    }

    #[test]
    fn a_wrong_clock_is_told_a_time_that_works() {
        let mut guard = Guard::new(NOW);
        // Also in the first seconds, when the right time itself is refused.
        for now in [NOW + 1, NOW + 5_000, NOW + AHEAD + 1, NOW + 500_000] {
            for wrong in [0, now - BEHIND, now + AHEAD + 1, u64::MAX] {
                let Err(Stale::Clock { use_time }) = guard.admit(&proof(wrong), true, now) else {
                    panic!("{wrong} at {now} was accepted");
                };
                assert_eq!(guard.admit(&proof(use_time), true, now), Ok(()));
            }
        }
    }

    /// The server is stopped and started; its memory is gone.
    #[test]
    fn a_restart_does_not_open_the_door_for_old_requests() {
        let mut before = Guard::new(0);
        let requests: Vec<_> = (NOW - BEHIND + 1..=NOW + AHEAD)
            .step_by(1000)
            .chain([NOW + AHEAD])
            .map(proof)
            .collect();
        for request in &requests {
            assert_eq!(before.admit(request, true, NOW), Ok(()));
        }
        let mut after = Guard::new(NOW);
        for later in (NOW..NOW + 2 * (AHEAD + BEHIND)).step_by(500) {
            for request in &requests {
                assert!(after.admit(request, true, later).is_err());
            }
        }
    }

    #[test]
    fn memory_is_bounded_and_strangers_take_none() {
        let mut guard = Guard::new(0);
        for _ in 0..MOST_REQUESTS {
            assert_eq!(guard.admit(&proof(NOW), true, NOW), Ok(()));
        }
        assert_eq!(guard.admit(&proof(NOW), true, NOW), Err(Stale::TooMany));
        // It passes.
        let later = NOW + BEHIND;
        assert_eq!(guard.admit(&proof(later), true, later), Ok(()));

        let mut guard = Guard::new(0);
        for seed in 0..100 {
            let stranger = Proof {
                device: Identity::from_bytes([seed; 32]).id(),
                ..proof(NOW)
            };
            assert_eq!(guard.admit(&stranger, false, NOW), Ok(()));
        }
        assert!(guard.seen.is_empty());
    }
}
