//! Makes the service, or takes it away. The graphical installer copies the programs and calls
//! this, with the rights of an administrator.
//!
//! Before there was a service, a scheduled task ran the agent, with its join line in a file
//! `run.cmd`. Whoever has that keeps their place: it is stopped, and deleted only when the
//! service has answered. If anything goes wrong before that, it runs again as before.

use std::{
    fs, io,
    path::{Path, PathBuf},
    thread::sleep,
    time::{Duration, Instant},
};

use meshnet_telemetry::{Command, Location, State, command};
use windows_service::{
    service::{
        Service, ServiceAccess, ServiceAction, ServiceActionType, ServiceErrorControl,
        ServiceFailureActions, ServiceFailureResetPeriod, ServiceInfo, ServiceStartType,
        ServiceState, ServiceType,
    },
    service_manager::{ServiceManager, ServiceManagerAccess},
};
use windows_sys::Win32::UI::Shell::IsUserAnAdmin;

use super::{
    SERVICE, data_folder, firewall, is_same, known_folder, processes, program_folder, run,
    security, security::Found,
};
use crate::{
    control::usable_key,
    service::spaces::{self, Entry},
};

/// Of the installation from before.
const TASK: &str = r"\MeshNet";
const PATIENCE: Duration = Duration::from_secs(40);
/// A slow answer must not look like "there is no such task".
const PATIENCE_WITH_TASKS: Duration = Duration::from_secs(60);

/// What the task was started with.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Old {
    /// `None` if there is only a task, whose file is gone.
    place: Option<(String, String)>,
}

/// Each step of an installation. The real one changes this computer, which a test must not do.
trait Computer {
    fn make_private_folder(&self) -> Result<(), String>;
    fn old(&self) -> Result<Option<Old>, String>;
    /// It must not start again by itself, but can be started again.
    fn stop_old(&self) -> Result<(), String>;
    fn start_old(&self) -> Result<(), String>;
    fn remove_old(&self);
    /// Returns whether there was something to do.
    fn adopt(&self, key: &str, name: &str) -> Result<bool, String>;
    fn undo_adopt(&self);
    fn is_registered(&self) -> bool;
    fn stop_service(&self) -> Result<(), String>;
    fn register_service(&self) -> Result<(), String>;
    fn start_service(&self) -> Result<(), String>;
    fn delete_service(&self) -> Result<(), String>;
    fn look(&self) -> Result<State, String>;
}

fn install_on(computer: &impl Computer) -> Result<State, String> {
    computer.make_private_folder()?;
    let old = computer.old()?;
    let was_there = computer.is_registered();
    computer.stop_service()?;
    let mut adopted = false;
    let result = (|| {
        if let Some(old) = &old {
            computer.stop_old()?;
            if let Some((key, name)) = &old.place {
                adopted = computer.adopt(key, name)?;
            }
        }
        computer.register_service()?;
        computer.start_service()?;
        let state = computer.look()?;
        match adopted && state.space.is_none() {
            true => Err("the service does not know the space from before".into()),
            false => Ok(state),
        }
    })();
    if result.is_err() {
        // As it was. What fails here cannot be helped, and the first error says more.
        if !was_there {
            // Or it would start with Windows, although nobody has installed it.
            let _ = computer.delete_service();
        }
        if adopted {
            computer.undo_adopt();
        }
    }
    match (&result, old) {
        (Ok(_), Some(_)) => computer.remove_old(),
        (Err(_), Some(_)) => {
            let _ = computer.start_old();
        }
        (_, None) => {}
    }
    result
}

/// So that somebody can replace the programs. [`start_on`] is the way back.
fn stop_on(computer: &impl Computer) -> Result<(), String> {
    computer.stop_service()?;
    match computer.old()? {
        Some(_) => computer.stop_old(),
        None => Ok(()),
    }
}

