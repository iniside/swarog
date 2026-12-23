//! The one rule for the shop's public address and for the links to its pages in a module's mails.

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

/// The address of the page `route` of the shop at `shop`, whose path may lack the trailing slash. Its pages are hash
/// routes, so what `route` holds, a token too, reaches no server log and no referrer.
pub fn page(shop: &Url, route: &str) -> String {
    let mut link = shop.clone();
    if !link.path().ends_with('/') {
        link.set_path(&format!("{}/", shop.path()));
    }
    link.set_fragment(Some(&format!("/{route}")));
    link.to_string()
}

#[cfg(test)]
mod tests;
