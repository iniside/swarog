//! A commit message read for provenance: its subject, the kept trailers and the fields tracker
//! stores from them. Pure text in, text out; `tracker.commits` only stores the result.

use trackerapi::{MAX_MODEL_BYTES, MAX_TRAILER_VALUE_BYTES};

use crate::items::parse_key;

/// The cap of every stored value other than the model.
pub(crate) const MAX_VALUE_BYTES: usize = MAX_TRAILER_VALUE_BYTES;

/// What a commit message says about who made it and under which plan step.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Provenance {
    /// The first line of the message, cut to 256 bytes.
    pub(crate) subject: String,
    /// `Model:`, else the name of the first `Co-Authored-By:`.
    pub(crate) model: Option<String>,
    /// `Agent:`.
    pub(crate) agent_type: Option<String>,
    /// `Task:`, only when it reads as an item key.
    pub(crate) task: Option<String>,
    /// `Kind:`.
    pub(crate) kind: Option<String>,
    /// `Claude-Session:`.
    pub(crate) session: Option<String>,
    /// The slug of a subject ending `(<slug> step <id>)`; derived from the subject, not a trailer.
    pub(crate) plan: Option<String>,
    /// The step id (or `3-4` for `steps 3-4`) of that suffix.
    pub(crate) step: Option<String>,
    /// The last paragraph's `Token: value` lines in order, when every line is one; else none.
    pub(crate) trailers: Vec<(String, String)>,
}

/// Reads `message` with its NUL bytes dropped; see [`Provenance`].
pub(crate) fn parse(message: &str) -> Provenance {
    // PostgreSQL text and jsonb cannot hold a NUL, and every stored field comes from here.
    let message = message.replace('\0', "").replace("\r\n", "\n");
    let message = message.trim_end();
    let subject = message.lines().next().unwrap_or("").trim_end().to_string();
    let trailers = trailers_of(message);
    let find = |key: &str| {
        trailers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
            .filter(|v| !v.is_empty())
    };
    let model = find("Model")
        .map(str::to_string)
        .or_else(|| find("Co-Authored-By").map(|v| v.split_once(" <").map_or(v, |(name, _)| name).trim().to_string()));
    let task = find("Task").filter(|v| parse_key(v).is_some());
    let (plan, step) = match step_suffix(&subject) {
        Some((plan, step)) => (Some(plan), Some(step)),
        None => (None, None),
    };
    Provenance {
        model: model.filter(|m| !m.is_empty()).map(|m| cut(&m, MAX_MODEL_BYTES)),
        agent_type: find("Agent").map(|v| cut(v, MAX_VALUE_BYTES)),
        task: task.map(|v| cut(v, MAX_VALUE_BYTES)),
        kind: find("Kind").map(|v| cut(v, MAX_VALUE_BYTES)),
        session: find("Claude-Session").map(|v| cut(v, MAX_VALUE_BYTES)),
        plan: plan.map(|v| cut(&v, MAX_VALUE_BYTES)),
        step: step.map(|v| cut(&v, MAX_VALUE_BYTES)),
        trailers,
        subject: cut(&subject, MAX_VALUE_BYTES),
    }
}

/// `value` cut to at most `max` bytes on a char boundary.
pub(crate) fn cut(value: &str, max: usize) -> String {
    if value.len() <= max {
        return value.to_string();
    }
    let mut end = max;
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    value[..end].to_string()
}

/// The last paragraph (never the one holding the subject) when it is a trailer block.
///
/// The grammar is the commit hook's, copied: `TRAILER_LINE` and `trailer_block` in
/// `.claude/hooks/commit_format.py`. A line that trims to empty is a break; the block's first line
/// and every line that does not start with a space or tab must be `Token: value`; an indented line
/// continues the previous value, joined with one space.
fn trailers_of(message: &str) -> Vec<(String, String)> {
    let lines: Vec<&str> = message.lines().map(str::trim_end).collect();
    let mut end = lines.len();
    while end > 0 && lines[end - 1].trim().is_empty() {
        end -= 1;
    }
    let mut start = end;
    while start > 0 && !lines[start - 1].trim().is_empty() {
        start -= 1;
    }
    if start == 0 || start == end {
        return Vec::new();
    }
    let mut out: Vec<(String, String)> = Vec::new();
    for line in &lines[start..end] {
        if let Some((key, value)) = trailer_line(line) {
            out.push((key.to_string(), value.to_string()));
        } else if line.starts_with([' ', '\t']) {
            // An indented first line has no trailer to continue: the paragraph is not one.
            let Some((_, value)) = out.last_mut() else {
                return Vec::new();
            };
            value.push(' ');
            value.push_str(line.trim());
        } else {
            return Vec::new();
        }
    }
    out
}

/// `line` (already right-trimmed) as `Token: value` per the hook's
/// `^[A-Za-z0-9][A-Za-z0-9-]*\s*:\s`: whitespace may precede the colon, some must follow it.
fn trailer_line(line: &str) -> Option<(&str, &str)> {
    let bytes = line.as_bytes();
    if !bytes.first().is_some_and(u8::is_ascii_alphanumeric) {
        return None;
    }
    let token_len = bytes
        .iter()
        .take_while(|b| b.is_ascii_alphanumeric() || **b == b'-')
        .count();
    let (key, rest) = line.split_at(token_len);
    let after = rest.trim_start().strip_prefix(':')?;
    after.starts_with(char::is_whitespace).then(|| (key, after.trim()))
}

/// `(<slug> step <id>)` or `(<slug> steps <id>-<id>)` ending the subject: the slug and the step text.
fn step_suffix(subject: &str) -> Option<(String, String)> {
    let inner = subject.trim_end().strip_suffix(')')?;
    let inner = &inner[inner.rfind('(')? + 1..];
    let (slug, rest) = inner.split_once(' ')?;
    let mut chars = slug.chars();
    if !chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        || !chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return None;
    }
    if let Some(id) = rest.strip_prefix("step ") {
        return (step_id(id)? == id.len()).then(|| (slug.to_string(), id.to_string()));
    }
    let range = rest.strip_prefix("steps ")?;
    let first = step_id(range)?;
    let second = range[first..].strip_prefix('-')?;
    (step_id(second)? == second.len()).then(|| (slug.to_string(), range.to_string()))
}

/// The length of the step id at the start of `s` (the hook's `STEP_ID`): `7a`, `1.2`, `1.2b3`, `A`.
fn step_id(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let digits = |from: usize| b[from..].iter().take_while(|c| c.is_ascii_digit()).count();
    let lower = |at: usize| b.get(at).is_some_and(u8::is_ascii_lowercase);
    if b.first().is_some_and(u8::is_ascii_uppercase) {
        return Some(1);
    }
    let mut i = digits(0);
    if i == 0 {
        return None;
    }
    if lower(i) {
        i += 1;
    }
    i += digits(i);
    if b.get(i) == Some(&b'.') {
        let j = i + 1;
        let n = digits(j);
        if n > 0 {
            i = j + n;
            while lower(i) {
                i += 1;
                i += digits(i);
            }
        } else if lower(j) {
            i = j + 1;
            i += digits(i);
        }
    }
    Some(i)
}
