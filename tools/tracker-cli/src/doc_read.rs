//! `tracker doc show|list|history|decide|status`: the document reads, the decision on a document and its status.

use std::io::Write;

use serde_json::{json, Value};

use crate::args::{self, Args};
use crate::commits::row;
use crate::http::Session;
use crate::items::{model, on_behalf_of, shell_word, text_of};
use crate::output;
use crate::routes::route;
use crate::{emit, projects, Ctx, Fail};

fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// `<slug>  <status>  v<version>  <title>`, the steps with key, state and claim, then the recent commits.
fn render(detail: &Value) -> String {
    let detail = &output::shown(detail);
    let document = &detail["document"];
    let mut lines = vec![format!(
        "{}  {}  v{}  {}",
        text_of(document, "slug"),
        text_of(document, "status"),
        document["version"],
        text_of(document, "title")
    )];
    let change = &document["status_change"];
    if change.is_object() {
        let behalf = text_of(change, "on_behalf_of");
        let behalf = if behalf.is_empty() {
            String::new()
        } else {
            format!(" for {behalf}")
        };
        lines.push(format!(
            "  status changed {} -> {} at {} by {}{behalf}",
            text_of(change, "from_status"),
            text_of(change, "status"),
            text_of(change, "changed_at"),
            text_of(change, "changed_by")
        ));
    }
    for step in array(&detail["steps"]) {
        let claim = match step["claimed_for"].as_str().filter(|who| !who.is_empty()) {
            Some(who) => format!("  claimed for {who}"),
            None => String::new(),
        };
        lines.push(format!(
            "  {}  {}  {}  {}{claim}",
            text_of(step, "id"),
            text_of(step, "key"),
            text_of(step, "state"),
            text_of(step, "title")
        ));
    }
    let commits = array(&detail["commits"]);
    if !commits.is_empty() {
        lines.push("commits:".to_string());
        lines.extend(commits.iter().map(|commit| format!("  {}", row(commit))));
        if detail["more_commits"].as_bool().unwrap_or(false) {
            lines.push(format!(
                "  more: tracker commits --plan {}",
                shell_word(&text_of(document, "slug"))
            ));
        }
    }
    lines.join("\n")
}

pub fn show(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["project"])?;
    let slug = args::one_word(rest, "a document slug")?;
    let session = Session::open(ctx)?;
    let project = projects::key(args, &session)?;
    let answer = projects::call(
        &session,
        &project,
        route("tracker.getDocument"),
        &json!({ "slug": slug }),
    )?;
    emit(ctx, out, &render(&answer), &answer)
}

pub fn list(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["project", "type", "query", "cursor", "limit"])?;
    args::no_words(rest)?;
    let session = Session::open(ctx)?;
    let project = projects::key(args, &session)?;
    let mut again = String::from("tracker doc list");
    for name in ["project", "type", "query", "limit"] {
        if let Some(value) = args.value(name)? {
            again.push_str(&format!(" --{name} {}", shell_word(value)));
        }
    }
    let request = json!({
        "doc_type": args.value("type")?.unwrap_or_default(),
        "query": args.value("query")?.unwrap_or_default(),
        "cursor": args.value("cursor")?.unwrap_or_default(),
        "limit": args::int(args, "limit")?.unwrap_or(0),
    });
    let answer = projects::call(&session, &project, route("tracker.listDocuments"), &request)?;
    let mut lines: Vec<String> = array(&answer["documents"])
        .iter()
        .map(output::shown)
        .map(|d| {
            format!(
                "{}  {}  {}  v{}  {}  {}",
                text_of(&d, "slug"),
                text_of(&d, "doc_type"),
                text_of(&d, "status"),
                d["version"],
                text_of(&d, "updated_at"),
                text_of(&d, "title")
            )
        })
        .collect();
    if lines.is_empty() {
        lines.push(format!("no documents in {project}"));
    }
    more(&mut lines, &answer, &again);
    emit(ctx, out, &lines.join("\n"), &answer)
}

