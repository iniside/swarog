//! What the page of a changed file says after a press of Save: why the change was not committed, or that no answer came.
//! The states and texts are UILayout/portal/file-edit.html's.

use axum::http::StatusCode;
use serde::Serialize;

use crate::gateway::changes::{CommitRefusal, REQUEST_TOO_LARGE};
use crate::limits::{MAX_CHANGE_BYTES, MAX_COMMIT_MESSAGE_BYTES};
use crate::merge_request_forms::sentence;
use crate::source_branch::{branch, mono, plain, rev, Segment};

/// What one press of Save came to; a press that committed is a redirect.
pub(crate) enum Outcome {
    NothingChanged,
    /// The file would have this many bytes.
    TooLarge(usize),
    /// The message is empty.
    NoMessage,
    MessageTooLong,
    /// The typed text holds a NUL.
    Nul,
    /// The file has mixed line ends and too many of its lines moved to tell which stayed.
    TooMuchMoved,
    /// The branch is at another head, `head` when it was read.
    HeadMoved {
        head: Option<String>,
        file: FileThere,
    },
    /// The branch at `head` holds exactly the text that was to be saved.
    AlreadyThere {
        head: String,
    },
    /// lorehub answered why the change was not committed.
    Refused(CommitRefusal),
    /// The gateway or lorehub refused the caller or the change: its reason.
    Denied(String),
    /// The caller may not write.
    NoWrite,
    NoBranch,
    /// The file could not be read as it was when the page was opened.
    Unread,
    /// The gateway has no such op, or the repository is gone.
    Unoffered,
    /// The server answered that it did not get as far as the push, or was not asked.
    NotStarted,
    /// The repository token could not be had, or the login was refused.
    NoSignIn,
    /// No answer: the change may have landed or still land. The branch's head as read since.
    Unanswered {
        head: Option<String>,
    },
}

/// The edited file at the head a branch moved to.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileThere {
    /// As the person opened it; the page now names the new head.
    Untouched,
    Changed,
    Unknown,
}

/// The banner over the page.
#[derive(Serialize)]
pub(crate) struct Told {
    pub(crate) class: &'static str,
    pub(crate) text: Vec<Segment>,
    /// Show the branch is offered beside it.
    pub(crate) look: bool,
}

const KEPT: &str = "Nothing was written. Your text is kept.";

fn refused(status: StatusCode, text: Vec<Segment>) -> (StatusCode, Told) {
    let told = Told {
        class: "err",
        text,
        look: false,
    };
    (status, told)
}

fn conflict(why: &str) -> (StatusCode, Told) {
    refused(StatusCode::CONFLICT, vec![plain(format!("Not saved: {why} {KEPT}"))])
}

fn later(why: &str) -> (StatusCode, Told) {
    let text = format!("Not saved: {why} {KEPT} Try again in a moment.");
    refused(StatusCode::SERVICE_UNAVAILABLE, vec![plain(text)])
}

fn looking(mut told: (StatusCode, Told)) -> (StatusCode, Told) {
    told.1.look = true;
    told
}

fn too_large(bytes: usize) -> (StatusCode, Told) {
    let limit = MAX_CHANGE_BYTES / 1024;
    let text = format!(
        "Not saved: the file would be {} KiB, and up to {limit} KiB can be saved here. Your text is kept. Make the change \
         smaller, or use the Lore client.",
        bytes.div_ceil(1024)
    );
    refused(StatusCode::PAYLOAD_TOO_LARGE, vec![plain(text)])
}

fn moved(on: &str, head: Option<&str>, file: FileThere) -> (StatusCode, Told) {
    let mut text = vec![plain("Not saved: "), branch(on), plain(" got a new revision")];
    if let Some(head) = head {
        text.extend([plain(", "), mono(rev(head))]);
    }
    let next = match file {
        FileThere::Untouched => " This file did not change there: save again to put your change on top.",
        FileThere::Changed => " This file changed there too. Copy your text and open the file again.",
        FileThere::Unknown => " Copy your text and open the file again.",
    };
    text.push(plain(format!(". {KEPT}{next}")));
    looking(refused(StatusCode::CONFLICT, text))
}

