//! [`parse`]: plan text to a [`Parsed`]; every error carries its line.

use crate::{
    ParseError, Parsed, Plan, Section, Spans, Step, StepSpan, MAX_DOC_BODY_BYTES, MAX_DOC_STEPS, MAX_STEP_TEXT_BYTES,
    MAX_STEP_TITLE_BYTES, MAX_TITLE_BYTES, STEPS_SECTION, TAGS_FILE,
};

struct Heading<'a> {
    level: usize,
    text: &'a str,
    line: usize,
    /// Byte offset of the line's end, past its newline.
    after: usize,
    /// Byte offset of the line's start.
    before: usize,
}

/// The header lines [`scan`] finds, each with its line number.
type Lines = Vec<(usize, String)>;

/// What [`scan`] finds: headings (outside code fences), the `Status:`, `Version:`, `Priority:` and `Area:`
/// lines before the first `##` heading, the line of a fence left open at the end of the file and the
/// first line of free text before the first `##` heading.
struct Scan<'a> {
    headings: Vec<Heading<'a>>,
    statuses: Lines,
    versions: Lines,
    priorities: Lines,
    areas: Lines,
    unclosed: Option<usize>,
    stray: Option<usize>,
}

/// Parses a plan; `allowed` is the tag list of [`TAGS_FILE`] when the repo has one. Errors come sorted by line.
pub fn parse(text: &str, allowed: Option<&[String]>) -> Result<Parsed, Vec<ParseError>> {
    let mut errors: Vec<(usize, String)> = Vec::new();
    let body = text.replace("\r\n", "\n");
    if body.len() > MAX_DOC_BODY_BYTES {
        errors.push((
            1,
            format!("the file is {} bytes, over {MAX_DOC_BODY_BYTES}", body.len()),
        ));
    }
    let scan = scan(&body);
    let headings = &scan.headings;
    if let Some(line) = scan.unclosed {
        errors.push((line, "code fence not closed".into()));
    }
    if let Some(line) = scan.stray {
        errors.push((line, "text before the first `##` section: only the title and the `Version:`, `Priority:` and `Area:` lines go there".into()));
    }
    let mut title = String::new();
    let mut titles = headings.iter().filter(|h| h.level == 1);
    match titles.next() {
        Some(first) if first.text.len() > MAX_TITLE_BYTES => {
            errors.push((
                first.line,
                format!("the title is {} bytes, over {MAX_TITLE_BYTES}", first.text.len()),
            ));
            title = first.text.to_string();
        }
        Some(first) if !first.text.is_empty() => title = first.text.to_string(),
        Some(first) => errors.push((first.line, "the title is empty".into())),
        None => errors.push((1, "missing `# <title>` line".into())),
    }
    if let Some(extra) = titles.next() {
        errors.push((extra.line, "a second `# ` title".into()));
    }
    let status_line = scan.statuses.first().map_or(0, |(line, _)| *line);
    let title_line = headings.iter().find(|h| h.level == 1).map_or(0, |h| h.line);
    let (mut version, mut version_line) = (0, None);
    for (n, (line, value)) in scan.versions.iter().enumerate() {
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
    let priority = single_value("Priority", &scan.priorities, &mut errors);
    let area = single_value("Area", &scan.areas, &mut errors);
    let steps_headings: Vec<&Heading> = headings
        .iter()
        .filter(|h| h.level == 2 && h.text == STEPS_SECTION)
        .collect();
    match steps_headings.len() {
        0 => errors.push((1, "missing `## Steps` section".into())),
        1 => {}
        _ => errors.push((steps_headings[1].line, "a second `## Steps` section".into())),
    }
    let mut sections: Vec<Section> = Vec::new();
    let mut steps: Vec<Step> = Vec::new();
    let mut spans: Vec<StepSpan> = Vec::new();
    let mut in_steps = false;
    for (n, heading) in headings.iter().enumerate() {
        let stepish = looks_like_step(heading.text);
        if heading.level == 2 {
            in_steps = heading.text == STEPS_SECTION;
            // A section runs to the next `##`; the intro of `Steps` to its first step.
            let stop = if in_steps { 3 } else { 2 };
            let end = headings[n + 1..]
                .iter()
                .find(|h| h.level <= stop)
                .map_or(body.len(), |h| h.before);
            sections.push(Section {
                title: heading.text.to_string(),
                body: trim_blank(&body[heading.after..end]).to_string(),
            });
            if stepish {
                errors.push((heading.line, "a step heading is `###`, inside `## Steps`".into()));
            }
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
        let end = headings[n + 1..]
            .iter()
            .find(|h| h.level <= 3)
            .map_or(body.len(), |h| h.before);
        match parse_heading(heading.text, allowed) {
            Ok((id, key, title, tags)) => {
                let raw = &body[heading.after..end];
                if raw.len() > MAX_STEP_TEXT_BYTES {
                    errors.push((
                        heading.line,
                        format!("step {id}'s text is {} bytes, over {MAX_STEP_TEXT_BYTES}", raw.len()),
                    ));
                }
                if format!("{id}: {title}").len() > MAX_STEP_TITLE_BYTES {
                    errors.push((
                        heading.line,
                        format!("`{id}: <title>` is over {MAX_STEP_TITLE_BYTES} bytes"),
                    ));
                }
                steps.push(Step {
                    id,
                    key,
                    title,
                    tags,
                    body: trim_blank(raw).to_string(),
                });
                spans.push(StepSpan {
                    line: heading.line,
                    start: heading.after,
                    end,
                });
            }
            Err(message) => errors.push((heading.line, message)),
        }
    }
    check_unique(&steps, &spans, &mut errors);
    if steps.len() > MAX_DOC_STEPS {
        errors.push((
            steps_headings.first().map_or(1, |h| h.line),
            format!("{} steps, over {MAX_DOC_STEPS}", steps.len()),
        ));
    }
    if errors.is_empty() {
        let status_lines = scan.statuses.iter().map(|(line, _)| *line).collect();
        let plan = Plan {
            title,
            priority,
            area,
            version,
            sections,
            steps,
        };
        return Ok(Parsed {
            plan,
            spans: Spans {
                title_line,
                status_lines,
                version_line,
                steps: spans,
            },
            text: body,
        });
    }
    errors.sort_by_key(|(line, _)| *line);
    Err(errors
        .into_iter()
        .map(|(line, message)| ParseError {
            line: line.max(1),
            message,
        })
        .collect())
}

/// `text` without the blank lines before its first and after its last non-blank line, as [`parse`] reads a section
/// or step body.
pub fn trim_blank(text: &str) -> &str {
    let start: usize = text
        .split_inclusive('\n')
        .take_while(|line| line.trim().is_empty())
        .map(str::len)
        .sum();
    text[start..].trim_end()
}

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

/// Headings (outside code fences), the header lines before the first `##` heading and the line of a fence
/// left open at the end of the file. A fence closes on the same character at least as long as its opener.
fn scan(body: &str) -> Scan<'_> {
    let mut scan = Scan {
        headings: Vec::new(),
        statuses: Vec::new(),
        versions: Vec::new(),
        priorities: Vec::new(),
        areas: Vec::new(),
        unclosed: None,
        stray: None,
    };
    let (mut fenced, mut offset): (Option<(u8, usize, usize)>, usize) = (None, 0);
    for (n, raw) in body.split_inclusive('\n').enumerate() {
        let before = offset;
        offset += raw.len();
        let line = raw.trim_end_matches('\n');
        let header = ["Status:", "Version:", "Priority:", "Area:"]
            .iter()
            .any(|prefix| line.starts_with(prefix));
        let title = line == "#" || line.starts_with("# ");
        if scan.stray.is_none()
            && !scan.headings.iter().any(|h| h.level == 2)
            && !line.trim().is_empty()
            && !header
            && !title
        {
            // A `##` heading is the first one: it is not free text.
            let is_h2 = fenced.is_none() && (line == "##" || line.starts_with("## "));
            if !is_h2 {
                scan.stray = Some(n + 1);
            }
        }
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
        let before_sections = !scan.headings.iter().any(|h| h.level == 2);
        if (1..=6).contains(&hashes) && (line.len() == hashes || line.as_bytes()[hashes] == b' ') {
            scan.headings.push(Heading {
                level: hashes,
                text: line[hashes..].trim(),
                line: n + 1,
                after: offset,
                before,
            });
        } else if before_sections {
            for (prefix, lines) in [
                ("Status:", &mut scan.statuses),
                ("Version:", &mut scan.versions),
                ("Priority:", &mut scan.priorities),
                ("Area:", &mut scan.areas),
            ] {
                if let Some(value) = line.strip_prefix(prefix) {
                    lines.push((n + 1, value.trim().to_string()));
                    break;
                }
            }
        }
    }
    scan.unclosed = fenced.map(|(_, _, line)| line);
    scan
}

fn looks_like_step(text: &str) -> bool {
    let word = text.split(|c: char| c.is_whitespace() || c == ':').next().unwrap_or("");
    ["step", "krok", "task", "phase"].contains(&word.to_ascii_lowercase().as_str())
}

type Parsed3 = (String, Option<String>, String, Vec<String>);

/// `Step <id>: <title> [<tags>]` or `Step <id> (<KEY>-<n>): <title> [<tags>]`.
fn parse_heading(text: &str, allowed: Option<&[String]>) -> Result<Parsed3, String> {
    const SHAPE: &str = "a step heading is `Step <id>: <title> [<tags>]` or `Step <id> (<KEY>-<n>): <title> [<tags>]`";
    let rest = text.strip_prefix("Step ").ok_or(SHAPE)?;
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let letter = rest.as_bytes().get(digits).is_some_and(u8::is_ascii_lowercase);
    let id_len = digits + usize::from(letter);
    let id = &rest[..id_len];
    let after = &rest[id_len..];
    let number_ok = digits > 0 && (digits == 1 || !id.starts_with('0')) && rest[..digits].parse::<u32>().is_ok();
    if !number_ok || !(after.starts_with(':') || after.starts_with(" (")) {
        return Err(format!(
            "{SHAPE}; the id is digits without a leading zero and at most one lowercase letter (`3`, `3a`)"
        ));
    }
    let (key, after) = match after.strip_prefix(" (") {
        Some(inner) => {
            let (key, tail) = inner.split_once("):").ok_or(SHAPE)?;
            if !valid_key(key) {
                return Err(format!(
                    "key `{key}` must be <PROJECT>-<n>, an uppercase project key and a number without a leading zero"
                ));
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
        if tag.is_empty()
            || !tag
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
        {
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
    let Some((project, number)) = key.rsplit_once('-') else {
        return false;
    };
    // The server's `check_key` and `parse_key`: 2 to 10 uppercase letters, a number above 0 that fits an i64.
    (2..=10).contains(&project.len())
        && project.bytes().all(|b| b.is_ascii_uppercase())
        && !number.is_empty()
        && !number.starts_with('0')
        && number.bytes().all(|b| b.is_ascii_digit())
        && number.parse::<i64>().is_ok_and(|n| n > 0)
}

/// Ids and keys are unique; the file's order is the order of the steps, so ids need not ascend.
fn check_unique(steps: &[Step], spans: &[StepSpan], errors: &mut Vec<(usize, String)>) {
    for (n, step) in steps.iter().enumerate() {
        if let Some(earlier) = steps[..n].iter().position(|s| s.id == step.id) {
            errors.push((
                spans[n].line,
                format!("step id {} repeats line {}", step.id, spans[earlier].line),
            ));
        }
        if let Some(key) = &step.key {
            if let Some(earlier) = steps[..n].iter().position(|s| s.key.as_ref() == Some(key)) {
                errors.push((spans[n].line, format!("key {key} repeats line {}", spans[earlier].line)));
            }
        }
    }
}
