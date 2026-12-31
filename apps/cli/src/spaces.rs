//! Join, leave, pause: what the service does, and how it goes.

use std::{io, time::Duration};

use meshnet_telemetry::{
    Command as Order, FetchError, Phase, Refused, RefusedKind, Reply, Space, State, Text, command,
    printable_json,
};
use tokio::time::{Instant, sleep};

use crate::{Command, Places, Request, complain, complain_nobody, exit, phase, print, shell};

/// How long somebody looks at a terminal in which nothing happens.
const PATIENCE: Duration = Duration::from_secs(20);
const LOOK_EVERY: Duration = Duration::from_millis(300);

pub async fn run(request: &Request) -> u8 {
    match carry_out(request).await {
        Ok(code) | Err(code) => code,
    }
}

/// An error is a code too: whoever returns it has already said what is wrong.
async fn carry_out(request: &Request) -> Result<u8, u8> {
    let places = &request.places;
    let order = match &request.command {
        Command::Join { key, name } => Order::Join {
            key: key.clone(),
            name: name.clone(),
        },
        Command::Use { space } => Order::Use {
            space: find(space, &look(places).await?)?,
        },
        Command::Leave { space: Some(space) } => Order::Leave {
            space: Some(find(space, &look(places).await?)?),
        },
        Command::Leave { space: None } => Order::Leave { space: None },
        Command::Pause => Order::Pause,
        Command::Resume => Order::Resume,
        Command::Spaces | Command::Status | Command::Peers | Command::Diagnose => Order::Look,
    };
    let before = match &order {
        Order::Leave { .. } => Some(look(places).await?),
        _ => None,
    };
    let Reply { refused, state } = tell(places, &order).await?;
    if let Some(refused) = refused {
        complain(&format!("error: {}", advise(&refused, &order, places)));
        return Err(exit::PROBLEM);
    }
    let state = match order {
        Order::Join { .. } | Order::Use { .. } | Order::Resume => {
            return settle(request, state).await;
        }
        _ => state,
    };
    if request.json {
        return Ok(print_json(&state, exit::GOOD));
    }
    let text = match order {
        Order::Leave { space } => left(space, before.as_ref(), &state),
        Order::Pause => format!(
            "Paused. Nothing passes until: {}\nAfter a restart of this computer it connects again.",
            shell::meshnet("resume", places)
        ),
        _ => list(&state, places),
    };
    Ok(print(&text, exit::GOOD))
}

async fn tell(places: &Places, order: &Order) -> Result<Reply, u8> {
    let place = places.commands().expect("looked at while parsing");
    command(&place, order).await.map_err(|error| match error {
        FetchError::NotRunning => {
            complain_nobody(places);
            exit::NOT_RUNNING
        }
        error => {
            complain(&format!("error: {}", explain(&error)));
            exit::PROBLEM
        }
    })
}

async fn look(places: &Places) -> Result<State, u8> {
    Ok(tell(places, &Order::Look).await?.state)
}

/// Windows itself decides who may connect to the place for commands.
pub fn explain(error: &FetchError) -> String {
    match error {
        FetchError::Io(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            "not allowed. Only whoever is logged in at this computer may ask the service".into()
        }
        error => error.to_string(),
    }
}

fn advise(refused: &Refused, order: &Order, places: &Places) -> String {
    let again = match order {
        Order::Join { .. } => "join <key>",
        Order::Use { .. } => "use <space>",
        Order::Leave { .. } => "leave",
        Order::Pause => "pause",
        Order::Resume => "resume",
        Order::Look => "spaces",
    };
    let advice = match refused.kind {
        RefusedKind::NotAllowed => {
            let sudo = shell::meshnet_as_admin(again, places, false);
            return match cfg!(target_os = "macos") {
                true => format!(
                    "not allowed: only whoever is logged in at the screen of this Mac, and root. \
                     Use sudo: {sudo}"
                ),
                false => format!("not allowed. Use sudo: {sudo}"),
            };
        }
        RefusedKind::NoSpace => {
            format!(". Join one with: {}", shell::meshnet("join <key>", places))
        }
        RefusedKind::UnknownSpace => {
            format!(". This shows them: {}", shell::meshnet("spaces", places))
        }
        RefusedKind::BadKey
        | RefusedKind::BadName
        | RefusedKind::NotUnderstood
        | RefusedKind::Failed => String::new(),
    };
    format!("{}{advice}", refused.text)
}

/// The id of the space that somebody means by its name or id.
fn find(wanted: &str, state: &State) -> Result<String, u8> {
    let has_id = |space: &&Space| space.id == wanted.into();
    let has_name = |space: &&Space| space.name.as_ref() == Some(&wanted.into());
    if let Some(space) = state.spaces.iter().find(has_id) {
        return Ok(plain(&space.id));
    }
    let named: Vec<_> = state.spaces.iter().filter(has_name).collect();
    match named[..] {
        [space] => Ok(plain(&space.id)),
        [] => {
            complain(&format!(
                "error: this device remembers no space {:?}. `meshnet spaces` shows them",
                Text::from(wanted).to_string()
            ));
            Err(exit::PROBLEM)
        }
        [..] => {
            let ids: Vec<_> = named.iter().map(|space| space.id.to_string()).collect();
            complain(&format!(
                "error: {} spaces have this name. Use the id of one: {}",
                named.len(),
                ids.join(", ")
            ));
            Err(exit::PROBLEM)
        }
    }
}

/// Ids are hexadecimal digits, so nothing in them is replaced.
fn plain(id: &Text) -> String {
    id.to_string()
}

