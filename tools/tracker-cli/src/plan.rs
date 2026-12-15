//! The plan file format (owner decisions 2 of tracker-f3-documents and 3 of doc-status-and-portal-fixes): a title, an optional `Version:` line right under it, optional `Priority:` and `Area:` lines (one value each), one
//! `## Steps` section of `### Step <id>: <title> [<tags>]` headings (`### Step <id> (<KEY>-<n>): ...` once
//! synced). A `Status:` line is no longer read: it is a warning (status lives in the tracker), and `Version:` under it still parses. [`parse`] reports every error as `<file>:<line>: <message>`; nothing here touches the network.
//!
//! The CLI shares no crate with the backend, so the limits below copy `trackerapi`'s `documents.rs`
//! (`MAX_DOC_BODY_BYTES`, `MAX_DOC_STEPS`, `MAX_SLUG_BYTES`, `DOC_STATUSES`).

use std::path::Path;

pub const MAX_DOC_BODY_BYTES: usize = 524_288;
pub const MAX_DOC_STEPS: usize = 200;
pub const MAX_SLUG_BYTES: usize = 256;
/// The most bytes of the document title (the server's `MAX_TITLE_BYTES`).
pub const MAX_TITLE_BYTES: usize = 255;
pub const DOC_STATUSES: [&str; 4] = ["draft", "waiting for approval", "in progress", "done"];
/// The most bytes of one step's text.
pub const MAX_STEP_TEXT_BYTES: usize = 64 * 1024;
/// The most bytes of a step's `<id>: <title>`, the task title cap.
pub const MAX_STEP_TITLE_BYTES: usize = 255;
pub const DOC_TYPE: &str = "plan";
/// Where a repo lists the tags it allows, relative to the git root.
pub const TAGS_FILE: &str = ".agents/shared/plan-tags.toml";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub id: String,
    /// The task key the heading names, once synced.
    pub key: Option<String>,
    pub title: String,
    pub tags: Vec<String>,
    /// The step's text: the lines after its heading up to the next `##` or `###` heading.
    pub text: String,
    /// The heading's 1-based line.
    pub line: usize,
    /// Byte offsets of `text` in [`Plan::body`].
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub title: String,
    /// The `Version:` line under the title, or under a legacy `Status:` line (the version the file was synced at); 0 when there is none.
    pub version: i64,
    /// The 1-based line of the title, of a legacy `Status:` line (0 when none) and of `Version:`, when the file has them.
    pub title_line: usize,
    pub status_line: usize,
    pub version_line: Option<usize>,
    /// Non-fatal findings, each `<file>:<line>: <message>`: a `Status:` line is ignored.
    pub warnings: Vec<String>,
    /// The optional header `Priority:` and `Area:` values (the area by name), empty when absent; sync sends them for the
    /// steps it creates.
    pub priority: String,
    pub area: String,
    pub slug: String,
    pub doc_type: &'static str,
    /// The file's text with CRLF as LF.
    pub body: String,
    pub steps: Vec<Step>,
}

struct Heading<'a> {
    level: usize,
    text: &'a str,
    line: usize,
    /// Byte offset of the line's end, past its newline.
    after: usize,
    /// Byte offset of the line's start.
    before: usize,
}

