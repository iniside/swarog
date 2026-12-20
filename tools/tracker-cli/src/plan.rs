//! The plan file in the CLI: [`planmarkdown`] (the shared format crate) does the parsing, this module adds what only
//! the CLI knows: the slug of `YYYY-MM-DD-HHMM-<slug>-plan.md`, the `file:line:` error format, the `Status:` warning
//! (status lives in the tracker: `tracker doc status`) and the tags allowlist of [`TAGS_FILE`]. [`parse`] reports
//! every error as `<file>:<line>: <message>`; nothing here touches the network. The size limits are the crate's,
//! copied there from `trackerapi`'s `documents.rs`; `MAX_SLUG_BYTES` and `DOC_STATUSES` below copy it too.

use std::path::Path;

pub use planmarkdown::{Step, StepSpan, TAGS_FILE};

pub const MAX_SLUG_BYTES: usize = 256;
pub const DOC_STATUSES: [&str; 4] = ["draft", "waiting for approval", "in progress", "done"];
pub const DOC_TYPE: &str = "plan";

/// A parsed plan file: the format crate's result and what the CLI adds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub slug: String,
    pub doc_type: &'static str,
    /// Non-fatal findings, each `<file>:<line>: <message>`: a `Status:` line is ignored.
    pub warnings: Vec<String>,
    pub markdown: planmarkdown::Parsed,
}

impl Plan {
    /// Each step with the position the parser found it at.
    pub fn steps(&self) -> impl Iterator<Item = (&Step, &StepSpan)> {
        self.markdown.steps()
    }
}

/// The slug of `YYYY-MM-DD-HHMM-<slug>-plan.md`.
pub fn slug_of(file_name: &str) -> Result<String, String> {
    let stem = file_name
        .strip_suffix("-plan.md")
        .ok_or("file name must be YYYY-MM-DD-HHMM-<slug>-plan.md")?;
    let digits = |part: &str, n: usize| part.len() == n && part.bytes().all(|b| b.is_ascii_digit());
    let mut parts = stem.splitn(5, '-');
    let (y, m, d, hm, slug) = (parts.next(), parts.next(), parts.next(), parts.next(), parts.next());
    match (y, m, d, hm, slug) {
        (Some(y), Some(m), Some(d), Some(hm), Some(slug))
            if digits(y, 4) && digits(m, 2) && digits(d, 2) && digits(hm, 4) =>
        {
            let mut bytes = slug.bytes();
            let first_ok = bytes
                .next()
                .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
            if !first_ok || !bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') {
                return Err(format!(
                    "slug `{slug}` must be a lowercase letter or digit, then lowercase letters, digits or dashes"
                ));
            }
            if slug.len() > MAX_SLUG_BYTES {
                return Err(format!("slug is {} bytes, over {MAX_SLUG_BYTES}", slug.len()));
            }
            Ok(slug.to_string())
        }
        _ => Err("file name must be YYYY-MM-DD-HHMM-<slug>-plan.md".to_string()),
    }
}

/// Parses a plan; `file` prefixes each error, `file_name` names the slug, `allowed` is the tag list of
/// [`TAGS_FILE`] when the repo has one.
pub fn parse(file: &str, file_name: &str, text: &str, allowed: Option<&[String]>) -> Result<Plan, Vec<String>> {
    let slug = slug_of(file_name);
    let markdown = planmarkdown::parse(text, allowed);
    match (slug, markdown) {
        (Ok(slug), Ok(markdown)) => {
            let warnings = markdown
                .spans
                .status_lines
                .iter()
                .map(|line| format!("{file}:{line}: the `Status:` line is ignored: status lives in the tracker (tracker doc status)"))
                .collect();
            Ok(Plan {
                slug,
                doc_type: DOC_TYPE,
                warnings,
                markdown,
            })
        }
        (slug, markdown) => {
            let mut errors: Vec<String> = slug
                .err()
                .map(|message| format!("{file}:1: {message}"))
                .into_iter()
                .collect();
            errors.extend(
                markdown
                    .err()
                    .into_iter()
                    .flatten()
                    .map(|e| format!("{file}:{}: {}", e.line, e.message)),
            );
            Err(errors)
        }
    }
}

/// The tags of a `plan-tags.toml`: every string of every `name = [ ... ]` array (`agents`, `models`,
/// `efforts`); comments and table headers are skipped.
pub fn parse_tags(text: &str) -> Result<Vec<String>, String> {
    let (mut tags, mut current) = (Vec::new(), String::new());
    let (mut in_str, mut in_array, mut after_eq, mut in_comment) = (false, false, false, false);
    for c in text.chars() {
        if in_comment {
            in_comment = c != '\n';
            continue;
        }
        if in_str {
            if c == '"' {
                in_str = false;
                if in_array {
                    tags.push(std::mem::take(&mut current));
                }
            } else if c == '\n' {
                return Err("a string is not closed on its line".into());
            } else {
                current.push(c);
            }
            continue;
        }
        match c {
            '#' => in_comment = true,
            '"' => {
                in_str = true;
                after_eq = false;
                current.clear();
            }
            '=' if !in_array => after_eq = true,
            '[' if after_eq && !in_array => in_array = true,
            ']' if in_array => (in_array, after_eq) = (false, false),
            c if c.is_whitespace() || c == ',' => {}
            _ => after_eq = false,
        }
    }
    if in_str || in_array {
        return Err("an array or string is not closed".into());
    }
    Ok(tags)
}

/// The allowed tags of the repo holding `file` (the [`TAGS_FILE`] of its nearest ancestor with `.git` or `.lore`); `None` when there is no such file.
pub fn load_allowed(file: &Path) -> Result<Option<Vec<String>>, String> {
    let absolute = std::fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf());
    let Some(root) = absolute
        .ancestors()
        .skip(1)
        .find(|dir| dir.join(".git").exists() || dir.join(".lore").exists())
    else {
        return Ok(None);
    };
    let path = root.join(TAGS_FILE);
    if !path.is_file() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(&path).map_err(|err| format!("{}: {err}", path.display()))?;
    parse_tags(&text)
        .map(Some)
        .map_err(|err| format!("{}: {err}", path.display()))
}

#[cfg(test)]
#[path = "plan_tests.rs"]
mod plan_tests;
