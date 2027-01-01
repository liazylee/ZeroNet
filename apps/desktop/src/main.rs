//! `meshnet-app`: the window that shows how this computer is connected. People know it as
//! "MeshNet".
//!
//! `--commands <place>` asks a service elsewhere than at the usual place, for trying things out.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(any(windows, target_os = "macos"))]
fn main() -> std::process::ExitCode {
    let Err(error) = app::run() else {
        return std::process::ExitCode::SUCCESS;
    };
    meshnet_desktop::system::tell(&error);
    std::process::ExitCode::FAILURE
}

#[cfg(not(any(windows, target_os = "macos")))]
fn main() -> std::process::ExitCode {
    eprintln!("There is no app for this system. The command `meshnet` does the same.");
    std::process::ExitCode::FAILURE
}

#[cfg(any(windows, target_os = "macos"))]
mod app {
    use meshnet_desktop::{Service, Window, system};
    use meshnet_telemetry::Location;
    use tao::{
        dpi::LogicalSize,
        event::{Event, WindowEvent},
        event_loop::{ControlFlow, EventLoop},
        window::WindowBuilder,
    };

    /// Returns only if there can be no window.
    pub fn run() -> Result<(), String> {
        let elsewhere = place()?;
        // A window for another service is not a second one.
        #[cfg(windows)]
        if elsewhere.is_none() && !system::is_first() {
            return Ok(());
        }
        let service = match elsewhere {
            // Whoever names a place takes care of what is there.
            Some(commands) => Service {
                commands,
                start: |_| Ok(()),
            },
            None => Service {
                commands: Location::commands(),
                start: system::start_service,
            },
        };

        let event_loop = EventLoop::new();
        let window = WindowBuilder::new()
            .with_title("MeshNet")
            .with_inner_size(LogicalSize::new(440, 700))
            .with_min_inner_size(LogicalSize::new(340, 400));
        #[cfg(windows)]
        let window = {
            use tao::platform::windows::{IconExtWindows, WindowBuilderExtWindows};
            window
                .with_window_classname(system::WINDOW_CLASS)
                .with_window_icon(tao::window::Icon::from_resource(1, None).ok())
        };
        let window = Window::open(&event_loop, window, service, system::data_folder())
            .map_err(|error| no_window(&*error))?;
        #[cfg(target_os = "macos")]
        system::make_menu();

        event_loop.run(move |event, _, flow| {
            *flow = ControlFlow::Wait;
            match event {
                Event::WindowEvent { event, .. } => match event {
                    WindowEvent::CloseRequested => *flow = ControlFlow::Exit,
                    WindowEvent::Resized(_) => {
                        // Then the page only asks more often than necessary.
                        let _ = window.resized();
                    }
                    _ => {}
                },
                // Somebody clicks on the icon in the Dock.
                Event::Reopen { .. } => window.show(),
                _ => {}
            }
        })
    }

    fn place() -> Result<Option<Location>, String> {
        let mut arguments = std::env::args_os().skip(1);
        match (arguments.next(), arguments.next(), arguments.next()) {
            (None, ..) => Ok(None),
            (Some(option), Some(place), None) if option == "--commands" => {
                Location::try_from(place).map(Some)
            }
            _ => Err("usage: meshnet-app [--commands <place>]".into()),
        }
    }

    fn no_window(error: &dyn std::error::Error) -> String {
        if cfg!(windows) {
            format!(
                "MeshNet cannot open its window. It needs Microsoft Edge WebView2, a part of \
                 Windows 11 that an older Windows may lack. You find it at\n\
                 https://developer.microsoft.com/microsoft-edge/webview2\n\n\
                 MeshNet 无法打开窗口。它需要 Microsoft Edge WebView2，较旧的 Windows 可能没有，\
                 可从上面的网址安装。\n\n{error}"
            )
        } else {
            format!("cannot open the window: {error}")
        }
    }
}
