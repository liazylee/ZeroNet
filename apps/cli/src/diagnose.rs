//! What the facts in the document mean: what was looked at, what was seen, what to do.

use meshnet_telemetry::{Location, Path, Peer, Relay, RelayState, Session, Status};

use crate::view::duration;

/// How long things may take after a start before their absence means something.
const STARTING: u64 = 15;
/// An idle session ends by itself after three minutes, and the agent makes a new one within
/// one more.
const SESSION_GAP: u64 = 75;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Good,
    /// Worth knowing, but MeshNet does what it should.
    Note,
    Problem,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub level: Level,
    pub about: String,
    pub seen: String,
    /// What to do.
    pub advice: Option<String>,
}

/// Whether anything answers at the relay's address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    Answers,
    Silent,
}

fn good(about: impl ToString, seen: impl Into<String>) -> Finding {
    Finding {
        level: Level::Good,
        about: about.to_string(),
        seen: seen.into(),
        advice: None,
    }
}

fn note(about: impl ToString, seen: impl Into<String>, advice: &str) -> Finding {
    Finding {
        level: Level::Note,
        advice: Some(advice.into()),
        ..good(about, seen)
    }
}

fn problem(about: impl ToString, seen: impl Into<String>, advice: &str) -> Finding {
    Finding {
        level: Level::Problem,
        ..note(about, seen, advice)
    }
}

pub fn not_running(place: &Location) -> Finding {
    let seen = format!("not running: nobody answers at {place}");
    let start = if cfg!(windows) {
        "start it in a terminal opened with \"Run as administrator\": meshnet-agent run <config>"
    } else {
        "start it: sudo meshnet-agent run <config>"
    };
    let advice = format!(
        "{start}. If it runs already, its log says why it does not answer, or it was started \
         with another --socket"
    );
    problem("agent", seen, &advice)
}

/// `reach` helps to explain a missing connection to the relay.
pub fn findings(status: &Status, reach: Option<Reach>) -> Vec<Finding> {
    let mut all = agent(status);
    all.extend(addresses(status));
    all.push(relay(status.relay.as_ref(), reach));
    all.extend(stun(status));
    if status.peers.is_empty() {
        let advice = "add a [[peers]] entry to the config for each other device";
        all.push(note("peers", "there are none in the config", advice));
    }
    all.extend(status.peers.iter().map(|one| peer(one, status)));
    all.extend(rules(status));
    all.extend(losses(status));
    all
}

fn agent(status: &Status) -> Vec<Finding> {
    let agent = &status.agent;
    let uptime = duration(agent.uptime_seconds);
    let mut all = vec![good("agent", format!("running for {uptime}"))];
    let (theirs, ours) = (agent.release.to_string(), env!("CARGO_PKG_VERSION"));
    if theirs != ours {
        all.push(note(
            "release",
            format!("the agent is release {theirs}, this program is {ours}"),
            "restart the agent if you have just installed a new one",
        ));
    }
    if agent.config_refused {
        all.push(problem(
            "config",
            "the file was changed, but the agent cannot use it. The old one stays in force",
            "run meshnet-agent check <config>, which names the mistake. If it finds none, the \
             change needs a restart of the agent",
        ));
    }
    all
}

fn addresses(status: &Status) -> Vec<Finding> {
    let about = "addresses";
    let network = &status.device.network;
    match status.clashes.as_deref() {
        None => vec![note(
            about,
            format!("not known whether another network uses {network} too"),
            "the agent's log says why it cannot read this computer's routes",
        )],
        Some([]) => vec![good(about, format!("no other network here uses {network}"))],
        Some(clashes) => clashes
            .iter()
            .map(|clash| {
                let judge = if clash.harms_us() { problem } else { note };
                judge(about, clash.to_string(), clash.advice())
            })
            .collect(),
    }
}

fn relay(relay: Option<&Relay>, reach: Option<Reach>) -> Finding {
    let about = "relay";
    let Some(relay) = relay else {
        return note(
            about,
            "none is configured",
            "nothing, if every peer is reached directly. Otherwise set up a relay",
        );
    };
    let address = &relay.address;
    match relay.state {
        RelayState::Connected { for_seconds } => {
            let time = duration(for_seconds);
            good(about, format!("connected to {address} for {time}"))
        }
        RelayState::Unknown => note(
            about,
            "not known whether it is connected, because there are no peers",
            "add a peer",
        ),
        RelayState::NotConnected { for_seconds } if for_seconds < STARTING => note(
            about,
            format!("not connected to {address} yet"),
            "wait a few seconds and ask again",
        ),
        RelayState::NotConnected { for_seconds } => {
            let time = duration(for_seconds);
            let seen = format!("not connected to {address} for {time}");
            match reach {
                Some(Reach::Answers) => problem(
                    about,
                    format!("{seen}, although something answers there"),
                    "compare the relay settings in this device's config with those of the \
                     relay, and check that the relay allows this device's path_id",
                ),
                Some(Reach::Silent) => problem(
                    about,
                    format!("{seen}, and nothing answers there"),
                    "check that this computer has internet, that the relay is running, and \
                     that the relay's firewall lets this TCP port in",
                ),
                None => problem(about, seen, "check the relay and its firewall"),
            }
        }
    }
}

