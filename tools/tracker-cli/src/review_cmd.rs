//! `tracker review start|pass|reject` (decision 8): the reviewer saves the source head of a merge request
//! in the session file `reviews/<profile>/<session>.json`, and the verdict goes in at that head through
//! [`mr::give_verdict`]; a head that moved since `start` is exit 122. Reviewer commands write no step events.

use std::collections::BTreeMap;
use std::io::Write;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::args::{self, Args};
use crate::config::{read_json, write_json};
use crate::step::EXIT_HEAD_MOVED;
use crate::{emit, mr, session, Ctx, Fail};

/// The session file: the source head each merge request had when `review start` ran.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Reviews {
    #[serde(default)]
    heads: BTreeMap<String, String>,
}

fn session_stem(ctx: &Ctx) -> Result<String, Fail> {
    session::key(ctx.env).map(|key| key.stem()).ok_or_else(|| {
        Fail::usage(
            "no session key (TRACKER_SESSION_ID, CODEX_THREAD_ID or CLAUDE_CODE_SESSION_ID): set TRACKER_SESSION_ID",
        )
    })
}

/// The merge request's own id from the server's answer, so every alias of it names one saved entry.
fn server_id(view: &Value, typed: &str) -> Result<String, Fail> {
    match view["merge_request"]["id"].as_str().filter(|id| !id.is_empty()) {
        Some(id) => Ok(id.to_string()),
        None => Err(Fail::failed(format!("merge request {typed}: the answer names no id"))),
    }
}

/// `tracker review start <mr>`.
pub fn start(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&[])?;
    let id = args::one_word(rest, "a merge request id")?;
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
    write_json(&path, &saved)?;
    emit(
        ctx,
        out,
        &format!("review of {id} started at {head}"),
        &json!({ "id": id, "head": head }),
    )
}

/// `tracker review pass|reject <mr> [--body-file f]`; `wire` is the review module's verdict.
pub fn verdict(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write, wire: &str) -> Result<(), Fail> {
    args.only(&["body-file"])?;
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
    let key = server_id(&mr::get(&session, id, "", 1)?, id)?;
    let Some(head) = saved.heads.get(&key).cloned() else {
        return Err(Fail::usage(format!(
            "{id}: this session saved no head for it: run `tracker review start {id}` first"
        )));
    };
    let given = mr::give_verdict(ctx, id, wire, &body, &head, out).map_err(|fail| {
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
