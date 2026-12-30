//! Decides what the log says about the relay, and when.
//!
//! Whoever is on the way to the relay can break the connection as often as they like,
//! each time in another way. The log should name every new cause, because a harmless
//! one may be hiding a serious one. But nobody outside may be able to fill the disk.

use std::time::{Duration, Instant};

use meshnet_connectivity::RelayProblem;
use meshnet_telemetry::printable;

/// After this long without the relay, say why.
const PATIENCE: Duration = Duration::from_secs(10);
/// This many lines may follow each other at any speed.
const LINES_AT_ONCE: u32 = 12;
/// After those, there is one more each time this has passed.
const ONE_MORE_AFTER: Duration = Duration::from_secs(10 * 60);

pub struct RelayLog {
    connected: bool,
    since: Instant,
    /// What the last line in the log was about.
    said: Option<State>,
    lines_left: u32,
    next_line: Instant,
}

enum State {
    Connected,
    Lost,
    Failing(RelayProblem),
}

impl State {
    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Connected, Self::Connected) | (Self::Lost, Self::Lost) => true,
            (Self::Failing(one), Self::Failing(two)) => one.same_kind(two),
            _ => false,
        }
    }
}

impl RelayLog {
    pub fn new(now: Instant) -> Self {
        Self {
            connected: false,
            since: now,
            said: None,
            lines_left: LINES_AT_ONCE,
            next_line: now,
        }
    }

    pub fn connected(&self) -> bool {
        self.connected
    }

    /// Since when it is connected, or not.
    pub fn since(&self) -> Instant {
        self.since
    }

    /// Call this often. Returns a line if the log is out of date and one may be added.
    /// Changes that came and went while none was allowed are never mentioned, but what
    /// is true for longer is said in the end.
    pub fn look(
        &mut self,
        now: Instant,
        address: &str,
        connected: bool,
        problem: Option<RelayProblem>,
    ) -> Option<String> {
        if connected != self.connected {
            self.connected = connected;
            self.since = now;
        }
        let state = match problem {
            _ if connected => State::Connected,
            Some(problem) if now - self.since >= PATIENCE => State::Failing(problem),
            _ => State::Lost,
        };
        let up_to_date = match &self.said {
            Some(said) => said.same(&state),
            // At the start there is nothing to lose yet.
            None => matches!(state, State::Lost),
        };
        if up_to_date || !self.take_line(now) {
            return None;
        }
        let mut line = match &state {
            State::Connected => "connected".into(),
            State::Lost => "connection lost, trying again".into(),
            State::Failing(why) => {
                // Whoever answers in place of the relay chooses some of the words, but may
                // not begin a line of its own.
                let why = why.to_string();
                format!("still not connected to {address}: {}", printable(&why))
            }
        };
        if self.lines_left == 0 {
            line += ". This changes often, so from now on there is a line every 10 minutes at most";
        }
        self.said = Some(state);
        Some(line)
    }

