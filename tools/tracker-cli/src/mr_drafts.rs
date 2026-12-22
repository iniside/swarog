//! Draft comments: `mr comment --draft` saves one, `mr drafts` lists and deletes them, `mr send-drafts` sends
//! them as a review without a verdict, and a verdict's `--with-drafts` sends them with it. Only their author
//! reads them, so every command here acts as the profile's own identity.

use std::io::Write;
use std::time::Duration;

use serde_json::{json, Value};

use crate::args::{self, Args};
use crate::http::Session;
use crate::output;
use crate::routes::route;
use crate::{emit, Ctx, Fail};

use super::{own_session, text};

/// How long a verdict waits for the count of the drafts it leaves unsent; the verdict is recorded by then.
const COUNT_TIMEOUT: Duration = Duration::from_secs(3);

/// The review module's answer to a review naming a draft that was edited or deleted since it was read
/// (`DRAFTS_MOVED`, modules/review/src/checks.rs); it records nothing.
const DRAFTS_MOVED: &str = "a draft comment changed or is gone; reload your drafts";

/// `tracker mr drafts <id> [--delete <draft>]`.
pub fn drafts(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["delete"])?;
    let id = args::one_word(rest, "a merge request id")?;
    let delete = args.value("delete")?;
    let session = own_session(ctx)?;
    if let Some(draft) = delete {
        session.call(
            route("review.deleteDraft"),
            &[("id", id)],
            Some(&json!({ "draft_id": draft })),
        )?;
        return emit(
            ctx,
            out,
            &format!("deleted draft {}", output::line(draft)),
            &json!({ "id": id, "draft_id": draft, "deleted": true }),
        );
    }
    let drafts = read(session.call(route("review.drafts"), &[("id", id)], Some(&json!({}))))?;
    let rendered = if drafts.is_empty() {
        "no drafts".to_string()
    } else {
        drafts
            .iter()
            .map(|draft| draft_line(&output::shown(draft)))
            .collect::<Vec<_>>()
            .join("\n")
    };
    emit(ctx, out, &rendered, &json!({ "id": id, "drafts": drafts }))
}

/// `id  file:line  (old side)  reply to <thread>  body`; the body's further lines are indented, so none reads
/// as another draft.
fn draft_line(draft: &Value) -> String {
    let mut parts = vec![text(draft, "id")];
    let file = text(draft, "file");
    if !file.is_empty() {
        let line = draft["line"].as_i64().unwrap_or(0);
        let mut place = file;
        if line > 0 {
            place.push_str(&format!(":{line}"));
        }
        if text(draft, "side") == "old" {
            place.push_str(" (old)");
        }
        parts.push(place);
    }
    let thread = text(draft, "thread_root");
    if !thread.is_empty() {
        parts.push(format!("reply to {thread}"));
    }
    parts.push(text(draft, "body").trim_end().replace('\n', "\n    "));
    parts.join("  ")
}

/// The drafts of an answer of `review.drafts`; anything but a list of drafts with ids is unreadable.
fn read(answer: Result<Value, Fail>) -> Result<Vec<Value>, Fail> {
    match answer? {
        Value::Array(drafts) if drafts.iter().all(|draft| !text(draft, "id").is_empty()) => Ok(drafts),
        _ => Err(Fail::failed("unreadable review.drafts answer")),
    }
}

/// The ids a review sends: every draft of the caller's as it is now. Any failure stops the review before it
/// is sent, since a server that does not know drafts would ignore the list and take the verdict alone.
pub(super) fn ids_to_send(session: &Session, id: &str) -> Result<Vec<String>, Fail> {
    let answer = session.call(route("review.drafts"), &[("id", id)], Some(&json!({})));
    let drafts = read(answer).map_err(|fail| match fail {
        Fail::Failed { status, message } => Fail::Failed {
            status,
            message: format!("cannot read your drafts, so nothing was sent: {message}"),
        },
        other => other,
    })?;
    Ok(drafts.iter().map(|draft| text(draft, "id")).collect())
}

/// Says that a refused review over changed drafts sent nothing and can be run again; other failures pass.
pub(super) fn drafts_conflict(fail: Fail) -> Fail {
    match fail {
        Fail::Failed {
            status: Some(409),
            message,
        } if message.contains(DRAFTS_MOVED) => Fail::Failed {
            status: Some(409),
            message: format!(
                "{message}: nothing was sent; running the command again is safe, it reads the drafts anew"
            ),
        },
        other => other,
    }
}

/// How many drafts a verdict sent without them leaves, or why that could not be read.
pub(super) fn unsent(session: &Session, id: &str) -> Result<usize, String> {
    let answer = session.call_within(COUNT_TIMEOUT, route("review.drafts"), &[("id", id)], Some(&json!({})));
    match read(answer) {
        Ok(drafts) => Ok(drafts.len()),
        Err(Fail::Failed { message, .. }) => Err(message),
        Err(_) => Err("the request failed".to_string()),
    }
}

/// `tracker mr send-drafts <id> [--head <h>] [body]`: the drafts and the body as a review without a verdict.
pub fn send_drafts(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["head", "agent", "model"])?;
    let (id, body) = match rest {
        [id] => (*id, ""),
        [id, body] => (*id, *body),
        _ => return Err(Fail::usage("expected a merge request id and an optional body")),
    };
    let head = args.value("head")?.unwrap_or_default();
    let (agent, model) = super::reviewer_identity(ctx, args)?;
    super::give_verdict(ctx, id, super::COMMENT, body, head, (&agent, &model), true, out)
}
