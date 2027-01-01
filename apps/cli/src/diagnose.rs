//! What the facts in the document mean: what was looked at, what was seen, what to do.

use meshnet_telemetry::{
    Lan, LanState, Path, Peer, PortMapping, Relay, RelayProblemKind, RelayState, Session, State,
    Status, printable,
};

use crate::{
    Places, phase, shell,
    view::{self, duration, width},
};

/// How long things may take after a start before their absence means something.
const STARTING: u64 = 15;
/// An idle session ends by itself after three minutes, and the agent makes a new one within
/// one more.
const SESSION_GAP: u64 = 75;
/// What to do if the router does not pass on a port.
pub const PORT_MAPPING: &str = "switch on PCP or NAT-PMP in the settings of the router, where it \
     often stands beside UPnP. It is asked again every ten minutes. Behind a second router or the \
     NAT of a provider it cannot work. MeshNet works without it";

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

pub fn good(about: impl ToString, seen: impl Into<String>) -> Finding {
    Finding {
        level: Level::Good,
        about: about.to_string(),
        seen: seen.into(),
        advice: None,
    }
}

pub fn note(about: impl ToString, seen: impl Into<String>, advice: &str) -> Finding {
    Finding {
        level: Level::Note,
        advice: Some(advice.into()),
        ..good(about, seen)
    }
}

pub fn problem(about: impl ToString, seen: impl Into<String>, advice: &str) -> Finding {
    Finding {
        level: Level::Problem,
        ..note(about, seen, advice)
    }
}

pub fn not_running(places: &Places) -> Finding {
    let place = places.status().or_else(|| places.commands());
    let seen = format!(
        "not running: nobody answers at {}",
        printable(&place.unwrap_or_default().to_string())
    );
    if *places == Places::default() {
        let advice = format!(
            "if MeshNet is installed here, start it: {}{}. If it stops again, its log says why",
            if cfg!(windows) {
                "open the MeshNet app, or "
            } else {
                ""
            },
            shell::START_THE_SERVICE
        );
        return problem("agent", seen, &advice);
    }
    let run = shell::meshnet_agent(&format!("run <config>{}", shell::socket_option(places)));
    let start = if cfg!(windows) {
        format!("start it in a terminal opened with \"Run as administrator\": {run}")
    } else {
        format!("start it: sudo {run}")
    };
    let advice = format!(
        "{start}. If it runs already, its log says why it does not answer, or it was started \
         at another place"
    );
    problem("agent", seen, &advice)
}

/// `state` comes from a service, whose peers and rules come from an admin. Otherwise they are
/// in a config file.
pub fn findings(status: &Status, state: Option<&State>, places: &Places) -> Vec<Finding> {
    let is_managed = state.is_some();
    let mut all = agent(status);
    all.extend(state.and_then(|state| phase::joining(state, places)));
    all.extend(addresses(status, is_managed));
    all.push(relay(status.relay.as_ref(), is_managed));
    all.extend(stun(status));
    all.extend(port_mapping(status));
    if status.peers.is_empty() {
        all.push(if is_managed {
            note(
                "peers",
                "no rule of this space allows anything between this device and another one",
                "ask the admin, who can allow it on the page",
            )
        } else {
            let advice = "add a [[peers]] entry to the config for each other device";
            note("peers", "there are none in the config", advice)
        });
    }
    all.extend(status.peers.iter().map(|one| peer(one, status, is_managed)));
    all.extend(status.lans.iter().map(lan));
    all.extend(rules(status, is_managed));
    all.extend(losses(status, is_managed));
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
            &format!(
                "run {}, which names the mistake. If it finds none, the change needs a restart \
                 of the agent",
                shell::meshnet_agent("check <config>")
            ),
        ));
    }
    all
}

fn addresses(status: &Status, is_managed: bool) -> Vec<Finding> {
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
                let advice = match is_managed {
                    true => clash.advice_in_a_space(),
                    false => clash.advice(),
                };
                judge(about, clash.to_string(), advice)
            })
            .collect(),
    }
}

