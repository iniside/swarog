//! `tracker commits`: the commits of a project as `tracker.commits` keeps them, newest push first.

use std::io::Write;

use serde_json::{json, Value};

use crate::args::{self, Args};
use crate::http::Session;
use crate::items::{shell_word, text_of};
use crate::output;
use crate::routes::route;
use crate::{emit, projects, Ctx, Fail};

/// `--by` is the pusher's user id, `--agent` the `Agent:` trailer, `--task` the `Task:` key and
/// `--item` an item the commit implements.
pub fn commits(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&[
        "project", "model", "agent", "kind", "task", "item", "plan", "by", "cursor", "limit",
    ])?;
    args::no_words(rest)?;
    let session = Session::open(ctx)?;
    let project = projects::key(args, &session)?;
    let filter = |name: &str| -> Result<String, Fail> { Ok(args.value(name)?.unwrap_or_default().to_string()) };
    let mut again = String::from("tracker commits");
    for name in [
        "project", "model", "agent", "kind", "task", "item", "plan", "by", "limit",
    ] {
        if let Some(value) = args.value(name)? {
            again.push_str(&format!(" --{name} {}", shell_word(value)));
        }
    }
    let request = json!({
        "project": project,
        "pushed_by": filter("by")?,
        "model": filter("model")?,
        "agent_type": filter("agent")?,
        "kind": filter("kind")?,
        "task": filter("task")?,
        "item": filter("item")?,
        "repository": "",
        "plan": filter("plan")?,
        "cursor": filter("cursor")?,
        "limit": args::int(args, "limit")?.unwrap_or(0),
    });
    let answer = session.call(route("tracker.commits"), &[], Some(&request))?;
    let commits = answer["commits"].as_array().map(Vec::as_slice).unwrap_or_default();
    let mut lines: Vec<String> = commits.iter().map(row).collect();
    if lines.is_empty() {
        lines.push(format!("no commits in {project}"));
    }
    if let Some(next) = answer["next"].as_str().filter(|next| !next.is_empty()) {
        lines.push(format!("more: {again} --cursor {}", shell_word(&output::line(next))));
    }
    emit(ctx, out, &lines.join("\n"), &answer)
}

/// `<signature:12>  <seen_at>  <model>  <kind>  <task>  <subject>`, a missing field as `-`.
pub(crate) fn row(commit: &Value) -> String {
    let commit = &output::shown(commit);
    let field = |name: &str| {
        let text = text_of(commit, name);
        if text.is_empty() {
            "-".to_string()
        } else {
            text
        }
    };
    let signature: String = text_of(commit, "signature").chars().take(12).collect();
    format!(
        "{signature}  {}  {}  {}  {}  {}",
        field("seen_at"),
        field("model"),
        field("kind"),
        field("task_key"),
        field("subject")
    )
}

#[cfg(test)]
#[path = "commits_tests.rs"]
mod commits_tests;
