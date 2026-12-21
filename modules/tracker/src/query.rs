//! The list query of `trackerapi::Items::list_items` and its cursor, parsed before any I/O. A
//! query is whitespace-separated tokens: `field:value` for a field of [`QUERY_FIELDS`],
//! `no:field` and `has:field`, `linked:KEY-n`, and words (`milestone:` takes a title, double-quoted when it holds a space:
//! `milestone:"Ashfall Alpha"`), each field also as `-field:value`, and one `sort:` of [`SORTS`]. A token whose part
//! before its first `:`, after a leading `-`, is lowercase letters and underscores names a field; any other token is a
//! word.

use base64::Engine;
use opsapi::Error;
use trackerapi::{
    DEFAULT_PAGE_LIMIT, DEFAULT_SUMMARY_FIELDS, MAX_CURSOR_BYTES, MAX_HANDLE_BYTES, MAX_PAGE_LIMIT, MAX_QUERY_BYTES,
    MAX_QUERY_TOKENS, NEGATABLE_FIELDS, PRESENCE_FIELDS, QUERY_FIELDS, SORTS, STATES, SUMMARY_FIELDS,
};

use crate::items::parse_key;
use crate::service::{is_uuid, MALFORMED_CURSOR, NEGATIVE_LIMIT};

/// Latest timestamp accepted in a microsecond timestamp cursor (9999-12-31T23:59:59.999999Z).
const MAX_CURSOR_MICROS: i64 = 253_402_300_799_999_999;

const B64: base64::engine::general_purpose::GeneralPurpose = base64::engine::general_purpose::URL_SAFE_NO_PAD;

pub(crate) const FOREIGN_CURSOR: &str = "cursor: of another project";
pub(crate) const TWO_SORTS: &str = "sort: at most one";
pub(crate) const NOT_AN_ITEM_KEY: &str = "linked: not an item key";

/// The values a query names per field of [`QUERY_FIELDS`]. As parsed, users are handles, milestones titles and plans
/// slugs as written; the list resolves them (`item_list.rs`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Filters {
    pub(crate) states: Vec<String>,
    pub(crate) types: Vec<String>,
    pub(crate) priorities: Vec<String>,
    pub(crate) flags: Vec<String>,
    pub(crate) areas: Vec<String>,
    pub(crate) owners: Vec<String>,
    pub(crate) delegates: Vec<String>,
    pub(crate) claimed_for: Vec<String>,
    pub(crate) on_behalf_of: Vec<String>,
    pub(crate) models: Vec<String>,
    pub(crate) milestones: Vec<String>,
    pub(crate) plans: Vec<String>,
}

impl Filters {
    /// Adds `value` to `field`'s, checked as far as no I/O is needed; false for a name that is no field.
    fn push(&mut self, field: &str, value: String) -> Result<bool, Error> {
        let values = match field {
            "state" if !STATES.contains(&value.as_str()) => {
                return Err(Error::invalid(format!("state: one of {}", STATES.join(", "))));
            }
            "owner" | "delegate" | "claimed_for" | "on_behalf_of" if value.len() > MAX_HANDLE_BYTES => {
                return Err(Error::invalid(format!("{field}: at most {MAX_HANDLE_BYTES} bytes")));
            }
            "state" => &mut self.states,
            "type" => &mut self.types,
            "priority" => &mut self.priorities,
            "flag" => &mut self.flags,
            "area" => &mut self.areas,
            "owner" => &mut self.owners,
            "delegate" => &mut self.delegates,
            "claimed_for" => &mut self.claimed_for,
            "on_behalf_of" => &mut self.on_behalf_of,
            "model" => &mut self.models,
            "milestone" => &mut self.milestones,
            "plan" => &mut self.plans,
            _ => return Ok(false),
        };
        values.push(value);
        Ok(true)
    }
}

/// The order of a list, one per name of [`SORTS`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Sort {
    #[default]
    New,
    Updated,
    Priority,
}

impl Sort {
    fn of(name: &str) -> Option<Sort> {
        [Sort::New, Sort::Updated, Sort::Priority]
            .into_iter()
            .find(|sort| sort.name() == name)
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Sort::New => "new",
            Sort::Updated => "updated",
            Sort::Priority => "priority",
        }
    }

    /// The position before every item.
    pub(crate) fn start(self) -> Position {
        Position {
            key: if self == Sort::New { 0 } else { i64::MIN },
            n: i64::MAX,
        }
    }
}

