//! The same service as in a terminal, started and stopped by Windows.

use std::{
    ffi::OsString,
    path::PathBuf,
    sync::{Mutex, OnceLock},
    time::Duration,
};

use meshnet_telemetry::Location;
use tokio::sync::oneshot;
use windows_service::{
    define_windows_service,
    service::{
        ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus,
        ServiceType,
    },
    service_control_handler::{self, ServiceControlHandlerResult, ServiceStatusHandle},
    service_dispatcher,
};

use super::SERVICE;
use crate::{
    control::managed::CardKind,
    service::{self, Options},
};

/// How long Windows waits for a start or a stop before it says that we hang. Taking the card
/// and the firewall rule back needs a few seconds.
const PATIENCE: Duration = Duration::from_secs(30);

/// From our own registration, which only an administrator can change.
static FOLDER: OnceLock<PathBuf> = OnceLock::new();

define_windows_service!(entrance, serve);

/// Ends when the service has stopped. Fails if somebody else than Windows has started us.
pub(crate) fn run(folder: PathBuf) -> Result<(), String> {
    FOLDER.set(folder).expect("called once");
    service_dispatcher::start(SERVICE, entrance).map_err(|_| {
        "only Windows can start this. In a terminal: meshnet-agent service <folder>".to_owned()
    })
}

/// Whoever starts a service can give it arguments, and everybody who is logged in may start
/// this one. So they are not even looked at.
fn serve(_arguments: Vec<OsString>) {
    // Nobody says anything on it: that the other end is gone is enough.
    let (stop, stopped) = oneshot::channel::<()>();
    let stop = Mutex::new(Some(stop));
    let hears = move |control| match control {
        ServiceControl::Stop | ServiceControl::Shutdown => {
            if let Ok(mut stop) = stop.lock() {
                *stop = None;
            }
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
        _ => ServiceControlHandlerResult::NotImplemented,
    };
    let Ok(windows) = service_control_handler::register(SERVICE, hears) else {
        return; // Windows does not listen to us. It ends us after a while.
    };
    tell(windows, ServiceState::StartPending, 0);
    let folder = FOLDER.get().expect("set before Windows calls us");
    let options = Options {
        folder: folder.clone(),
        card: CardKind::SystemWithOpenDoor,
        status: Location::default(),
        commands: Location::commands(),
        log: Some(folder.join("agent.log")),
    };
    let ready = || tell(windows, ServiceState::Running, 0);
    let stop = || {
        Ok(async move {
            let _ = stopped.await;
            tell(windows, ServiceState::StopPending, 0);
        })
    };
    let result = service::run(options, ready, stop);
    // With an error, Windows starts us again after a while.
    tell(windows, ServiceState::Stopped, u32::from(result.is_err()));
}

fn tell(windows: ServiceStatusHandle, state: ServiceState, error: u32) {
    let pending = matches!(
        state,
        ServiceState::StartPending | ServiceState::StopPending
    );
    let _ = windows.set_service_status(ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: state,
        controls_accepted: match state {
            ServiceState::Running => ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN,
            _ => ServiceControlAccept::empty(),
        },
        exit_code: match error {
            0 => ServiceExitCode::NO_ERROR,
            error => ServiceExitCode::ServiceSpecific(error),
        },
        checkpoint: 0,
        wait_hint: if pending { PATIENCE } else { Duration::ZERO },
        process_id: None,
    });
}
