use opsapi::Error;
use storeapi::MAX_RETURN_URL_BYTES;

/// The storefront origins a `begin_payment` return URL may point at: comma-separated
/// `scheme://host[:port]`. Unset or empty refuses every return URL.
pub const RETURN_ORIGINS_ENV: &str = "STORE_RETURN_ORIGINS";

/// The allowlist of `RETURN_ORIGINS_ENV`; a return URL passes only when its origin is one of
/// these exactly.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReturnOrigins(Vec<String>);

impl ReturnOrigins {
    pub fn parse(value: Option<&str>) -> anyhow::Result<ReturnOrigins> {
        let mut origins = Vec::new();
        for entry in value.unwrap_or_default().split(',').map(str::trim) {
            if entry.is_empty() {
                continue;
            }
            let bare = entry.strip_suffix('/').unwrap_or(entry);
            match origin_of(bare) {
                Some(origin) if origin.len() == bare.len() && is_clean(bare) => origins.push(origin),
                _ => anyhow::bail!("{RETURN_ORIGINS_ENV}: {entry:?} is not an origin (scheme://host[:port])"),
            }
        }
        Ok(ReturnOrigins(origins))
    }

    pub(crate) fn check(&self, url: &str) -> Result<(), Error> {
        if url.len() > MAX_RETURN_URL_BYTES {
            return Err(Error::invalid(format!(
                "return_url is longer than {MAX_RETURN_URL_BYTES} bytes"
            )));
        }
        if !is_clean(url) {
            return Err(Error::invalid(
                "return_url holds a character a URL carries only escaped",
            ));
        }
        match origin_of(url) {
            Some(origin) if self.0.contains(&origin) => Ok(()),
            _ => Err(Error::invalid("return_url is not at an allowed storefront origin")),
        }
    }
}

fn is_clean(url: &str) -> bool {
    url.bytes()
        .all(|b| b.is_ascii_graphic() && !matches!(b, b'"' | b'\'' | b'<' | b'>' | b'\\' | b'`'))
}

/// The lowercased `scheme://authority` of an http(s) URL; `None` for another scheme, an empty
/// authority or one with user info.
fn origin_of(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let authority = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    Some(format!("{scheme}://{}", authority.to_ascii_lowercase()))
}
