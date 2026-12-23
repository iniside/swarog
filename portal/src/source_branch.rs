//! What the pages say about a merge request's source branch once it can be gone: the command that brings it back, why
//! a delete was refused and why the repository's rule left a branch. A program reads review's `result` and `detail`
//! codes; the words are only here.

use axum::http::StatusCode;
use serde::Serialize;

use crate::branch_names::{branch_id, UNKNOWN_BRANCH};
use crate::gateway::review::SourceBranchDeletion;
use crate::merge_box::shell_safe;

/// What follows every restore command.
pub(crate) const ANOTHER_BRANCH: &str = "A new branch of the same name is another branch.";
/// The reason of a delete whose answer was lost: the branch may be deleted, so it is never "nothing was deleted".
pub(crate) const UNCONFIRMED: &str = "Could not confirm the delete: the server could not be reached. Try again.";

/// One run of a sentence; `kind` is how it is drawn: empty, `ref` (a branch), `mono` (a revision or command) or `b`
/// (a person).
#[derive(Clone, Debug, Serialize)]
pub(crate) struct Segment {
    pub(crate) text: String,
    pub(crate) kind: &'static str,
}

pub(crate) fn plain(text: impl Into<String>) -> Segment {
    Segment {
        text: text.into(),
        kind: "",
    }
}

pub(crate) fn branch(name: &str) -> Segment {
    Segment {
        text: name.to_string(),
        kind: "ref",
    }
}

pub(crate) fn mono(text: impl Into<String>) -> Segment {
    Segment {
        text: text.into(),
        kind: "mono",
    }
}

pub(crate) fn person(handle: &str) -> Segment {
    Segment {
        text: handle.to_string(),
        kind: "b",
    }
}

/// `rev:` and the first seven characters of signature `head`.
pub(crate) fn rev(head: &str) -> String {
    format!("rev:{}", head.chars().take(7).collect::<String>())
}

/// The Lore client command that brings branch `id` back under `name`; a name that was not read, or that a shell would
/// not take as one word, is left as `<name>`. None without a branch id.
pub(crate) fn restore_command(name: &str, id: &str) -> Option<String> {
    branch_id(id)?;
    let name = if name != UNKNOWN_BRANCH && shell_safe(name) {
        name
    } else {
        "<name>"
    };
    Some(format!("lore branch create {name} --id {id}"))
}

/// "History stays, and the branch can be brought back: <command>. A new branch of the same name is another branch.";
/// without a command only the first words.
pub(crate) fn history_stays(name: &str, id: &str) -> Vec<Segment> {
    match restore_command(name, id) {
        Some(command) => vec![
            plain("History stays, and the branch can be brought back: "),
            mono(command),
            plain(format!(". {ANOTHER_BRANCH}")),
        ],
        None => vec![plain("History stays.")],
    }
}

/// Whether `result` says the branch is gone.
pub(crate) fn deleted(result: &str) -> bool {
    matches!(result, "deleted" | "already_deleted")
}

/// One row of the result of a bulk delete: its badge and why.
#[derive(Debug, Serialize)]
pub(crate) struct Outcome {
    pub(crate) class: &'static str,
    pub(crate) badge: &'static str,
    pub(crate) reason: String,
}

/// What a bulk delete says of `answer`; a result this portal does not know means the branch was not deleted.
pub(crate) fn outcome(answer: &SourceBranchDeletion) -> Outcome {
    let shown = |class, badge, reason: &str| Outcome {
        class,
        badge,
        reason: reason.to_string(),
    };
    let not_deleted = |reason: &str| shown("err", "Not deleted", reason);
    match answer.result.as_str() {
        result if deleted(result) => shown("ok", "Deleted", ""),
        "unknown" => shown("warn", "Unconfirmed", UNCONFIRMED),
        "not_sent" => shown(
            "warn",
            "Nothing was deleted",
            "The server could not be reached. Try again.",
        ),
        "locked" => not_deleted("It holds locks."),
        "head_moved" => not_deleted("It has moved since the merge."),
        "in_use" => Outcome {
            class: "err",
            badge: "Not deleted",
            reason: format!("Another open merge request, !{}, uses it.", answer.in_use_by),
        },
        "refused" => not_deleted("The server refused to delete it."),
        "protected" => not_deleted("It is protected."),
        "default_branch" => not_deleted("It is the default branch."),
        "not_set_up" => not_deleted("This server is not set up to delete branches. Ask the server operator."),
        "forbidden" => not_deleted("Deleting it needs write access to this repository."),
        "not_merged" => not_deleted("Its merge request is not merged."),
        "not_found" => not_deleted("Its merge request was not found."),
        "unknown_branch" => not_deleted("The server knows no such branch."),
        "failed" => not_deleted("The delete failed."),
        _ => not_deleted(""),
    }
}

