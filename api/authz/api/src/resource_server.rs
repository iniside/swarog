//! The field rules of a [`ResourceServer`].

use std::collections::BTreeSet;

use opsapi::Error;

use crate::{
    check_actions, is_resource_id_digit, is_web_audience, root_domain_refusal, ResourceGrant, ResourceServer,
    MAX_ACTIONS, MAX_RESOURCE_AUDIENCE_BYTES, MAX_RESOURCE_GRANT_BYTES, MAX_RESOURCE_ID_BYTES,
    MAX_RESOURCE_ID_TEMPLATE_BYTES, MAX_RESOURCE_ROOT_DOMAINS, MAX_RESOURCE_ROOT_DOMAINS_BYTES,
    MAX_RESOURCE_TEMPLATE_BYTES, RESOURCE_ID_PLACEHOLDER,
};

impl ResourceServer {
    /// Checks every field rule, with no I/O; the first field that breaks one is Invalid, named
    /// in the message. Every string is ASCII with no control character, space, `"` or `\`, so
    /// its JSON form is its own bytes. `audience` is an `http` or `https` URL with a host that
    /// [`is_web_audience`] accepts, at most [`MAX_RESOURCE_AUDIENCE_BYTES`]. `resource_template`,
    /// at most [`MAX_RESOURCE_TEMPLATE_BYTES`], holds [`RESOURCE_ID_PLACEHOLDER`] once, after the `/`
    /// that starts its path and not within two bytes after a `%`; with an id in its place it is
    /// an `http` or `https` URL with a host and no fragment, written as the URL parser writes
    /// it. `resource_id_template`, at most [`MAX_RESOURCE_ID_TEMPLATE_BYTES`], holds the
    /// placeholder once. `resource_wildcard` is 1 to [`MAX_RESOURCE_ID_BYTES`], does not hold the
    /// placeholder and is not `resource_id_template` with a resource id in it, so no resource's
    /// grant names it. `actions` are a non-empty list under [`check_actions`], and
    /// `required_action` is one of them. The longest grant, an id of [`MAX_RESOURCE_ID_BYTES`] with
    /// every action, is at most [`MAX_RESOURCE_GRANT_BYTES`]. `root_domains` are at most
    /// [`MAX_RESOURCE_ROOT_DOMAINS`] distinct domains, each one [`root_domain_refusal`] accepts, of at most
    /// [`MAX_RESOURCE_ROOT_DOMAINS_BYTES`] together.
    pub fn validate(&self) -> Result<(), Error> {
        web_url("server.audience", &self.audience, MAX_RESOURCE_AUDIENCE_BYTES)?;
        if !is_web_audience(&self.audience) {
            return Err(Error::invalid(
                "server.audience: does not start with http:// or https://",
            ));
        }
        resource_template(&self.resource_template)?;
        let id_template = template(
            "server.resource_id_template",
            &self.resource_id_template,
            MAX_RESOURCE_ID_TEMPLATE_BYTES,
        )?;
        wildcard(&self.resource_wildcard, id_template)?;
        if self.actions.is_empty() {
            return Err(Error::invalid(format!("server.actions: 1 to {MAX_ACTIONS} names")));
        }
        check_actions("server.actions", &self.actions)?;
        if !self.actions.contains(&self.required_action) {
            return Err(Error::invalid("server.required_action: not one of actions"));
        }
        let len = serde_json::to_vec(&self.longest_grant()).map_or(usize::MAX, |json| json.len());
        if len > MAX_RESOURCE_GRANT_BYTES {
            return Err(Error::invalid(format!(
                "server: the longest grant is {len} bytes, over {MAX_RESOURCE_GRANT_BYTES}"
            )));
        }
        root_domains(&self.root_domains)
    }

    /// Every string is its own JSON bytes, and the wildcard is at most [`MAX_RESOURCE_ID_BYTES`],
    /// no longer than the longest id rendered, so that id makes the longest grant.
    fn longest_grant(&self) -> ResourceGrant {
        let resource_id = render(&self.resource_id_template, &"f".repeat(MAX_RESOURCE_ID_BYTES));
        ResourceGrant {
            resource_id,
            permission: self.actions.clone(),
        }
    }
}

