//! What the merge box says after a press of Update branch: why the source branch was not updated, or that no answer
//! came. The states and texts are UILayout/portal/merge-box-states.html's. No text says that a refused push can never
//! land, since loreserver may have taken part of it.

use crate::gateway::review::MergeRefusal;
use crate::merge_action::{files, head, holders, Action};
use crate::merge_request_forms::sentence;
use crate::source_branch::{self, Segment};

/// What one press of Update branch came to; a press that updated is a redirect.
pub(crate) enum Outcome {
    /// Review answered why the branch was not updated.
    Refused(MergeRefusal),
    /// The source branch has everything the target has.
    NothingNew,
    /// A merge of the request is under way.
    MergeRunning,
    /// Review refuses the request as it is now, or the caller: its sentence.
    Closed(String),
    Forbidden(String),
    /// The gateway has no such op.
    Unoffered,
    /// The server answered that it did not get as far as the push.
    NotStarted,
    /// The repository token could not be had, so nothing was sent.
    NoSignIn,
    /// No answer: the update may have landed or still land.
    Unanswered,
}

/// What the box says of `outcome`.
pub(crate) struct Told {
    pub(crate) action: Action,
    /// Update branch is offered again under it.
    pub(crate) retry: bool,
}

fn text(text: impl Into<String>) -> Segment {
    source_branch::plain(text)
}

fn branch(name: &str) -> Segment {
    source_branch::branch(name)
}

fn told(class: &'static str, icon: &'static str, title: Vec<Segment>, detail: Vec<Segment>) -> Told {
    Told {
        action: Action {
            head: head(class, icon, "alert", title, detail),
            ..Action::default()
        },
        retry: false,
    }
}

fn not_updated(title: Vec<Segment>, detail: Vec<Segment>) -> Told {
    told("err", "err", title, detail)
}

fn retried(mut told: Told, hint: &str) -> Told {
    told.retry = true;
    told.action.hint = hint.to_string();
    told
}

fn reloaded(mut told: Told) -> Told {
    told.action.reload = true;
    told
}

/// Why review refused, told as its reason.
fn refusal(refusal: &MergeRefusal, source: &str, target: &str) -> Told {
    let all = |kind: &str| !refusal.paths.is_empty() && refusal.paths.iter().all(|p| p.kind == kind);
    let mut told = match refusal.reason.as_str() {
        "conflicts" if all("binary") => not_updated(
            vec![text("Not updated: both sides changed a binary file")],
            vec![text(
                "Nothing was written. Pick one version with the Lore client and push.",
            )],
        ),
        "conflicts" if all("link") => not_updated(
            vec![text("Not updated: a link changed on both sides")],
            vec![text("Nothing was written. Resolve it with the Lore client.")],
        ),
        "conflicts" => {
            let n = refusal.paths_total.max(refusal.paths.len() as i64);
            let files = if n == 1 { "file" } else { "files" };
            not_updated(
                vec![text(format!("Not updated: conflicts with {target}"))],
                vec![
                    text(format!("Both sides changed {n} {files}. Nothing was written. Bring ")),
                    branch(target),
                    text(" into the branch with the Lore client, resolve and push."),
                ],
            )
        }
        "locked" => {
            let who = holders(&refusal.paths);
            not_updated(
                vec![text("Not updated: a path is locked")],
                vec![
                    text(format!("{who} holds a lock on a path this update changes on ")),
                    branch(source),
                    text(". Ask them to release it."),
                ],
            )
        }
        // A push turned down may lie below the branch's new head, so this does not say that nothing was written.
        "source_moved" => reloaded(not_updated(
            vec![text(format!("Not updated: {source} got a new revision"))],
            vec![text("Reload to see it, then update.")],
        )),
        "not_allowed" => not_updated(
            vec![text(format!("Not updated: you cannot push to {source}"))],
            vec![text("Your rights may have changed. The branch was not updated.")],
        ),
        "unreachable" | "not_sent" => retried(
            not_updated(
                vec![text("Not updated: the Lore server is not reachable")],
                vec![text("The branch was not updated.")],
            ),
            "Try again in a moment.",
        ),
        "token_refused" => retried(
            not_updated(
                vec![text("Not updated: sign in again")],
                vec![text("The Lore server did not accept your sign-in for this repository.")],
            ),
            "Sign in again, then update.",
        ),
        "busy" => retried(
            not_updated(
                vec![text("Not updated: the server is busy")],
                vec![text("Nothing was written.")],
            ),
            "Try again in a moment.",
        ),
        "too_slow" | "too_late" => retried(
            not_updated(
                vec![text("Not updated: preparing the update took too long")],
                vec![text("The branch was not updated.")],
            ),
            "Try again. If it stays so, update with the Lore client.",
        ),
        "not_found" => reloaded(not_updated(
            vec![text("Not updated: the repository or a branch is gone")],
            vec![text("The branch was not updated.")],
        )),
        "not_set_up" => not_updated(
            vec![text("Not updated: updating from this page is not set up")],
            vec![text(
                "This server cannot update from the portal. Update with the Lore client.",
            )],
        ),
        _ => retried(
            not_updated(vec![text("Not updated")], vec![text(sentence(&refusal.text))]),
            "",
        ),
    };
    told.action.files = files(&refusal.paths, refusal.paths_total);
    told
}

/// What the box says of `outcome` for the branches `source` and `target`; `now_at` is the source branch's head as read
/// after the press, short.
pub(crate) fn told_of(outcome: &Outcome, source: &str, target: &str, now_at: Option<&str>) -> Told {
    match outcome {
        Outcome::Refused(why) => refusal(why, source, target),
        Outcome::NothingNew => reloaded(told(
            "warn",
            "warn",
            vec![text("Nothing to update")],
            vec![
                branch(source),
                text(" already has everything on "),
                branch(target),
                text(". Nothing was written."),
            ],
        )),
        Outcome::MergeRunning => reloaded(not_updated(
            vec![text("Not updated: a merge of this request is running")],
            vec![text("Wait for it to finish. Nothing was written.")],
        )),
        Outcome::Closed(reason) => reloaded(not_updated(vec![text("Not updated")], vec![text(sentence(reason))])),
        Outcome::Forbidden(reason) => not_updated(vec![text("Not updated")], vec![text(sentence(reason))]),
        Outcome::Unoffered => told(
            "warn",
            "warn",
            vec![text("Updating from this page is not available")],
            vec![text("This server does not offer it. Update with the Lore client.")],
        ),
        Outcome::NotStarted => retried(
            not_updated(
                vec![text("Not updated: the server could not prepare the update")],
                vec![text("Nothing was changed.")],
            ),
            "Try again in a moment.",
        ),
        Outcome::NoSignIn => retried(
            not_updated(
                vec![text("Not updated: your sign-in could not be renewed")],
                vec![text("The branch was not updated.")],
            ),
            "Try again. If it stays so, sign in again.",
        ),
        Outcome::Unanswered => {
            let mut detail = vec![text("The update may have landed. ")];
            if let Some(at) = now_at {
                detail.extend([branch(source), text(format!(" is now at rev:{at}. "))]);
            }
            detail.push(text("Reload to see before you press again."));
            reloaded(told("warn", "warn", vec![text("No answer from the server")], detail))
        }
    }
}
