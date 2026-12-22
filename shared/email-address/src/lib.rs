//! What the modules accept as an email address. The length cap is each contract's own.

/// The form an address is checked and stored in: trimmed, its ASCII letters in lower case.
pub fn normalize(email: &str) -> String {
    email.trim().to_ascii_lowercase()
}

/// Whether `s`, already normalised, is one bare email address: no name, list, quoting or space.
pub fn is_email(s: &str) -> bool {
    let Some((local, domain)) = s.split_once('@') else {
        return false;
    };
    let refused = |c: char| {
        c.is_whitespace() || c.is_control() || invisiblechars::is_invisible(c) || "@<>()[]\\,;:\"".contains(c)
    };
    local.split('.').all(|part| !part.is_empty() && !part.contains(refused))
        && domain.split('.').all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.chars().all(|c| c.is_alphanumeric() || c == '-')
        })
}

#[cfg(test)]
mod tests;