/// The slug of `YYYY-MM-DD-HHMM-<slug>-plan.md`.
pub fn slug_of(file_name: &str) -> Result<String, String> {
    let stem = file_name.strip_suffix("-plan.md").ok_or("file name must be YYYY-MM-DD-HHMM-<slug>-plan.md")?;
    let digits = |part: &str, n: usize| part.len() == n && part.bytes().all(|b| b.is_ascii_digit());
    let mut parts = stem.splitn(5, '-');
    let (y, m, d, hm, slug) = (parts.next(), parts.next(), parts.next(), parts.next(), parts.next());
    match (y, m, d, hm, slug) {
        (Some(y), Some(m), Some(d), Some(hm), Some(slug)) if digits(y, 4) && digits(m, 2) && digits(d, 2) && digits(hm, 4) => {
            let mut bytes = slug.bytes();
            let first_ok = bytes.next().is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
            if !first_ok || !bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') {
                return Err(format!("slug `{slug}` must be a lowercase letter or digit, then lowercase letters, digits or dashes"));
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
    let mut errors: Vec<(usize, String)> = Vec::new();
    let slug = slug_of(file_name).unwrap_or_else(|message| {
        errors.push((0, message));
        String::new()
    });
    let body = text.replace("\r\n", "\n");
    if body.len() > MAX_DOC_BODY_BYTES {
        errors.push((1, format!("the file is {} bytes, over {MAX_DOC_BODY_BYTES}", body.len())));
    }
    let (headings, status_lines, version_lines, priority_lines, area_lines, unclosed) = scan(&body);
    if let Some(line) = unclosed {
        errors.push((line, "code fence not closed".into()));
    }
    let mut title = String::new();
    let mut titles = headings.iter().filter(|h| h.level == 1);
    match titles.next() {
        Some(first) if first.text.len() > MAX_TITLE_BYTES => {
            errors.push((first.line, format!("the title is {} bytes, over {MAX_TITLE_BYTES}", first.text.len())));
            title = first.text.to_string();
        }
        Some(first) if !first.text.is_empty() => title = first.text.to_string(),
        Some(first) => errors.push((first.line, "the title is empty".into())),
        None => errors.push((1, "missing `# <title>` line".into())),
    }
    if let Some(extra) = titles.next() {
        errors.push((extra.line, "a second `# ` title".into()));
    }
    let warnings: Vec<String> = status_lines
        .iter()
        .map(|(line, _)| format!("{file}:{line}: the `Status:` line is ignored: status lives in the tracker (tracker doc status)"))
        .collect();
    let status_line = status_lines.first().map_or(0, |(line, _)| *line);
    let title_line = headings.iter().find(|h| h.level == 1).map_or(0, |h| h.line);
    let (mut version, mut version_line) = (0, None);
    for (n, (line, value)) in version_lines.iter().enumerate() {
        if n > 0 {
            errors.push((*line, "a second `Version:` line".into()));
        } else if title_line == 0 || (*line != title_line + 1 && (status_line == 0 || *line != status_line + 1)) {
            errors.push((*line, "`Version:` belongs directly under the title line".into()));
        } else if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
            errors.push((*line, format!("version `{value}` is not a non-negative integer")));
        } else {
            match value.parse::<i64>() {
                Ok(parsed) => (version, version_line) = (parsed, Some(*line)),
                Err(_) => errors.push((*line, format!("version `{value}` does not fit an i64"))),
            }
        }
    }
    let priority = single_value("Priority", &priority_lines, &mut errors);
    let area = single_value("Area", &area_lines, &mut errors);
    let sections: Vec<&Heading> = headings.iter().filter(|h| h.level == 2 && h.text == "Steps").collect();
    match sections.len() {
        0 => errors.push((1, "missing `## Steps` section".into())),
        1 => {}
        _ => errors.push((sections[1].line, "a second `## Steps` section".into())),
    }
    let mut steps: Vec<Step> = Vec::new();
    let mut in_steps = false;
    for (n, heading) in headings.iter().enumerate() {
        if heading.level == 2 {
            in_steps = heading.text == "Steps";
        }
        let stepish = looks_like_step(heading.text);
        if heading.level == 2 && stepish {
            errors.push((heading.line, "a step heading is `###`, inside `## Steps`".into()));
        }
        if heading.level != 3 {
            continue;
        }
        if !in_steps {
            if stepish {
                errors.push((heading.line, "a step heading belongs inside `## Steps`".into()));
            }
            continue;
        }
        let end = headings[n + 1..].iter().find(|h| h.level <= 3).map_or(body.len(), |h| h.before);
        match parse_heading(heading.text, allowed) {
            Ok((id, key, title, tags)) => {
                let text = body[heading.after..end].to_string();
                if text.len() > MAX_STEP_TEXT_BYTES {
                    errors.push((heading.line, format!("step {id}'s text is {} bytes, over {MAX_STEP_TEXT_BYTES}", text.len())));
                }
                if format!("{id}: {title}").len() > MAX_STEP_TITLE_BYTES {
                    errors.push((heading.line, format!("`{id}: <title>` is over {MAX_STEP_TITLE_BYTES} bytes")));
                }
                steps.push(Step { id, key, title, tags, text, line: heading.line, start: heading.after, end });
            }
            Err(message) => errors.push((heading.line, message)),
        }
    }
    check_order(&steps, &mut errors);
    if steps.len() > MAX_DOC_STEPS {
        errors.push((sections.first().map_or(1, |h| h.line), format!("{} steps, over {MAX_DOC_STEPS}", steps.len())));
    }
    if errors.is_empty() {
        return Ok(Plan { title, version, title_line, status_line, version_line, warnings, priority, area, slug, doc_type: DOC_TYPE, body, steps });
    }
    errors.sort_by_key(|(line, _)| *line);
    Err(errors.into_iter().map(|(line, message)| format!("{file}:{}: {message}", line.max(1))).collect())
}

/// The header lines [`scan`] finds, each with its line number.
type Lines = Vec<(usize, String)>;

/// What [`scan`] finds: headings, `Status:`, `Version:`, `Priority:` and `Area:` lines and an unclosed fence.
type Scan<'a> = (Vec<Heading<'a>>, Lines, Lines, Lines, Lines, Option<usize>);

