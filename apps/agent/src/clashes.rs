//! Notices when another network of this computer uses addresses of the virtual one. We only
//! warn: which of the two matters more is not for a program to decide.

use std::{io, time::Duration};

use meshnet_engine::Prefix;
use meshnet_ipam::{self as ipam, Claim, DeviceId, NetworkId, User};
use meshnet_telemetry::{Clash, Overlap, Text};
use tokio::{sync::watch, task::spawn_blocking, time::sleep};

use crate::local_networks::LocalNetwork;

/// Laptops change networks while we run.
pub const LOOK_EVERY: Duration = Duration::from_secs(30);

/// The clashes at the last look. `None` if the routing table could not be read.
pub type Clashes = Option<Vec<Clash>>;

type Look = io::Result<Vec<LocalNetwork>>;

/// Remembers what it has said, so that every clash is reported once, not at every look.
pub struct Watch {
    ours: Prefix,
    known: Vec<Clash>,
    readable: bool,
    latest: watch::Sender<Clashes>,
}

impl Watch {
    /// `ours` is the virtual network.
    pub fn new(ours: Prefix) -> (Self, watch::Receiver<Clashes>) {
        let (latest, receiver) = watch::channel(None);
        let watch = Self {
            ours,
            known: Vec::new(),
            readable: true,
            latest,
        };
        (watch, receiver)
    }

    /// Takes the result of one look and returns lines for people: what is new, what is over.
    pub fn compare(&mut self, look: Look) -> Vec<String> {
        let mut lines = Vec::new();
        let was_readable = std::mem::replace(&mut self.readable, look.is_ok());
        match look {
            Ok(networks) => {
                let now = find(self.ours, &networks);
                for clash in now.iter().filter(|clash| !self.known.contains(clash)) {
                    let advice = clash.advice();
                    lines.push(format!("address clash: {clash}. What to do: {advice}"));
                }
                for clash in self.known.iter().filter(|clash| !now.contains(clash)) {
                    lines.push(format!("address clash with {} is over", clash.network));
                }
                self.known.clone_from(&now);
                self.latest.send_replace(Some(now));
            }
            Err(error) => {
                if was_readable {
                    lines.push(format!(
                        "cannot read this computer's routes, so a clash with another network \
                         would go unnoticed: {error}"
                    ));
                }
                self.latest.send_replace(None);
            }
        }
        lines
    }

    /// Looks again and again.
    pub async fn run(
        mut self,
        look: impl Fn() -> Look + Clone + Send + 'static,
        every: Duration,
        say: impl Fn(String),
    ) {
        loop {
            sleep(every).await;
            // The system answers in under a millisecond, unless it has very many routes.
            let networks = spawn_blocking(look.clone()).await;
            let networks = networks.unwrap_or_else(|error| Err(io::Error::other(error)));
            self.compare(networks).into_iter().for_each(&say);
        }
    }
}

fn find(ours: Prefix, others: &[LocalNetwork]) -> Vec<Clash> {
    // One virtual network and one computer, so the numbers do not matter.
    let ours = Claim {
        prefix: ours,
        user: User::VirtualPool(NetworkId(0)),
    };
    let clash = |other: &LocalNetwork| {
        let theirs = Claim {
            prefix: other.prefix,
            user: User::LocalLan(DeviceId(0)),
        };
        let conflict = ipam::conflicts(&ours, &[theirs]).pop()?;
        Some(Clash {
            network: other.prefix.to_string().into(),
            interface: other.interface.clone().map(Text::from),
            overlap: match conflict.overlap {
                ipam::Overlap::Same => Overlap::Same,
                ipam::Overlap::CandidateInsideExisting => Overlap::AroundOurs,
                ipam::Overlap::CandidateCoversExisting => Overlap::InsideOurs,
            },
        })
    };
    others.iter().filter_map(clash).collect()
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use tokio::{sync::mpsc, time::timeout};

    use super::*;

    fn network(prefix: &str, interface: &str) -> LocalNetwork {
        LocalNetwork {
            prefix: prefix.parse().unwrap(),
            interface: Some(interface.into()),
            attached: true,
        }
    }

    fn watch() -> (Watch, watch::Receiver<Clashes>) {
        Watch::new("10.77.0.0/24".parse().unwrap())
    }

    #[test]
    fn only_overlapping_networks_clash_and_the_smaller_one_wins() {
        let (mut watch, latest) = watch();
        let lines = watch.compare(Ok(vec![
            network("10.0.0.0/8", "vpn0"),
            network("10.76.0.0/16", "other"),
            network("10.77.0.0/24", "wifi"),
            network("10.77.0.64/26", "eth0"),
            network("192.168.1.0/24", "home"),
        ]));
        let clashes = latest.borrow().clone().unwrap();
        let seen: Vec<_> = clashes
            .iter()
            .map(|c| (c.network.to_string(), c.overlap, c.harms_us()))
            .collect();
        assert_eq!(
            seen,
            [
                ("10.0.0.0/8".into(), Overlap::AroundOurs, false),
                ("10.77.0.0/24".into(), Overlap::Same, true),
                ("10.77.0.64/26".into(), Overlap::InsideOurs, true),
            ]
        );
        assert_eq!(lines.len(), 3);
        assert!(lines[1].starts_with("address clash: 10.77.0.0/24 on card wifi has the same"));
    }

    #[test]
    fn a_clash_is_reported_once_and_so_is_its_end() {
        let (mut watch, latest) = watch();
        let clash = || Ok(vec![network("10.77.0.0/24", "wifi")]);
        let failure = || Err(io::Error::other("busy"));
        assert_eq!(watch.compare(Ok(Vec::new())), [""; 0]);
        assert_eq!(latest.borrow().as_deref(), Some(&[][..]));
        assert_eq!(watch.compare(clash()).len(), 1);
        assert_eq!(watch.compare(clash()), [""; 0]);

        // Not knowing is not the same as "no clash".
        assert!(watch.compare(failure())[0].ends_with("unnoticed: busy"));
        assert_eq!(watch.compare(failure()), [""; 0]);
        assert_eq!(*latest.borrow(), None);
        assert_eq!(watch.compare(clash()), [""; 0]);

        assert_eq!(
            watch.compare(Ok(Vec::new())),
            ["address clash with 10.77.0.0/24 is over"]
        );
        assert_eq!(watch.compare(Ok(Vec::new())), [""; 0]);
    }

    #[tokio::test]
    async fn a_network_that_appears_later_is_noticed() {
        let networks = Arc::new(Mutex::new(Vec::new()));
        let (watch, latest) = watch();
        let look = {
            let networks = Arc::clone(&networks);
            move || Ok(networks.lock().unwrap().clone())
        };
        let (say, mut lines) = mpsc::unbounded_channel();
        let every = Duration::from_millis(5);
        let running = tokio::spawn(watch.run(look, every, move |line| drop(say.send(line))));

        networks.lock().unwrap().push(network("10.77.0.0/16", "x"));
        let line = timeout(Duration::from_secs(10), lines.recv()).await;
        assert!(line.unwrap().unwrap().contains("10.77.0.0/16 on card x"));
        assert_eq!(latest.borrow().as_ref().unwrap().len(), 1);
        running.abort();
    }
}
