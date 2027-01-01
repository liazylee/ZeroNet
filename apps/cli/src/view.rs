//! The document in words. Names in it are [`Text`](meshnet_telemetry::Text), which is safe
//! to print.

use meshnet_telemetry::{Path, Peer, PortMapping, RelayState, Session, State, Status};

use crate::{Places, diagnose, phase, shell};

/// More than any usual cell needs. A longer one sticks out, instead of making every line as
/// long. `format!` would panic at 65,536.
const WIDEST_COLUMN: usize = 100;

/// `state` comes from a service, which also knows its space.
pub fn status(status: &Status, state: Option<&State>, places: &Places) -> String {
    let Status {
        agent,
        device,
        packets,
        ..
    } = status;
    let mut lines = vec![
        format!(
            "{} is {} in {}, on card {}",
            device.name, device.address, device.network, device.card
        ),
        format!(
            "running for {}, release {}",
            duration(agent.uptime_seconds),
            agent.release
        ),
        String::new(),
    ];
    let mut line = |about: &str, text: String| lines.push(format!("{about:<9}{text}"));

    if let Some(space) = state.and_then(|state| state.space.as_ref()) {
        line("space", phase::name(space));
    }
    if let Some(joining) = state.and_then(|state| state.joining.as_ref()) {
        line("joining", phase::describe_joining(joining));
    }
    line("relay", relay(status));
    line(
        "udp",
        match device.public_address {
            Some(outside) => format!("{}, seen from outside as {outside}", device.listen),
            None => format!("{}, public address not known", device.listen),
        },
    );
    if !device.offered_addresses.is_empty() {
        let offered = device.offered_addresses.iter().map(|a| a.to_string());
        line("offers", offered.collect::<Vec<_>>().join(", "));
    }
    if let Some(mapping) = &device.port_mapping {
        line("port", port_mapping(mapping));
    }
    line("peers", peer_summary(&status.peers));
    for lan in &status.lans {
        line("network", format!("{} {lan}", lan.network));
    }
    for (about, direction) in [("out", &packets.outgoing), ("in", &packets.incoming)] {
        line(
            about,
            format!(
                "{} packets passed, {} refused by the rules",
                direction.passed, direction.refused
            ),
        );
    }
    let problems = diagnose::problems(&diagnose::findings(status, state, places));
    if problems > 0 {
        lines.push(String::new());
        lines.push(format!(
            "{}. This explains: {}",
            diagnose::problem_count(problems),
            shell::meshnet("diagnose", places)
        ));
    }
    lines.join("\n")
}

/// What came of asking the router.
pub fn port_mapping(mapping: &PortMapping) -> String {
    match mapping {
        PortMapping::Asking => "the router is asked to pass one on".into(),
        PortMapping::Open { address, protocol } => {
            format!("the router passes on {address} to this device ({protocol})")
        }
        PortMapping::Failed { why } => format!("not passed on: {why}"),
    }
}

fn relay(status: &Status) -> String {
    let Some(relay) = &status.relay else {
        return "none configured".into();
    };
    let address = &relay.address;
    match &relay.state {
        RelayState::Connected { for_seconds } => {
            format!("connected to {address} for {}", duration(*for_seconds))
        }
        RelayState::NotConnected {
            for_seconds,
            problem,
        } => {
            let time = duration(*for_seconds);
            let why = problem
                .as_ref()
                .map(|problem| format!(": {}", problem.text));
            format!(
                "NOT connected to {address} for {time}{}",
                why.unwrap_or_default()
            )
        }
        RelayState::Unknown => format!("{address}; not known whether connected, without peers"),
    }
}

fn peer_summary(peers: &[Peer]) -> String {
    let count = |wanted: fn(&Peer) -> bool| peers.iter().filter(|peer| wanted(peer)).count();
    let direct = count(|p| p.is_answering() && matches!(p.path, Some(Path::Direct { .. })));
    let relay = count(|p| p.is_answering() && p.path == Some(Path::Relay));
    format!(
        "{}: {direct} direct, {relay} over the relay, {} not reachable",
        peers.len(),
        peers.len() - direct - relay
    )
}