/// The value of an optional one-line header field `name`: empty when absent; a second line or an empty value is an error.
fn single_value(name: &str, lines: &[(usize, String)], errors: &mut Vec<(usize, String)>) -> String {
    for (line, _) in lines.iter().skip(1) {
        errors.push((*line, format!("a second `{name}:` line")));
    }
    match lines.first() {
        Some((line, value)) if value.is_empty() => {
            errors.push((*line, format!("the `{name}:` line is empty")));
            String::new()
        }
        Some((_, value)) => value.clone(),
        None => String::new(),
    }
}

/// Headings (outside code fences), the `Status:`, `Version:`, `Priority:` and `Area:` lines before the first `##` heading and the line of a fence
/// left open at the end of the file. A fence closes on the same character at least as long as its opener.
fn scan(body: &str) -> Scan<'_> {
    let (mut headings, mut statuses, mut versions) = (Vec::new(), Vec::new(), Vec::new());
    let (mut priorities, mut areas) = (Vec::new(), Vec::new());
    let (mut fenced, mut offset): (Option<(u8, usize, usize)>, usize) = (None, 0);
    for (n, raw) in body.split_inclusive('\n').enumerate() {
        let before = offset;
        offset += raw.len();
        let line = raw.trim_end_matches('\n');
        let trimmed = line.trim_start();
        let fence = match trimmed.as_bytes().first() {
            Some(&c) if c == b'`' || c == b'~' => Some((c, trimmed.bytes().take_while(|b| *b == c).count())),
            _ => None,
        };
        match (fenced, fence) {
            (Some((c, len, _)), Some((d, run))) if c == d && run >= len && trimmed[run..].trim().is_empty() => {
                fenced = None;
                continue;
            }
            (Some(_), _) => continue,
            (None, Some((c, run))) if run >= 3 => {
                fenced = Some((c, run, n + 1));
                continue;
            }
            _ => {}
        }
        let hashes = line.bytes().take_while(|b| *b == b'#').count();
        if (1..=6).contains(&hashes) && (line.len() == hashes || line.as_bytes()[hashes] == b' ') {
            headings.push(Heading { level: hashes, text: line[hashes..].trim(), line: n + 1, after: offset, before });
        } else if let Some(value) = line.strip_prefix("Status:") {
            if !headings.iter().any(|h| h.level == 2) {
                statuses.push((n + 1, value.trim().to_string()));
            }
        } else if let Some(value) = line.strip_prefix("Version:") {
            if !headings.iter().any(|h| h.level == 2) {
                versions.push((n + 1, value.trim().to_string()));
            }
        } else if let Some(value) = line.strip_prefix("Priority:") {
            if !headings.iter().any(|h| h.level == 2) {
                priorities.push((n + 1, value.trim().to_string()));
            }
        } else if let Some(value) = line.strip_prefix("Area:") {
            if !headings.iter().any(|h| h.level == 2) {
                areas.push((n + 1, value.trim().to_string()));
            }
        }
    }
    (headings, statuses, versions, priorities, areas, fenced.map(|(_, _, line)| line))
}

fn looks_like_step(text: &str) -> bool {
    let word = text.split(|c: char| c.is_whitespace() || c == ':').next().unwrap_or("");
    ["step", "krok", "task", "phase"].contains(&word.to_ascii_lowercase().as_str())
}

type Parsed = (String, Option<String>, String, Vec<String>);

