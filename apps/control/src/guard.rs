//! Is this request fresh? A signature stays right for ever, so whoever once saw a request
//! could send it again.
//!
//! Each request carries a time and a number used once. We accept only times close to our
//! own, and remember the numbers for exactly as long as their time would be accepted.
//!
//! That works only if our own time never goes back. The clock of a computer does: somebody
//! sets it, or a time server corrects it. Numbers already forgotten would then count as new.
//! So the clock is read once, at the start, and after that only [`Instant`]s are used, which
//! nobody can set. If the clock was wrong at the start, devices are told the time we go by.
//! The same happens after the computer has slept: on Linux an [`Instant`] does not count that
//! time, so ours is behind then. The numbers are remembered longer too, so nothing opens.

use std::{
    collections::HashMap,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use meshnet_control_domain::{Nonce, PeerId, Proof};

/// Accepted times, in milliseconds before and after our own. Narrow, because a device with
/// another time is told ours and can ask again.
pub const BEHIND: u64 = 60_000;
pub const AHEAD: u64 = 10_000;

/// A device asks about three times in this time. One that repeats itself this often is
/// broken, and only makes trouble for itself.
pub const MOST_REQUESTS: usize = 256;

pub struct Guard {
    started: Instant,
    /// What the clock said then, in milliseconds since 1970.
    started_at: u64,
    /// How many requests of one device to remember, before it is told to wait.
    most: usize,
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
    pub fn new(started: Instant, clock: SystemTime, most: usize) -> Self {
        Self {
            started,
            most,
            started_at: milliseconds(clock.duration_since(UNIX_EPOCH).unwrap_or_default()),
            seen: HashMap::new(),
        }
    }

    /// Accepts each request of a registered device once. `is_known` says whether it is one.
    /// For strangers only the time is checked, or anybody could fill our memory.
    ///
    /// So a request that a stranger was refused can work once more, if the device becomes a
    /// member while that time is still accepted. We leave it at that: without encryption,
    /// whoever can record requests can read the answers as well.
    pub fn admit(&mut self, proof: &Proof, is_known: bool, now: Instant) -> Result<(), Stale> {
        let now = self.started_at + milliseconds(now.saturating_duration_since(self.started));
        // The program that ran before us may have accepted anything up to here, and its
        // memory is gone.
        let floor = self.started_at + AHEAD;
        let too_old = now.saturating_sub(BEHIND).max(floor);
        if proof.time <= too_old || proof.time > now + AHEAD {
            return Err(Stale::Clock {
                use_time: now.max(floor + 1),
            });
        }
        if !is_known {
            return Ok(());
        }
        let seen = self.seen.entry(proof.device).or_default();
        seen.retain(|_, time| *time > too_old);
        if seen.contains_key(&proof.nonce) {
            Err(Stale::Repeated)
        } else if seen.len() >= self.most {
            Err(Stale::TooMany)
        } else {
            seen.insert(proof.nonce, proof.time);
            Ok(())
        }
    }
}

fn milliseconds(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use meshnet_control_domain::Identity;

    use super::*;

    /// A guard that started when the clock said `clock`, and a way to name later moments by
    /// what a right clock would show.
    fn started_at(clock: u64) -> (Guard, impl Fn(u64) -> Instant) {
        let started = Instant::now();
        let guard = Guard::new(
            started,
            UNIX_EPOCH + Duration::from_millis(clock),
            MOST_REQUESTS,
        );
        (guard, move |time| {
            started + Duration::from_millis(time - clock)
        })
    }

    /// Long after the start, if that was at 0.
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
        let (mut guard, at) = started_at(0);
        for time in [NOW - BEHIND + 1, NOW, NOW + AHEAD] {
            let request = proof(time);
            assert_eq!(guard.admit(&request, true, at(NOW)), Ok(()));
            // At every later moment it is either remembered or too old.
            for later in (NOW..NOW + 2 * (AHEAD + BEHIND)).step_by(500) {
                assert!(guard.admit(&request, true, at(later)).is_err());
            }
        }
        // Somebody else may draw the same number.
        let mine = proof(NOW + 200_000);
        let theirs = Proof {
            device: Identity::from_bytes([2; 32]).id(),
            ..mine
        };
        assert_eq!(guard.admit(&mine, true, at(mine.time)), Ok(()));
        assert_eq!(guard.admit(&theirs, true, at(mine.time)), Ok(()));
    }

    #[test]
    fn a_wrong_clock_is_told_a_time_that_works() {
        let (mut guard, at) = started_at(NOW);
        // Also in the first seconds, when the right time itself is refused.
        for now in [NOW + 1, NOW + 5_000, NOW + AHEAD + 1, NOW + 500_000] {
            for wrong in [0, now - BEHIND, now + AHEAD + 1, u64::MAX] {
                let Err(Stale::Clock { use_time }) = guard.admit(&proof(wrong), true, at(now))
                else {
                    panic!("{wrong} at {now} was accepted");
                };
                assert_eq!(guard.admit(&proof(use_time), true, at(now)), Ok(()));
            }
        }
    }

    /// The server is stopped and started; its memory is gone.
    #[test]
    fn a_restart_does_not_open_the_door_for_old_requests() {
        let (mut before, at) = started_at(0);
        let requests: Vec<_> = (NOW - BEHIND + 1..=NOW + AHEAD)
            .step_by(1000)
            .chain([NOW + AHEAD])
            .map(proof)
            .collect();
        for request in &requests {
            assert_eq!(before.admit(request, true, at(NOW)), Ok(()));
        }
        let (mut after, at) = started_at(NOW);
        for later in (NOW..NOW + 2 * (AHEAD + BEHIND)).step_by(500) {
            for request in &requests {
                assert!(after.admit(request, true, at(later)).is_err());
            }
        }
    }

    #[test]
    fn memory_is_bounded_and_strangers_take_none() {
        let (mut guard, at) = started_at(0);
        for _ in 0..MOST_REQUESTS {
            assert_eq!(guard.admit(&proof(NOW), true, at(NOW)), Ok(()));
        }
        assert_eq!(guard.admit(&proof(NOW), true, at(NOW)), Err(Stale::TooMany));
        // It passes.
        let later = NOW + BEHIND;
        assert_eq!(guard.admit(&proof(later), true, at(later)), Ok(()));

        let (mut guard, at) = started_at(0);
        for seed in 0..100 {
            let stranger = Proof {
                device: Identity::from_bytes([seed; 32]).id(),
                ..proof(NOW)
            };
            assert_eq!(guard.admit(&stranger, false, at(NOW)), Ok(()));
        }
        assert!(guard.seen.is_empty());
    }
}
