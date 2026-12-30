//! Names are written by other people. A terminal obeys control characters: a name could
//! clear the screen, retitle the window, or draw a line that looks like ours.

use std::{borrow::Cow, fmt};

use serde::{Deserialize, Serialize};

/// Text from elsewhere, such as a device's name. Printing it is always safe; the text
/// itself is only in the document.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Text(String);

impl<T: Into<String>> From<T> for Text {
    fn from(text: T) -> Self {
        Self(text.into())
    }
}

impl fmt::Display for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(&printable(&self.0))
    }
}

/// One line of text in which nothing is left that a terminal would obey.
pub fn printable(line: &str) -> Cow<'_, str> {
    replace(line, dangerous, |c| c.escape_unicode().to_string())
}

/// The same for a whole JSON document, whose meaning does not change. Line ends stay:
/// inside JSON strings there are none.
pub fn printable_json(document: &str) -> Cow<'_, str> {
    // All of them are below U+10000, so four digits are enough.
    let escape = |c| format!("\\u{:04x}", u32::from(c));
    replace(document, |c| c != '\n' && dangerous(c), escape)
}

fn replace(
    text: &str,
    unwanted: impl Fn(char) -> bool,
    escape: impl Fn(char) -> String,
) -> Cow<'_, str> {
    if !text.contains(&unwanted) {
        return Cow::Borrowed(text);
    }
    let mut clean = String::with_capacity(text.len() + 16);
    for c in text.chars() {
        if unwanted(c) {
            clean.push_str(&escape(c));
        } else {
            clean.push(c);
        }
    }
    Cow::Owned(clean)
}

/// Control characters, and the invisible ones that change the order or the look of the
/// text around them.
fn dangerous(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{feff}')
}

#[cfg(test)]
mod tests {
    use super::*;

    const EVIL: &str = "a\x1b[2Jb\r\nc\u{9b}1md\u{202e}e\x7f";

    #[test]
    fn nothing_a_terminal_obeys_is_left() {
        let shown = Text::from(EVIL).to_string();
        assert_eq!(shown, r"a\u{1b}[2Jb\u{d}\u{a}c\u{9b}1md\u{202e}e\u{7f}");
        assert_eq!(printable("Büro 3, 東京"), "Büro 3, 東京");
        assert_eq!(format!("{:<4}|", Text::from("é")), "é   |");
    }

    #[test]
    fn cleaning_a_document_does_not_change_what_it_says() {
        // The writer escapes only part of them itself.
        let document = serde_json::to_string_pretty(&[EVIL, "\\", "ü"]).unwrap();
        assert!(document.contains('\u{9b}'));
        let clean = printable_json(&document);
        assert!(!clean.contains(|c| c != '\n' && dangerous(c)));
        let read: [String; 3] = serde_json::from_str(&clean).unwrap();
        assert_eq!(read, [EVIL, "\\", "ü"]);
    }
}
