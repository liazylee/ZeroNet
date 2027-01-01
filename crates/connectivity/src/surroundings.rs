//! Notices that the computer has come to another network, or has slept. In both cases
//! connections are dead without anybody saying so, and waiting for that to show would take half
//! a minute. No sockets and no clock: whoever asks passes in what the system says.

use std::{
    net::IpAddr,
    time::{Duration, Instant, SystemTime},
};

/// How often to look. Costs microseconds.
pub(crate) const LOOK_EVERY: Duration = Duration::from_secs(1);
/// If the clock on the wall is this far ahead of ours, or we are this late, the computer slept.
const SLEPT: Duration = Duration::from_secs(10);
/// With two equal ways to the internet, the system may name another one at each look. Who was
/// in use for so long has not just been chosen by chance.
const STEADY: Duration = Duration::from_secs(30);
/// For so long we remember which ones it has named.
const MEMORY: Duration = Duration::from_secs(60);

pub(crate) struct Surroundings {
    /// Our addresses on the cards that lead to the internet, and since when. `None` before the
    /// first look.
    outward: Option<(Vec<IpAddr>, Instant)>,
    /// All of them, with the time at which they were last named.
    named: Vec<(IpAddr, Instant)>,
    /// The last look by our clock and by the one on the wall.
    last: (Instant, SystemTime),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct News {
    /// What was known about the network does not count any more.
    pub moved: bool,
    pub slept: bool,
    /// There is a way to the internet that was not there before.
    pub new_way: bool,
}

impl Surroundings {
    pub fn new(now: Instant, on_the_wall: SystemTime) -> Self {
        Self {
            outward: None,
            named: Vec::new(),
            last: (now, on_the_wall),
        }
    }

    pub fn outward(&self) -> &[IpAddr] {
        self.outward.as_ref().map_or(&[], |(outward, _)| outward)
    }

    /// `is_ours` says whether this computer still has an address.
    pub fn look(
        &mut self,
        outward: Vec<IpAddr>,
        is_ours: impl Fn(IpAddr) -> bool,
        now: Instant,
        on_the_wall: SystemTime,
    ) -> News {
        let (last, last_on_the_wall) = self.last;
        self.last = (now, on_the_wall);
        let passed = now.saturating_duration_since(last);
        // Somebody may have set it back.
        let by_the_wall = on_the_wall.duration_since(last_on_the_wall);
        // Our clock stands still during sleep on some systems and goes on on others.
        let slept = by_the_wall.unwrap_or_default() > passed + SLEPT || passed > LOOK_EVERY + SLEPT;

        self.named.retain(|(_, at)| now < *at + MEMORY);
        let was_named = |ip: &IpAddr| self.named.iter().any(|(known, _)| known == ip);
        let all_named = !outward.is_empty() && outward.iter().all(was_named);
        let mut news = News {
            slept,
            ..News::default()
        };
        let mut since = now;
        if let Some((old, old_since)) = &self.outward {
            let is_steady = now >= *old_since + STEADY;
            // Another way in addition is good news, and no reason to doubt the others.
            news.moved = old.is_empty() && !outward.is_empty()
                || old.iter().filter(|ip| !outward.contains(ip)).any(|gone| {
                    let takes_turns = !is_steady && all_named && is_ours(*gone);
                    !takes_turns
                });
            news.new_way = outward.iter().any(|ip| !old.contains(ip));
            if *old == outward {
                since = *old_since;
            }
        }
        for ip in &outward {
            self.named.retain(|(known, _)| known != ip);
            self.named.push((*ip, now));
        }
        self.outward = Some((outward, since));
        news
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Computer {
        surroundings: Surroundings,
        now: Instant,
        wall: SystemTime,
        /// Addresses that its cards have.
        has: Vec<IpAddr>,
    }

    fn ip(last: u8) -> IpAddr {
        [192, 168, 1, last].into()
    }

    impl Computer {
        fn new() -> Self {
            let (now, wall) = (Instant::now(), SystemTime::now());
            Self {
                surroundings: Surroundings::new(now, wall),
                now,
                wall,
                has: vec![ip(1), ip(2)],
            }
        }

        /// A second later, the system says that these lead to the internet.
        fn says(&mut self, outward: &[u8]) -> News {
            self.now += LOOK_EVERY;
            self.wall += LOOK_EVERY;
            let outward = outward.iter().map(|&last| ip(last)).collect();
            let has = self.has.clone();
            let is_ours = |ip| has.contains(&ip);
            self.surroundings
                .look(outward, is_ours, self.now, self.wall)
        }

        fn stays(&mut self, outward: &[u8], seconds: u32) {
            for _ in 0..seconds {
                assert_eq!(self.says(outward), News::default());
            }
        }
    }

    const MOVED: News = News {
        moved: true,
        slept: false,
        new_way: true,
    };

    #[test]
    fn another_address_outwards_is_another_network() {
        let mut computer = Computer::new();
        assert!(!computer.says(&[1]).moved, "nothing was known before");
        computer.stays(&[1], 100);
        // Its cable is out, and it goes on by Wi-Fi.
        assert_eq!(computer.says(&[2]), MOVED);
        computer.stays(&[2], 100);
        // Both have the same addresses as before.
        assert_eq!(computer.says(&[1]), MOVED);
        // Without a network, and with one again.
        assert!(computer.says(&[]).moved);
        computer.stays(&[], 100);
        assert_eq!(computer.says(&[1]), MOVED);
    }

    #[test]
    fn a_way_in_addition_is_news_but_no_other_network() {
        let mut computer = Computer::new();
        computer.says(&[1]);
        let news = computer.says(&[1, 2]);
        assert!(news.new_way && !news.moved);
        computer.stays(&[1, 2], 40);
        // One of two is gone. Whatever used it is dead.
        let news = computer.says(&[2]);
        assert!(news.moved && !news.new_way);
    }

    /// Two equal default routes: for each new socket the system throws dice.
    #[test]
    fn two_ways_that_take_turns_are_not_a_new_network_each_time() {
        let mut computer = Computer::new();
        let mut random: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut moved = 0;
        for _ in 0..3600 {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            // One is asked for the relay and one for the STUN server.
            let [one, other] = [1, 2].map(|bit| 1 + (random & bit != 0) as u8);
            moved += u32::from(computer.says(&[one, other]).moved);
        }
        assert!(moved <= 1, "{moved} times");
        // But if the address is gone, it is.
        computer.says(&[1]);
        computer.has = vec![ip(2)];
        assert!(computer.says(&[2]).moved);
    }

    #[test]
    fn sleep_is_noticed_by_either_clock_and_a_clock_set_back_is_no_sleep() {
        for (ours, wall, slept) in [
            (0, 600, true),   // Ours stood still.
            (600, 600, true), // Both went on, and nobody asked.
            (0, 0, false),
            (3, 3, false), // Only busy.
            (0, 5, false),
        ] {
            let mut computer = Computer::new();
            computer.stays(&[], 1);
            computer.now += Duration::from_secs(ours);
            computer.wall += Duration::from_secs(wall);
            assert_eq!(computer.says(&[]).slept, slept, "{ours} {wall}");
            assert!(!computer.says(&[]).slept, "only once");
        }
        let mut computer = Computer::new();
        computer.wall -= Duration::from_secs(3600);
        assert!(!computer.says(&[]).slept);
    }
}
