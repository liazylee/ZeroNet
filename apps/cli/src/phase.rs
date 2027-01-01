//! What it means if the service runs, but nothing passes, and what to do about it.

use meshnet_telemetry::{Joining, Phase, Space, State};

use crate::{
    Places,
    diagnose::{Finding, good, note, problem},
    shell,
    view::duration,
};

/// Such as "home (mesh.example.org:443)".
pub fn name(space: &Space) -> String {
    match &space.name {
        Some(name) => format!("{name} ({})", space.server),
        None => space.server.to_string(),
    }
}

/// One word for a table.
pub fn word(phase: Phase) -> &'static str {
    match phase {
        Phase::NoSpace => "in no space",
        Phase::Connecting => "connecting",
        Phase::Waiting => "waiting for the admin",
        Phase::Connected => "connected",
        Phase::Paused => "paused",
        Phase::CutOff => "cut off",
        Phase::Refused => "refused",
        Phase::Failed => "failed",
        Phase::Unknown => "not known",
    }
}

pub fn finding(state: &State, places: &Places) -> Finding {
    let about = "space";
    let space = state.space.as_ref().map(name).unwrap_or_default();
    let command = |command: &str| shell::meshnet_as_admin(command, places, state.may_change);
    let why = |otherwise: &str| {
        let why = state.why.as_ref().map(ToString::to_string);
        why.unwrap_or_else(|| otherwise.into())
    };
    match state.phase {
        Phase::NoSpace => problem(
            about,
            "this device is in no space",
            &format!("{}. The admin's page shows the key", command("join <key>")),
        ),
        Phase::Connecting if state.why.is_none() => note(
            about,
            format!("asks {space} for the first time"),
            "wait a few seconds and ask again",
        ),
        Phase::Connecting => problem(
            about,
            format!("{space}: {}", why("")),
            "check that this computer has internet, and that the key is a current one from the \
             admin's page. It goes on trying by itself",
        ),
        Phase::Waiting => problem(
            about,
            format!("{space}: {}", why("the admin has to approve this device")),
            &format!(
                "give the admin this fingerprint to compare: {}. After the approval this device \
                 connects by itself",
                fingerprint(state)
            ),
        ),
        Phase::Connected => note(
            about,
            format!("{space}: has just connected"),
            "wait a few seconds and ask again",
        ),
        Phase::Paused => problem(
            about,
            format!("{space}: paused. Nothing passes"),
            &command("resume"),
        ),
        Phase::CutOff => problem(
            about,
            format!("{space}: {}", why("the control server does not answer")),
            "check that this computer has internet, and ask the admin whether the control server \
             runs. It goes on by itself when the server answers",
        ),
        Phase::Refused => problem(
            about,
            format!(
                "{space}: {}",
                why("the admin has rejected or removed this device")
            ),
            &format!(
                "ask the admin, who can approve it again: {}. It asks again each minute",
                fingerprint(state)
            ),
        ),
        // Its own files, then.
        Phase::Failed if state.space.is_none() => problem(
            "service",
            why("something is in the way"),
            "repair or remove what it names. A removed list of spaces begins empty, and removed \
             keys mean a new device. The service looks again every few seconds",
        ),
        Phase::Failed | Phase::Unknown => problem(
            about,
            format!(
                "{space}{}{}",
                separator(&space),
                why("something is in the way")
            ),
            "remove what is in the way. It tries again by itself",
        ),
    }
}

fn separator(before: &str) -> &'static str {
    if before.is_empty() { "" } else { ": " }
}

fn fingerprint(state: &State) -> String {
    let fingerprint = state.device.fingerprint.as_ref().map(ToString::to_string);
    fingerprint.unwrap_or_else(|| "not known yet".into())
}

pub fn findings(state: &State, places: &Places) -> Vec<Finding> {
    let running = format!("the service runs, release {}", state.release);
    let mut all = vec![good("agent", running), finding(state, places)];
    all.extend(joining(state, places));
    all
}

/// A space that wants to take the place of the one in use. That is no problem of the latter.
pub fn joining(state: &State, places: &Places) -> Option<Finding> {
    let joining = state.joining.as_ref()?;
    // Never "leave" while another one is in use. Both can be the same space, at a new address and
    // at the old one, and then that would end both.
    let (way_out, command) = match &state.space {
        Some(current) => ("stay as it is", format!("use {}", current.id)),
        None => ("give up", format!("leave {}", joining.space.id)),
    };
    let command = shell::meshnet_as_admin(&command, places, state.may_change);
    let advice = match joining.phase {
        Phase::Waiting => format!(
            "give the admin this fingerprint to compare: {}. Or {way_out}: {command}",
            fingerprint(state)
        ),
        _ => format!("it goes on trying by itself. Or {way_out}: {command}"),
    };
    Some(note("joining", describe_joining(joining), &advice))
}

