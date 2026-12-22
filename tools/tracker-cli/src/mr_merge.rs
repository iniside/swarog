//! The merge half of `mr`: `mr merge`, the gate check, the Lore merge-and-push and the signed merge message.

use serde_json::{json, Value};

use std::io::Write;
use std::path::Path;

use super::{blocking_checks, get, head_conflict, own_session, source_deleted, text};
use crate::args::{self, Args};
use crate::http::Session;
use crate::lore::{self, Runner};
use crate::lore_steps::{stopped, LoreSteps};
use crate::output;
use crate::routes::route;
use crate::{emit, Ctx, Fail};

/// `tracker mr merge <id> [--override <reason>]`: merges when review's gate allows it (`merge_allowed`, with
/// `merge_blockers` printed when not). While a required check blocks or the source branch is deleted, `--override` is refused before any write. Else `--override` records the author's override at the shown source head only
/// when the first read says the gate blocks; an already-passing gate is merged without it. The merge runs in the current directory's Lore working copy, which is left on the target synced to its latest; review
/// marks the merge request merged when the push arrives, and this command does not wait for that. The merge
/// revision's message is [`merge_message`] of the source branch's name, the merge request's title and description
/// and the `--task`, `--agent` and `--model` trailers: `--task` and `--agent` required (a missing one is a usage
/// error before any request), `--model` else the model of the caller's own claim on the task, validated and trimmed
/// as `tracker lore` does (one non-empty line; a task key the tracker does not know is refused before anything runs).
/// The trailers are always written, so they stay the message's last paragraph and a description that ends in
/// trailer-like lines is never read as the revision's trailers.
pub fn merge(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write, runner: &dyn Runner) -> Result<(), Fail> {
    args.only(&["override", "task", "agent", "model"])?;
    let id = args::one_word(rest, "a merge request id")?;
    let reason = args.value("override")?;
    let (task, agent, model) = match lore::signing_flags(args)? {
        (Some(task), Some(agent), model) => (task, agent, model),
        _ => return Err(Fail::usage("`mr merge` needs --task <item> and --agent <type> (and --model <m>, else your claim's): they sign the merge revision")),
    };
    let session = own_session(ctx)?;
    lore::known_task(&session, task)?;
    let model = match model {
        Some(model) => model.to_string(),
        None => lore::claim_model(&session, task)?,
    };
    let view = allowed(&session, id, get(&session, id, "", 1)?, reason)?;
    let merged = merge_view(
        ctx,
        runner,
        None,
        &view,
        &Signature {
            task,
            agent,
            model: &model,
        },
    )
    .map_err(MergeStop::into_fail)?;
    let rendered = format!(
        "merged {} into {} at {} and pushed; review marks !{} merged when the push arrives",
        merged.source,
        merged.target,
        merged.revision,
        view["merge_request"]["number"].as_i64().unwrap_or(0)
    );
    emit(
        ctx,
        out,
        &rendered,
        &json!({ "id": id, "source": merged.source, "target": merged.target, "source_head": merged.head, "merged": merged.revision }),
    )
}