/// Looks until it is clear how it goes with the space that somebody has just chosen, or nobody
/// would look any longer. The service goes on in any case.
async fn settle(request: &Request, mut state: State) -> Result<u8, u8> {
    let places = &request.places;
    let joining = state.joining.as_ref().map(|joining| &joining.space);
    let Some(id) = joining
        .or(state.space.as_ref())
        .map(|space| space.id.clone())
    else {
        complain("error: the service does not say which space it joins");
        return Err(exit::PROBLEM);
    };
    let start = Instant::now();
    loop {
        let outcome = Outcome::of(&state, &id);
        if outcome.is_final() || start.elapsed() > PATIENCE {
            if request.json {
                return Ok(print_json(&state, outcome.code()));
            }
            return Ok(print(&outcome.text(&state, places), outcome.code()));
        }
        sleep(LOOK_EVERY).await;
        state = look(places).await?;
    }
}

/// How it goes with one space.
enum Outcome<'a> {
    /// Its phase, and why. `next` if it only wants to take the place of the one in use.
    Phase {
        space: &'a Space,
        phase: Phase,
        why: Option<&'a Text>,
        next: bool,
    },
    /// Somebody else has told the service something else.
    Gone,
}

impl<'a> Outcome<'a> {
    fn of(state: &'a State, id: &Text) -> Self {
        // The same space can be both, if its server has moved.
        if let Some(joining) = state.joining.as_ref().filter(|j| j.space.id == *id) {
            return Self::Phase {
                space: &joining.space,
                phase: joining.phase,
                why: joining.why.as_ref(),
                next: true,
            };
        }
        match state.space.as_ref().filter(|space| space.id == *id) {
            Some(space) => Self::Phase {
                space,
                phase: state.phase,
                why: state.why.as_ref(),
                next: false,
            },
            None => Self::Gone,
        }
    }

    fn is_final(&self) -> bool {
        match self {
            // At first it may only be slow.
            Self::Phase { phase, .. } => *phase != Phase::Connecting,
            Self::Gone => true,
        }
    }

    fn code(&self) -> u8 {
        match self {
            Self::Gone => exit::PROBLEM,
            Self::Phase { phase, .. } => match phase {
                Phase::Connected => exit::GOOD,
                Phase::Connecting | Phase::Waiting | Phase::Paused => exit::NOT_CONNECTED,
                _ => exit::PROBLEM,
            },
        }
    }

    fn text(&self, state: &State, places: &Places) -> String {
        let Self::Phase {
            space,
            phase,
            why,
            next,
        } = self
        else {
            return "Somebody has chosen another space in the meantime.".into();
        };
        let name = phase::name(space);
        let why = why.map(|why| format!(": {why}")).unwrap_or_default();
        let status = shell::meshnet("status", places);
        let mut text = match phase {
            Phase::Connected => {
                let address = state.status.as_ref().map(|status| status.device.address);
                let address = address.map(|a| format!(", with the address {a}"));
                format!(
                    "This device is in the space {name}, as {}{}.",
                    state.device.name,
                    address.unwrap_or_default()
                )
            }
            Phase::Waiting => {
                let fingerprint = state.device.fingerprint.as_ref();
                format!(
                    "The admin of {name} has to approve this device. Tell them its fingerprint:\n  \
                     {}\nIt connects by itself after that. This shows how it is: {status}",
                    fingerprint.map(ToString::to_string).unwrap_or_default()
                )
            }
            Phase::Connecting => {
                format!("{name}{why}\nIt goes on trying. This shows how it is: {status}")
            }
            Phase::Paused => format!(
                "This device is in the space {name}, but paused. Nothing passes until: {}",
                shell::meshnet("resume", places)
            ),
            Phase::Refused => format!(
                "{name} does not let this device in{why}\nIt asks again each minute. The admin can \
                 approve it."
            ),
            _ => format!("{name}{why}\nIt tries again by itself. This shows how it is: {status}"),
        };
        if *next && let Some(current) = &state.space {
            text += &format!(
                "\nUntil then this device stays in the space {}.",
                phase::name(current)
            );
        }
        text
    }
}

fn left(id: Option<String>, before: Option<&State>, now: &State) -> String {
    let space = before.and_then(|before| match id {
        Some(id) => before
            .spaces
            .iter()
            .find(|space| space.id == Text::from(id.as_str())),
        None => before.space.as_ref(),
    });
    let mut text = format!(
        "This device has forgotten the space {}. Its admin still sees it, and can remove it.",
        space.map(phase::name).unwrap_or_default()
    );
    text += &match &now.space {
        Some(current) => format!("\nIt is in the space {}.", phase::name(current)),
        None => "\nIt is in no space now.".into(),
    };
    text
}

fn list(state: &State, places: &Places) -> String {
    if state.spaces.is_empty() {
        let join = shell::meshnet_as_admin("join <key>", places, state.may_change);
        return format!("This device remembers no space. Join one with: {join}");
    }
    let is = |space: &Space, other: Option<&Space>| other.is_some_and(|o| o.id == space.id);
    let rows: Vec<_> = state
        .spaces
        .iter()
        .map(|space| {
            let joining = state.joining.as_ref().filter(|j| is(space, Some(&j.space)));
            let how = if is(space, state.space.as_ref()) {
                format!("in use, {}", phase::word(state.phase))
            } else if let Some(joining) = joining {
                format!("joining, {}", phase::word(joining.phase))
            } else {
                "-".into()
            };
            let name = space.name.as_ref().map_or("-".into(), ToString::to_string);
            [name, space.id.to_string(), space.server.to_string(), how]
        })
        .collect();
    crate::view::table(["NAME", "ID", "SERVER", "STATE"], rows)
}

fn print_json(state: &State, code: u8) -> u8 {
    let text = serde_json::to_string_pretty(state).expect("a state is always valid JSON");
    print(&printable_json(&text), code)
}