fn stun(status: &Status) -> Option<Finding> {
    let server = status.device.stun_server?;
    let about = "outside";
    Some(match status.device.public_address {
        Some(address) => good(about, format!("the internet sees this device as {address}")),
        None if status.agent.uptime_seconds < STARTING => return None,
        None => note(
            about,
            format!("the STUN server {server} has not answered"),
            "check the server, and that UDP may leave this network. Until then peers may be \
             reached only over the relay",
        ),
    })
}

fn peer(peer: &Peer, status: &Status) -> Finding {
    let name = &peer.name;
    let relay_down = status
        .relay
        .as_ref()
        .is_some_and(|relay| matches!(relay.state, RelayState::NotConnected { .. }));
    if !peer.is_answering() {
        let seen = match (peer.last_answer_seconds, peer.session) {
            (Some(age), _) => format!("last answered {} ago", duration(age)),
            // A peer has no session from the moment it is added.
            (None, Session::Missing { for_seconds }) if for_seconds < STARTING => {
                let advice = "wait a few seconds and ask again";
                return note(name, "has not answered yet", advice);
            }
            (None, _) => "has never answered".into(),
        };
        let advice = if relay_down {
            "the relay comes first: without it, only a direct path is left"
        } else if peer.last_answer_seconds.is_some() {
            "look at that computer: is it on, does it have internet, does its agent run? \
             There, too, meshnet diagnose helps"
        } else {
            "check that the agent runs there, that each config has the other's tunnel_key and \
             path_id, and that the relay allows this pair"
        };
        return problem(name, seen, advice);
    }
    match (peer.path, peer.session) {
        (None, _) => note(
            name,
            "the path was lost a moment ago; the agent is looking for another",
            "wait a few seconds and ask again",
        ),
        (_, Session::Missing { for_seconds }) if for_seconds < SESSION_GAP => note(
            name,
            "answers; the encrypted session is being set up",
            "wait a few seconds and ask again",
        ),
        (_, Session::Missing { for_seconds }) => problem(
            name,
            format!(
                "answers, but there has been no encrypted session for {}",
                duration(for_seconds)
            ),
            "check that the clocks of both computers are right, then restart both agents",
        ),
        (Some(path), Session::Ready { .. }) => {
            let time = peer.round_trip_ms.unwrap_or_default();
            good(
                name,
                match path {
                    Path::Direct { .. } => format!("reached directly in {time:.1} ms"),
                    Path::Relay => format!(
                        "reached over the relay in {time:.1} ms ({})",
                        peer.path_reason
                    ),
                },
            )
        }
    }
}

fn rules(status: &Status) -> Vec<Finding> {
    let about = "rules";
    let (outgoing, incoming) = (&status.packets.outgoing, &status.packets.incoming);
    let mut all = Vec::new();
    if incoming.refused > 0 {
        all.push(note(
            about,
            format!(
                "{} from peers refused by this device",
                packets(incoming.refused)
            ),
            "nothing, if somebody tried what is not allowed. If it should be, add a rule to \
             the config of this device",
        ));
    }
    if outgoing.refused > 0 {
        all.push(note(
            about,
            format!(
                "{} to peers refused by this device",
                packets(outgoing.refused)
            ),
            "nothing, unless a program here should reach a peer and cannot. Then add a rule to \
             the config of both devices",
        ));
    }
    if all.is_empty() {
        all.push(good(about, "no packet was refused by this device"));
    }
    all
}