pub fn peers(status: &Status) -> String {
    if status.peers.is_empty() {
        return "no other device shares a rule with this one".into();
    }
    let head = [
        "NAME",
        "ADDRESS",
        "PATH",
        "ROUND TRIP",
        "LAST ANSWER",
        "SESSION",
        "SENT",
        "RECEIVED",
    ];
    table(head, status.peers.iter().map(row).collect())
}

pub fn table<const N: usize>(head: [&str; N], rows: Vec<[String; N]>) -> String {
    let mut all = vec![head.map(String::from)];
    all.extend(rows);
    let widths: [usize; N] =
        std::array::from_fn(|column| width(all.iter().map(|row| row[column].as_str())));
    let line = |row: &[String; N]| {
        let cells = row
            .iter()
            .zip(widths)
            .map(|(cell, w)| format!("{cell:<w$}"));
        cells.collect::<Vec<_>>().join("  ").trim_end().to_owned()
    };
    all.iter().map(line).collect::<Vec<_>>().join("\n")
}

fn row(peer: &Peer) -> [String; 8] {
    let unknown = || String::from("-");
    let answering = peer.is_answering();
    [
        peer.name.to_string(),
        peer.address.to_string(),
        match peer.path {
            // Packets may still go somewhere, but nobody is there.
            _ if !answering => "no answer".into(),
            Some(Path::Direct { address }) => format!("direct {address}"),
            Some(Path::Relay) => "relay".into(),
            None => "none".into(),
        },
        peer.round_trip_ms
            .filter(|_| answering)
            .map_or_else(unknown, |time| format!("{time:.1} ms")),
        peer.last_answer_seconds
            .map_or_else(|| "never".into(), |age| format!("{} ago", duration(age))),
        match peer.session {
            Session::Ready { age_seconds } => format!("{} old", duration(age_seconds)),
            Session::Missing { .. } => "none".into(),
        },
        bytes(peer.sent.bytes),
        bytes(peer.received.bytes),
    ]
}

/// Of a column with these cells.
pub fn width<'a>(cells: impl Iterator<Item = &'a str>) -> usize {
    let longest = cells.map(|cell| cell.chars().count()).max();
    longest.unwrap_or(0).min(WIDEST_COLUMN)
}

/// The two largest units: more would only distract.
pub fn duration(seconds: u64) -> String {
    let (minutes, hours, days) = (seconds / 60, seconds / 3600, seconds / 86400);
    match (days, hours, minutes) {
        (0, 0, 0) => format!("{seconds} s"),
        (0, 0, _) => format!("{minutes} min {} s", seconds % 60),
        (0, ..) => format!("{hours} h {} min", minutes % 60),
        _ => format!("{days} d {} h", hours % 24),
    }
}

pub fn bytes(bytes: u64) -> String {
    let mut value = bytes as f64;
    let mut units = ["B", "kB", "MB", "GB", "TB"].into_iter();
    let mut unit = units.next().unwrap_or_default();
    // 999.95 would be shown as 1000.0.
    while value >= 999.95
        && let Some(larger) = units.next()
    {
        value /= 1000.0;
        unit = larger;
    }
    match unit {
        "B" => format!("{bytes} B"),
        _ => format!("{value:.1} {unit}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_shown_as_a_person_would_say_them() {
        let shown = [0, 59, 60, 3599, 3600, 86399, 86400, 1_000_000].map(duration);
        assert_eq!(
            shown,
            [
                "0 s",
                "59 s",
                "1 min 0 s",
                "59 min 59 s",
                "1 h 0 min",
                "23 h 59 min",
                "1 d 0 h",
                "11 d 13 h",
            ]
        );
        let shown = [0, 999, 1000, 999_949, 999_950, 27_000_000_000, u64::MAX].map(bytes);
        assert_eq!(
            shown,
            [
                "0 B",
                "999 B",
                "1.0 kB",
                "999.9 kB",
                "1.0 MB",
                "27.0 GB",
                "18446744.1 TB"
            ]
        );
    }
}
