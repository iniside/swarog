//! What a buyer may write to the person a card is for. The shop mails it to an address the buyer typed, so a name can only be
//! a name, and neither text holds a link or an address.

use giftcardsapi::{MAX_MESSAGE_CHARS, MAX_RECIPIENT_NAME_CHARS};
use textlinks::{has_link, unseen};
use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;

fn in_a_name(c: char) -> bool {
    let accent = matches!(c, '\u{300}'..='\u{34e}');
    accent
        || matches!(c, ' ' | '-' | '\'' | '\u{2019}' | '.')
        || !unseen(c) && (c.is_alphabetic() || is_combining_mark(c))
}

/// Whether what follows a full stop is a new word, or one letter as in "J.R.R. Tolkien"; a domain goes on with more.
fn after_a_stop(rest: &str) -> bool {
    let mut rest = rest.chars();
    match rest.next() {
        None | Some(' ' | '-') => true,
        Some(c) => c.is_alphabetic() && !rest.next().is_some_and(|c| c.is_alphabetic() || is_combining_mark(c)),
    }
}

/// The name as it is kept and mailed; `None` for what is no name.
pub(crate) fn name(typed: &str) -> Option<String> {
    let name: String = typed.trim().nfc().collect();
    let good = name.chars().any(char::is_alphabetic)
        && name.chars().count() <= MAX_RECIPIENT_NAME_CHARS
        && name.chars().all(in_a_name)
        && name.match_indices('.').all(|(at, _)| after_a_stop(&name[at + 1..]))
        && !has_link(&name);
    good.then_some(name)
}

/// The message as it is kept and mailed: no space or empty line twice in a row. `None` for one that is refused.
pub(crate) fn message(typed: &str) -> Option<String> {
    let mut message = String::new();
    for line in typed.trim().lines() {
        let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if !line.is_empty() || !message.ends_with("\n\n") {
            message.push_str(&line);
            message.push('\n');
        }
    }
    message.truncate(message.trim_end().len());
    // Letters that show nothing could push the words after them to a line of their own.
    let hidden = |c: char| {
        c.is_control()
            || invisiblechars::is_invisible(c)
            || matches!(c, '\u{115f}' | '\u{1160}' | '\u{2800}' | '\u{3164}' | '\u{ffa0}')
    };
    let good = message.chars().count() <= MAX_MESSAGE_CHARS
        && !message.chars().any(|c| c != '\n' && hidden(c))
        && !has_link(&message);
    good.then_some(message)
}

#[cfg(test)]
#[path = "buyers_words_tests.rs"]
mod tests;