/// Where an item stands in a list: `key` ascending, then `n` descending. The key is `tracker.list_items`'
/// `out_sort_key`: 0 for [`Sort::New`], the negated `updated_at` microseconds for [`Sort::Updated`], the priority's
/// position for [`Sort::Priority`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Position {
    pub(crate) key: i64,
    pub(crate) n: i64,
}

/// A parsed query; every token is ANDed and an empty list is no filter.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Query {
    pub(crate) keep: Filters,
    /// The values of the `-field:value` tokens.
    pub(crate) exclude: Filters,
    pub(crate) has: Vec<String>,
    pub(crate) no: Vec<String>,
    /// Project keys and numbers.
    pub(crate) linked: Vec<(String, i64)>,
    pub(crate) words: Vec<String>,
    /// `None` without a `sort:` token.
    pub(crate) sort: Option<Sort>,
}

fn is_field_name(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
}

fn presence(prefix: &str, field: &str) -> Result<String, Error> {
    if PRESENCE_FIELDS.contains(&field) {
        return Ok(field.to_string());
    }
    Err(Error::invalid(format!(
        "{prefix}: one of {}",
        PRESENCE_FIELDS.join(", ")
    )))
}

/// Splits on whitespace, except inside a double-quoted value that follows a `:` (`milestone:"Ashfall Alpha"`), which
/// stays whole with its quotes; a quote never closed ends at the query's end.
fn split_tokens(query: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut start: Option<usize> = None;
    let mut quoted = false;
    let mut prev = ' ';
    for (at, ch) in query.char_indices() {
        if quoted {
            if ch == '"' {
                quoted = false;
            }
        } else if ch.is_whitespace() {
            if let Some(from) = start.take() {
                tokens.push(&query[from..at]);
            }
        } else {
            start.get_or_insert(at);
            if ch == '"' && prev == ':' {
                quoted = true;
            }
        }
        prev = ch;
    }
    if let Some(from) = start {
        tokens.push(&query[from..]);
    }
    tokens
}

/// `value` without the double quotes around it, when it has both.
fn unquoted(value: &str) -> &str {
    value
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .unwrap_or(value)
}

/// The whitespace-separated tokens of a list query, held to [`MAX_QUERY_BYTES`] and [`MAX_QUERY_TOKENS`].
pub(crate) fn tokens(query: &str) -> Result<Vec<&str>, Error> {
    if query.len() > MAX_QUERY_BYTES {
        return Err(Error::invalid(format!("query: at most {MAX_QUERY_BYTES} bytes")));
    }
    let tokens = split_tokens(query);
    if tokens.len() > MAX_QUERY_TOKENS {
        return Err(Error::invalid(format!("query: at most {MAX_QUERY_TOKENS} tokens")));
    }
    Ok(tokens)
}

/// A page's `limit`: 0 is [`DEFAULT_PAGE_LIMIT`], at most [`MAX_PAGE_LIMIT`], negative Invalid.
pub(crate) fn page_limit(limit: i64) -> Result<i64, Error> {
    if limit < 0 {
        return Err(Error::invalid(NEGATIVE_LIMIT));
    }
    Ok(if limit == 0 {
        DEFAULT_PAGE_LIMIT
    } else {
        limit.min(MAX_PAGE_LIMIT)
    })
}

pub(crate) fn parse(query: &str) -> Result<Query, Error> {
    let tokens = tokens(query)?;
    let mut parsed = Query::default();
    for token in tokens {
        let (negated, positive) = match token.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, token),
        };
        let Some((field, value)) = positive.split_once(':').filter(|(field, _)| is_field_name(field)) else {
            parsed.words.push(token.to_string());
            continue;
        };
        if negated && !NEGATABLE_FIELDS.contains(&field) {
            return Err(Error::invalid(format!(
                "query: -{field}: excludes nothing; - takes one of {}",
                NEGATABLE_FIELDS.join(", ")
            )));
        }
        if unquoted(value).is_empty() {
            return Err(Error::invalid(format!("{field}: a value is needed")));
        }
        let value = unquoted(value).to_string();
        match field {
            "no" => parsed.no.push(presence("no", &value)?),
            "has" => parsed.has.push(presence("has", &value)?),
            "linked" => {
                let Some((project, n)) = parse_key(&value) else {
                    return Err(Error::invalid(NOT_AN_ITEM_KEY));
                };
                parsed.linked.push((project.to_string(), n));
            }
            "sort" => {
                let sort =
                    Sort::of(&value).ok_or_else(|| Error::invalid(format!("sort: one of {}", SORTS.join(", "))))?;
                if parsed.sort.replace(sort).is_some() {
                    return Err(Error::invalid(TWO_SORTS));
                }
            }
            _ => {
                let filters = if negated { &mut parsed.exclude } else { &mut parsed.keep };
                if !filters.push(field, value)? {
                    return Err(Error::invalid(format!(
                        "query: unknown field {field}; one of {}, no, has, linked, sort",
                        QUERY_FIELDS.join(", ")
                    )));
                }
            }
        }
    }
    Ok(parsed)
}

