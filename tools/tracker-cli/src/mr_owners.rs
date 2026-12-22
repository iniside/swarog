//! Code owners: the lines `mr rules` prints for them and `mr set-owners`. A server without them answers no
//! `path_owners`, and then nothing here prints and nothing is written.

use std::io::Write;

use serde_json::{json, Value};

use super::{own_session, read_rules, repository, text};
use crate::args::Args;
use crate::output;
use crate::routes::route;
use crate::{emit, Ctx, Fail};

/// One owner as the list names them; a right that was not read is not a lost one.
fn owner(owner: &Value) -> String {
    let handle = text(owner, "handle");
    if owner["may_review"].as_bool() == Some(false) {
        format!("{handle} (may no longer review)")
    } else if owner["right_unread"].as_bool() == Some(true) {
        format!("{handle} (right to review not read)")
    } else {
        handle
    }
}

/// The `code owners` lines of `mr rules`: the list revision, then each pattern with its owners.
pub(super) fn rules_lines(rules: &Value) -> Vec<String> {
    let held = &rules["path_owners"];
    let Some(listed) = held["rules"].as_array() else {
        return Vec::new();
    };
    let revision = held["revision"].as_i64().unwrap_or(0);
    let none = if listed.is_empty() { "  (none)" } else { "" };
    let mut lines = vec![format!("code owners{none}  (list revision {revision})")];
    lines.extend(listed.iter().map(|rule| {
        let owners: Vec<String> = rule["owners"].as_array().into_iter().flatten().map(owner).collect();
        let owners = if owners.is_empty() {
            "(no owner)".to_string()
        } else {
            owners.join(", ")
        };
        format!("  {}  {owners}", text(rule, "pattern"))
    }));
    lines
}

/// A refused `review.setPathOwners` with what to do about it.
fn refused(fail: Fail) -> Fail {
    let Fail::Failed { status, message } = fail else {
        return fail;
    };
    let message = match status {
        Some(403) => format!(
            "{message}\nnothing was changed: setting the code owners needs lorehub `admin` or `owner` on the repository and an API key that allows `review.setPathOwners`, which the agent role keys do not: ask the owner to run it or to set the list in the portal"
        ),
        Some(409) => format!(
            "{message}\nnothing was changed: read the current list with `tracker mr rules`, then run `tracker mr set-owners` again"
        ),
        _ => message,
    };
    Fail::Failed { status, message }
}

/// The patterns are one rule when they differ in case only, folded one character at a time as review does: a
/// word-final sigma stays apart from the plain one.
fn same_pattern(one: &str, other: &str) -> bool {
    let fold = |pattern: &str| pattern.chars().flat_map(char::to_lowercase).collect::<String>();
    fold(one) == fold(other)
}

/// `rule` of the list read, as `review.setPathOwners` takes it.
fn kept(rule: &Value) -> Value {
    let owners: Vec<String> = rule["owners"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|owner| text(owner, "handle"))
        .collect();
    json!({ "pattern": text(rule, "pattern"), "owners": owners })
}

/// `tracker mr set-owners <pattern> <handle>... | --clear <pattern>`: changes one rule in the list read just before and
/// writes the whole list at that revision, so a change made in between is a Conflict. Every other rule is written as
/// read, one left without an owner too.
pub fn set_owners(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["repo", "project", "clear"])?;
    let (pattern, owners) = match (args.value("clear")?, rest) {
        (Some(pattern), []) => (pattern, None),
        (None, [pattern, handles @ ..]) if !handles.is_empty() => (*pattern, Some(handles)),
        _ => {
            return Err(Fail::usage(
                "pass a path pattern and at least one owner's handle, or --clear <pattern>",
            ))
        }
    };
    let session = own_session(ctx)?;
    let repository = repository(args, &session)?;
    let rules = read_rules(&session, &repository)?;
    let shown = &rules["path_owners"];
    let (Some(revision), Some(listed)) = (shown["revision"].as_i64(), shown["rules"].as_array()) else {
        return Err(Fail::failed("this server has no code owners: nothing was changed"));
    };
    let at = listed
        .iter()
        .position(|rule| same_pattern(&text(rule, "pattern"), pattern));
    let mut written: Vec<Value> = listed.iter().map(kept).collect();
    match (at, owners) {
        (Some(at), Some(owners)) => written[at] = json!({ "pattern": pattern, "owners": owners }),
        (None, Some(owners)) => written.push(json!({ "pattern": pattern, "owners": owners })),
        (Some(at), None) => {
            written.remove(at);
        }
        (None, None) => {
            return Err(Fail::failed(format!(
                "no rule has the pattern {}: nothing was changed",
                output::line(pattern)
            )))
        }
    }
    let saved = session
        .call(
            route("review.setPathOwners"),
            &[("id", &repository)],
            Some(&json!({ "rules": written, "revision": revision })),
        )
        .map_err(refused)?;
    let mut rendered = format!("repository  {repository}");
    for line in rules_lines(&output::shown(&json!({ "path_owners": saved }))) {
        rendered.push('\n');
        rendered.push_str(&line);
    }
    emit(
        ctx,
        out,
        &rendered,
        &json!({ "repository": repository, "previous": shown, "path_owners": saved }),
    )
}

#[cfg(test)]
#[path = "mr_owners_tests.rs"]
mod mr_owners_tests;
