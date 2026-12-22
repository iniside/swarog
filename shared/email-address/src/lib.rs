//! The one rule for an email address the modules accept: a bare address that mail can be sent to.

const MAX_LOCAL_BYTES: usize = 64;
const MAX_DOMAIN_BYTES: usize = 253;
const MAX_LABEL_BYTES: usize = 63;

/// The form an address is checked and stored in: trimmed, its ASCII letters in lower case.
pub fn normalize(email: &str) -> String {
    email.trim().to_ascii_lowercase()
}

/// Whether `s`, already normalised, is one bare email address that mail can be sent to: no name, list, quoting
/// or space, within the lengths of RFC 5321 (318 bytes in all), and a domain that is a host name or maps to one.
pub fn is_email(s: &str) -> bool {
    s.split_once('@')
        .is_some_and(|(local, domain)| is_local_part(local) && is_domain(domain))
}

fn is_local_part(local: &str) -> bool {
    let allowed =
        |c: char| (c.is_alphanumeric() && !invisiblechars::is_invisible(c)) || "!#$%&'*+-/=?^_`{|}~".contains(c);
    local.len() <= MAX_LOCAL_BYTES
        && local
            .split('.')
            .all(|part| !part.is_empty() && part.chars().all(allowed))
}

/// An internationalised domain is judged by the ASCII name it maps to as well: some characters map to a space, a
/// comma or the digits of an IP address, and the mapped name can be the longer one.
fn is_domain(domain: &str) -> bool {
    is_host_name(domain)
        && (domain.is_ascii()
            || matches!(url::Host::parse(domain), Ok(url::Host::Domain(ascii)) if ascii.is_ascii() && is_host_name(&ascii)))
}

fn is_host_name(domain: &str) -> bool {
    domain.len() <= MAX_DOMAIN_BYTES
        && domain.split('.').all(|label| {
            (1..=MAX_LABEL_BYTES).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.chars().all(|c| c.is_alphanumeric() || c == '-')
        })
}

#[cfg(test)]
mod tests;