/// `Step <id>: <title> [<tags>]` or `Step <id> (<KEY>-<n>): <title> [<tags>]`.
fn parse_heading(text: &str, allowed: Option<&[String]>) -> Result<Parsed, String> {
    const SHAPE: &str = "a step heading is `Step <id>: <title> [<tags>]` or `Step <id> (<KEY>-<n>): <title> [<tags>]`";
    let rest = text.strip_prefix("Step ").ok_or(SHAPE)?;
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let letter = rest.as_bytes().get(digits).is_some_and(u8::is_ascii_lowercase);
    let id_len = digits + usize::from(letter);
    let id = &rest[..id_len];
    let after = &rest[id_len..];
    let number_ok = digits > 0 && (digits == 1 || !id.starts_with('0')) && rest[..digits].parse::<u32>().is_ok();
    if !number_ok || !(after.starts_with(':') || after.starts_with(" (")) {
        return Err(format!("{SHAPE}; the id is digits without a leading zero and at most one lowercase letter (`3`, `3a`)"));
    }
    let (key, after) = match after.strip_prefix(" (") {
        Some(inner) => {
            let (key, tail) = inner.split_once("):").ok_or(SHAPE)?;
            if !valid_key(key) {
                return Err(format!("key `{key}` must be <PROJECT>-<n>, an uppercase project key and a number without a leading zero"));
            }
            (Some(key.to_string()), tail)
        }
        None => (None, &after[1..]),
    };
    let after = after.trim();
    if !after.ends_with(']') {
        return Err("a step heading needs its `[tags]` at the end".into());
    }
    let open = after.rfind('[').ok_or("a step heading needs its `[tags]` at the end")?;
    let title = after[..open].trim();
    if title.is_empty() {
        return Err("the step has no title".into());
    }
    let mut tags = Vec::new();
    for tag in after[open + 1..after.len() - 1].split(',').map(str::trim) {
        if tag.is_empty() || !tag.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-') {
            return Err(format!("tag `{tag}` must be a non-empty [A-Za-z0-9._-]+ token"));
        }
        if let Some(list) = allowed {
            if !list.iter().any(|known| known == tag) {
                return Err(format!("tag `{tag}` is not in {TAGS_FILE}"));
            }
        }
        tags.push(tag.to_string());
    }
    Ok((id.to_string(), key, title.to_string(), tags))
}

fn valid_key(key: &str) -> bool {
    let Some((project, number)) = key.rsplit_once('-') else { return false };
    // The server's `check_key` and `parse_key`: 2 to 10 uppercase letters, a number above 0 that fits an i64.
    (2..=10).contains(&project.len())
        && project.bytes().all(|b| b.is_ascii_uppercase())
        && !number.is_empty()
        && !number.starts_with('0')
        && number.bytes().all(|b| b.is_ascii_digit())
        && number.parse::<i64>().is_ok_and(|n| n > 0)
}

/// Ids are unique and ascending, keys unique.
fn check_order(steps: &[Step], errors: &mut Vec<(usize, String)>) {
    let rank = |id: &str| -> (u64, u8) {
        let digits = id.bytes().take_while(u8::is_ascii_digit).count();
        (id[..digits].parse().unwrap_or(0), id.as_bytes().get(digits).copied().unwrap_or(0))
    };
    for (n, step) in steps.iter().enumerate() {
        if let Some(earlier) = steps[..n].iter().find(|s| s.id == step.id) {
            errors.push((step.line, format!("step id {} repeats line {}", step.id, earlier.line)));
        } else if n > 0 && rank(&steps[n - 1].id) > rank(&step.id) {
            errors.push((step.line, format!("step id {} comes after {}: ids ascend", step.id, steps[n - 1].id)));
        }
        if let Some(key) = &step.key {
            if let Some(earlier) = steps[..n].iter().find(|s| s.key.as_ref() == Some(key)) {
                errors.push((step.line, format!("key {key} repeats line {}", earlier.line)));
            }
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

/// The allowed tags of the repo holding `file` (its git root's [`TAGS_FILE`]); `None` when there is no such file.
pub fn load_allowed(file: &Path) -> Result<Option<Vec<String>>, String> {
    let absolute = std::fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf());
    let Some(root) = absolute.ancestors().skip(1).find(|dir| dir.join(".git").exists()) else { return Ok(None) };
    let path = root.join(TAGS_FILE);
    if !path.is_file() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(&path).map_err(|err| format!("{}: {err}", path.display()))?;
    parse_tags(&text).map(Some).map_err(|err| format!("{}: {err}", path.display()))
}

#[cfg(test)]
#[path = "plan_tests.rs"]
mod plan_tests;
