//! Characters a text field refuses because a reader cannot see them.

/// Whether `c` shows nothing or reorders what is around it (soft hyphen, zero-width, direction and
/// line separator characters), so two texts could look alike. Control characters are not included:
/// `char::is_control` tells them.
pub fn is_invisible(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{feff}')
}

#[cfg(test)]
mod tests;
