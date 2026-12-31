use std::{io, path::PathBuf, sync::Arc};

use tao::{event_loop::EventLoopWindowTarget, window::WindowBuilder};
use tokio::runtime::Runtime;
use wry::{NewWindowResponse, PermissionResponse, WebContext, WebView, WebViewBuilder};

use crate::{Service, page};

/// The page's address inside the window. Nobody else can load it.
const PROTOCOL: &str = "meshnet";
const PAGE: &str = "meshnet://localhost/";
/// What becomes of it on Windows, where WebView2 knows only `http`.
const PAGE_ON_WINDOWS: &str = "http://meshnet.localhost/";
/// The first is what `wry` always says. The second finds no address for any name but ours.
/// Otherwise the web view itself, not the page, talks to servers of Microsoft, Google and
/// Cloudflare when it starts. Microsoft does not promise that this stays possible. If it ends,
/// those connections are back, and nothing else changes.
#[cfg(windows)]
const ARGUMENTS: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection \
                         --host-resolver-rules=\"MAP * ~NOTFOUND , EXCLUDE meshnet.localhost\"";

/// The window with its page. The page asks for everything itself: see [`page::answer`].
pub struct Window {
    // In this order, because the page needs the window, and both the places after them.
    webview: WebView,
    window: tao::window::Window,
    _context: WebContext,
    _runtime: Runtime,
}

impl Window {
    /// `data` is a folder for what the web view keeps, such as the chosen language.
    pub fn open<T>(
        target: &EventLoopWindowTarget<T>,
        window: WindowBuilder,
        service: Service,
        data: PathBuf,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        // The web view would take the keyboard for a window that does not want it.
        let focused = window.window.focused;
        let window = window.build(target)?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()?;
        let service = Arc::new(service);
        let handle = runtime.handle().clone();
        let mut context = WebContext::new(Some(data));
        let builder = WebViewBuilder::new_with_web_context(&mut context)
            .with_asynchronous_custom_protocol(PROTOCOL.into(), move |_, request, responder| {
                let answer = page::answer(Arc::clone(&service), request);
                handle.spawn(async move { responder.respond(answer.await) });
            })
            .with_url(PAGE)
            .with_focused(focused)
            // A file that somebody drops on the window would be opened in it otherwise.
            .with_navigation_handler(|to| {
                to.starts_with(PAGE) || to.starts_with(PAGE_ON_WINDOWS) || to == "about:blank"
            })
            .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
            .with_download_started_handler(|_, _| false)
            .with_permission_handler(|_| PermissionResponse::Deny)
            // Or the web view would remember what somebody types, such as the name.
            .with_general_autofill_enabled(false)
            .with_devtools(false);
        #[cfg(windows)]
        let builder = {
            use wry::{ScrollBarStyle, WebViewBuilderExtWindows};
            builder
                // Such as F5 and Ctrl-P. Copying and pasting still work.
                .with_browser_accelerator_keys(false)
                .with_additional_browser_args(ARGUMENTS)
                .with_scroll_bar_style(ScrollBarStyle::FluentOverlay)
        };
        let webview = builder.build(&window)?;
        Ok(Self {
            webview,
            window,
            _context: context,
            _runtime: runtime,
        })
    }

    /// Call this whenever the size changes. The page asks for nothing while nobody can see it,
    /// and on Windows it does not notice by itself that the window was minimized.
    pub fn resized(&self) -> io::Result<()> {
        #[cfg(windows)]
        self.webview
            .set_visible(!self.window.is_minimized())
            .map_err(io::Error::other)?;
        Ok(())
    }

    /// Brings it back to the front.
    pub fn show(&self) {
        self.window.set_minimized(false);
        self.window.set_focus();
    }

    pub fn window(&self) -> &tao::window::Window {
        &self.window
    }

    pub fn webview(&self) -> &WebView {
        &self.webview
    }
}