fn losses(status: &Status) -> Vec<Finding> {
    let dropped = &status.packets.dropped;
    let network = &status.device.network;
    let kinds = [
        (
            dropped.no_path,
            "lost, because there was no path or it was full".into(),
            "nothing, if a path has just changed. If the number keeps growing, look at the peers \
             and the relay",
        ),
        (
            dropped.sending_too_fast + dropped.arriving_too_fast,
            "dropped, because they came faster than this computer could handle".into(),
            "nothing: programs notice and slow down. If transfers are too slow, give this \
             computer less to do",
        ),
        (
            dropped.card_refused,
            "not accepted by this computer's network system".into(),
            "restart the agent if nothing arrives any more",
        ),
        (
            dropped.unknown_address,
            format!("sent to an address in {network} that no device has"),
            "nothing, if all works: systems send a few unasked. Otherwise compare the address \
             with those in meshnet peers",
        ),
        (
            dropped.not_for_this_device,
            "arrived, but for another address than ours".into(),
            "check which address the configs of the peers give this device",
        ),
        (
            dropped.not_decryptable,
            "arrived, but could not be decrypted".into(),
            "nothing: a few are normal after a restart, and all are thrown away. If there are \
             many, a config somewhere has an old key, or somebody sends rubbish",
        ),
        (
            dropped.unreadable,
            "thrown away, because they were not proper IPv4 packets".into(),
            "nothing, unless a program does not work",
        ),
        // Not IPv6: every system tries it, and it means nothing.
    ];
    let mut all: Vec<_> = kinds
        .into_iter()
        .filter(|(count, ..)| *count > 0)
        .map(|(count, what, advice)| note("packets", format!("{} {what}", packets(count)), advice))
        .collect();
    if all.is_empty() {
        all.push(good("packets", "the agent lost none"));
    }
    all
}

fn packets(count: u64) -> String {
    match count {
        1 => "1 packet".into(),
        _ => format!("{count} packets"),
    }
}

pub fn problems(findings: &[Finding]) -> usize {
    let problems = findings.iter().filter(|f| f.level == Level::Problem);
    problems.count()
}

pub fn problem_count(problems: usize) -> String {
    match problems {
        0 => "no problem found".into(),
        1 => "1 problem found".into(),
        _ => format!("{problems} problems found"),
    }
}

pub fn report(findings: &[Finding]) -> String {
    let width = findings.iter().map(|f| f.about.chars().count()).max();
    let width = width.unwrap_or(0);
    let mut text = String::new();
    for finding in findings {
        let level = match finding.level {
            Level::Good => "good",
            Level::Note => "note",
            Level::Problem => "PROBLEM",
        };
        let (about, seen) = (&finding.about, &finding.seen);
        text += &format!("{level:<7}  {about:<width$}  {seen}\n");
        if let Some(advice) = &finding.advice {
            text += &format!("{:<7}  {:<width$}  to do: {advice}\n", "", "");
        }
    }
    text + "\n" + &problem_count(problems(findings))
}

#[cfg(test)]
mod tests {
    use meshnet_telemetry::{Clash, Overlap};

    use super::*;

    /// The example in the contract: one peer, reached over the relay, and all is well.
    fn healthy() -> Status {
        let page = include_str!("../../../contracts/local-ipc/README.md");
        let (_, rest) = page.split_once("```json").unwrap();
        Status::from_json(rest.split_once("```").unwrap().0).unwrap()
    }

    /// Changes something and returns what is no longer good, as "LEVEL about: seen, advice".
    fn after(change: impl FnOnce(&mut Status), reach: Option<Reach>) -> Vec<String> {
        let mut status = healthy();
        status.packets = Default::default();
        change(&mut status);
        findings(&status, reach)
            .into_iter()
            .filter(|finding| finding.level != Level::Good)
            .map(|f| {
                format!(
                    "{:?} {}: {}, {}",
                    f.level,
                    f.about,
                    f.seen,
                    f.advice.unwrap()
                )
            })
            .collect()
    }

    /// One finding, which starts and ends like this.
    fn expect(found: &[String], start: &str, part_of_advice: &str) {
        let [only] = found else { panic!("{found:#?}") };
        assert!(only.starts_with(start), "{only}");
        assert!(only.contains(part_of_advice), "{only}");
    }

    #[test]
    fn a_healthy_device_gets_no_advice() {
        assert_eq!(after(|_| {}, None), [""; 0]);
        let direct = Path::Direct {
            address: "192.0.2.1:1".parse().unwrap(),
        };
        assert_eq!(after(|s| s.peers[0].path = Some(direct), None), [""; 0]);
        // Every system sends IPv6 into a new card.
        assert_eq!(after(|s| s.packets.dropped.ipv6 = 9, None), [""; 0]);
    }

    #[test]
    fn a_peer_without_a_sign_of_life_is_a_problem() {
        let gone = after(|s| s.peers[0].last_answer_seconds = Some(20), None);
        expect(
            &gone,
            "Problem server: last answered 20 s ago",
            "at that computer",
        );
        assert_eq!(
            after(|s| s.peers[0].last_answer_seconds = Some(19), None),
            [""; 0]
        );

        let never = |for_seconds| {
            move |status: &mut Status| {
                status.peers[0].last_answer_seconds = None;
                status.peers[0].path = None;
                status.peers[0].session = Session::Missing { for_seconds };
            }
        };
        expect(
            &after(never(3), None),
            "Note server: has not answered yet",
            "wait",
        );
        expect(
            &after(never(60), None),
            "Problem server: has never answered",
            "tunnel_key and path_id",
        );
    }

