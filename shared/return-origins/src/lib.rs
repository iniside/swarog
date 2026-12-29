//! The one rule for the address a person is sent back to from a page of a payment provider: it is at an origin the
//! operator listed.

/// The listed origins, `scheme://host[:port]`; an address passes only when its origin is one of these exactly, so an
/// empty list refuses every one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReturnOrigins(Vec<String>);

impl ReturnOrigins {
    /// A comma-separated list. The error is the first entry that is no origin.
    pub fn parse(list: &str) -> Result<ReturnOrigins, String> {
        let mut origins = Vec::new();
        for entry in list.split(',').map(str::trim).filter(|entry| !entry.is_empty()) {
            let bare = entry.strip_suffix('/').unwrap_or(entry);
            match origin_of(bare) {
                Some(origin) if origin.len() == bare.len() && is_clean(bare) => origins.push(origin),
                _ => return Err(entry.to_owned()),
            }
        }
        Ok(ReturnOrigins(origins))
    }

    pub fn origins(&self) -> &[String] {
        &self.0
    }

    /// Why nobody is sent back to `url`, which may be `max_bytes` long.
    pub fn check(&self, url: &str, max_bytes: usize) -> Result<(), String> {
        if url.len() > max_bytes {
            return Err(format!("return_url is longer than {max_bytes} bytes"));
        }
        if !is_clean(url) {
            return Err("return_url holds a character a URL carries only escaped".to_owned());
        }
        match origin_of(url) {
            Some(origin) if self.0.contains(&origin) => Ok(()),
            _ => Err("return_url is not at an allowed storefront origin".to_owned()),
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