fn root_domains(domains: &[String]) -> Result<(), Error> {
    const FIELD: &str = "server.root_domains";
    if domains.len() > MAX_RESOURCE_ROOT_DOMAINS {
        return Err(Error::invalid(format!("{FIELD}: at most {MAX_RESOURCE_ROOT_DOMAINS}")));
    }
    if let Some(refusal) = domains.iter().find_map(|d| root_domain_refusal(d)) {
        return Err(Error::invalid(format!("{FIELD}: {refusal}")));
    }
    let mut seen = BTreeSet::new();
    if let Some(repeated) = domains.iter().find(|d| !seen.insert(d.as_str())) {
        return Err(Error::invalid(format!("{FIELD}: {repeated:?} is repeated")));
    }
    let bytes: usize = domains.iter().map(String::len).sum();
    if bytes > MAX_RESOURCE_ROOT_DOMAINS_BYTES {
        return Err(Error::invalid(format!(
            "{FIELD}: {bytes} bytes together, over {MAX_RESOURCE_ROOT_DOMAINS_BYTES}"
        )));
    }
    Ok(())
}

fn render(template: &str, id: &str) -> String {
    template.replacen(RESOURCE_ID_PLACEHOLDER, id, 1)
}

fn printable(field: &str, value: &str, max: usize) -> Result<(), Error> {
    let plain = |b: u8| b.is_ascii_graphic() && b != b'"' && b != b'\\';
    if value.is_empty() || value.len() > max || !value.bytes().all(plain) {
        return Err(Error::invalid(format!(
            "{field}: 1 to {max} bytes of printable ASCII without \" or \\"
        )));
    }
    Ok(())
}

fn web_url(field: &str, value: &str, max: usize) -> Result<url::Url, Error> {
    printable(field, value, max)?;
    url::Url::parse(value)
        .ok()
        .filter(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some_and(|h| !h.is_empty()))
        .ok_or_else(|| Error::invalid(format!("{field}: not an http or https URL with a host")))
}

/// `(prefix, suffix)` is the id template around its placeholder. Under the length cap an id in
/// the wildcard is at most [`MAX_RESOURCE_ID_BYTES`], so any lowercase hex there is a real id.
fn wildcard(value: &str, (prefix, suffix): (&str, &str)) -> Result<(), Error> {
    const FIELD: &str = "server.resource_wildcard";
    printable(FIELD, value, MAX_RESOURCE_ID_BYTES)?;
    if value.contains(RESOURCE_ID_PLACEHOLDER) {
        return Err(Error::invalid(format!("{FIELD}: holds {RESOURCE_ID_PLACEHOLDER}")));
    }
    let id = value.strip_prefix(prefix).and_then(|rest| rest.strip_suffix(suffix));
    if id.is_some_and(|id| !id.is_empty() && id.bytes().all(is_resource_id_digit)) {
        return Err(Error::invalid(format!(
            "{FIELD}: is resource_id_template with a resource id in it"
        )));
    }
    Ok(())
}

/// The text before and after the one placeholder.
fn template<'a>(field: &str, value: &'a str, max: usize) -> Result<(&'a str, &'a str), Error> {
    printable(field, value, max)?;
    (value.matches(RESOURCE_ID_PLACEHOLDER).count() == 1)
        .then(|| value.split_once(RESOURCE_ID_PLACEHOLDER))
        .flatten()
        .ok_or_else(|| Error::invalid(format!("{field}: must hold {RESOURCE_ID_PLACEHOLDER} exactly once")))
}

/// In a path or query with no `%` before it, a hex digit is written as read and forms no dot
/// segment, so the shortest and the longest id stand for every id.
fn resource_template(value: &str) -> Result<(), Error> {
    const FIELD: &str = "server.resource_template";
    let (prefix, suffix) = template(FIELD, value, MAX_RESOURCE_TEMPLATE_BYTES)?;
    if prefix.bytes().rev().take(2).any(|b| b == b'%') {
        return Err(Error::invalid(format!(
            "{FIELD}: a % right before {RESOURCE_ID_PLACEHOLDER}"
        )));
    }
    for id in ["0".to_string(), "f".repeat(MAX_RESOURCE_ID_BYTES)] {
        let resource = format!("{prefix}{id}{suffix}");
        let url = web_url(FIELD, &resource, usize::MAX)?;
        if url.fragment().is_some() {
            return Err(Error::invalid(format!("{FIELD}: has a fragment")));
        }
        if url.as_str() != resource {
            return Err(Error::invalid(format!(
                "{FIELD}: not in the form the URL parser writes"
            )));
        }
        if prefix.len() <= url[..url::Position::BeforePath].len() {
            return Err(Error::invalid(format!(
                "{FIELD}: {RESOURCE_ID_PLACEHOLDER} is not in the path or query"
            )));
        }
    }
    Ok(())
}