pub fn history(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["project", "cursor", "limit"])?;
    let slug = args::one_word(rest, "a document slug")?;
    let session = Session::open(ctx)?;
    let project = projects::key(args, &session)?;
    let mut again = format!("tracker doc history {}", shell_word(slug));
    for name in ["project", "limit"] {
        if let Some(value) = args.value(name)? {
            again.push_str(&format!(" --{name} {}", shell_word(value)));
        }
    }
    let request = json!({
        "slug": slug,
        "cursor": args.value("cursor")?.unwrap_or_default(),
        "limit": args::int(args, "limit")?.unwrap_or(0),
    });
    let answer = projects::call(&session, &project, route("tracker.documentRevisions"), &request)?;
    let mut lines: Vec<String> = array(&answer["revisions"])
        .iter()
        .map(output::shown)
        .map(|r| {
            let behalf = text_of(&r, "on_behalf_of");
            let behalf = if behalf.is_empty() {
                String::new()
            } else {
                format!(" for {behalf}")
            };
            format!(
                "v{}  {}  {}{behalf}  {}  {}",
                r["version"],
                text_of(&r, "at"),
                text_of(&r, "author"),
                text_of(&r, "model"),
                text_of(&r, "title")
            )
        })
        .collect();
    if lines.is_empty() {
        lines.push(format!("no revisions of {slug} in {project}"));
    }
    more(&mut lines, &answer, &again);
    emit(ctx, out, &lines.join("\n"), &answer)
}

fn more(lines: &mut Vec<String>, answer: &Value, again: &str) {
    if let Some(next) = answer["next"].as_str().filter(|next| !next.is_empty()) {
        lines.push(format!("more: {again} --cursor {}", shell_word(&output::line(next))));
    }
}

pub fn decide(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["project", "what", "quote", "by", "on-behalf-of", "model"])?;
    let slug = args::one_word(rest, "a document slug")?;
    let what = args.require("what")?;
    let quote = args.require("quote")?;
    let session = Session::open(ctx)?;
    let project = projects::key(args, &session)?;
    let request = json!({
        "slug": slug,
        "decided_by": args.value("by")?.unwrap_or_default(),
        "what": what,
        "quote": quote,
        "on_behalf_of": on_behalf_of(ctx, args, &session)?,
        "model": model(ctx, args)?,
    });
    let answer = projects::call(&session, &project, route("tracker.documentDecision"), &request)?;
    emit(
        ctx,
        out,
        &format!("recorded a decision on document {slug}: {what}"),
        &answer,
    )
}

/// `tracker doc status <slug> <status> [--from <status>]`: sets the document's status. Without `--from` the current
/// status is read with getDocument and sent as the expected one; the server refuses a stale `--from` with a Conflict.
pub fn status(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["project", "from", "on-behalf-of", "model"])?;
    let [slug, new] = rest else {
        return Err(Fail::usage("doc status takes a document slug and the new status"));
    };
    if !crate::plan::DOC_STATUSES.contains(new) {
        return Err(Fail::usage(format!(
            "status `{new}` is not one of: {}",
            crate::plan::DOC_STATUSES.join(", ")
        )));
    }
    let session = Session::open(ctx)?;
    let project = projects::key(args, &session)?;
    let from = match args.value("from")? {
        Some(from) => from.to_string(),
        None => {
            let current = projects::call(
                &session,
                &project,
                route("tracker.getDocument"),
                &json!({ "slug": slug }),
            )?;
            text_of(&current["document"], "status")
        }
    };
    let request = json!({
        "slug": slug,
        "from_status": from,
        "status": new,
        "on_behalf_of": on_behalf_of(ctx, args, &session)?,
        "model": model(ctx, args)?,
    });
    let answer = projects::call(&session, &project, route("tracker.setDocumentStatus"), &request)?;
    emit(
        ctx,
        out,
        &format!("document {slug}: {} -> {new}", output::line(&from)),
        &answer,
    )
}

#[cfg(test)]
#[path = "doc_read_tests.rs"]
mod doc_read_tests;
