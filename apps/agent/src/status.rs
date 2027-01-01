//! Turns what the loop knows into the document that `meshnet status` shows.

use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::Arc,
    time::{Duration, Instant},
};

use meshnet_connectivity::{ConnectError, PathStatus, Reason, RelayProblem, Route};
use meshnet_engine::{Config, Peer, PeerId, PeerStats};
use meshnet_telemetry::{
    self as telemetry, Document, PortMapping, RelayProblemKind as Kind, RelayState, Session,
    Status, Traffic, Version,
};
use tokio::sync::watch;

use crate::{
    agent::usable_route,
    card,
    lans::Found,
    report::{Totals, not_decrypted, refused},
};

/// So the document is at most about this old.
const PUBLISH_EVERY: Duration = Duration::from_secs(1);

/// What the loop itself does not know.
pub struct Sources {
    pub started: Instant,
    pub listening: SocketAddr,
    pub public_address: watch::Receiver<Option<SocketAddr>>,
    pub offered_addresses: watch::Receiver<Vec<SocketAddr>>,
    pub port_mapping: watch::Receiver<Option<PortMapping>>,
    pub networks: watch::Receiver<Found>,
}

/// Publishing means putting the finished text down. Who takes it, and how slowly, does not
/// matter here.
pub struct Publisher {
    sources: Sources,
    latest: watch::Sender<Option<Document>>,
    next: Instant,
    /// Since when each peer has had no session.
    without_session: HashMap<PeerId, Instant>,
    pub(crate) config_refused: bool,
}

/// What the loop knows.
pub(crate) struct Seen<'a> {
    pub config: &'a Config,
    /// `None` if the loop cannot tell.
    pub relay_connected: Option<bool>,
    pub relay_since: Instant,
    pub relay_problem: Option<RelayProblem>,
    pub totals: Totals,
    pub peers: Vec<(&'a Peer, PathStatus, PeerStats)>,
}

impl Publisher {
    pub fn new(sources: Sources) -> (Self, watch::Receiver<Option<Document>>) {
        let (latest, receiver) = watch::channel(None);
        (Self::to(sources, latest), receiver)
    }

    /// Puts its documents where somebody else has put others before.
    pub fn to(sources: Sources, latest: watch::Sender<Option<Document>>) -> Self {
        Self {
            next: sources.started,
            sources,
            latest,
            without_session: HashMap::new(),
            config_refused: false,
        }
    }

    pub(crate) fn is_due(&self, now: Instant) -> bool {
        now >= self.next
    }

    pub(crate) fn publish(&mut self, now: Instant, seen: Seen) {
        self.next = now + PUBLISH_EVERY;
        let status = self.status(now, seen);
        self.latest.send_replace(Some(Arc::from(status.to_json())));
    }

    fn status(&mut self, now: Instant, seen: Seen) -> Status {
        self.without_session
            .retain(|id, _| seen.peers.iter().any(|(peer, ..)| peer.path_id == *id));
        let peers = seen.peers.iter().map(|(config, path, stats)| {
            let session = self.session(now, config.path_id, stats.handshake_age);
            peer(now, config, path, stats, session)
        });
        let peers = peers.collect();

        let sources = &self.sources;
        let public_address = *sources.public_address.borrow();
        let Found { clashes, lans } = sources.networks.borrow().clone();
        let (device, connection) = (seen.config.device(), seen.config.connection());
        let for_seconds = (now - seen.relay_since).as_secs();
        Status {
            version: Version,
            agent: telemetry::Agent {
                release: env!("CARGO_PKG_VERSION").into(),
                uptime_seconds: (now - sources.started).as_secs(),
                config_refused: self.config_refused,
            },
            device: telemetry::Device {
                name: device.name.clone().into(),
                address: device.address,
                network: device.network.to_string().into(),
                card: card::NAME.into(),
                listen: sources.listening,
                stun_server: connection.stun_server,
                public_address,
                offered_addresses: sources.offered_addresses.borrow().clone(),
                port_mapping: sources.port_mapping.borrow().clone(),
            },
            relay: connection.relay.as_ref().map(|relay| telemetry::Relay {
                address: relay.address.clone().into(),
                state: match seen.relay_connected {
                    Some(true) => RelayState::Connected { for_seconds },
                    Some(false) => RelayState::NotConnected {
                        for_seconds,
                        problem: seen.relay_problem.as_ref().map(relay_problem),
                    },
                    None => RelayState::Unknown,
                },
            }),
            peers,
            lans,
            packets: packets(&seen.totals),
            clashes,
        }
    }

