//! `tracker doc check <file>`: the plan parser ([`crate::plan`]), then the server's say on the file's step keys.

use std::io::Write;
use std::path::Path;

use serde_json::json;

use crate::args::{self, Args};
use crate::http::Session;
use crate::plan::{self, Plan};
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

#[cfg(test)]
#[path = "doc_tests.rs"]
mod doc_tests;
