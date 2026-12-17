//! The resource server registry's pure half: the exact overlap of two resource templates, the
//! lookup of a resource among the declared servers, and the audience form the conflict check
//! compares.

use std::collections::BTreeSet;

use authzapi::{is_resource_id_digit, MAX_RESOURCE_ID_BYTES, RESOURCE_ID_PLACEHOLDER};
use opsapi::Error;

use crate::store::ResourceServerRow;

/// `audience` as the URL parser writes it, so two spellings of one URL compare equal; a value
/// that does not parse stays as given.
pub(crate) fn canonical_audience(audience: &str) -> String {
    url::Url::parse(audience).map_or_else(|_| audience.to_string(), String::from)
}

/// The servers whose `resource_template` admits `resource`, each with the id in its placeholder.
/// Declarations refuse overlapping templates, so at most one matches.
pub(crate) fn matching<'a, 'r>(
    servers: &'a [ResourceServerRow],
    resource: &'r str,
) -> Vec<(&'a ResourceServerRow, &'r str)> {
    servers
        .iter()
        .filter_map(|row| Some((row, resource_id(&row.server.resource_template, resource)?)))
        .collect()
}

/// The id `resource` holds in `template`'s placeholder: 1 to [`MAX_RESOURCE_ID_BYTES`]
/// bytes [`is_resource_id_digit`] accepts, else `None`.
pub(crate) fn resource_id<'a>(template: &str, resource: &'a str) -> Option<&'a str> {
    let (prefix, suffix) = template.split_once(RESOURCE_ID_PLACEHOLDER)?;
    let id = resource.strip_prefix(prefix)?.strip_suffix(suffix)?;
    let hex = id.bytes().all(is_resource_id_digit);
    (!id.is_empty() && id.len() <= MAX_RESOURCE_ID_BYTES && hex).then_some(id)
}

/// `template` with `id` in its placeholder.
pub(crate) fn render(template: &str, id: &str) -> String {
    template.replacen(RESOURCE_ID_PLACEHOLDER, id, 1)
}

/// Whether two resource templates admit a common resource. Each template is the language
/// `prefix · digit{1,MAX_RESOURCE_ID_BYTES} · suffix` (a digit is a byte
/// [`is_resource_id_digit`] accepts) around its placeholder; the answer
/// walks the product of the two languages' automata, so it is exact. A template that does not
/// hold [`RESOURCE_ID_PLACEHOLDER`] exactly once is Invalid.
pub(crate) fn resource_templates_overlap(a: &str, b: &str) -> Result<bool, Error> {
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

fn split(value: &str) -> Option<(&str, &str)> {
    (value.matches(RESOURCE_ID_PLACEHOLDER).count() == 1)
        .then(|| value.split_once(RESOURCE_ID_PLACEHOLDER))
        .flatten()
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
                "authz: resource template {name} must hold {RESOURCE_ID_PLACEHOLDER} exactly once"
            ))
        })?;
        Ok(Language {
            prefix: prefix.as_bytes(),
            suffix: suffix.as_bytes(),
        })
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
        let digits = (0..=u8::MAX).filter(|&b| is_resource_id_digit(b));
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
            State::Prefix(_) => [is_resource_id_digit(byte).then_some(State::Id(1)), None],
            State::Id(k) => [
                (is_resource_id_digit(byte) && k < MAX_RESOURCE_ID_BYTES).then_some(State::Id(k + 1)),
                (self.suffix.first() == Some(&byte)).then_some(State::Suffix(1)),
            ],
            State::Suffix(j) => [
                (self.suffix.get(j) == Some(&byte)).then_some(State::Suffix(j + 1)),
                None,
            ],
        }
    }
}
