//! The field rules of a [`ResourceServer`] and the language of its `resource_template`.

use std::collections::BTreeSet;

use opsapi::Error;

use crate::{
    ResourceServer, MAX_RESOURCE_ID_BYTES, MAX_RESOURCE_ID_TEMPLATE_BYTES, MAX_RESOURCE_SERVER_URL_BYTES,
    RESOURCE_ID_PLACEHOLDER,
};

impl ResourceServer {
    /// Checks every field rule, with no I/O; the first field that breaks one is Invalid, named
    /// in the message. `owner`, `kind` and each action are 1 to [`authzapi::MAX_NAME_BYTES`]
    /// of printable ASCII. `audience` is an `http` or `https` URL with a host, at most
    /// [`MAX_RESOURCE_SERVER_URL_BYTES`]. `resource_template` holds
    /// [`RESOURCE_ID_PLACEHOLDER`] once and is such a URL with an id in its place.
    /// `resource_id_template` holds the placeholder once, at most
    /// [`MAX_RESOURCE_ID_TEMPLATE_BYTES`]. `actions` are 1 to [`authzapi::MAX_ACTIONS`] with no
    /// repeat, and `required_action` is one of them.
    pub fn validate(&self) -> Result<(), Error> {
        printable("owner", &self.owner, authzapi::MAX_NAME_BYTES)?;
        url("audience", &self.audience)?;
        let (prefix, suffix) =
            template("resource_template", &self.resource_template, MAX_RESOURCE_SERVER_URL_BYTES)?;
        url("resource_template", &format!("{prefix}0{suffix}"))?;
        template("resource_id_template", &self.resource_id_template, MAX_RESOURCE_ID_TEMPLATE_BYTES)?;
        printable("kind", &self.kind, authzapi::MAX_NAME_BYTES)?;
        if self.actions.is_empty() || self.actions.len() > authzapi::MAX_ACTIONS {
            return Err(Error::invalid(format!(
                "accounts: resource server actions must be 1 to {} names",
                authzapi::MAX_ACTIONS
            )));
        }
        let mut seen = BTreeSet::new();
        for action in &self.actions {
            printable("actions", action, authzapi::MAX_NAME_BYTES)?;
            if !seen.insert(action.as_str()) {
                return Err(Error::invalid(format!("accounts: resource server actions repeat {action:?}")));
            }
        }
        if !seen.contains(self.required_action.as_str()) {
            return Err(Error::invalid("accounts: resource server required_action must be one of actions"));
        }
        Ok(())
    }
}

/// Whether two resource templates admit a common resource. Each template is the language
/// `prefix · [0-9a-f]{1,MAX_RESOURCE_ID_BYTES} · suffix` around its placeholder; the answer
/// walks the product of the two languages' automata, so it is exact. A template that does not
/// hold [`RESOURCE_ID_PLACEHOLDER`] exactly once is Invalid.
pub fn resource_templates_overlap(a: &str, b: &str) -> Result<bool, Error> {
    let a = Language::of("a", a)?;
    let b = Language::of("b", b)?;
    let start = (State::Prefix(0), State::Prefix(0));
    let mut seen = BTreeSet::from([start]);
    let mut todo = vec![start];
    while let Some((x, y)) = todo.pop() {
        if a.accepts(x) && b.accepts(y) {
            return Ok(true);
        }
        for byte in a.next_bytes(x) {
            for nx in a.step(x, byte).into_iter().flatten() {
                for ny in b.step(y, byte).into_iter().flatten() {
                    if seen.insert((nx, ny)) {
                        todo.push((nx, ny));
                    }
                }
            }
        }
    }
    Ok(false)
}

fn printable(field: &str, value: &str, max: usize) -> Result<(), Error> {
    if value.is_empty() || value.len() > max || !value.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(Error::invalid(format!(
            "accounts: resource server {field} must be 1 to {max} bytes of printable ASCII"
        )));
    }
    Ok(())
}

fn url(field: &str, value: &str) -> Result<(), Error> {
    printable(field, value, MAX_RESOURCE_SERVER_URL_BYTES)?;
    let web = url::Url::parse(value)
        .is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some_and(|h| !h.is_empty()));
    if !web {
        return Err(Error::invalid(format!(
            "accounts: resource server {field} must be an http or https URL with a host"
        )));
    }
    Ok(())
}

/// The text before and after the one placeholder.
fn template<'a>(field: &str, value: &'a str, max: usize) -> Result<(&'a str, &'a str), Error> {
    printable(field, value, max)?;
    split(value).ok_or_else(|| {
        Error::invalid(format!(
            "accounts: resource server {field} must hold {RESOURCE_ID_PLACEHOLDER} exactly once"
        ))
    })
}

fn split(value: &str) -> Option<(&str, &str)> {
    (value.matches(RESOURCE_ID_PLACEHOLDER).count() == 1)
        .then(|| value.split_once(RESOURCE_ID_PLACEHOLDER))
        .flatten()
}

fn is_id_digit(byte: u8) -> bool {
    matches!(byte, b'0'..=b'9' | b'a'..=b'f')
}

/// A position in `prefix · id · suffix`: `Prefix(i)` has read `i` prefix bytes, `Id(k)`
/// `k >= 1` id digits, `Suffix(j)` `j >= 1` suffix bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum State {
    Prefix(usize),
    Id(usize),
    Suffix(usize),
}

struct Language<'a> {
    prefix: &'a [u8],
    suffix: &'a [u8],
}

impl<'a> Language<'a> {
    fn of(name: &str, template: &'a str) -> Result<Self, Error> {
        let (prefix, suffix) = split(template).ok_or_else(|| {
            Error::invalid(format!(
                "accounts: resource template {name} must hold {RESOURCE_ID_PLACEHOLDER} exactly once"
            ))
        })?;
        Ok(Language { prefix: prefix.as_bytes(), suffix: suffix.as_bytes() })
    }

    fn accepts(&self, state: State) -> bool {
        match state {
            State::Prefix(_) => false,
            State::Id(_) => self.suffix.is_empty(),
            State::Suffix(j) => j == self.suffix.len(),
        }
    }

    /// Every byte `step` may accept from `state`.
    fn next_bytes(&self, state: State) -> Vec<u8> {
        let digits = (b'0'..=b'9').chain(b'a'..=b'f');
        match state {
            State::Prefix(i) if i < self.prefix.len() => vec![self.prefix[i]],
            State::Prefix(_) => digits.collect(),
            State::Id(_) => digits.chain(self.suffix.first().copied()).collect(),
            State::Suffix(j) => self.suffix.get(j).copied().into_iter().collect(),
        }
    }

    fn step(&self, state: State, byte: u8) -> [Option<State>; 2] {
        match state {
            State::Prefix(i) if i < self.prefix.len() => {
                [(self.prefix[i] == byte).then_some(State::Prefix(i + 1)), None]
            }
            State::Prefix(_) => [is_id_digit(byte).then_some(State::Id(1)), None],
            State::Id(k) => [
                (is_id_digit(byte) && k < MAX_RESOURCE_ID_BYTES).then_some(State::Id(k + 1)),
                (self.suffix.first() == Some(&byte)).then_some(State::Suffix(1)),
            ],
            State::Suffix(j) => [(self.suffix.get(j) == Some(&byte)).then_some(State::Suffix(j + 1)), None],
        }
    }
}