/// The [`trackerapi::ItemSummary`] fields `fields` selects; none is the default set.
pub(crate) fn selected(fields: &[String]) -> Result<Vec<&'static str>, Error> {
    if fields.is_empty() {
        return Ok(DEFAULT_SUMMARY_FIELDS.to_vec());
    }
    let mut chosen = Vec::with_capacity(fields.len());
    for field in fields {
        if field == "key" {
            continue;
        }
        let Some(known) = SUMMARY_FIELDS.iter().find(|known| **known == field.as_str()) else {
            return Err(Error::invalid(format!(
                "fields: one of key, {}",
                SUMMARY_FIELDS.join(", ")
            )));
        };
        if !chosen.contains(known) {
            chosen.push(*known);
        }
    }
    Ok(chosen)
}

/// The cursor after the item `n` of `project`: base64url-no-pad over `"{project}|{n}"`.
pub(crate) fn encode_cursor(project: &str, n: i64) -> String {
    B64.encode(format!("{project}|{n}"))
}

/// The cursor after the text `last` (a document slug) of `project` for the list `tag` names: base64url-no-pad over
/// `"{project}|{tag}|{last}"`. The tag keeps another op's cursor of the same project (`"{project}|{n}"`) malformed.
pub(crate) fn encode_text_cursor(project: &str, tag: &str, last: &str) -> String {
    B64.encode(format!("{project}|{tag}|{last}"))
}

/// The text the page after `cursor` starts after; `None` for the first page. A cursor that is not one
/// [`encode_text_cursor`] wrote with `tag` is Invalid as malformed, one of a project other than `project` as
/// foreign; the caller checks the text.
pub(crate) fn decode_text_cursor(cursor: &str, project: &str, tag: &str) -> Result<Option<String>, Error> {
    if cursor.is_empty() {
        return Ok(None);
    }
    check_cursor_cap(cursor)?;
    let malformed = || Error::invalid(MALFORMED_CURSOR);
    let raw = B64.decode(cursor).map_err(|_| malformed())?;
    let text = String::from_utf8(raw).map_err(|_| malformed())?;
    let mut parts = text.splitn(3, '|');
    let (Some(owner), Some(got), Some(last)) = (parts.next(), parts.next(), parts.next()) else {
        return Err(malformed());
    };
    if got != tag || last.is_empty() {
        return Err(malformed());
    }
    if owner != project {
        return Err(Error::invalid(FOREIGN_CURSOR));
    }
    Ok(Some(last.to_string()))
}

/// Over the cap is Invalid before any I/O; the rest waits for [`decode_cursor`].
pub(crate) fn check_cursor_cap(cursor: &str) -> Result<(), Error> {
    if cursor.len() > MAX_CURSOR_BYTES {
        return Err(Error::invalid(format!("cursor: at most {MAX_CURSOR_BYTES} bytes")));
    }
    Ok(())
}

/// The scope and the `n` of a cursor [`encode_cursor`] wrote; `None` for the first page. The scope
/// is everything before the last `|`, so it may hold `|` itself. Any other cursor is Invalid.
pub(crate) fn decode_scoped(cursor: &str) -> Result<Option<(String, i64)>, Error> {
    if cursor.is_empty() {
        return Ok(None);
    }
    check_cursor_cap(cursor)?;
    let malformed = || Error::invalid(MALFORMED_CURSOR);
    let raw = B64.decode(cursor).map_err(|_| malformed())?;
    let text = String::from_utf8(raw).map_err(|_| malformed())?;
    let (scope, digits) = text.rsplit_once('|').ok_or_else(malformed)?;
    let n: i64 = match digits.parse::<i64>() {
        Ok(n) if n > 0 && n.to_string() == digits => n,
        _ => return Err(malformed()),
    };
    Ok(Some((scope.to_string(), n)))
}

