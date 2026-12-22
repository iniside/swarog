//! Approvals per target branch: the lines `mr rules` prints for them and `mr set-approvals`. A server without the
//! numbers answers no `branch_approvals`, and then nothing here prints.

use std::io::Write;
use std::path::Path;

use serde_json::{json, Value};

use super::{branch_ids, own_session, read_rules, repository, text};
use crate::args::Args;
use crate::lore::Runner;
use crate::output;
use crate::routes::route;
use crate::{emit, Ctx, Fail};

/// The `branch approvals` lines of `mr rules`: the list revision, then each branch id with its number.
pub(super) fn rules_lines(rules: &Value) -> Vec<String> {
    let held = &rules["branch_approvals"];
    let Some(branches) = held["branches"].as_array() else {
        return Vec::new();
    };
    let revision = held["revision"].as_i64().unwrap_or(0);
    let none = if branches.is_empty() { "  (none)" } else { "" };
    let mut lines = vec![format!("branch approvals{none}  (list revision {revision})")];
    lines.extend(
        branches
            .iter()
            .map(|b| format!("  {}  {}", text(b, "branch"), b["approvals"].as_i64().unwrap_or(0))),
    );
    lines
}

/// A refused `review.setBranchApprovals` with what to do about it.
fn refused(fail: Fail) -> Fail {
    let Fail::Failed { status, message } = fail else {
        return fail;
    };
    let message = match status {
        Some(403) => format!(
            "{message}\nnothing was changed: setting the approvals of a branch needs lorehub `admin` or `owner` on the repository and an API key that allows `review.setBranchApprovals`, which the agent role keys do not: ask the owner to run it or to set the number in the portal"
        ),
        Some(409) => format!(
            "{message}\nnothing was changed: read the current list with `tracker mr rules`, then run `tracker mr set-approvals` again"
        ),
        _ => message,
    };
    Fail::Failed { status, message }
}

/// `tracker mr set-approvals <branch> <n> | --clear <branch>`: changes one branch's number in the list read just
/// before and writes the whole list at that revision, so a change made in between is a Conflict.
pub fn set_approvals(
    ctx: &Ctx,
    args: &Args,
    rest: &[&str],
    out: &mut dyn Write,
    runner: &dyn Runner,
) -> Result<(), Fail> {
    set_in(ctx, args, rest, out, runner, None)
}

/// [`set_approvals`] resolving a branch name in `dir`, none for the current directory.
fn set_in(
    ctx: &Ctx,
    args: &Args,
    rest: &[&str],
    out: &mut dyn Write,
    runner: &dyn Runner,
    dir: Option<&Path>,
) -> Result<(), Fail> {
    args.only(&["repo", "project", "clear"])?;
    let usage = || Fail::usage("pass a branch and its number of approvals, or --clear <branch>");
    let (branch, approvals) = match (args.value("clear")?, rest) {
        (Some(branch), []) => (branch, None),
        (None, [branch, number]) => (*branch, Some(number.parse::<i64>().map_err(|_| usage())?)),
        _ => return Err(usage()),
    };
    let session = own_session(ctx)?;
    let repository = repository(args, &session)?;
    let rules = read_rules(&session, &repository)?;
    let shown = &rules["branch_approvals"];
    let (Some(revision), Some(listed)) = (shown["revision"].as_i64(), shown["branches"].as_array()) else {
        return Err(Fail::failed(
            "this server has no approvals per branch: nothing was changed",
        ));
    };
    let [id] = branch_ids(ctx, runner, dir, &repository, [branch], "pass the branch id")?;
    let mut branches = listed.clone();
    let at = branches.iter().position(|b| b["branch"].as_str() == Some(id.as_str()));
    let was = at.and_then(|at| branches[at]["approvals"].as_i64());
    match (at, approvals) {
        (Some(at), Some(approvals)) => branches[at]["approvals"] = json!(approvals),
        (None, Some(approvals)) => branches.push(json!({ "branch": id, "approvals": approvals })),
        (Some(at), None) => {
            branches.remove(at);
        }
        (None, None) => {
            return Err(Fail::failed(format!(
                "branch {} has no number of its own: nothing was changed",
                output::line(&id)
            )))
        }
    }
    let written = session
        .call(
            route("review.setBranchApprovals"),
            &[("id", &repository)],
            Some(&json!({ "branches": branches, "revision": revision })),
        )
        .map_err(refused)?;
    let number = |n: Option<i64>| n.map_or_else(|| "none".to_string(), |n| n.to_string());
    let mut rendered = format!(
        "repository  {repository}\nbranch {}  {}  (was {})",
        output::line(&id),
        number(approvals),
        number(was)
    );
    for line in rules_lines(&output::shown(&json!({ "branch_approvals": written }))) {
        rendered.push('\n');
        rendered.push_str(&line);
    }
    emit(
        ctx,
        out,
        &rendered,
        &json!({ "repository": repository, "previous": shown, "branch_approvals": written }),
    )
}

#[cfg(test)]
#[path = "mr_approvals_tests.rs"]
mod mr_approvals_tests;
