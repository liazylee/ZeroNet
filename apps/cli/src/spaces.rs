//! Join, leave, pause and the port at the router: what the service does, and how it goes.

use std::{io, time::Duration};

use meshnet_telemetry::{
    Command as Order, FetchError, Phase, PortMapping, Refused, RefusedKind, Reply, Space, State,
    Text, command, printable_json,
};
use tokio::time::{Instant, sleep};

use crate::{
    Command, Places, Request, complain, complain_nobody, diagnose, exit, phase, print, shell,
};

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
            space: find(space, &look(places).await?, places)?,
        },
        Command::Leave { space: Some(space) } => Order::Leave {
            space: Some(find(space, &look(places).await?, places)?),
        },
        Command::Leave { space: None } => Order::Leave { space: None },
        Command::Pause => Order::Pause,
        Command::Resume => Order::Resume,
        Command::PortMapping { on: Some(on) } => Order::MapPort { on: *on },
        Command::PortMapping { on: None }
        | Command::Spaces
        | Command::Status
        | Command::Peers
        | Command::Diagnose => Order::Look,
    };
    let before = match &order {
        Order::Leave { .. } => Some(look(places).await?),
        _ => None,
    };
    let Reply { refused, mut state } = tell(places, &order).await?;
    if let Some(refused) = refused {
        complain(&format!("error: {}", advise(&refused, &order, places)));
        return Err(exit::PROBLEM);
    }
    match order {
        Order::Join { .. } | Order::Use { .. } => {
            let joining = state.joining.as_ref().map(|joining| &joining.space);
            let chosen = joining
                .or(state.space.as_ref())
                .map(|space| space.id.clone());
            return settle(request, state, chosen).await;
        }
        // Another space may be joining all the while. It was not asked for.
        Order::Resume => return settle(request, state, None).await,
        Order::MapPort { on: true } => state = until_the_router_answers(places, state).await?,
        _ => {}
    }
    let code = match unreadable(&state) {
        Some(_) => exit::PROBLEM,
        None => exit::GOOD,
    };
    if request.json {
        return Ok(print_json(&state, code));
    }
    let text = match order {
        Order::Leave { space } => left(space, before.as_ref(), &state),
        Order::Pause => format!(
            "Paused. Nothing passes until: {}\nA restart of this computer ends the pause too.{}",
            shell::meshnet("resume", places),
            // It only puts services to sleep there.
            match cfg!(windows) {
                true => " Shutting it down and switching it on again may not.",
                false => "",
            }
        ),
        _ if matches!(request.command, Command::PortMapping { .. }) => port_mapping(&state, places),
        _ => list(&state, places),
    };
    Ok(print(&text, code))
}

/// Why the service itself does not know which spaces it has.
fn unreadable(state: &State) -> Option<&Text> {
    let knows_nothing = state.phase == Phase::Failed && state.spaces.is_empty();
    state.why.as_ref().filter(|_| knows_nothing)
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
        Order::MapPort { on: true } => "port-mapping on",
        Order::MapPort { on: false } => "port-mapping off",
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
        RefusedKind::NotUnderstood => {
            ". It is older than this program. Install the same release of both".into()
        }
        RefusedKind::BadKey | RefusedKind::BadName | RefusedKind::Failed | RefusedKind::Unknown => {
            String::new()
        }
    };
    format!("{}{advice}", refused.text)
}

