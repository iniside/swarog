//! `tracker review start|pass|reject` (decision 8): the reviewer saves the source head of a merge request
//! in the session file `reviews/<profile>/<session>.json`, and the verdict goes in at that head through
//! [`mr::give_verdict`]; a head that moved since `start` is exit 122. Reviewer commands write no step events.

use std::collections::BTreeMap;
use std::io::Write;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::args::{self, Args};
use crate::config::{read_json, write_json};
use crate::output;
use crate::step::EXIT_HEAD_MOVED;
use crate::step_submit::one_line;
use crate::{emit, mr, session, Ctx, Fail};

/// The session file: the source head each merge request had when `review start` ran, and the agent type and
/// model the session reviews as (decision 4). A file saved by an older CLI reads them empty.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Reviews {
    #[serde(default)]
    heads: BTreeMap<String, String>,
    #[serde(default)]
    agent: String,
    #[serde(default)]
    model: String,
}

/// The agent type and model the session's `review start` saved; both empty when there is no session key or
/// no saved file.
pub(crate) fn saved_identity(ctx: &Ctx) -> Result<(String, String), Fail> {
    let Some(stem) = ctx.session_key().map(|key| key.stem()) else {
        return Ok(Default::default());
    };
    let session = mr::own_session(ctx)?;
    let saved: Reviews = read_json(&session.store().review_path(session.name(), &stem))?.unwrap_or_default();
    Ok((saved.agent, saved.model))
}

/// `--model` else `TRACKER_MODEL`, as one non-empty line; `None` when neither is given.
pub(crate) fn model_line(ctx: &Ctx, args: &Args) -> Result<Option<String>, Fail> {
    if let Some(model) = one_line(args, "model")? {
        return Ok(Some(model));
    }
    match ctx.env.get("TRACKER_MODEL") {
        Some(value) if value.contains(['\n', '\r']) => Err(Fail::usage("`TRACKER_MODEL` must be one line")),
        Some(value) if !value.trim().is_empty() => Ok(Some(value.trim().to_string())),
        _ => Ok(None),
    }
}

fn session_stem(ctx: &Ctx) -> Result<String, Fail> {
    ctx.session_key()
        .map(|key| key.stem())
        .ok_or_else(|| session::missing_error("pass --session <id> or set TRACKER_SESSION_ID"))
}

/// The merge request's own id from the server's answer, so every alias of it names one saved entry.
fn server_id(view: &Value, typed: &str) -> Result<String, Fail> {
    match view["merge_request"]["id"].as_str().filter(|id| !id.is_empty()) {
        Some(id) => Ok(id.to_string()),
        None => Err(Fail::failed(format!("merge request {typed}: the answer names no id"))),
    }
}

/// `tracker review start <mr> --agent <type> --model <m>` (`--model` else `TRACKER_MODEL`).
pub fn start(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["agent", "model"])?;
    let id = args::one_word(rest, "a merge request id")?;
    let agent = one_line(args, "agent")?
        .ok_or_else(|| Fail::usage("review start needs `--agent <type>` (your agent type, e.g. core-reviewer)"))?;
    let model =
        model_line(ctx, args)?.ok_or_else(|| Fail::usage("review start needs `--model <model>` (or TRACKER_MODEL)"))?;
    let stem = session_stem(ctx)?;
    let session = mr::own_session(ctx)?;
    let view = mr::get(&session, id, "", 1)?;
    let key = server_id(&view, id)?;
    let head = view["merge_request"]["source_head"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    if head.is_empty() {
        return Err(Fail::failed(format!("merge request {id} has no source head")));
    }
    let path = session.store().review_path(session.name(), &stem);
    let mut saved: Reviews = read_json(&path)?.unwrap_or_default();
    saved.heads.insert(key, head.clone());
    saved.agent = agent.clone();
    saved.model = model.clone();
    write_json(&path, &saved)?;
    emit(
        ctx,
        out,
        &format!("review of {id} started at {}", output::line(&head)),
        &json!({ "id": id, "head": head, "agent": agent, "model": model }),
    )
}

/// `tracker review pass|reject <mr> [--body-file f] [--with-drafts]`; `wire` is the review module's verdict.
pub fn verdict(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write, wire: &str) -> Result<(), Fail> {
    args.only(&["body-file", "with-drafts"])?;
    let id = args::one_word(rest, "a merge request id")?;
    let body = mr::file_arg(args, "body-file")?.unwrap_or_default();
    if wire == "request_changes" && body.trim().is_empty() {
        return Err(Fail::usage(
            "review reject needs the body saying what to change: pass --body-file <path|->",
        ));
    }
    let stem = session_stem(ctx)?;
    let session = mr::own_session(ctx)?;
    let path = session.store().review_path(session.name(), &stem);
    let mut saved: Reviews = read_json(&path)?.unwrap_or_default();
    if saved.agent.is_empty() || saved.model.is_empty() {
        return Err(Fail::usage(format!(
            "{id}: this session saved no agent type and model: run `tracker review start {id} --agent <type> --model <model>`"
        )));
    }
    let key = server_id(&mr::get(&session, id, "", 1)?, id)?;
    let Some(head) = saved.heads.get(&key).cloned() else {
        return Err(Fail::usage(format!(
            "{id}: this session saved no head for it: run `tracker review start {id}` first"
        )));
    };
    let identity = (saved.agent.as_str(), saved.model.as_str());
    let with_drafts = args.has("with-drafts");
    let given = mr::give_verdict(ctx, id, wire, &body, &head, identity, with_drafts, out).map_err(|fail| {
        if mr::head_moved(&fail) {
            Fail::Step {
                code: EXIT_HEAD_MOVED,
                state: "head-moved".to_string(),
                next: Some(format!("tracker review start {id}")),
                message: format!("{id}: the source head moved since `review start`: run `tracker review start {id}` and review the new head"),
            }
        } else {
            fail
        }
    });
    if given.is_ok() {
        saved.heads.remove(&key);
        write_json(&path, &saved)?;
    }
    given
}

#[cfg(test)]
#[path = "review_cmd_tests.rs"]
mod review_cmd_tests;