fn start_on(computer: &impl Computer) -> Result<(), String> {
    if computer.is_registered() {
        computer.start_service()
    } else if computer.old()?.is_some() {
        computer.start_old()
    } else {
        Err("MeshNet is not installed".into())
    }
}

pub(crate) fn install() -> Result<(), String> {
    let computer = ThisComputer::new()?;
    let program = &computer.program;
    // The service runs with all rights. Whoever could replace its file would have them too.
    let programs = known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_ProgramFiles)?;
    if !program.ancestors().any(|above| is_same(above, &programs)) {
        return Err(format!(
            "{} must be inside {}, where only administrators can change it",
            program.display(),
            programs.display()
        ));
    }
    let driver = program.with_file_name("wintun.dll");
    if !driver.is_file() {
        return Err(format!("{} is missing", driver.display()));
    }
    let state = install_on(&computer)?;
    println!("The MeshNet service is installed. It runs, and starts with Windows.");
    match state.space {
        Some(space) => println!("This device is in the space at {}.", space.server),
        None => println!("It is in no space yet."),
    }
    Ok(())
}

pub(crate) fn stop() -> Result<(), String> {
    stop_on(&ThisComputer::new()?)
}

pub(crate) fn start() -> Result<(), String> {
    start_on(&ThisComputer::new()?)
}

/// `forget` also takes the keys of this device and its spaces. Afterwards it is a new device.
pub(crate) fn uninstall(forget: bool) -> Result<(), String> {
    let computer = ThisComputer::new()?;
    computer.delete_service()?;
    computer.stop_old()?;
    computer.remove_old();
    firewall::remove(firewall::RULE);
    println!("The MeshNet service is removed.");
    let data = &computer.data;
    let place = data.display();
    if forget {
        delete(data).map_err(|error| format!("the keys are still in {place}: {error}"))?;
        println!("The keys of this device and its spaces are deleted.");
        return Ok(());
    }
    match security::look(data)? {
        Found::Private | Found::Readable => {
            for log in ["agent.log", "agent.old.log"] {
                match fs::remove_file(data.join(log)) {
                    Err(error) if error.kind() != io::ErrorKind::NotFound => {
                        return Err(format!("cannot delete {log} in {place}: {error}"));
                    }
                    _ => {}
                }
            }
            println!(
                "The keys of this device and its spaces stay in {place}. With them, a new \
                 installation is the same device."
            );
        }
        Found::Nothing => {}
        // Somebody else could lead us elsewhere.
        Found::Open | Found::NoFolder => println!("{place} stays as it is."),
    }
    Ok(())
}