fn relay(relay: Option<&Relay>, is_managed: bool) -> Finding {
    let about = "relay";
    let Some(relay) = relay else {
        let advice = match is_managed {
            true => {
                "nothing, if every peer is reached directly. Otherwise ask the admin, whose server \
                 can name one"
            }
            false => "nothing, if every peer is reached directly. Otherwise set up a relay",
        };
        return note(about, "none is configured", advice);
    };
    let address = &relay.address;
    match &relay.state {
        RelayState::Connected { for_seconds } => {
            let time = duration(*for_seconds);
            good(about, format!("connected to {address} for {time}"))
        }
        RelayState::Unknown => note(
            about,
            "not known whether it is connected, because there are no peers",
            match is_managed {
                true => "nothing: this device uses it only for others, and there are none yet",
                false => "add a peer",
            },
        ),
        RelayState::NotConnected { for_seconds, .. } if *for_seconds < STARTING => note(
            about,
            format!("not connected to {address} yet"),
            "wait a few seconds and ask again",
        ),
        RelayState::NotConnected {
            for_seconds,
            problem: why,
        } => {
            let time = duration(*for_seconds);
            let seen = format!("not connected to {address} for {time}");
            match why {
                Some(why) => {
                    let advice = match is_managed {
                        true => advice_in_a_space(why.kind),
                        false => advice(why.kind),
                    };
                    problem(about, format!("{seen}: {}", why.text), advice)
                }
                None => problem(about, seen, "the agent's log may say more"),
            }
        }
    }
}

/// Where the relay is and how to recognise it comes from the admin's server.
fn advice_in_a_space(kind: RelayProblemKind) -> &'static str {
    match kind {
        RelayProblemKind::Unreachable | RelayProblemKind::Silent => {
            "check that this computer has internet, and that its network lets it out to this TCP \
             port. If others cannot reach the relay either, tell the admin"
        }
        RelayProblemKind::NotProven => {
            "ask the admin whether the relay's certificate has changed. If it has not, somebody on \
             the way pretends to be the relay, and it is right not to connect"
        }
        RelayProblemKind::TlsFailed
        | RelayProblemKind::NotARelay
        | RelayProblemKind::LoginRefused => {
            "tell the admin: what the control server says about the relay does not fit the relay"
        }
    }
}

/// The agent's words say what happened. These say where to look.
fn advice(kind: RelayProblemKind) -> &'static str {
    match kind {
        RelayProblemKind::Unreachable => {
            "check that this computer has internet, that the relay is running, and that the \
             relay's firewall lets this TCP port in"
        }
        RelayProblemKind::Silent => {
            "check the address and the port in the config, and that the relay is not overloaded"
        }
        RelayProblemKind::NotProven => {
            "ask whoever runs the relay whether its certificate has changed. If it has not, \
             somebody on the way pretends to be the relay, and it is right not to connect"
        }
        RelayProblemKind::TlsFailed => {
            "compare `tls` in this device's config with how the relay was started: --tls or \
             --no-tls"
        }
        RelayProblemKind::NotARelay => {
            "check the address and the port in the config: another program answers there"
        }
        RelayProblemKind::LoginRefused => {
            "compare the relay's --name with `name` in this device's config, and its --allow \
             with this device's path_id"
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
            format!("the STUN server {server} does not answer"),
            "check the server, and that UDP may leave this network. Until then peers may be \
             reached only over the relay",
        ),
    })
}

fn port_mapping(status: &Status) -> Option<Finding> {
    let mapping = status.device.port_mapping.as_ref()?;
    let (about, seen) = ("port", view::port_mapping(mapping));
    Some(match mapping {
        PortMapping::Open { .. } => good(about, seen),
        PortMapping::Asking => note(about, seen, "wait a few seconds and ask again"),
        PortMapping::Failed { .. } => note(about, seen, PORT_MAPPING),
    })
}

