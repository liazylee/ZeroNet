//! What a person does with the window, done by a program.

use std::{
    path::PathBuf,
    sync::mpsc::{self, RecvTimeoutError},
    thread::sleep,
    time::{Duration, Instant},
};

use serde_json::Value;
use tao::event_loop::EventLoopProxy;

/// For the thread that has the window.
pub enum Wish {
    Evaluate(String, mpsc::Sender<String>),
    Minimize(bool),
    Quit(i32),
}

const PATIENCE: Duration = Duration::from_secs(8);

pub struct Page {
    pub proxy: EventLoopProxy<Wish>,
    /// Where pictures go, if somebody wants them.
    pub pictures: Option<PathBuf>,
    /// The window, for the picture.
    pub window: isize,
}

impl Page {
    pub fn wish(&self, wish: Wish) {
        assert!(self.proxy.send_event(wish).is_ok(), "the window is gone");
    }

    /// The value of a JavaScript expression.
    pub fn evaluate(&self, expression: &str) -> Value {
        let start = Instant::now();
        loop {
            let (sender, answer) = mpsc::channel();
            self.wish(Wish::Evaluate(expression.into(), sender));
            match answer.recv_timeout(PATIENCE) {
                Ok(answer) => return serde_json::from_str(&answer).unwrap_or(Value::Null),
                // On macOS there is no answer while the page loads.
                Err(RecvTimeoutError::Disconnected) if start.elapsed() < PATIENCE => {
                    sleep(Duration::from_millis(50));
                }
                Err(error) => panic!("{error}: the window hangs at {expression}"),
            }
        }
    }

    /// On macOS, all windows of this test share what they remember.
    pub fn speak(&self, language: &str) {
        let button = if language == "en" {
            "English"
        } else {
            "中文"
        };
        if self.evaluate("document.getElementById('language').textContent") == button {
            self.press(button);
        }
    }

    /// As if the program were opened again.
    pub fn reload(&self) {
        self.evaluate("void (window.old = true, location.reload())");
        while self.evaluate("window.old ?? false") != false {
            sleep(Duration::from_millis(20));
        }
        self.believe_it_is_seen(true);
    }