    fn session(&mut self, now: Instant, peer: PeerId, age: Option<Duration>) -> Session {
        match age {
            Some(age) => {
                self.without_session.remove(&peer);
                Session::Ready {
                    age_seconds: age.as_secs(),
                }
            }
            None => {
                let since = *self.without_session.entry(peer).or_insert(now);
                Session::Missing {
                    for_seconds: (now - since).as_secs(),
                }
            }
        }
    }
}

fn peer(
    now: Instant,
    config: &Peer,
    path: &PathStatus,
    stats: &PeerStats,
    session: Session,
) -> telemetry::Peer {
    let usable = usable_route(path);
    let round_trip = usable.and(path.rtt);
    let silence = path.last_answer.map(|at| now.saturating_duration_since(at));
    telemetry::Peer {
        name: config.name.clone().into(),
        address: config.address,
        path: usable.map(|route| match route {
            Route::Relay => telemetry::Path::Relay,
            Route::Direct(address) => telemetry::Path::Direct { address },
        }),
        path_reason: match path.reason {
            Reason::Start => "no direct path found so far".into(),
            reason => reason.to_string().into(),
        },
        round_trip_ms: round_trip.map(|time| time.as_micros() as f64 / 1000.0),
        last_answer_seconds: silence.map(|time| time.as_secs()),
        session,
        sent: Traffic {
            packets: stats.tx_packets,
            bytes: stats.tx_bytes,
        },
        received: Traffic {
            packets: stats.rx_packets,
            bytes: stats.rx_bytes,
        },
    }
}

fn relay_problem(problem: &RelayProblem) -> telemetry::RelayProblem {
    use ConnectError as Tls;
    use RelayProblem as P;
    telemetry::RelayProblem {
        kind: match problem {
            P::Unreachable(_) => Kind::Unreachable,
            P::Silent => Kind::Silent,
            P::Tls(Tls::UnknownCertificate | Tls::KeyNotProven | Tls::NotConfirmed(_)) => {
                Kind::NotProven
            }
            P::Tls(Tls::BadHost(_) | Tls::NotTls | Tls::HungUp | Tls::Failed(_)) => Kind::TlsFailed,
            P::NotARelay(_) => Kind::NotARelay,
            P::LoginRefused(_) => Kind::LoginRefused,
        },
        text: problem.to_string().into(),
    }
}

fn packets(totals: &Totals) -> telemetry::Packets {
    let Totals {
        engine,
        path,
        agent,
    } = totals;
    let direction = |direction: &meshnet_engine::Direction| telemetry::Direction {
        passed: direction.passed,
        refused: refused(direction),
    };
    let (outgoing, incoming) = (&engine.outgoing, &engine.incoming);
    telemetry::Packets {
        outgoing: direction(outgoing),
        incoming: direction(incoming),
        dropped: telemetry::Dropped {
            no_path: path.outgoing,
            sending_too_fast: agent.card_queue_full + agent.path_queue_full,
            arriving_too_fast: path.incoming + agent.card_full,
            card_refused: agent.card_refused,
            unknown_address: outgoing.wrong_destination,
            not_for_this_device: incoming.wrong_destination,
            not_decryptable: not_decrypted(&engine.tunnel),
            unreadable: outgoing.unparseable + incoming.unparseable,
            ipv6: outgoing.ipv6 + incoming.ipv6,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Who meets an attacker needs other advice than who made a mistake.
    #[test]
    fn only_a_relay_that_cannot_prove_itself_is_called_not_proven() {
        let kind = |problem| relay_problem(&problem).kind;
        for tls in [ConnectError::UnknownCertificate, ConnectError::KeyNotProven] {
            assert_eq!(kind(RelayProblem::Tls(tls)), Kind::NotProven);
        }
        for tls in [ConnectError::NotTls, ConnectError::HungUp] {
            assert_eq!(kind(RelayProblem::Tls(tls)), Kind::TlsFailed);
        }
        let refused = relay_problem(&RelayProblem::LoginRefused("lab".into()));
        assert_eq!(refused.kind, Kind::LoginRefused);
        assert!(refused.text.to_string().contains("\"lab\""));
    }
}