fn peer(peer: &Peer, status: &Status, is_managed: bool) -> Finding {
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
        } else if is_managed {
            "look at that computer: is it on, and does MeshNet run there? It may also be in \
             another space or paused. There, too, meshnet diagnose helps"
        } else if status.relay.is_none() {
            "without a relay, one of the two must know where the other is: add \
             `static_addresses` to the [[peers]] entry, here or there, or set up a relay. If that \
             is done, check that the agent runs there, and that each config has the other's \
             tunnel_key and path_id"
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
            "this should not last. Restart the agent on both devices",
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

fn lan(lan: &Lan) -> Finding {
    match (&lan.state, &lan.gateway) {
        (LanState::Open, _) => good(&lan.network, lan.to_string()),
        (LanState::Hidden { .. }, _) => note(
            &lan.network,
            lan.to_string(),
            "nothing, if this computer is at that site itself. Otherwise two places use the same \
             addresses. Leave this one, or change the addresses of one of them",
        ),
        (LanState::Failed { .. }, Some(_)) => problem(
            &lan.network,
            lan.to_string(),
            "restart the agent. Until then the machines there cannot be reached",
        ),
        (LanState::Failed { .. }, None) => problem(
            &lan.network,
            lan.to_string(),
            "repair this here, at the gateway. Until then nobody reaches the machines there",
        ),
    }
}

fn rules(status: &Status, is_managed: bool) -> Vec<Finding> {
    let about = "rules";
    let (outgoing, incoming) = (&status.packets.outgoing, &status.packets.incoming);
    let mut all = Vec::new();
    if incoming.refused > 0 {
        let advice = match is_managed {
            true => {
                "nothing, if somebody tried what is not allowed. If it should be, ask the admin"
            }
            false => {
                "nothing, if somebody tried what is not allowed. If it should be, add a rule to \
                 the config of this device"
            }
        };
        let count = packets(incoming.refused);
        let seen = format!("{count} from peers refused by this device");
        all.push(note(about, seen, advice));
    }
    if outgoing.refused > 0 {
        let advice = match is_managed {
            true => {
                "nothing, unless a program here should reach a peer and cannot. Then ask the admin"
            }
            false => {
                "nothing, unless a program here should reach a peer and cannot. Then add a rule \
                 to the config of both devices"
            }
        };
        let count = packets(outgoing.refused);
        let seen = format!("{count} to peers refused by this device");
        all.push(note(about, seen, advice));
    }
    if all.is_empty() {
        all.push(good(about, "no packet was refused by this device"));
    }
    all
}

fn losses(status: &Status, is_managed: bool) -> Vec<Finding> {
    let dropped = &status.packets.dropped;
    let (not_ours, old_keys) = match is_managed {
        true => (
            "nothing: they are thrown away. If there are many, tell the admin",
            "nothing: a few are normal after a restart or a changed clock, and all are thrown \
             away. If there are many, somebody sends rubbish",
        ),
        false => (
            "check which address and which networks the configs of the peers give this device",
            "nothing: a few are normal after a restart or a changed clock, and all are thrown \
             away. If there are many, a config somewhere has an old key, or somebody sends rubbish",
        ),
    };
    let kinds = [
        (
            dropped.no_path,
            "lost, because there was no path or it was full",
            "nothing, if a path has just changed. If the number keeps growing, look at the peers \
             and the relay",
        ),
        (
            dropped
                .sending_too_fast
                .saturating_add(dropped.arriving_too_fast),
            "dropped, because they came faster than this computer could handle",
            "nothing: programs notice and slow down. If transfers are too slow, give this \
             computer less to do",
        ),
        (
            dropped.card_refused,
            "not accepted by this computer's network system",
            "restart the agent if nothing arrives any more",
        ),
        (
            dropped.unknown_address,
            "sent to an address that no device has or publishes",
            "nothing, if all works: systems send a few unasked. Otherwise compare the address \
             with those in meshnet peers and meshnet status",
        ),
        (
            dropped.not_for_this_device,
            "arrived, but for an address that this device neither has nor publishes",
            not_ours,
        ),
        (
            dropped.not_decryptable,
            "arrived, but could not be decrypted",
            old_keys,
        ),
        (
            dropped.unreadable,
            "thrown away, because they were not proper IPv4 packets",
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
    let width = width(findings.iter().map(|finding| finding.about.as_str()));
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
    use meshnet_telemetry::{Clash, MappingProtocol, Overlap, RelayProblem};

    use super::*;

    /// The example in the contract: one peer, reached over the relay, and all is well.
    fn healthy() -> Status {
        let page = include_str!("../../../contracts/local-ipc/README.md");
        let (_, rest) = page.split_once("```json").unwrap();
        let mut status = Status::from_json(rest.split_once("```").unwrap().0).unwrap();
        // The example does not change with each release.
        status.agent.release = env!("CARGO_PKG_VERSION").into();
        status
    }

    fn found(status: &Status) -> Vec<Finding> {
        findings(status, None, &Places::default())
    }

    /// Changes something and returns what is no longer good, as "LEVEL about: seen, advice".
    fn after(change: impl FnOnce(&mut Status)) -> Vec<String> {
        let mut status = healthy();
        status.packets = Default::default();
        change(&mut status);
        found(&status)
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
        assert_eq!(after(|_| {}), [""; 0]);
        let direct = Path::Direct {
            address: "192.0.2.1:1".parse().unwrap(),
        };
        assert_eq!(after(|s| s.peers[0].path = Some(direct)), [""; 0]);
        // Every system sends IPv6 into a new card.
        assert_eq!(after(|s| s.packets.dropped.ipv6 = 9), [""; 0]);
    }

    #[test]
    fn a_peer_without_a_sign_of_life_is_a_problem() {
        let gone = after(|s| s.peers[0].last_answer_seconds = Some(20));
        expect(
            &gone,
            "Problem server: last answered 20 s ago",
            "at that computer",
        );
        assert_eq!(
            after(|s| s.peers[0].last_answer_seconds = Some(19)),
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
            &after(never(3)),
            "Note server: has not answered yet",
            "wait",
        );
        expect(
            &after(never(60)),
            "Problem server: has never answered",
            "that the relay allows this pair",
        );
    }

    #[test]
    fn without_a_relay_nobody_is_told_to_look_at_it() {
        let found = after(|status| {
            status.relay = None;
            status.peers[0].last_answer_seconds = None;
            status.peers[0].path = None;
            status.peers[0].session = Session::Missing { for_seconds: 60 };
        });
        let [_, peer] = &found[..] else {
            panic!("{found:#?}")
        };
        assert!(peer.starts_with("Problem server: has never answered"));
        assert!(peer.contains("`static_addresses`"), "{peer}");
        assert!(!peer.contains("relay allows"), "{peer}");
    }

    /// It only helps some peers, and works without.
    #[test]
    fn a_router_that_does_not_help_is_no_problem() {
        let mapped = |mapping: PortMapping| {
            move |status: &mut Status| status.device.port_mapping = Some(mapping)
        };
        let open = PortMapping::Open {
            address: "203.0.113.2:41000".parse().unwrap(),
            protocol: MappingProtocol::NatPmp,
        };
        assert_eq!(after(mapped(open)), [""; 0]);
        expect(
            &after(mapped(PortMapping::Asking)),
            "Note port: the",
            "wait",
        );
        let why = "the words of the agent".into();
        expect(
            &after(mapped(PortMapping::Failed { why })),
            "Note port: not passed on: the words of the agent, switch on PCP or NAT-PMP",
            "the NAT of a provider",
        );
    }

    #[test]
    fn a_path_without_a_session_is_only_a_problem_if_it_lasts() {
        let without = |for_seconds| {
            move |status: &mut Status| {
                status.peers[0].session = Session::Missing { for_seconds };
            }
        };
        expect(&after(without(70)), "Note server: answers", "wait");
        expect(
            &after(without(80)),
            "Problem server: answers, but there has been no encrypted session for 1 min 20 s",
            "on both devices",
        );
    }

    #[test]
    fn a_missing_relay_is_explained_by_what_the_agent_ran_into() {
        let down = |for_seconds, kind: Option<RelayProblemKind>| {
            move |status: &mut Status| {
                let problem = kind.map(|kind| RelayProblem {
                    kind,
                    text: "words of the agent".into(),
                });
                let relay = status.relay.as_mut().unwrap();
                relay.state = RelayState::NotConnected {
                    for_seconds,
                    problem,
                };
            }
        };
        expect(
            &after(down(5, None)),
            "Note relay: not connected",
            "wait a few",
        );
        expect(
            &after(down(60, None)),
            "Problem relay: not connected",
            "log",
        );
        for (kind, advice) in [
            (RelayProblemKind::Unreachable, "firewall"),
            (RelayProblemKind::Silent, "the port"),
            (RelayProblemKind::NotProven, "pretends to be the relay"),
            (RelayProblemKind::TlsFailed, "--no-tls"),
            (RelayProblemKind::NotARelay, "another program"),
            (RelayProblemKind::LoginRefused, "--allow"),
        ] {
            let seen = "Problem relay: not connected to 10.1.0.1:8080 for 1 min 0 s: words of the";
            expect(&after(down(60, Some(kind))), seen, advice);
        }
        // Then the peer cannot help it.
        let found = after(|status| {
            down(60, None)(status);
            status.peers[0].last_answer_seconds = Some(60);
        });
        assert_eq!(found.len(), 2);
        assert!(found[1].contains("the relay comes first"), "{found:#?}");
        expect(
            &after(|s| s.relay = None),
            "Note relay: none",
            "nothing, if",
        );
    }

    #[test]
    fn a_network_behind_a_gateway_is_open_hidden_or_broken() {
        let lan = |gateway: Option<&str>, state: LanState| {
            let gateway = gateway.map(Into::into);
            move |status: &mut Status| {
                status.lans = vec![Lan {
                    network: "192.168.1.0/24".into(),
                    gateway,
                    state,
                }];
            }
        };
        let failed = || LanState::Failed { why: "no".into() };
        assert_eq!(after(lan(None, LanState::Open)), [""; 0]);
        assert_eq!(after(lan(Some("factory"), LanState::Open)), [""; 0]);
        let behind = "192.168.0.0/16".into();
        expect(
            &after(lan(Some("factory"), LanState::Hidden { behind })),
            "Note 192.168.1.0/24: not reached through factory, because this computer is itself in 192.168.0.0/16",
            "two places use the same",
        );
        expect(
            &after(lan(Some("factory"), failed())),
            "Problem 192.168.1.0/24: NOT reached through factory: no",
            "restart",
        );
        expect(
            &after(lan(None, failed())),
            "Problem 192.168.1.0/24: NOT published by this device: no",
            "at the gateway",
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
            let found = after(clash(overlap));
            expect(&found, &format!("{level} {start}"), "choose a");
        }
        expect(
            &after(|s| s.clashes = None),
            "Note addresses: not known",
            "log",
        );
    }

    /// The rules did their work, and lost packets are normal. Neither is a problem by itself.
    #[test]
    fn counters_are_explained_but_are_no_problem() {
        let incoming = after(|s| s.packets.incoming.refused = 1);
        expect(
            &incoming,
            "Note rules: 1 packet from peers",
            "config of this device",
        );
        let outgoing = after(|s| s.packets.outgoing.refused = 2);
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
        let found = after(all);
        for (count, line) in [1, 5, 4, 5, 6, 7, 8].into_iter().zip(&found) {
            assert!(
                line.starts_with(&format!("Note packets: {count} packet")),
                "{line}"
            );
        }
        assert_eq!(found.len(), 7);
    }

    /// They have no config file, and other people's devices are not theirs to change.
    #[test]
    fn members_of_a_space_are_not_sent_to_a_config_file() {
        let clash = |overlap| Clash {
            network: "10.77.0.0/16".into(),
            interface: Some("eth7".into()),
            overlap,
        };
        let kinds = [
            RelayProblemKind::Unreachable,
            RelayProblemKind::Silent,
            RelayProblemKind::NotProven,
            RelayProblemKind::TlsFailed,
            RelayProblemKind::NotARelay,
            RelayProblemKind::LoginRefused,
        ];
        let not_connected = kinds.map(|kind| RelayState::NotConnected {
            for_seconds: 60,
            problem: Some(RelayProblem {
                kind,
                text: "words of the agent".into(),
            }),
        });
        let states = [vec![RelayState::Unknown], not_connected.into()].concat();
        let state = phase::tests::state(meshnet_telemetry::Phase::Connected, None);
        for with_peers in [true, false] {
            for relay in &states {
                let mut status = healthy();
                status.relay.as_mut().unwrap().state = relay.clone();
                let overlaps = [Overlap::Same, Overlap::InsideOurs, Overlap::AroundOurs];
                status.clashes = Some(overlaps.map(clash).into());
                status.packets.incoming.refused = 1;
                status.packets.outgoing.refused = 1;
                status.packets.dropped.not_for_this_device = 1;
                status.packets.dropped.not_decryptable = 1;
                status.peers[0].last_answer_seconds = None;
                status.peers[0].path = None;
                status.peers.truncate(usize::from(with_peers));
                let report = report(&findings(&status, Some(&state), &Places::default()));
                for wrong in [
                    "config",
                    "[[peers]]",
                    "add a",
                    "--",
                    "path_id",
                    "virtual network and",
                ] {
                    assert!(!report.contains(wrong), "{wrong}: {report}");
                }
                assert!(report.contains("ask the admin"), "{report}");
            }
        }
    }

    #[test]
    fn a_refused_config_and_another_release_are_mentioned() {
        let refused = after(|s| s.agent.config_refused = true);
        expect(&refused, "Problem config", "meshnet-agent check");
        let old = after(|s| s.agent.release = "0.0.9".into());
        expect(&old, "Note release: the agent is release 0.0.9", "restart");
    }

    #[test]
    fn the_report_counts_problems_only() {
        let mut status = healthy();
        status.agent.config_refused = true;
        status.peers[0].last_answer_seconds = Some(90);
        let report = report(&found(&status));
        assert!(report.ends_with("\n\n2 problems found"), "{report}");
        assert!(report.contains("\nPROBLEM  server     last answered 1 min 30 s ago\n"));
    }
}