    #[test]
    fn a_path_without_a_session_is_only_a_problem_if_it_lasts() {
        let without = |for_seconds| {
            move |status: &mut Status| {
                status.peers[0].session = Session::Missing { for_seconds };
            }
        };
        expect(&after(without(70), None), "Note server: answers", "wait");
        expect(
            &after(without(80), None),
            "Problem server: answers, but there has been no encrypted session for 1 min 20 s",
            "clocks",
        );
    }

    #[test]
    fn a_missing_relay_is_explained_by_what_answers_there() {
        let down = |for_seconds| {
            move |status: &mut Status| {
                let relay = status.relay.as_mut().unwrap();
                relay.state = RelayState::NotConnected { for_seconds };
            }
        };
        expect(&after(down(5), None), "Note relay: not connected", "wait");
        expect(
            &after(down(60), Some(Reach::Answers)),
            "Problem relay: not connected to 10.1.0.1:8080 for 1 min 0 s, although something",
            "path_id",
        );
        expect(
            &after(down(60), Some(Reach::Silent)),
            "Problem relay: not connected",
            "firewall",
        );
        // Then the peer cannot help it.
        let both = |status: &mut Status| {
            down(60)(status);
            status.peers[0].last_answer_seconds = Some(60);
        };
        let found = after(both, Some(Reach::Silent));
        assert_eq!(found.len(), 2);
        assert!(found[1].contains("the relay comes first"), "{found:#?}");
        expect(
            &after(|s| s.relay = None, None),
            "Note relay: none",
            "nothing, if",
        );
    }

    #[test]
    fn a_clash_is_a_problem_unless_only_the_other_network_suffers() {
        let clash = |overlap| {
            move |status: &mut Status| {
                status.clashes = Some(vec![Clash {
                    network: "10.0.0.0/8".into(),
                    interface: Some("eth7".into()),
                    overlap,
                }]);
            }
        };
        let start = "addresses: 10.0.0.0/8 on card eth7";
        for (overlap, level) in [
            (Overlap::Same, "Problem"),
            (Overlap::InsideOurs, "Problem"),
            (Overlap::AroundOurs, "Note"),
        ] {
            let found = after(clash(overlap), None);
            expect(&found, &format!("{level} {start}"), "choose a");
        }
        expect(
            &after(|s| s.clashes = None, None),
            "Note addresses: not known",
            "log",
        );
    }

    /// The rules did their work, and lost packets are normal. Neither is a problem by itself.
    #[test]
    fn counters_are_explained_but_are_no_problem() {
        let incoming = after(|s| s.packets.incoming.refused = 1, None);
        expect(
            &incoming,
            "Note rules: 1 packet from peers",
            "config of this device",
        );
        let outgoing = after(|s| s.packets.outgoing.refused = 2, None);
        expect(&outgoing, "Note rules: 2 packets to peers", "both devices");
        let all = |status: &mut Status| {
            let dropped = &mut status.packets.dropped;
            dropped.no_path = 1;
            dropped.sending_too_fast = 2;
            dropped.arriving_too_fast = 3;
            dropped.card_refused = 4;
            dropped.unknown_address = 5;
            dropped.not_for_this_device = 6;
            dropped.not_decryptable = 7;
            dropped.unreadable = 8;
        };
        let found = after(all, None);
        for (count, line) in [1, 5, 4, 5, 6, 7, 8].into_iter().zip(&found) {
            assert!(
                line.starts_with(&format!("Note packets: {count} packet")),
                "{line}"
            );
        }
        assert_eq!(found.len(), 7);
    }

    #[test]
    fn a_refused_config_and_another_release_are_mentioned() {
        let refused = after(|s| s.agent.config_refused = true, None);
        expect(&refused, "Problem config", "meshnet-agent check");
        let old = after(|s| s.agent.release = "0.0.9".into(), None);
        expect(&old, "Note release: the agent is release 0.0.9", "restart");
    }

    #[test]
    fn the_report_counts_problems_only() {
        let mut status = healthy();
        status.agent.config_refused = true;
        status.peers[0].last_answer_seconds = Some(90);
        let report = report(&findings(&status, None));
        assert!(report.ends_with("\n\n2 problems found"), "{report}");
        assert!(report.contains("\nPROBLEM  server     last answered 1 min 30 s ago\n"));
    }
}