/// Why lorehub refused, told as its reason.
fn refusal(refusal: &CommitRefusal, on: &str, path: &str) -> (StatusCode, Told) {
    match refusal.reason.as_str() {
        "nothing_changed" => told_of(&Outcome::NothingChanged, on, path),
        "head_moved" => moved(on, None, FileThere::Unknown),
        "locked" => {
            let lock = refusal.locks.first();
            let who = lock.map_or("", |lock| lock.owner_handle.as_str());
            let who = if who.is_empty() { "somebody else" } else { who };
            let text = vec![
                plain(format!("Not saved: {who} holds a lock on ")),
                mono(lock.map_or(path, |lock| lock.path.as_str())),
                plain(" on "),
                branch(on),
                plain(format!(". {KEPT}")),
            ];
            refused(StatusCode::CONFLICT, text)
        }
        "not_allowed" => {
            let text = vec![
                plain("Not saved: the Lore server refused the push to "),
                branch(on),
                plain(format!(". It is protected, or you may not push to it. {KEPT}")),
            ];
            refused(StatusCode::FORBIDDEN, text)
        }
        REQUEST_TOO_LARGE => refused(
            StatusCode::PAYLOAD_TOO_LARGE,
            vec![plain(format!(
                "Not saved: the text is under {} KiB, but the request that carries it is too large. Your text is kept. \
                 Use the Lore client.",
                MAX_CHANGE_BYTES / 1024
            ))],
        ),
        "token_refused" => told_of(&Outcome::NoSignIn, on, path),
        "not_found" => conflict("the repository or the branch is gone."),
        "files" => conflict("the Lore server does not take a change of this file. Use the Lore client."),
        "too_large" => conflict("the file is too large to be saved here. Use the Lore client."),
        "not_set_up" => conflict("this server cannot change files from the portal. Use the Lore client."),
        "busy" => later("the server is busy."),
        "too_slow" => later("preparing the change took too long."),
        "unreachable" => later("the Lore server is not reachable."),
        _ => conflict("the server refused the change."),
    }
}

/// The status and banner of `outcome` for the file `path` of the branch `on`.
pub(crate) fn told_of(outcome: &Outcome, on: &str, path: &str) -> (StatusCode, Told) {
    match outcome {
        Outcome::NothingChanged => (
            StatusCode::OK,
            Told {
                class: "warn",
                text: vec![plain("Nothing to save: the file is as it was.")],
                look: false,
            },
        ),
        Outcome::TooLarge(bytes) => too_large(*bytes),
        Outcome::NoMessage => {
            let text = format!("Not saved: the revision needs a message. {KEPT}");
            refused(StatusCode::BAD_REQUEST, vec![plain(text)])
        }
        Outcome::MessageTooLong => {
            let text = format!("Not saved: the message is over {MAX_COMMIT_MESSAGE_BYTES} bytes. {KEPT}");
            refused(StatusCode::BAD_REQUEST, vec![plain(text)])
        }
        Outcome::Nul => {
            let text = format!("Not saved: a NUL character would make the file binary. {KEPT}");
            refused(StatusCode::BAD_REQUEST, vec![plain(text)])
        }
        Outcome::TooMuchMoved => conflict(
            "this file has mixed line ends, and too many of its lines moved to keep the ends of the others. Make the \
             change in smaller steps, or use the Lore client.",
        ),
        Outcome::HeadMoved { head, file } => moved(on, head.as_deref(), *file),
        Outcome::AlreadyThere { head } => (
            StatusCode::OK,
            Told {
                class: "info",
                text: vec![
                    branch(on),
                    plain(" already holds this text, at "),
                    mono(rev(head)),
                    plain(". An earlier press may have saved it."),
                ],
                look: true,
            },
        ),
        Outcome::Refused(why) => refusal(why, on, path),
        Outcome::Denied(reason) => {
            let reason = sentence(reason.strip_prefix("lorehub: ").unwrap_or(reason));
            refused(
                StatusCode::FORBIDDEN,
                vec![plain(format!("Not saved. {reason} {KEPT}"))],
            )
        }
        Outcome::NoWrite => refused(
            StatusCode::FORBIDDEN,
            vec![plain(format!(
                "Not saved: you need the right to write to this repository. {KEPT}"
            ))],
        ),
        Outcome::NoBranch => {
            let text = vec![
                plain("Not saved: there is no branch "),
                branch(on),
                plain(format!(" any more. {KEPT}")),
            ];
            refused(StatusCode::CONFLICT, text)
        }
        Outcome::Unread => {
            conflict("the file could not be read as it was when you opened it. Copy your text and open it again.")
        }
        Outcome::Unoffered => conflict("this server does not offer it, or the repository is gone."),
        Outcome::NotStarted => later("the server could not prepare the change."),
        Outcome::NoSignIn => refused(
            StatusCode::SERVICE_UNAVAILABLE,
            vec![plain(format!("Not saved: sign in again. {KEPT}"))],
        ),
        Outcome::Unanswered { head } => {
            let mut text = vec![plain("The change may have landed. ")];
            if let Some(head) = head {
                text.extend([branch(on), plain(" is now at "), mono(rev(head)), plain(". ")]);
            }
            text.push(plain("Look before you send it again."));
            let told = Told {
                class: "warn",
                text,
                look: true,
            };
            (StatusCode::SERVICE_UNAVAILABLE, told)
        }
    }
}
