//! What keeps server text from changing what a terminal shows. An answer stays as the server sent it, for what
//! is matched, sent back or printed with `--json`; text is made safe where it is printed. `run` writes all text
//! through [`Terminal`], and what prints a server string inside a line takes it through [`line`] or [`shown`].

use std::io::{self, Write};

use serde_json::Value;

/// The answer fields that hold several lines. Every other string of an answer is printed inside one line.
const BODIES: &[&str] = &["body", "description", "what", "quote", "reason", "override_reason"];

/// Control characters and the invisible or text-direction ones, tag characters among them. The zero-width
/// joiners (U+200C, U+200D) are left: emoji and several scripts are written with them.
fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{e0000}'..='\u{e007f}')
}

/// The bytes of the subdivision flag `text` starts with (England, Scotland, Wales and the like): a black flag,
/// three to six tag digits or small letters and the cancel tag. Other tag characters spell text nobody sees.
fn flag(text: &str) -> Option<usize> {
    let mut chars = text.char_indices();
    if chars.next()?.1 != '\u{1f3f4}' {
        return None;
    }
    for (tags, (at, c)) in chars.enumerate() {
        match c {
            '\u{e0030}'..='\u{e0039}' | '\u{e0061}'..='\u{e007a}' if tags < 6 => {}
            '\u{e007f}' if tags >= 3 => return Some(at + c.len_utf8()),
            _ => break,
        }
    }
    None
}

fn escape(kept: &mut String, c: char) {
    kept.extend(c.escape_unicode());
}

/// `text` inside one line: every hidden character, line breaks and tabs among them, is written escaped.
pub fn line(text: &str) -> String {
    let mut kept = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let length = match flag(rest) {
            Some(length) => {
                kept.push_str(&rest[..length]);
                length
            }
            None if hidden(c) => {
                escape(&mut kept, c);
                c.len_utf8()
            }
            None => {
                kept.push(c);
                c.len_utf8()
            }
        };
        rest = &rest[length..];
    }
    kept
}

fn one_line(answer: &mut Value) {
    match answer {
        Value::String(text) if text.chars().any(hidden) => *text = line(text),
        Value::Array(values) => values.iter_mut().for_each(one_line),
        Value::Object(fields) => fields
            .iter_mut()
            .filter(|(name, _)| !BODIES.contains(&name.as_str()))
            .for_each(|(_, value)| one_line(value)),
        _ => {}
    }
}

/// A copy of `answer` to print from: every string outside [`BODIES`] held to one line by [`line`], so a title
/// or a name cannot start a line of its own. It is never matched against or sent anywhere.
pub fn shown(answer: &Value) -> Value {
    let mut answer = answer.clone();
    one_line(&mut answer);
    answer
}

/// A writer of text for a terminal: line breaks (`\n`, `\r\n` as `\n`) and tabs pass, every other hidden
/// character is written escaped, as `\u{1b}`.
pub struct Terminal<'a> {
    inner: &'a mut dyn Write,
    /// A `\r` whose next character is not written yet.
    carriage: bool,
}

impl<'a> Terminal<'a> {
    pub fn new(inner: &'a mut dyn Write) -> Self {
        Terminal { inner, carriage: false }
    }
}

impl Write for Terminal<'_> {
    /// `buf` is UTF-8, cut only between characters, as `write!` and `write_all` of a `str` give it.
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut kept = String::with_capacity(buf.len());
        let text = String::from_utf8_lossy(buf);
        let mut rest = text.as_ref();
        while let Some(c) = rest.chars().next() {
            if std::mem::take(&mut self.carriage) && c != '\n' {
                escape(&mut kept, '\r');
            }
            let mut length = c.len_utf8();
            match c {
                '\r' => self.carriage = true,
                '\n' | '\t' => kept.push(c),
                _ => match flag(rest) {
                    Some(flag) => {
                        kept.push_str(&rest[..flag]);
                        length = flag;
                    }
                    None if hidden(c) => escape(&mut kept, c),
                    None => kept.push(c),
                },
            }
            rest = &rest[length..];
        }
        self.inner.write_all(kept.as_bytes())?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl Drop for Terminal<'_> {
    fn drop(&mut self) {
        if self.carriage {
            let _ = self.inner.write_all(b"\\u{d}");
        }
    }
}

#[cfg(test)]
#[path = "output_tests.rs"]
mod output_tests;