/// The id of the space that somebody means by its id, its name, or the address of its server:
/// a space has no name until its server has let this device in.
fn find(wanted: &str, state: &State, places: &Places) -> Result<String, u8> {
    if let Some(why) = unreadable(state) {
        complain(&format!("error: {why}"));
        return Err(exit::PROBLEM);
    }
    let has_id = |space: &Space| space.id == wanted.into();
    let has_name = |space: &Space| space.name.as_ref() == Some(&wanted.into());
    // As in the key, where the usual port is left out.
    let has_server =
        |space: &Space| [wanted.into(), format!("{wanted}:443").into()].contains(&space.server);
    let ways: [&dyn Fn(&Space) -> bool; 3] = [&has_id, &has_name, &has_server];
    for is_meant in ways {
        let meant: Vec<_> = state
            .spaces
            .iter()
            .filter(|space| is_meant(space))
            .collect();
        match meant[..] {
            [] => {}
            [space] => return Ok(plain(&space.id)),
            [..] => {
                let ids: Vec<_> = meant.iter().map(|space| space.id.to_string()).collect();
                complain(&format!(
                    "error: this can be {} spaces. Use the id of one: {}",
                    meant.len(),
                    ids.join(", ")
                ));
                return Err(exit::PROBLEM);
            }
        }
    }
    complain(&format!(
        "error: this device remembers no space {:?}. This shows their names, ids and addresses: {}",
        Text::from(wanted).to_string(),
        shell::meshnet("spaces", places)
    ));
    Err(exit::PROBLEM)
}

/// Ids are hexadecimal digits, so nothing in them is replaced.
fn plain(id: &Text) -> String {
    id.to_string()
}

/// Looks until it is clear how it goes with the space that somebody has just chosen, or with the
/// one in use if none is named, or until nobody would look any longer. The service goes on in
/// any case.
async fn settle(request: &Request, mut state: State, chosen: Option<Text>) -> Result<u8, u8> {
    let places = &request.places;
    let start = Instant::now();
    loop {
        let outcome = match &chosen {
            Some(id) => Outcome::of(&state, id),
            None => Outcome::in_use(&state),
        };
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
        match state.space.as_ref() {
            Some(space) if space.id == *id => Self::in_use(state),
            _ => Self::Gone,
        }
    }

    fn in_use(state: &'a State) -> Self {
        match state.space.as_ref() {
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
        let why = match why {
            Some(why) => format!(": {why}"),
            None if *phase == Phase::Connecting => {
                ": the control server has not answered yet".into()
            }
            None => String::new(),
        };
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

/// A router that knows nothing of this needs a few seconds to be given up.
async fn until_the_router_answers(places: &Places, mut state: State) -> Result<State, u8> {
    let start = Instant::now();
    let is_open = |state: &State| {
        // Nobody is asked while nothing passes, and the document comes a moment later.
        let asks = state.phase == Phase::Connected && state.map_port;
        asks && matches!(found(state), None | Some(PortMapping::Asking))
    };
    while is_open(&state) && start.elapsed() < PATIENCE {
        sleep(LOOK_EVERY).await;
        state = look(places).await?;
    }
    Ok(state)
}

fn found(state: &State) -> Option<&PortMapping> {
    state.status.as_ref()?.device.port_mapping.as_ref()
}

fn port_mapping(state: &State, places: &Places) -> String {
    if unreadable(state).is_some() {
        return phase::view(state, places);
    }
    let switch = |word: &str| {
        let command = format!("port-mapping {word}");
        shell::meshnet_as_admin(&command, places, state.may_change)
    };
    if !state.map_port {
        return format!(
            "Port mapping is off: no router is asked for anything. Switch it on with: {}",
            switch("on")
        );
    }
    let what_came_of_it = match found(state) {
        None if state.phase != Phase::Connected => {
            "The router is asked as soon as this device is connected.".into()
        }
        None | Some(PortMapping::Asking) => "The router has not answered yet.".into(),
        Some(PortMapping::Open { address, protocol }) => format!(
            "The router passes on {address} to this device ({protocol}), and peers are told so."
        ),
        Some(PortMapping::Failed { why }) => {
            format!("It does not work here: {why}.\n{}", diagnose::PORT_MAPPING)
        }
    };
    format!(
        "Port mapping is on. {what_came_of_it}\nSwitch it off with: {}",
        switch("off")
    )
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
    if unreadable(state).is_some() {
        return phase::view(state, places);
    }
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
                let moving = joining.map(|j| format!(", joining again at {}", j.space.server));
                let phase = phase::word(state.phase);
                format!("in use, {phase}{}", moving.unwrap_or_default())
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
