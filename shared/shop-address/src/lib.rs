//! The one rule for the shop's public address, which the links in a module's mails start with.

use url::Url;

/// A link in a mail stays well inside a mail's own limits.
const MAX_BYTES: usize = 1024;

/// The address in the environment variable `setting`; `None` when it is unset or blank. The error names the
/// setting and never repeats its value.
pub fn from_env(setting: &str) -> Result<Option<Url>, String> {
    match std::env::var(setting) {
        Ok(raw) => parse(setting, &raw),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => Err(format!("invalid {setting}: not UTF-8")),
    }
}

/// [`from_env`] for the value `raw` of `setting`.
pub fn parse(setting: &str, raw: &str) -> Result<Option<Url>, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    let url = Url::parse(raw).ok().filter(|u| {
        matches!(u.scheme(), "http" | "https")
            && u.username().is_empty()
            && u.password().is_none()
            && u.query().is_none()
            && u.fragment().is_none()
            && raw.len() <= MAX_BYTES
    });
    url.map(Some).ok_or_else(|| {
        format!(
            "invalid {setting}: must be an absolute http or https URL such as https://shop.example/, \
             with no user, query or fragment and at most {MAX_BYTES} bytes"
        )
    })
}

#[cfg(test)]
mod tests;