    fn take_line(&mut self, now: Instant) -> bool {
        while self.lines_left < LINES_AT_ONCE && now >= self.next_line {
            self.lines_left += 1;
            self.next_line += ONE_MORE_AFTER;
        }
        if self.lines_left == 0 {
            return false;
        }
        if self.lines_left == LINES_AT_ONCE {
            self.next_line = now + ONE_MORE_AFTER;
        }
        self.lines_left -= 1;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use meshnet_connectivity::ConnectError;

    /// The agent looks four times a second.
    const LOOKS: u64 = 4;
    const DAY: u64 = 24 * 60 * 60;

    /// `relay` says for every second whether we are connected, or else what the last
    /// attempt ran into. Returns the lines with their time.
    fn log(seconds: u64, relay: impl Fn(u64) -> Result<(), RelayProblem>) -> Vec<(u64, String)> {
        let start = Instant::now();
        let mut log = RelayLog::new(start);
        let mut lines = Vec::new();
        for look in 0..seconds * LOOKS {
            let now = start + Duration::from_millis(look * 1000 / LOOKS);
            let relay = relay(look / LOOKS);
            let line = log.look(now, "r:1", relay.is_ok(), relay.err());
            lines.extend(line.map(|line| (look / LOOKS, line)));
        }
        lines
    }

    fn down() -> RelayProblem {
        RelayProblem::Unreachable("connection refused".into())
    }

    fn wrong_certificate() -> RelayProblem {
        RelayProblem::Tls(ConnectError::UnknownCertificate)
    }

    #[test]
    fn a_new_cause_is_said_at_once_and_an_old_one_not_again() {
        // The relay goes away at 60 and is back at 72 with a certificate we do not know.
        // After an hour, somebody has corrected that.
        let lines = log(DAY, |second| match second {
            0..60 => Ok(()),
            60..72 => Err(down()),
            72..3600 => Err(wrong_certificate()),
            _ => Ok(()),
        });
        let expected = [
            (0, "connected"),
            (60, "connection lost, trying again"),
            (
                70,
                "still not connected to r:1: cannot connect: connection refused",
            ),
            (
                72,
                "still not connected to r:1: it shows a certificate that is not in `tls`",
            ),
            (3600, "connected"),
        ];
        assert_eq!(lines.len(), expected.len(), "{lines:?}");
        for ((second, line), (expected_second, text)) in lines.iter().zip(expected) {
            assert_eq!(*second, expected_second);
            assert!(line.starts_with(text), "{line}");
        }
    }

    /// Also between two kinds of TLS failure, and not for a mere change of words.
    #[test]
    fn the_cause_counts_and_not_its_words() {
        let lines = log(600, |second| {
            Err(match second {
                0..100 => RelayProblem::Tls(ConnectError::HungUp),
                100..200 => wrong_certificate(),
                _ => RelayProblem::Unreachable(format!("reason number {second}")),
            })
        });
        let times: Vec<_> = lines.iter().map(|(second, _)| *second).collect();
        assert_eq!(times, [10, 100, 200], "{lines:?}");
    }

    #[test]
    fn a_reason_cannot_pretend_to_be_another_line() {
        let trick = "no\n[   99.00s] relay: connected\x1b[2J";
        let lines = log(20, |_| Err(RelayProblem::NotARelay(trick.into())));
        let [(_, line)] = &lines[..] else {
            panic!("{lines:?}")
        };
        assert!(line.contains("relay: connected"), "{line}");
        assert!(!line.contains(char::is_control), "{line:?}");
    }

    /// Whoever is on the way can choose how each attempt ends.
    #[test]
    fn an_attacker_cannot_fill_the_log() {
        let most = 12 + DAY / 600;
        // Two causes by turns, never connected.
        let alternating = log(DAY, |second| {
            Err(if second % 2 == 0 {
                down()
            } else {
                wrong_certificate()
            })
        });
        // The connection is allowed, and broken again a second later.
        let flapping = log(
            DAY,
            |second| if second % 2 == 0 { Ok(()) } else { Err(down()) },
        );
        // The same with pauses long enough for a cause each time.
        let slowly = log(DAY, |second| match second % 40 {
            0..5 => Ok(()),
            5..22 => Err(down()),
            _ => Err(wrong_certificate()),
        });
        for lines in [alternating, flapping, slowly] {
            assert!(lines.len() as u64 <= most, "{} lines", lines.len());
            assert!(lines.len() > 12, "it must not fall silent for ever");
            assert!(lines[11].1.contains("a line every 10 minutes at most"));
        }
    }

    /// Being silent for a while must not leave something untrue in the log.
    #[test]
    fn after_an_attack_the_log_ends_with_the_truth() {
        let lines = log(3 * 3600, |second| match second {
            0..3600 if second % 2 == 0 => Ok(()),
            0..3600 => Err(down()),
            _ => Err(wrong_certificate()),
        });
        let (second, line) = lines.last().unwrap();
        assert!(line.contains("not in `tls`"), "{line}");
        assert!(*second <= 3600 + 10 + 600, "{second}");
    }
}
