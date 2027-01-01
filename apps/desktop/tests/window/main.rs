//! The real window with the real page and a service that is only played. Nobody sees the
//! window, and it never takes the keyboard.
//!
//! ```sh
//! MESHNET_PICTURES=$PWD/target/pictures cargo test -p meshnet-desktop --test window
//! ```
//!
//! leaves a picture of each state there, in both languages. With `MESHNET_DARK=1` as well, as
//! on a dark desktop.
#![cfg_attr(not(any(windows, target_os = "macos")), allow(unused))]

#[cfg(any(windows, target_os = "macos"))]
mod fake;
#[cfg(any(windows, target_os = "macos"))]
mod page;
#[cfg(any(windows, target_os = "macos"))]
mod states;

/// Says to a process which part of the test it is.
#[cfg(any(windows, target_os = "macos"))]
const GROUP: &str = "MESHNET_TEST_GROUP";

#[cfg(any(windows, target_os = "macos"))]
fn main() {
    use std::{panic, thread};

    use meshnet_desktop::{Service, Window};
    use page::{Page, Wish};
    use tao::{
        dpi::{LogicalPosition, LogicalSize},
        event::{Event, WindowEvent},
        event_loop::{ControlFlow, EventLoopBuilder},
        window::WindowBuilder,
    };

    // As if this were one ordinary test, for `cargo test -- --ignored` and the like.
    if std::env::args().any(|word| word == "--ignored" || word == "--list") {
        return;
    }
    // Most of the time a window waits for the next second. So several do it side by side, each
    // in a process of its own, because a process has only one first thread.
    let Ok(group) = std::env::var(GROUP) else {
        let program = std::env::current_exe().unwrap();
        let start = |group: usize| {
            let mut command = std::process::Command::new(&program);
            command.env(GROUP, group.to_string()).spawn().unwrap()
        };
        let windows: Vec<_> = (0..states::GROUPS.len()).map(start).collect();
        let good = |mut window: std::process::Child| window.wait().unwrap().success();
        let failed = windows.into_iter().map(good).filter(|good| !good).count();
        std::process::exit(i32::from(failed > 0));
    };
    #[cfg_attr(windows, allow(unused_mut))]
    let mut event_loop = EventLoopBuilder::<Wish>::with_user_event().build();
    #[cfg(target_os = "macos")]
    {
        use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
        event_loop.set_activation_policy(ActivationPolicy::Accessory);
        event_loop.set_activate_ignoring_other_apps(false);
    }
    let height: u32 = std::env::var("MESHNET_HEIGHT").map_or(700, |text| text.parse().unwrap());
    let window = WindowBuilder::new()
        .with_title("MeshNet")
        .with_inner_size(LogicalSize::new(440, height))
        .with_position(LogicalPosition::new(-8000, 0))
        .with_focused(false);
    #[cfg(windows)]
    let window = {
        use tao::platform::windows::{IconExtWindows, WindowBuilderExtWindows};
        window
            .with_skip_taskbar(true)
            .with_window_icon(tao::window::Icon::from_resource(1, None).ok())
    };
    let service = Service {
        commands: fake::place(),
        start: fake::start,
    };
    let data = format!("{}/window-{group}", env!("CARGO_TARGET_TMPDIR")).into();
    let window = Window::open(&event_loop, window, service, data).unwrap();
    #[cfg(windows)]
    if std::env::var_os("MESHNET_DARK").is_some() {
        use wry::WebViewExtWindows;
        window.window().set_theme(Some(tao::window::Theme::Dark));
        window.webview().set_theme(wry::Theme::Dark).unwrap();
    }

    let page = Page {
        proxy: event_loop.create_proxy(),
        pictures: std::env::var_os("MESHNET_PICTURES").map(Into::into),
        window: number(&window),
    };
    if let Some(folder) = &page.pictures {
        std::fs::create_dir_all(folder).unwrap();
    }
    thread::spawn(move || {
        let result = panic::catch_unwind(panic::AssertUnwindSafe(|| {
            states::check(&page, group.parse().unwrap())
        }));
        page.wish(Wish::Quit(i32::from(result.is_err())));
    });

    event_loop.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(Wish::Evaluate(script, answer)) => {
                let answer = move |value| drop(answer.send(value));
                let webview = window.webview();
                webview
                    .evaluate_script_with_callback(&script, answer)
                    .unwrap();
            }
            Event::UserEvent(Wish::Minimize(yes)) => minimize(&window, yes),
            Event::UserEvent(Wish::Quit(code)) => *flow = ControlFlow::ExitWithCode(code),
            Event::WindowEvent {
                event: WindowEvent::Resized(_),
                ..
            } => window.resized().unwrap(),
            _ => {}
        }
    });

    /// The usual way would give it the keyboard afterwards.
    #[cfg(windows)]
    #[allow(unsafe_code)]
    fn minimize(window: &Window, yes: bool) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SW_SHOWMINNOACTIVE, SW_SHOWNOACTIVATE, ShowWindow,
        };
        let how = if yes {
            SW_SHOWMINNOACTIVE
        } else {
            SW_SHOWNOACTIVATE
        };
        // SAFETY: the window is ours and open.
        unsafe { ShowWindow(number(window) as _, how) };
    }

    #[cfg(target_os = "macos")]
    fn minimize(window: &Window, yes: bool) {
        window.window().set_minimized(yes);
    }

    #[cfg(windows)]
    fn number(window: &Window) -> isize {
        use tao::platform::windows::WindowExtWindows;
        window.window().hwnd()
    }

    #[cfg(target_os = "macos")]
    fn number(_: &Window) -> isize {
        0
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn main() {}
