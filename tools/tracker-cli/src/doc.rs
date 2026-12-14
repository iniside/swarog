//! `tracker doc check <file>`: the plan parser ([`crate::plan`]), then the server's say on the file's step keys.

use std::io::Write;
use std::path::Path;

use serde_json::json;

use crate::args::{self, Args};
use crate::http::Session;
use crate::plan::{self, Plan};
use crate::routes::route;
use crate::items::{model, on_behalf_of};
use crate::{emit, projects, Ctx, Fail};

/// Reads and parses a plan file with no call to the server; every error is `<file>:<line>: <message>`, a usage error.
pub fn load(file: &str) -> Result<Plan, Fail> {
    let path = Path::new(file);
    let text = std::fs::read_to_string(path).map_err(|err| Fail::usage(format!("{file}: {err}")))?;
    let name = path.file_name().and_then(|name| name.to_str()).unwrap_or(file);
    let allowed = plan::load_allowed(path).map_err(Fail::usage)?;
    plan::parse(file, name, &text, allowed.as_deref()).map_err(|errors| Fail::usage(errors.join("\n")))
}

pub fn check(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["project"])?;
    let file = args::one_word(rest, "a plan file")?;
    let parsed = load(file)?;
    let keyed: Vec<&plan::Step> = parsed.steps.iter().filter(|step| step.key.is_some()).collect();
    if !keyed.is_empty() {
        let session = Session::open(ctx)?;
        let project = projects::key(args, &session)?;
        let answer = projects::call(&session, &project, route("tracker.getDocument"), &json!({ "slug": parsed.slug }))?;
        let known: Vec<(&str, &str)> = answer["steps"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter_map(|step| Some((step["id"].as_str()?, step["key"].as_str()?)))
            .collect();
        let errors: Vec<String> = keyed
            .iter()
            .filter_map(|step| {
                let key = step.key.as_deref().unwrap_or_default();
                if known.contains(&(step.id.as_str(), key)) {
                    return None;
                }
                Some(match known.iter().find(|(_, k)| *k == key) {
                    Some((id, _)) => format!("{file}:{}: {key} is on step {id} of document {} in {project}, not step {}", step.line, parsed.slug, step.id),
                    None => format!("{file}:{}: {key} is not a step of document {} in {project}", step.line, parsed.slug),
                })
            })
            .collect();
        if !errors.is_empty() {
            return Err(Fail::failed(errors.join("\n")));
        }
    }
    let text = format!("{file}: ok ({} steps, {} with a key)", parsed.steps.len(), keyed.len());
    let document = json!({ "file": file, "slug": parsed.slug, "status": parsed.status, "steps": parsed.steps.len(), "keyed": keyed.len() });
    emit(ctx, out, &text, &document)
}

/// `tracker doc sync <file>`: parses the file (any error sends nothing), syncs it at the version the server
/// holds (`--expected-version` overrides; a document not yet there is 0), then writes the keys the server
/// gave the steps without one into their headings, nothing else. A refusal leaves the file untouched.
pub fn sync(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["project", "expected-version", "on-behalf-of", "model"])?;
    let file = args::one_word(rest, "a plan file")?;
    let parsed = load(file)?;
    let session = Session::open(ctx)?;
    let project = projects::key(args, &session)?;
    let version = match args::int(args, "expected-version")? {
        Some(version) => version,
        None => match projects::call(&session, &project, route("tracker.getDocument"), &json!({ "slug": parsed.slug })) {
            Ok(answer) => answer["document"]["version"]
                .as_i64()
                .ok_or_else(|| Fail::failed(format!("unreadable document answer for {}: no version", parsed.slug)))?,
            Err(Fail::Failed { status: Some(404), .. }) => 0,
            Err(other) => return Err(other),
        },
    };
    let steps: Vec<serde_json::Value> = parsed
        .steps
        .iter()
        .map(|step| {
            json!({ "id": step.id, "key": step.key.clone().unwrap_or_default(), "title": step.title, "start": step.start, "end": step.end })
        })
        .collect();
    let request = json!({
        "slug": parsed.slug,
        "doc_type": parsed.doc_type,
        "status": parsed.status,
        "title": parsed.title,
        "body": parsed.body,
        "steps": steps,
        "expected_version": version,
        "on_behalf_of": on_behalf_of(ctx, args, &session)?,
        "model": model(ctx, args)?,
    });
    let answer = projects::call(&session, &project, route("tracker.syncDocument"), &request)?;
    let given: Vec<(&str, &str)> = answer["steps"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|step| Some((step["id"].as_str()?, step["key"].as_str()?)))
        .collect();
    let new_keys: Vec<(&plan::Step, &str)> = parsed
        .steps
        .iter()
        .filter(|step| step.key.is_none())
        .filter_map(|step| given.iter().find(|(id, _)| *id == step.id).map(|(_, key)| (step, *key)))
        .collect();
    if !new_keys.is_empty() {
        write_keys(file, &new_keys)?;
    }
    let mut lines = vec![format!("{file}: synced {} in {project} (version {}, {} keys written)", parsed.slug, answer["version"], new_keys.len())];
    for (label, name) in [("obsoleted", "obsoleted"), ("kept", "kept")] {
        let keys: Vec<&str> = answer[name].as_array().map(Vec::as_slice).unwrap_or_default().iter().filter_map(|k| k.as_str()).collect();
        if !keys.is_empty() {
            lines.push(format!("{label}: {}", keys.join(" ")));
        }
    }
    emit(ctx, out, &lines.join("\n"), &answer)
}

/// `text` with ` (<KEY>)` after the id of each named step's heading; every other byte stays, CRLF too.
fn insert_keys(text: &str, keys: &[(&plan::Step, &str)]) -> Result<String, String> {
    let mut lines: Vec<std::borrow::Cow<str>> = text.split_inclusive('\n').map(std::borrow::Cow::Borrowed).collect();
    for (step, key) in keys {
        let line = lines.get(step.line - 1).ok_or_else(|| format!("line {} is gone", step.line))?;
        let marker = format!("Step {}", step.id);
        let at = line.find(&marker).filter(|_| line.starts_with("###")).map(|at| at + marker.len());
        match at {
            Some(at) if line[at..].starts_with(':') => {
                let new = format!("{} ({key}){}", &line[..at], &line[at..]);
                lines[step.line - 1] = new.into();
            }
            _ => return Err(format!("line {} is no longer the heading of step {}", step.line, step.id)),
        }
    }
    Ok(lines.concat())
}

/// Rewrites `file` through a temp file in its directory and a rename.
fn write_keys(file: &str, keys: &[(&plan::Step, &str)]) -> Result<(), Fail> {
    let path = Path::new(file);
    let text = std::fs::read_to_string(path).map_err(|err| Fail::failed(format!("{file}: {err}")))?;
    let text = insert_keys(&text, keys).map_err(|err| Fail::failed(format!("{file}: synced, but the keys were not written: {err}")))?;
    let name = path.file_name().and_then(|name| name.to_str()).unwrap_or("plan");
    let temp = path.with_file_name(format!(".{name}.sync"));
    std::fs::write(&temp, text).map_err(|err| Fail::failed(format!("{}: {err}", temp.display())))?;
    std::fs::rename(&temp, path).map_err(|err| {
        let _ = std::fs::remove_file(&temp);
        Fail::failed(format!("{file}: {err}"))
    })
}

#[cfg(test)]
#[path = "doc_tests.rs"]
mod doc_tests;