/// Whoever else may use the folder: somebody wants the keys to be gone, and believes it when we
/// say so. Of a link, only the link goes. What it leads to is not ours.
fn delete(data: &Path) -> io::Result<()> {
    match security::is_folder(data) {
        Ok(true) => fs::remove_dir_all(data), // follows no links that are in there
        Ok(false) => fs::remove_dir(data).or_else(|_| fs::remove_file(data)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

struct ThisComputer {
    /// The one that runs now, and that Windows will start.
    program: PathBuf,
    data: PathBuf,
    /// In the installation from before, and usually still.
    old_agent: PathBuf,
    old_runner: PathBuf,
}

impl ThisComputer {
    #[allow(unsafe_code)]
    fn new() -> Result<Self, String> {
        // SAFETY: it has no arguments and only looks at our own process.
        if unsafe { IsUserAnAdmin() } == 0 {
            return Err("this needs the rights of an administrator".into());
        }
        let programs = program_folder()?;
        Ok(Self {
            program: std::env::current_exe()
                .map_err(|error| format!("cannot find out where this program is: {error}"))?,
            data: data_folder()?,
            old_agent: programs.join("meshnet-agent.exe"),
            old_runner: programs.join("run.cmd"),
        })
    }
}

fn task(arguments: &[&str]) -> Result<(), String> {
    run("schtasks.exe", arguments, PATIENCE_WITH_TASKS)
}

fn is_a_task() -> bool {
    task(&["/Query", "/TN", TASK]).is_ok()
}

fn explain(error: windows_service::Error) -> String {
    match error {
        windows_service::Error::Winapi(error) => format!("the service {SERVICE}: {error}"),
        other => format!("the service {SERVICE}: {other}"),
    }
}

/// `None` if there is no such service.
fn open_service(rights: ServiceAccess) -> Result<Option<Service>, String> {
    const ERROR_SERVICE_DOES_NOT_EXIST: i32 = 1060;
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .map_err(explain)?;
    match manager.open_service(SERVICE, rights) {
        Ok(service) => Ok(Some(service)),
        Err(windows_service::Error::Winapi(error))
            if error.raw_os_error() == Some(ERROR_SERVICE_DOES_NOT_EXIST) =>
        {
            Ok(None)
        }
        Err(error) => Err(explain(error)),
    }
}

fn state(service: &Service) -> Result<ServiceState, String> {
    Ok(service.query_status().map_err(explain)?.current_state)
}

/// Between two states Windows tells a service nothing.
fn hears_nothing(error: &io::Error) -> bool {
    const ERROR_SERVICE_CANNOT_ACCEPT_CTRL: i32 = 1061;
    const ERROR_SERVICE_NOT_ACTIVE: i32 = 1062;
    matches!(
        error.raw_os_error(),
        Some(ERROR_SERVICE_CANNOT_ACCEPT_CTRL | ERROR_SERVICE_NOT_ACTIVE)
    )
}

fn registration(program: &Path, data: &Path) -> ServiceInfo {
    ServiceInfo {
        name: SERVICE.into(),
        display_name: SERVICE.into(),
        service_type: ServiceType::OWN_PROCESS,
        start_type: ServiceStartType::AutoStart,
        error_control: ServiceErrorControl::Normal,
        executable_path: program.into(),
        // Quoted where they need it.
        launch_arguments: vec!["windows-service".into(), data.into()],
        dependencies: Vec::new(),
        account_name: None, // the system itself
        account_password: None,
    }
}

impl Computer for ThisComputer {
    fn make_private_folder(&self) -> Result<(), String> {
        security::private_folder(&self.data)
    }

    fn old(&self) -> Result<Option<Old>, String> {
        match fs::read_to_string(&self.old_runner) {
            Ok(text) => {
                let place = place_in(&text).ok_or_else(|| {
                    let file = self.old_runner.display();
                    format!("{file} is not what the installer from before has written")
                })?;
                Ok(Some(Old { place: Some(place) }))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                Ok(is_a_task().then_some(Old { place: None }))
            }
            Err(error) => {
                let file = self.old_runner.display();
                Err(format!("cannot read {file}: {error}"))
            }
        }
    }

    fn stop_old(&self) -> Result<(), String> {
        if is_a_task() {
            task(&["/Change", "/TN", TASK, "/DISABLE"])?;
            // Fails if it does not run. Whether it does is what the next lines look at.
            let _ = task(&["/End", "/TN", TASK]);
        }
        processes::end_all(&self.old_agent).map_err(|error| error.to_string())
    }

    fn start_old(&self) -> Result<(), String> {
        task(&["/Change", "/TN", TASK, "/ENABLE"])?;
        task(&["/Run", "/TN", TASK])
    }

    fn remove_old(&self) {
        // The service has answered. What stays behind is disabled or never used.
        if is_a_task()
            && let Err(error) = task(&["/Delete", "/TN", TASK, "/F"])
        {
            println!("note: the task from before stays, disabled: {error}");
        }
        let _ = fs::remove_file(&self.old_runner);
        firewall::remove(firewall::RULE_FROM_BEFORE);
    }

    fn adopt(&self, key: &str, name: &str) -> Result<bool, String> {
        if self.data.join(spaces::FILE).exists() {
            println!("note: this device has a list of spaces already, and keeps it.");
            return Ok(false);
        }
        let entry = Entry {
            key: usable_key(key).map_err(|error| error.to_string())?,
            name: name
                .parse()
                .map_err(|error| format!("the name from before: {error}"))?,
            space: None,
        };
        spaces::adopt(&self.data, entry).map(|_| true)
    }

    fn undo_adopt(&self) {
        let _ = fs::remove_file(self.data.join(spaces::FILE));
    }

    fn is_registered(&self) -> bool {
        open_service(ServiceAccess::QUERY_STATUS).is_ok_and(|service| service.is_some())
    }

    fn stop_service(&self) -> Result<(), String> {
        let rights = ServiceAccess::QUERY_STATUS | ServiceAccess::STOP;
        let Some(service) = open_service(rights)? else {
            return Ok(());
        };
        // It is told once. After that it may go on saying that it runs, until it has the time to
        // stop, and Windows would refuse to tell it again.
        let mut is_told = false;
        let start = Instant::now();
        while state(&service)? != ServiceState::Stopped {
            if !is_told {
                match service.stop() {
                    Ok(_) => is_told = true,
                    // Somebody else has told it, it is only starting, or it has just ended.
                    Err(windows_service::Error::Winapi(error)) if hears_nothing(&error) => {}
                    Err(error) => return Err(explain(error)),
                }
            }
            if start.elapsed() > PATIENCE {
                return Err(format!("the service {SERVICE} does not stop"));
            }
            sleep(Duration::from_millis(100));
        }
        processes::let_all_end(&self.old_agent).map_err(|error| error.to_string())
    }

    fn register_service(&self) -> Result<(), String> {
        let info = registration(&self.program, &self.data);
        let service = match open_service(ServiceAccess::ALL_ACCESS)? {
            Some(service) => {
                service.change_config(&info).map_err(explain)?;
                service
            }
            None => {
                let rights = ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE;
                ServiceManager::local_computer(None::<&str>, rights)
                    .and_then(|manager| manager.create_service(&info, ServiceAccess::ALL_ACCESS))
                    .map_err(explain)?
            }
        };
        service
            .set_description("Connects this computer to its MeshNet space.")
            .map_err(explain)?;
        let again_after = |seconds| ServiceAction {
            action_type: ServiceActionType::Restart,
            delay: Duration::from_secs(seconds),
        };
        service
            .update_failure_actions(ServiceFailureActions {
                reset_period: ServiceFailureResetPeriod::After(Duration::from_secs(24 * 3600)),
                reboot_msg: None,
                command: None,
                // The last one also counts for every time after it.
                actions: Some(vec![again_after(5), again_after(15), again_after(60)]),
            })
            .and_then(|()| service.set_failure_actions_on_non_crash_failures(true))
            .map_err(explain)?;
        security::protect_service(&service).map_err(|error| format!("the service: {error}"))
    }

    fn start_service(&self) -> Result<(), String> {
        const ERROR_SERVICE_ALREADY_RUNNING: i32 = 1056;
        let rights = ServiceAccess::QUERY_STATUS | ServiceAccess::START;
        let service = open_service(rights)?.ok_or("there is no service")?;
        let mut is_started = false;
        let start = Instant::now();
        loop {
            let found = state(&service)?;
            if found == ServiceState::Running {
                return Ok(());
            }
            let has_ended = is_started && found == ServiceState::Stopped;
            if has_ended || start.elapsed() > PATIENCE {
                return Err(format!("the service {SERVICE} is {found:?}, not Running"));
            }
            // Until now it may have been about to stop.
            if found == ServiceState::Stopped {
                match service.start::<&str>(&[]) {
                    Ok(()) => is_started = true,
                    // Windows itself starts it again after a failure.
                    Err(windows_service::Error::Winapi(error))
                        if error.raw_os_error() == Some(ERROR_SERVICE_ALREADY_RUNNING) => {}
                    Err(error) => return Err(explain(error)),
                }
            }
            sleep(Duration::from_millis(100));
        }
    }

    fn delete_service(&self) -> Result<(), String> {
        self.stop_service()?;
        match open_service(ServiceAccess::DELETE)? {
            Some(service) => service.delete().map_err(explain),
            None => Ok(()),
        }
    }

    fn look(&self) -> Result<State, String> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| error.to_string())?;
        // It says that it runs only when its places answer. So no second try is needed.
        let reply = runtime.block_on(command(&Location::commands(), &Command::Look));
        reply
            .map(|reply| reply.state)
            .map_err(|error| format!("the service does not answer: {error}"))
    }
}

/// The join line and the name in the file that the old installer wrote.
fn place_in(runner: &str) -> Option<(String, String)> {
    let line = runner
        .lines()
        .find(|line| line.contains(r#"" connect ""#))?;
    let words: Vec<_> = line.split('"').collect();
    match words[..] {
        ["", agent, " connect ", _, " ", key, " ", name, ..]
            if agent.ends_with("meshnet-agent.exe") =>
        {
            Some((key.into(), name.into()))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, os::windows::fs::OpenOptionsExt};

    use meshnet_telemetry::{Phase, Space, ThisDevice};

    use super::*;

    const LINE: &str = "https://mesh.example.org:443#0101,public-ca";

    /// Writes down what it is told, and fails at one step.
    #[derive(Default)]
    struct Pretend {
        old: Option<Old>,
        is_registered: bool,
        fails_at: &'static str,
        /// What the service says about its space.
        knows_no_space: bool,
        has_spaces: bool,
        steps: RefCell<Vec<&'static str>>,
    }

    impl Pretend {
        fn step(&self, name: &'static str) -> Result<(), String> {
            self.steps.borrow_mut().push(name);
            match name == self.fails_at {
                true => Err(format!("{name} failed")),
                false => Ok(()),
            }
        }

        fn install(self) -> (Result<State, String>, String) {
            let result = install_on(&self);
            (result, self.steps.into_inner().join(", "))
        }
    }

    impl Computer for Pretend {
        fn make_private_folder(&self) -> Result<(), String> {
            self.step("folder")
        }
        fn old(&self) -> Result<Option<Old>, String> {
            Ok(self.old.clone())
        }
        fn stop_old(&self) -> Result<(), String> {
            self.step("stop old")
        }
        fn start_old(&self) -> Result<(), String> {
            self.step("start old")
        }
        fn remove_old(&self) {
            self.step("remove old").unwrap();
        }
        fn adopt(&self, key: &str, name: &str) -> Result<bool, String> {
            assert_eq!((key, name), (LINE, "desk"));
            self.step("adopt").map(|()| !self.has_spaces)
        }
        fn undo_adopt(&self) {
            self.step("undo adopt").unwrap();
        }
        fn is_registered(&self) -> bool {
            self.is_registered
        }
        fn stop_service(&self) -> Result<(), String> {
            self.step("stop")
        }
        fn register_service(&self) -> Result<(), String> {
            self.step("register")
        }
        fn start_service(&self) -> Result<(), String> {
            self.step("start")
        }
        fn delete_service(&self) -> Result<(), String> {
            self.step("delete")
        }
        fn look(&self) -> Result<State, String> {
            self.step("look")?;
            Ok(State {
                release: "0".into(),
                may_change: true,
                phase: Phase::Connecting,
                for_seconds: 0,
                why: None,
                space: (!self.knows_no_space).then(|| Space {
                    id: "0101".into(),
                    name: None,
                    server: "mesh.example.org:443".into(),
                }),
                joining: None,
                spaces: Vec::new(),
                device: ThisDevice {
                    name: "desk".into(),
                    fingerprint: None,
                },
                map_port: false,
                status: None,
            })
        }
    }

    fn from_before() -> Option<Old> {
        Some(Old {
            place: Some((LINE.into(), "desk".into())),
        })
    }

    #[test]
    fn the_old_one_goes_only_after_the_new_one_has_answered() {
        let old = from_before();
        let (result, steps) = Pretend {
            old,
            ..Default::default()
        }
        .install();
        result.unwrap();
        assert_eq!(
            steps,
            "folder, stop, stop old, adopt, register, start, look, remove old"
        );
    }

    #[test]
    fn whatever_fails_the_old_one_runs_again() {
        let undone = [
            ("stop old", "delete, start old"),
            ("adopt", "delete, start old"),
            ("register", "delete, undo adopt, start old"),
            ("start", "delete, undo adopt, start old"),
            ("look", "delete, undo adopt, start old"),
        ];
        for (fails_at, end) in undone {
            let old = from_before();
            let (result, steps) = Pretend {
                old,
                fails_at,
                ..Default::default()
            }
            .install();
            assert_eq!(result.unwrap_err(), format!("{fails_at} failed"));
            assert!(steps.ends_with(end), "{fails_at}: {steps}");
            assert!(!steps.contains("remove old"));
        }
        // It runs, but has not understood where this device belongs.
        let old = from_before();
        let (result, steps) = Pretend {
            old,
            knows_no_space: true,
            ..Default::default()
        }
        .install();
        assert!(result.unwrap_err().contains("the space from before"));
        assert!(steps.ends_with("delete, undo adopt, start old"), "{steps}");
        // What somebody has done since then is never deleted.
        let old = from_before();
        let (_, steps) = Pretend {
            old,
            has_spaces: true,
            is_registered: true,
            fails_at: "look",
            ..Default::default()
        }
        .install();
        assert!(steps.ends_with("look, start old"), "{steps}");
    }

    /// Nobody would expect it after a restart: the installer has said that it is not there.
    #[test]
    fn a_first_installation_that_fails_leaves_no_service() {
        for fails_at in ["register", "start", "look"] {
            let install = |is_registered| {
                let computer = Pretend {
                    fails_at,
                    is_registered,
                    ..Default::default()
                };
                let (result, steps) = computer.install();
                assert_eq!(result.unwrap_err(), format!("{fails_at} failed"));
                steps
            };
            let steps = install(false);
            assert!(steps.ends_with(&format!("{fails_at}, delete")), "{steps}");
            // One that was there before stays, for the programs from before.
            let steps = install(true);
            assert!(steps.ends_with(fails_at), "{steps}");
        }
    }

    #[test]
    fn a_second_run_is_an_upgrade_and_a_folder_of_others_changes_nothing() {
        let (result, steps) = Pretend {
            is_registered: true,
            ..Default::default()
        }
        .install();
        result.unwrap();
        assert_eq!(steps, "folder, stop, register, start, look");
        let old = from_before();
        let (result, steps) = Pretend {
            old,
            fails_at: "folder",
            ..Default::default()
        }
        .install();
        result.unwrap_err();
        assert_eq!(steps, "folder");
        // Only a task, whose file is gone. There is nothing to take over.
        let old = Some(Old { place: None });
        let (result, steps) = Pretend {
            old,
            ..Default::default()
        }
        .install();
        result.unwrap();
        assert_eq!(
            steps,
            "folder, stop, stop old, register, start, look, remove old"
        );
    }

    #[test]
    fn for_new_programs_everything_can_be_stopped_and_started_again() {
        let steps = |computer: &Pretend| computer.steps.take().join(", ");
        let old = Pretend {
            old: from_before(),
            ..Default::default()
        };
        stop_on(&old).unwrap();
        start_on(&old).unwrap();
        assert_eq!(steps(&old), "stop, stop old, start old");
        let new = Pretend {
            is_registered: true,
            ..Default::default()
        };
        stop_on(&new).unwrap();
        start_on(&new).unwrap();
        assert_eq!(steps(&new), "stop, start");
        assert!(start_on(&Pretend::default()).is_err());
    }

    /// As `packaging/windows/install.ps1` wrote it until this version.
    #[test]
    fn line_and_name_are_read_from_the_old_file() {
        let data = r"C:\ProgramData\MeshNet";
        let text = format!(
            "@echo off\r\nrem Written by install.ps1 of MeshNet.\r\n\
             move /y \"{data}\\agent.log\" \"{data}\\agent.old.log\" >nul 2>&1\r\n\
             \"C:\\Program Files\\MeshNet\\meshnet-agent.exe\" connect \"{data}\\node\" \"{LINE}\" \
             \"desk\" >\"{data}\\agent.log\" 2>&1\r\n"
        );
        assert_eq!(place_in(&text), Some((LINE.into(), "desk".into())));
        for other in [
            "",
            "@echo off",
            "\"C:\\x.exe\" connect \"a\" \"b\" \"c\"",
            "\" connect \"",
        ] {
            assert_eq!(place_in(other), None, "{other}");
        }
    }

    /// What Windows splits at a space could start another program, such as `C:\Program.exe`.
    #[test]
    fn the_service_is_registered_with_everything_in_one_place() {
        let program = Path::new(r"C:\Program Files\MeshNet\meshnet-agent.exe");
        let info = registration(program, Path::new(r"C:\ProgramData\MeshNet"));
        assert_eq!(info.executable_path, program);
        assert_eq!(info.start_type, ServiceStartType::AutoStart);
        let arguments = [r"windows-service", r"C:\ProgramData\MeshNet"];
        assert_eq!(info.launch_arguments, arguments);
        assert_eq!(info.account_name, None);
    }

    #[test]
    fn forgetting_deletes_the_keys_and_nothing_elsewhere() {
        let folder = std::env::temp_dir().join(format!("st15-forget-{}", std::process::id()));
        let (data, elsewhere) = (folder.join("data"), folder.join("elsewhere"));
        let link_to_elsewhere = |link: &Path| {
            let words = ["/d", "/c", "mklink", "/J"].map(std::ffi::OsStr::new);
            let words = [&words[..], &[link.as_os_str(), elsewhere.as_os_str()]].concat();
            run("cmd.exe", &words, PATIENCE).unwrap();
        };
        fs::create_dir_all(data.join("node")).unwrap();
        fs::create_dir(&elsewhere).unwrap();
        for file in [
            data.join("node").join("tunnel.key"),
            elsewhere.join("theirs"),
        ] {
            fs::write(file, "x").unwrap();
        }
        // A folder in which others may write, as this one, is no reason to keep the keys.
        link_to_elsewhere(&data.join("link"));
        assert_eq!(security::look(&data), Ok(Found::Open));
        delete(&data).unwrap();
        assert!(!data.exists());
        link_to_elsewhere(&data);
        assert_eq!(security::look(&data), Ok(Found::NoFolder));
        delete(&data).unwrap();
        assert!(fs::symlink_metadata(&data).is_err());
        assert!(elsewhere.join("theirs").exists());
        // Nothing to do is fine. But if it does not work, nobody hears that it did.
        delete(&data).unwrap();
        fs::create_dir(&data).unwrap();
        let mut alone = fs::OpenOptions::new();
        alone.write(true).create_new(true).share_mode(0);
        let in_use = alone.open(data.join("tunnel.key")).unwrap();
        assert!(delete(&data).is_err());
        drop(in_use);
        fs::remove_dir_all(&folder).unwrap();
    }

    /// Only the first look, which every command begins with: whoever runs the tests as an
    /// administrator must not lose their installation.
    #[test]
    fn without_administrator_rights_nothing_is_tried() {
        // Windows tells everybody where these are.
        assert!(data_folder().unwrap().ends_with("MeshNet"));
        let programs = &windows_sys::Win32::UI::Shell::FOLDERID_ProgramFiles;
        assert!(known_folder(programs).unwrap().is_dir());
        // SAFETY: it has no arguments and only looks at our own process.
        #[allow(unsafe_code)]
        let is_administrator = unsafe { IsUserAnAdmin() } != 0;
        assert_eq!(ThisComputer::new().is_ok(), is_administrator);
    }
}