pub fn describe_joining(joining: &Joining) -> String {
    let why = joining.why.as_ref().map(|why| format!(": {why}"));
    format!(
        "{}, {} for {}{}",
        name(&joining.space),
        word(joining.phase),
        duration(joining.for_seconds),
        why.unwrap_or_default()
    )
}

/// `meshnet status` while nothing passes.
pub fn view(state: &State, places: &Places) -> String {
    let finding = finding(state, places);
    let mut lines = vec![
        format!(
            "NOT connected for {}: {}",
            duration(state.for_seconds),
            word(state.phase)
        ),
        String::new(),
    ];
    let mut line = |about: &str, text: &str| lines.push(format!("{about:<9}{text}"));
    line(&finding.about, &finding.seen);
    if let Some(advice) = &finding.advice {
        line("to do", advice);
    }
    if let Some(joining) = &state.joining {
        line("joining", &describe_joining(joining));
    }
    line(
        "device",
        &format!("{}, fingerprint {}", state.device.name, fingerprint(state)),
    );
    lines.join("\n")
}

#[cfg(test)]
pub(crate) mod tests {
    use meshnet_telemetry::ThisDevice;

    use super::*;
    use crate::diagnose::Level;

    const ALL: [Phase; 9] = [
        Phase::NoSpace,
        Phase::Connecting,
        Phase::Waiting,
        Phase::Connected,
        Phase::Paused,
        Phase::CutOff,
        Phase::Refused,
        Phase::Failed,
        Phase::Unknown,
    ];

    pub(crate) fn state(phase: Phase, why: Option<&str>) -> State {
        let space = Space {
            id: "0101010101010101".into(),
            name: Some("home".into()),
            server: "mesh.example.org:443".into(),
        };
        State {
            release: "0.2.0".into(),
            may_change: true,
            phase,
            for_seconds: 61,
            why: why.map(Into::into),
            space: (phase != Phase::NoSpace).then(|| space.clone()),
            joining: None,
            spaces: vec![space],
            device: ThisDevice {
                name: "desk".into(),
                fingerprint: Some("0bfc-3b74-63db-366b-49de".into()),
            },
            map_port: false,
            status: None,
        }
    }

    #[test]
    fn each_phase_says_what_it_is_and_what_to_do() {
        let places = Places::default();
        for (phase, part) in [
            (Phase::NoSpace, "meshnet join <key>"),
            (Phase::Waiting, "0bfc-3b74-63db-366b-49de"),
            (Phase::Paused, "meshnet resume"),
            (Phase::Refused, "each minute"),
            (Phase::CutOff, "whether the control server runs"),
            (Phase::Failed, "remove what is in the way"),
        ] {
            let view = view(&state(phase, None), &places);
            assert!(view.contains(part), "{view}");
            assert!(view.starts_with("NOT connected for 1 min 1 s"), "{view}");
        }
        for phase in ALL {
            let finding = finding(&state(phase, Some("the words of the service")), &places);
            assert!(finding.advice.is_some());
            let has_words = !matches!(phase, Phase::NoSpace | Phase::Connected | Phase::Paused);
            assert_eq!(finding.seen.contains("the words"), has_words, "{phase:?}");
        }
        let mut damaged = state(Phase::Failed, Some("spaces.json is damaged"));
        damaged.space = None;
        let view = view(&damaged, &places);
        assert!(
            view.contains("spaces.json is damaged") && view.contains("begins empty"),
            "{view}"
        );
        // Not everything that is not there yet is a problem.
        let first = finding(&state(Phase::Connecting, None), &places);
        assert_eq!(first.level, Level::Note);
    }

    #[test]
    fn whoever_may_not_change_anything_is_told_to_use_sudo() {
        let mut state = state(Phase::Paused, None);
        state.may_change = false;
        let advice = finding(&state, &Places::default()).advice.unwrap();
        let expected = if cfg!(windows) {
            "meshnet resume"
        } else {
            "sudo meshnet resume"
        };
        assert_eq!(advice, expected);
    }
}