/// The `review.get` view of request `id` once it may merge: with `reason`, a blocked view is overridden at the head
/// it shows and read again; a view still blocked is refused with its blockers. A blocked view with a required check
/// that is not `success`, or with a deleted source branch, is not overridden: an override lifts only the review.
pub(crate) fn allowed(session: &Session, id: &str, mut view: Value, reason: Option<&str>) -> Result<Value, Fail> {
    let blocked = !view["merge_allowed"].as_bool().unwrap_or(false);
    if let (Some(reason), true) = (reason, blocked) {
        if source_deleted(&view) {
            return Err(Fail::failed(
                "`--override` does not bring back a deleted source branch. Nothing was written",
            ));
        }
        if let Some(checks) = blocking_checks(&view) {
            return Err(Fail::failed(override_refused(&checks)));
        }
        let head = text(&view["merge_request"], "source_head");
        let request = json!({ "head": head, "reason": reason });
        session
            .call(route("review.overrideReview"), &[("id", id)], Some(&request))
            .map_err(|fail| head_conflict(fail, id))?;
        view = get(session, id, "", 1)?;
    }
    if !view["merge_allowed"].as_bool().unwrap_or(false) {
        let blockers: Vec<String> = view["merge_blockers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(output::line)
            .collect();
        return Err(Fail::failed(format!("merge not allowed: {}", blockers.join("; "))));
    }
    Ok(view)
}

/// Why `--override` is refused while `checks` block.
pub(crate) fn override_refused(checks: &str) -> String {
    format!("`--override` does not lift a required check: {checks}. Nothing was written: the checks must pass, or an admin takes them off the list")
}

/// A merge committed on the target and pushed.
pub(crate) struct Merged {
    pub(crate) source: String,
    pub(crate) target: String,
    pub(crate) head: String,
    /// The target's Latest after the merge: the merge revision.
    pub(crate) revision: String,
    pub(crate) message: String,
}

/// Why [`merge_view`] stopped.
pub(crate) enum MergeStop {
    Failed(Fail),
    /// The merge left the target at `before`.
    Conflict {
        target: String,
        before: String,
    },
    /// `lore push` exited `code` after the merge was committed.
    Push {
        code: i32,
    },
}

impl From<Fail> for MergeStop {
    fn from(fail: Fail) -> Self {
        MergeStop::Failed(fail)
    }
}

impl MergeStop {
    /// The failure `mr merge` reports.
    pub(crate) fn into_fail(self) -> Fail {
        match self {
            MergeStop::Failed(fail) => fail,
            MergeStop::Conflict { target, before } => Fail::failed(format!(
                "merge has conflicts: resolve, commit, then tracker lore -- push ({target} is still at {before})"
            )),
            MergeStop::Push { code } => stopped(&["push"], code),
        }
    }
}

/// Merges the source of the allowed request `view` into its target in the working copy `dir` (none: the current
/// directory), signed with `signature`, and pushes. The target is synced to its latest before the merge starts.
pub(crate) fn merge_view(
    ctx: &Ctx,
    runner: &dyn Runner,
    dir: Option<&Path>,
    view: &Value,
    signature: &Signature,
) -> Result<Merged, MergeStop> {
    let merge_request = &view["merge_request"];
    let (source, target, head) = (
        text(merge_request, "source_branch"),
        text(merge_request, "target_branch"),
        text(merge_request, "source_head"),
    );
    let steps = LoreSteps {
        runner,
        program: lore::program(ctx),
        token: Some(lore::token(ctx)?),
        dir: dir.map(Path::to_path_buf),
    };
    let (local, source_name) = steps.info(&source)?;
    if local != head {
        return Err(Fail::failed(format!(
            "local source has unreviewed revisions: {source} is at {local}, the reviewed head is {head}"
        ))
        .into());
    }
    steps.run(&["branch", "switch", &target])?;
    steps.run(&["sync", &format!("{target}@LATEST")])?;
    let before = steps.latest(&target)?;
    let message = merge_message(
        source_name.as_deref().unwrap_or(&source),
        &text(merge_request, "title"),
        &text(merge_request, "description"),
        signature,
    );
    steps.run(&["branch", "merge", "start", &source, "--message", &message])?;
    let after = steps.latest(&target)?;
    if after == before {
        return Err(MergeStop::Conflict { target, before });
    }
    match steps.run_code(&["push"])? {
        0 => Ok(Merged {
            source,
            target,
            head,
            revision: after,
            message,
        }),
        code => Err(MergeStop::Push { code }),
    }
}

/// The trailers the merging agent signs the merge revision with.
pub(crate) struct Signature<'a> {
    pub(crate) task: &'a str,
    pub(crate) agent: &'a str,
    pub(crate) model: &'a str,
}

/// The merge revision's message for merging branch `source`: the subject "Merge <source>: <title>" (the whole
/// title, its whitespace runs folded to one space; a blank title gives "Merge <source>"), then a blank line and
/// the description as written, trimmed, when it is not blank, then a blank line and the `Task:`, `Agent:` and
/// `Model:` trailers (their values as [`lore::signing_flags`] gives them, already trimmed). The trailers are always
/// the last paragraph, which is the one the server reads trailers from (modules/tracker/src/trailers.rs
/// `trailers_of`). The message goes to Lore as one argument, with no shell between, and Lore keeps it whole as
/// the revision's message.
fn merge_message(source: &str, title: &str, description: &str, signature: &Signature) -> String {
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut message = if title.is_empty() {
        format!("Merge {source}")
    } else {
        format!("Merge {source}: {title}")
    };
    let description = description.replace("\r\n", "\n");
    let description = description.trim();
    if !description.is_empty() {
        message.push_str("\n\n");
        message.push_str(description);
    }
    message.push_str(&format!(
        "\n\nTask: {}\nAgent: {}\nModel: {}",
        signature.task, signature.agent, signature.model
    ));
    message
}
