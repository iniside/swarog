//! `tracker doc check <file>`: the plan parser ([`crate::plan`], on the shared `planmarkdown` crate), then the server's say on the file's step keys.

use std::io::Write;
use std::path::Path;

use serde_json::json;

use crate::args::{self, Args};
use crate::http::Session;
use crate::items::{model, on_behalf_of};
use crate::output;
use crate::plan::{self, Plan, Step, StepSpan};
use crate::routes::route;
use crate::{emit, projects, Ctx, Fail};

/// Reads and parses a plan file with no call to the server; every error is `<file>:<line>: <message>`, a usage error.
pub fn load(file: &str) -> Result<Plan, Fail> {
    let path = Path::new(file);
    let text = std::fs::read_to_string(path).map_err(|err| Fail::usage(format!("{file}: {err}")))?;
    let name = path.file_name().and_then(|name| name.to_str()).unwrap_or(file);
    let allowed = plan::load_allowed(path).map_err(Fail::usage)?;
    plan::parse(file, name, &text, allowed.as_deref()).map_err(|errors| Fail::usage(errors.join("\n")))
}

/// Refuses, as a usage error, a plan file outside the layout the server renders; the server refuses its sync with
/// "client and server plan format differ", which names no line.
fn in_server_format(file: &str, parsed: &Plan) -> Result<(), Fail> {
    match planmarkdown::format_difference(&parsed.markdown.text, &parsed.markdown.plan) {
        None => Ok(()),
        Some(difference) => Err(Fail::usage(format!(
            "{file}: not in the server's plan format, {difference}"
        ))),
    }
}

pub fn check(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["project"])?;
    let file = args::one_word(rest, "a plan file")?;
    let parsed = load(file)?;
    in_server_format(file, &parsed)?;
    let keyed: Vec<(&Step, &StepSpan)> = parsed.steps().filter(|(step, _)| step.key.is_some()).collect();
    if !keyed.is_empty() {
        let session = Session::open(ctx)?;
        let project = projects::key(args, &session)?;
        let answer = projects::call(
            &session,
            &project,
            route("tracker.getDocument"),
            &json!({ "slug": parsed.slug }),
        )?;
        let known: Vec<(&str, &str)> = answer["steps"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter_map(|step| Some((step["id"].as_str()?, step["key"].as_str()?)))
            .collect();
        let errors: Vec<String> = keyed
            .iter()
            .filter_map(|(step, span)| {
                let key = step.key.as_deref().unwrap_or_default();
                if known.contains(&(step.id.as_str(), key)) {
                    return None;
                }
                Some(match known.iter().find(|(_, k)| *k == key) {
                    Some((id, _)) => format!(
                        "{file}:{}: {key} is on step {id} of document {} in {project}, not step {}",
                        span.line, parsed.slug, step.id
                    ),
                    None => format!(
                        "{file}:{}: {key} is not a step of document {} in {project}",
                        span.line, parsed.slug
                    ),
                })
            })
            .collect();
        if !errors.is_empty() {
            return Err(Fail::failed(errors.join("\n")));
        }
    }
    let steps = parsed.markdown.plan.steps.len();
    let mut text = format!("{file}: ok ({steps} steps, {} with a key)", keyed.len());
    for warning in &parsed.warnings {
        text.push_str(&format!("\nwarning: {warning}"));
    }
    let document =
        json!({ "file": file, "slug": parsed.slug, "steps": steps, "keyed": keyed.len(), "warnings": parsed.warnings });
    emit(ctx, out, &text, &document)
}

