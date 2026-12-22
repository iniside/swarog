//! Required checks: what the `review.get` view and `review.rules` say about them, and `mr set-checks`. A server
//! without checks answers none of these fields, and then nothing here prints or blocks.

use std::io::Write;

use serde_json::{json, Value};

use super::{own_session, read_rules, repository, text};
use crate::args::Args;
use crate::routes::route;
use crate::{emit, Ctx, Fail};

/// `reviewapi::STATUS_SUCCESS`, the one state that satisfies a required check.
const SUCCESS: &str = "success";

/// Server text made safe for a terminal: control, invisible and text-direction characters are escaped.
pub(crate) fn printable(text: &str) -> String {
    let mut kept = String::with_capacity(text.len());
    for c in text.chars() {
        let hidden = c.is_control()
            || matches!(c, '\u{ad}' | '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}');
        if hidden {
            kept.extend(c.escape_unicode());
        } else {
            kept.push(c);
        }
    }
    kept
}

fn strings(value: &Value) -> impl Iterator<Item = &str> {
    value.as_array().into_iter().flatten().filter_map(Value::as_str)
}

/// The view's status of `context`, if the source head has one.
fn status_of<'a>(view: &'a Value, context: &str) -> Option<&'a Value> {
    view["statuses"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|status| status["context"].as_str() == Some(context))
}

/// The required checks of the view that are not `success` at its source head, with their state, `missing` for one
/// never reported there.
fn not_passed(view: &Value) -> Vec<(&str, String)> {
    strings(&view["required_checks"])
        .filter_map(|context| {
            let state = status_of(view, context).map_or_else(|| "missing".to_string(), |status| text(status, "state"));
            (state != SUCCESS).then_some((context, state))
        })
        .collect()
}

fn listed(checks: &[(&str, String)]) -> String {
    let named: Vec<String> = checks
        .iter()
        .map(|(context, state)| format!("{} ({})", printable(context), printable(state)))
        .collect();
    named.join(", ")
}

/// The blocking required checks as `context (state)`, comma separated and printable; none when no required check
/// blocks.
pub(crate) fn blocking(view: &Value) -> Option<String> {
    let checks = not_passed(view);
    (!checks.is_empty()).then(|| listed(&checks))
}

/// [`blocking`] followed by what the step `key`'s author does about each kind: a failed build needs a new head, an
/// unfinished one is not theirs to wait for.
pub(crate) fn advice(view: &Value, key: &str) -> Option<String> {
    let checks = not_passed(view);
    if checks.is_empty() {
        return None;
    }
    let (failed, unfinished): (Vec<_>, Vec<_>) = checks
        .iter()
        .cloned()
        .partition(|(_, state)| matches!(state.as_str(), "failure" | "error"));
    let mut advice = listed(&checks);
    if !failed.is_empty() {
        advice.push_str(&format!(
            ". {}: fix the cause, then `tracker step submit {key}`",
            listed(&failed)
        ));
    }
    if !unfinished.is_empty() {
        advice.push_str(&format!(
            ". {}: stop and report that the build has not finished",
            listed(&unfinished)
        ));
    }
    Some(advice)
}

/// The `checks` block of `mr show`: the required checks in their order, then the others reported on the head;
/// nothing when there is neither.
pub(super) fn show_lines(view: &Value) -> Vec<String> {
    let required: Vec<&str> = strings(&view["required_checks"]).collect();
    let others = view["statuses"].as_array().into_iter().flatten().filter(|status| {
        !status["context"]
            .as_str()
            .is_some_and(|context| required.contains(&context))
    });
    let mut lines = Vec::new();
    for context in &required {
        match status_of(view, context) {
            Some(status) => lines.push(check_line(status, true)),
            None => lines.push(format!("  {}  missing  required", printable(context))),
        }
    }
    lines.extend(others.map(|status| check_line(status, false)));
    if !lines.is_empty() {
        lines.insert(0, "checks".to_string());
    }
    lines
}

fn check_line(status: &Value, required: bool) -> String {
    let mut line = format!(
        "  {}  {}",
        printable(&text(status, "context")),
        printable(&text(status, "state"))
    );
    if required {
        line.push_str("  required");
    }
    for name in ["description", "url"] {
        let held = text(status, name);
        if !held.is_empty() {
            line.push_str("  ");
            line.push_str(&printable(&held));
        }
    }
    line
}

/// `a, b` of a `required_checks.contexts` list, `(none)` for an empty one.
fn names(contexts: &Value) -> String {
    let names: Vec<String> = strings(contexts).map(printable).collect();
    if names.is_empty() {
        "(none)".to_string()
    } else {
        names.join(", ")
    }
}

/// The `required checks` line of `mr rules`; none from a server without checks.
pub(super) fn rules_line(rules: &Value) -> Option<String> {
    let checks = &rules["required_checks"];
    checks.is_object().then(|| {
        format!(
            "required checks  {}  (list revision {})",
            names(&checks["contexts"]),
            checks["revision"].as_i64().unwrap_or(0)
        )
    })
}

/// A refused `review.setRequiredChecks` with what to do about it.
fn refused(fail: Fail) -> Fail {
    let Fail::Failed { status, message } = fail else {
        return fail;
    };
    let message = match status {
        Some(403) => format!(
            "{message}\nnothing was changed: setting required checks needs lorehub `admin` or `owner` on the repository and an API key that allows `review.setRequiredChecks`, which the agent role keys do not: ask the owner to run it or to set the list in the portal"
        ),
        Some(409) => format!(
            "{message}\nnothing was changed: read the current list with `tracker mr rules`, then run `tracker mr set-checks` again with the whole list you want"
        ),
        _ => message,
    };
    Fail::Failed { status, message }
}

/// `tracker mr set-checks <context>... | --none`: replaces the repository's required checks, at the list revision
/// read just before, so a change made in between is a Conflict.
pub fn set_checks(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["repo", "project", "none"])?;
    if rest.is_empty() != args.has("none") {
        return Err(Fail::usage(
            "pass the whole list of required checks, or --none to require no check",
        ));
    }
    let session = own_session(ctx)?;
    let repository = repository(args, &session)?;
    let rules = read_rules(&session, &repository)?;
    let shown = &rules["required_checks"];
    let Some(revision) = shown["revision"].as_i64() else {
        return Err(Fail::failed("this server has no required checks: nothing was changed"));
    };
    let written = session
        .call(
            route("review.setRequiredChecks"),
            &[("id", &repository)],
            Some(&json!({ "contexts": rest, "revision": revision })),
        )
        .map_err(refused)?;
    let rendered = format!(
        "repository  {repository}\nwas  {}  (list revision {revision})\nrequired checks  {}  (list revision {})",
        names(&shown["contexts"]),
        names(&written["contexts"]),
        written["revision"].as_i64().unwrap_or(0)
    );
    emit(
        ctx,
        out,
        &rendered,
        &json!({ "repository": repository, "previous": shown, "required_checks": written }),
    )
}

#[cfg(test)]
#[path = "mr_checks_tests.rs"]
mod mr_checks_tests;