/// The `n` the page after `cursor` starts below; `None` for the first page. A cursor that is not
/// one [`encode_cursor`] wrote, or one of a project other than `project`, is Invalid.
pub(crate) fn decode_cursor(cursor: &str, project: &str) -> Result<Option<i64>, Error> {
    let Some((owner, n)) = decode_scoped(cursor)? else {
        return Ok(None);
    };
    if owner != project {
        return Err(Error::invalid(FOREIGN_CURSOR));
    }
    Ok(Some(n))
}

/// The cursor after the item at `at` of `project`'s list in the order `sort`: [`encode_cursor`]'s for [`Sort::New`], else
/// base64url-no-pad over `"{project}|{sort}|{key}|{n}"`.
pub(crate) fn encode_list_cursor(project: &str, sort: Sort, at: Position) -> String {
    match sort {
        Sort::New => encode_cursor(project, at.n),
        _ => B64.encode(format!("{project}|{}|{}|{}", sort.name(), at.key, at.n)),
    }
}

/// The position the page after `cursor` starts after. A cursor [`encode_list_cursor`] did not write for `sort` is
/// Invalid as malformed, checked before the project, so one of another sort never reads as foreign.
pub(crate) fn decode_list_cursor(cursor: &str, project: &str, sort: Sort) -> Result<Position, Error> {
    if cursor.is_empty() {
        return Ok(sort.start());
    }
    check_cursor_cap(cursor)?;
    let malformed = || Error::invalid(MALFORMED_CURSOR);
    let raw = B64.decode(cursor).map_err(|_| malformed())?;
    let text = String::from_utf8(raw).map_err(|_| malformed())?;
    let parts: Vec<&str> = text.split('|').collect();
    let (owner, key, n) = match (sort, parts.as_slice()) {
        (Sort::New, [owner, n]) => (*owner, "0", *n),
        (Sort::Updated | Sort::Priority, [owner, tag, key, n]) if *tag == sort.name() => (*owner, *key, *n),
        _ => return Err(malformed()),
    };
    let number = |digits: &str| digits.parse::<i64>().ok().filter(|v| v.to_string() == digits);
    let at = Position {
        key: number(key).ok_or_else(malformed)?,
        n: number(n).filter(|n| *n > 0).ok_or_else(malformed)?,
    };
    if owner != project {
        return Err(Error::invalid(FOREIGN_CURSOR));
    }
    Ok(at)
}

/// Decodes a cursor encoded as `encode_cursor(&format!("{owner}|{tag}"), n)`.
pub(crate) fn decode_tagged_cursor(cursor: &str, owner: &str, tag: &str) -> Result<Option<i64>, Error> {
    let Some((scope, n)) = decode_scoped(cursor)? else {
        return Ok(None);
    };
    if scope == format!("{owner}|{tag}") {
        return Ok(Some(n));
    }
    match scope.strip_suffix(&format!("|{tag}")) {
        Some(_) => Err(Error::invalid(FOREIGN_CURSOR)),
        None => Err(Error::invalid(MALFORMED_CURSOR)),
    }
}

/// Cursor carrying a microsecond epoch timestamp and row uuid: base64url-no-pad over `"{owner}|{tag}|{ts_us}|{id}"`.
pub(crate) fn encode_ts_cursor(owner: &str, tag: &str, ts_us: i64, id: &str) -> String {
    B64.encode(format!("{owner}|{tag}|{ts_us}|{id}"))
}

/// Decodes a cursor from [`encode_ts_cursor`]; `None` for an empty cursor.
pub(crate) fn decode_ts_cursor(cursor: &str, owner: &str, tag: &str) -> Result<Option<(i64, String)>, Error> {
    if cursor.is_empty() {
        return Ok(None);
    }
    check_cursor_cap(cursor)?;
    let malformed = || Error::invalid(MALFORMED_CURSOR);
    let raw = B64.decode(cursor).map_err(|_| malformed())?;
    let text = String::from_utf8(raw).map_err(|_| malformed())?;
    let mut parts = text.splitn(4, '|');
    let (Some(got_owner), Some(got_tag), Some(ts_str), Some(id)) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(malformed());
    };
    if got_tag != tag || !is_uuid(id) {
        return Err(malformed());
    }
    let ts_us: i64 = match ts_str.parse::<i64>() {
        Ok(us) if (0..=MAX_CURSOR_MICROS).contains(&us) && us.to_string() == ts_str => us,
        _ => return Err(malformed()),
    };
    if got_owner != owner {
        return Err(Error::invalid(FOREIGN_CURSOR));
    }
    Ok(Some((ts_us, id.to_string())))
}