/// `tracker doc sync <file>`: parses the file (any error sends nothing), syncs it at the file's own `Version:`
/// (absent is 0; `--expected-version` overrides), then writes the keys the server gave the steps without one and the
/// new version into the file in one atomic write, every other byte kept. A refusal leaves the file untouched; a
/// stale file gets a Conflict, never the server's current version.
pub fn sync(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["project", "expected-version", "on-behalf-of", "model"])?;
    let file = args::one_word(rest, "a plan file")?;
    let parsed = load(file)?;
    in_server_format(file, &parsed)?;
    let session = Session::open(ctx)?;
    let project = projects::key(args, &session)?;
    let plan = &parsed.markdown.plan;
    let version = args::int(args, "expected-version")?.unwrap_or(plan.version);
    let steps: Vec<serde_json::Value> = parsed
        .steps()
        .map(|(step, span)| {
            json!({ "id": step.id, "key": step.key.clone().unwrap_or_default(), "title": step.title, "start": span.start, "end": span.end, "tags": step.tags })
        })
        .collect();
    let sections: Vec<serde_json::Value> = plan
        .sections
        .iter()
        .map(|section| json!({ "title": section.title, "body": section.body }))
        .collect();
    let request = json!({
        "slug": parsed.slug,
        "doc_type": parsed.doc_type,
        // The server ignores a synced status (it lives in `tracker doc status`).
        "status": "",
        "title": plan.title,
        "body": parsed.markdown.text,
        "steps": steps,
        "sections": sections,
        "priority": plan.priority,
        "area": plan.area,
        "expected_version": version,
        "on_behalf_of": on_behalf_of(ctx, args, &session)?,
        "model": model(ctx, args)?,
    });
    let answer = match projects::call(&session, &project, route("tracker.syncDocument"), &request) {
        Err(Fail::Failed {
            status: Some(409),
            message,
        }) if message.contains(planmarkdown::PLAN_APPROVED) => {
            return Err(Fail::failed(format!("{file}: {message}")));
        }
        Err(Fail::Failed {
            status: Some(409),
            message,
        }) => {
            return Err(Fail::failed(format!(
                "{file}: the file is behind the server (it was synced at version {version}); re-pull the plan and apply your edits to it: {message}"
            )));
        }
        other => other?,
    };
    let given: Vec<(&str, &str)> = answer["steps"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|step| Some((step["id"].as_str()?, step["key"].as_str()?)))
        .collect();
    let new_keys: Vec<(&StepSpan, &Step, &str)> = parsed
        .steps()
        .filter(|(step, _)| step.key.is_none())
        .filter_map(|(step, span)| {
            given
                .iter()
                .find(|(id, _)| *id == step.id)
                .map(|(_, key)| (span, step, *key))
        })
        .collect();
    let new_version = answer["version"].as_i64();
    let wrote = match new_version {
        Some(new_version) => rewrite(file, &parsed, &new_keys, new_version).map_err(|err| (err, new_version)),
        None => Err(("the answer has no version".to_string(), version)),
    };
    if let Err((err, new_version)) = wrote {
        let ids: Vec<String> = given.iter().map(|(id, key)| format!("{id} -> {key}")).collect();
        return Err(Fail::failed(format!(
            "{file}: synced {} in {project} at version {new_version}, but the file was not rewritten: {err}; set `Version: {new_version}` directly under the title and put the keys in the headings: {}",
            parsed.slug,
            ids.join(", ")
        )));
    }
    let mut lines = vec![format!(
        "{file}: synced {} in {project} (version {}, {} keys written)",
        parsed.slug,
        answer["version"],
        new_keys.len()
    )];
    lines.extend(parsed.warnings.iter().map(|warning| format!("warning: {warning}")));
    for (label, name) in [("obsoleted", "obsoleted"), ("kept", "kept")] {
        let keys: Vec<String> = answer[name]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter_map(|k| k.as_str())
            .map(output::line)
            .collect();
        if !keys.is_empty() {
            lines.push(format!("{label}: {}", keys.join(" ")));
        }
    }
    emit(ctx, out, &lines.join("\n"), &answer)
}

/// The line's text and its line ending.
fn split_ending(line: &str) -> (&str, &str) {
    let body = line.trim_end_matches('\n');
    let body = body.strip_suffix('\r').unwrap_or(body);
    (body, &line[body.len()..])
}

/// `text` with ` (<KEY>)` after the id of each named step's heading and `Version: <version>` directly under the title
/// (replacing the file's `Version:` line in place, wherever the parser accepted it); every other byte stays, CRLF too.
fn insert_keys(text: &str, plan: &Plan, keys: &[(&StepSpan, &Step, &str)], version: i64) -> Result<String, String> {
    let mut lines: Vec<std::borrow::Cow<str>> = text.split_inclusive('\n').map(std::borrow::Cow::Borrowed).collect();
    for (span, step, key) in keys {
        let line = lines
            .get(span.line - 1)
            .ok_or_else(|| format!("line {} is gone", span.line))?;
        let marker = format!("Step {}", step.id);
        let at = line
            .find(&marker)
            .filter(|_| line.starts_with("###"))
            .map(|at| at + marker.len());
        match at {
            Some(at) if line[at..].starts_with(':') => {
                let new = format!("{} ({key}){}", &line[..at], &line[at..]);
                lines[span.line - 1] = new.into();
            }
            _ => {
                return Err(format!(
                    "line {} is no longer the heading of step {}",
                    span.line, step.id
                ))
            }
        }
    }
    match plan.markdown.spans.version_line {
        Some(line) => {
            let old = lines
                .get(line - 1)
                .filter(|old| old.starts_with("Version:"))
                .ok_or("the Version: line is gone")?;
            let (_, old_ending) = split_ending(old);
            let new = format!("Version: {version}{old_ending}");
            lines[line - 1] = new.into();
        }
        None => {
            let title_line = plan.markdown.spans.title_line;
            let title = lines
                .get(title_line.wrapping_sub(1))
                .filter(|line| line.starts_with("# "))
                .ok_or("the title line is gone")?;
            // The title line always has a newline: the `## Steps` section follows it.
            let ending = split_ending(title).1.to_string();
            lines.insert(title_line, format!("Version: {version}{ending}").into());
        }
    }
    Ok(lines.concat())
}

/// Rewrites `file` through a temp file in its directory and a rename; the temp file never outlives a failure.
fn rewrite(file: &str, plan: &Plan, keys: &[(&StepSpan, &Step, &str)], version: i64) -> Result<(), String> {
    let path = Path::new(file);
    let text = std::fs::read_to_string(path).map_err(|err| format!("{file}: {err}"))?;
    let text = insert_keys(&text, plan, keys, version)?;
    crate::doc_export::write_atomic(path, "sync", &text)
}

#[cfg(test)]
#[path = "doc_tests.rs"]
mod doc_tests;