    /// macOS knows that nobody sees this window, and tells the page. The page would ask for
    /// nothing then.
    pub fn believe_it_is_seen(&self, yes: bool) {
        if cfg!(target_os = "macos") {
            self.evaluate(&format!(
                "(() => {{ if ({yes}) Object.defineProperty(document, 'hidden',
                       {{ get: () => false, configurable: true }});
                   else delete document.hidden;
                   document.dispatchEvent(new Event('visibilitychange')); return true }})()"
            ));
        }
    }

    /// Everything that can be read, without what is hidden.
    pub fn text(&self) -> String {
        let text = self.evaluate("document.body?.innerText ?? ''");
        text.as_str().unwrap_or_default().to_owned()
    }

    /// Waits until all of them can be read.
    pub fn shows(&self, words: &[&str]) {
        self.wait(|text| {
            let missing = words.iter().find(|word| !text.contains(**word))?;
            Some(format!("\"{missing}\" is missing"))
        });
    }

    /// Waits until none of them can be read any more.
    pub fn shows_not(&self, words: &[&str]) {
        self.wait(|text| {
            let left = words.iter().find(|word| text.contains(**word))?;
            Some(format!("\"{left}\" should not be there"))
        });
    }

    fn wait(&self, problem: impl Fn(&str) -> Option<String>) {
        let start = Instant::now();
        loop {
            let text = self.text();
            let Some(problem) = problem(&text) else {
                return;
            };
            assert!(start.elapsed() < PATIENCE, "{problem}, in:\n{text}");
            sleep(Duration::from_millis(50));
        }
    }

    /// Buttons do nothing for a moment after something has moved.
    pub fn settles(&self) {
        while self.evaluate("document.body.classList.contains('settling')") == true {
            sleep(Duration::from_millis(20));
        }
    }

    /// The same as a click on the last button with this text, by somebody who looks first.
    pub fn press(&self, label: &str) {
        self.settles();
        self.press_at_once(label);
    }

    pub fn press_at_once(&self, label: &str) {
        let label = serde_json::to_string(label).unwrap();
        let pressed = self.evaluate(&format!(
            "(() => {{ const found = [...document.querySelectorAll('button')]
                 .filter((button) => button.offsetParent && button.textContent === {label}).at(-1);
               found?.dispatchEvent(new MouseEvent('click', {{ detail: 1, bubbles: true, cancelable: true }}));
               return Boolean(found) }})()"
        ));
        assert_eq!(pressed, Value::Bool(true), "no button {label}");
    }

    pub fn write(&self, field: &str, text: &str) {
        let text = serde_json::to_string(text).unwrap();
        self.evaluate(&format!(
            "document.getElementById('{field}').value = {text}"
        ));
    }

    /// Whoever works at this computer must not notice the test.
    #[cfg(windows)]
    #[allow(unsafe_code)]
    pub fn leaves_the_keyboard_alone(&self) {
        // SAFETY: it has no arguments.
        let front = unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
        assert_ne!(front as isize, self.window, "the test has the keyboard");
    }

    #[cfg(target_os = "macos")]
    pub fn leaves_the_keyboard_alone(&self) {}

    pub fn picture(&self, name: &str) {
        let Some(folder) = &self.pictures else { return };
        // Until everything has been drawn, also what moves.
        sleep(Duration::from_millis(700));
        picture::save(self.window, &folder.join(name));
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod picture {
    use std::{ffi::c_void, fs, path::Path, ptr};

    use windows_sys::Win32::{
        Foundation::RECT,
        Graphics::Gdi::{
            BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
            DeleteDC, DeleteObject, GdiFlush, SelectObject,
        },
        Storage::Xps::PrintWindow,
        UI::WindowsAndMessaging::{GetWindowRect, PW_RENDERFULLCONTENT},
    };

    /// As a .bmp file, which needs no library. Windows draws it also if the window is not on
    /// any screen.
    pub fn save(window: isize, path: &Path) {
        let window = window as *mut c_void;
        let mut place = RECT::default();
        let mut pixels = ptr::null_mut();
        // SAFETY: the window lives until the test ends, and everything else is made and removed
        // here. The picture has `width * height` pixels of four bytes.
        let (head, data) = unsafe {
            GetWindowRect(window, &mut place);
            let (width, height) = (place.right - place.left, place.bottom - place.top);
            let head = BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: height,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            };
            let info = BITMAPINFO {
                bmiHeader: head,
                ..Default::default()
            };
            let canvas = CreateCompatibleDC(ptr::null_mut());
            let bitmap = CreateDIBSection(
                canvas,
                &info,
                DIB_RGB_COLORS,
                &mut pixels,
                ptr::null_mut(),
                0,
            );
            SelectObject(canvas, bitmap);
            assert_ne!(PrintWindow(window, canvas, PW_RENDERFULLCONTENT), 0);
            GdiFlush();
            let size = (width * height * 4) as usize;
            let data = std::slice::from_raw_parts(pixels.cast::<u8>(), size).to_vec();
            DeleteDC(canvas);
            DeleteObject(bitmap);
            (head, data)
        };
        let mut file = b"BM".to_vec();
        for number in [54 + data.len() as u32, 0, 54, head.biSize] {
            file.extend(number.to_le_bytes());
        }
        file.extend(head.biWidth.to_le_bytes());
        file.extend(head.biHeight.to_le_bytes());
        file.extend(1u16.to_le_bytes());
        file.extend(32u16.to_le_bytes());
        file.extend([0; 24]);
        file.extend(data);
        fs::write(path.with_extension("bmp"), file).unwrap();
    }
}

#[cfg(target_os = "macos")]
mod picture {
    use std::{path::Path, process::Command};

    /// macOS allows this only to programs that may record the screen. Otherwise there is none.
    pub fn save(window: isize, path: &Path) {
        let _ = Command::new("/usr/sbin/screencapture")
            .args(["-x", "-o", &format!("-l{window}")])
            .arg(path.with_extension("png"))
            .status();
    }
}