/// A banner of several runs.
#[derive(Debug, Serialize)]
pub(crate) struct Notice {
    pub(crate) class: &'static str,
    pub(crate) text: Vec<Segment>,
}

impl Notice {
    pub(crate) fn new(class: &'static str, text: impl Into<String>) -> Notice {
        Notice {
            class,
            text: vec![plain(text)],
        }
    }
}

/// The status and banner of a delete of branch `name`, merged at `merged`, that `answer` says did not happen.
pub(crate) fn refused(answer: &SourceBranchDeletion, name: &str, merged: &str) -> (StatusCode, Notice) {
    let err = |text: Vec<Segment>| (StatusCode::CONFLICT, Notice { class: "err", text });
    let about = |tail: &str| err(vec![plain("Not deleted: "), branch(name), plain(tail)]);
    match answer.result.as_str() {
        "unknown" => (StatusCode::SERVICE_UNAVAILABLE, Notice::new("warn", UNCONFIRMED)),
        "not_sent" => (
            StatusCode::SERVICE_UNAVAILABLE,
            Notice::new(
                "warn",
                "Nothing was deleted: the server could not be reached. Try again.",
            ),
        ),
        "head_moved" if answer.head.is_empty() => about(" has moved since the merge. It has no revision now."),
        "head_moved" => err(vec![
            plain("Not deleted: "),
            branch(name),
            plain(" has moved since the merge. It is at "),
            mono(rev(&answer.head)),
            plain(", not the merged "),
            mono(rev(merged)),
            plain("."),
        ]),
        "in_use" => err(vec![
            plain(format!(
                "Not deleted: another open merge request, !{}, uses ",
                answer.in_use_by
            )),
            branch(name),
            plain("."),
        ]),
        "locked" => about(" holds locks. Release them first."),
        "protected" => about(" is protected."),
        "default_branch" => about(" is the default branch."),
        "refused" => err(vec![
            plain("Not deleted: the server refused to delete "),
            branch(name),
            plain("."),
        ]),
        "not_set_up" => err(vec![plain(
            "Not deleted: this server is not set up to delete branches. Ask the server operator.",
        )]),
        _ => {
            let reason = outcome(answer).reason;
            let mut chars = reason.chars();
            let text = match chars.next() {
                Some(first) => format!("Not deleted: {}{}", first.to_lowercase(), chars.as_str()),
                None => "Not deleted.".to_string(),
            };
            let (status, notice) = err(vec![plain(text)]);
            let status = if answer.result == "forbidden" {
                StatusCode::FORBIDDEN
            } else {
                status
            };
            (status, notice)
        }
    }
}

/// Why the repository's rule left a branch: `detail` of `branch_kept`, the reason and, for `head_moved` and `in_use`,
/// after a space the head or the merge request number.
pub(crate) fn kept(detail: &str) -> String {
    let (reason, extra) = detail.split_once(' ').unwrap_or((detail, ""));
    match reason {
        "locked" => "the branch holds locks".to_string(),
        "not_set_up" => "this server is not set up to delete branches".to_string(),
        "unavailable" => "the server could not be reached for 7 days".to_string(),
        "head_moved" if !extra.is_empty() => format!("it has moved since the merge, to {}", rev(extra)),
        "head_moved" => "it has moved since the merge".to_string(),
        "in_use" if !extra.is_empty() => format!("the open merge request !{extra} uses it"),
        "in_use" => "another open merge request uses it".to_string(),
        "protected" => "it is protected".to_string(),
        "default_branch" => "it is the default branch".to_string(),
        "nothing_merged" => "the merge request brought nothing into the target".to_string(),
        "history_unread" => "whether the merge request brought anything could not be read".to_string(),
        "refused" => "the server refused to delete it".to_string(),
        "unknown_branch" => "the server knows no such branch".to_string(),
        _ => "it could not be deleted".to_string(),
    }
}
