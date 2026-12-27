//! `apply_suggestion`: a person puts the text a review comment suggests on the source branch, with their own repository
//! token. lorehub follows the line from the comment's revision, builds the revision and pushes it; loreserver takes it
//! only on the head the person saw. Nothing is kept here: the last line of the revision's message names the comment, and
//! lorehub looks for that line in the branch's history before it builds, so a call after a stop between the push and the
//! resolve finds the suggestion applied and only resolves the thread. A push can land after its caller was told that the outcome is
//! unknown, so the same search comes before a resolved thread is refused.
//!
//! A merge that meets it, and the new head, are as [`crate::updating`] says.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use lorehubapi::{
    BuildSuggestion, BuiltChange, PushChange, SuggestionOutcome, SuggestionRefusal, MAX_MERGE_MESSAGE_BYTES,
};
use opsapi::Error;
use reviewapi::{
    MergeRequest, ReviewComment, SuggestionAnswer, REFUSED_HISTORY_UNREAD, REFUSED_LINE_CHANGED, REFUSED_LOCKED,
    REFUSED_NOTHING_CHANGED, REFUSED_NOT_A_LINE_COMMENT, REFUSED_NOT_TEXT, REFUSED_NO_FILE, REFUSED_NO_LINE,
    REFUSED_NO_SUGGESTION, REFUSED_SEVERAL_SUGGESTIONS, REFUSED_SOURCE_MOVED, REFUSED_THREAD_RESOLVED,
    REFUSED_TOO_LARGE, SIDE_NEW, STATE_OPEN, SUGGESTION_ALREADY_APPLIED, SUGGESTION_APPLIED, SUGGESTION_REFUSED,
    SUGGESTION_UNKNOWN, UPDATE_DONE,
};
use tokio::sync::oneshot;
use tokio::time::Instant;

use crate::checks::{
    check_revision, comment_id, merge_request_id, MERGE_RUNNING, NOT_OPEN, NO_MERGE_REQUEST, NO_SOURCE_TO_UPDATE,
    NO_THREAD,
};
use crate::internal;
use crate::merge_attempts::{NOT_SENT, START_WITHIN};
use crate::merge_refusals::{
    of_update, Details, BUSY, NOT_ALLOWED, NOT_FOUND, NOT_SET_UP, TOKEN_REFUSED, TOO_LATE, TOO_SLOW, UNREACHABLE,
};
use crate::merging::{check_token, in_message, ANSWER_WITHIN, BUILT_WITHIN, PUSH_WITHIN};
use crate::service::Service;
use crate::service_helpers::Reader;
use crate::suggestion_block::suggested;
use crate::updating::in_time;

/// A person's press on one comment. No `Debug`: it holds their token.
struct Press {
    merge_request: MergeRequest,
    comment_id: String,
    person: String,
    head: String,
    token: String,
}

/// What the reads and the build came to.
enum Prepared {
    Built(Box<Press>, BuiltChange),
    /// The branch, at the head beside it, holds this revision already.
    Already(String, String),
    Refused(SuggestionAnswer),
}

fn already(revision: String, head: String, thread_resolved: bool) -> SuggestionAnswer {
    SuggestionAnswer {
        state: SUGGESTION_ALREADY_APPLIED.to_string(),
        revision,
        head,
        thread_resolved,
        refusal: None,
    }
}

fn refused(reason: &str, details: &Details) -> SuggestionAnswer {
    let mut refusal = of_update(reason, details);
    refusal.text = text(&refusal.reason).to_string();
    SuggestionAnswer {
        state: SUGGESTION_REFUSED.to_string(),
        refusal: Some(refusal),
        ..SuggestionAnswer::default()
    }
}

/// What a person reads for `reason`.
fn text(reason: &str) -> &'static str {
    match reason {
        REFUSED_NO_SUGGESTION => "this comment suggests no text",
        REFUSED_SEVERAL_SUGGESTIONS => "this comment holds more than one suggestion; make the change in the file instead",
        REFUSED_NOT_A_LINE_COMMENT => "a suggestion can only be applied from a comment on a line of the new text",
        REFUSED_THREAD_RESOLVED => "this thread is resolved, so its suggestion is not applied any more",
        REFUSED_LINE_CHANGED => "the line was changed since the comment; look at it, then make the change in the file",
        REFUSED_NO_LINE => "the file has no such line at the comment's revision",
        REFUSED_NO_FILE => "the file is not there under this path any more, or it is not one that can be changed here",
        REFUSED_NOT_TEXT => "the file is not UTF-8 text, so it cannot be changed here",
        REFUSED_TOO_LARGE => "the file is larger than 700 KiB, so it cannot be changed here",
        REFUSED_NOTHING_CHANGED => "the line already reads as suggested",
        REFUSED_HISTORY_UNREAD => "whether this suggestion was applied already could not be told from the source branch's history, so nothing was changed; make the change in the file if it stays so",
        REFUSED_LOCKED => "somebody else holds a lock on this file; ask them to release it, then try again",
        REFUSED_SOURCE_MOVED => "the source branch is at another revision than the one you saw; reload the page, then try again",
        BUSY => "the server is building other changes; try again in a moment",
        TOO_SLOW | TOO_LATE => "preparing the change took too long and nothing was changed; try again",
        NOT_FOUND => "the repository or the source branch is not on the server; reload the page",
        TOKEN_REFUSED => "the server did not accept your sign-in for this repository; sign in again, then try again",
        NOT_ALLOWED => "you may not push to the source branch of this merge request",
        NOT_SET_UP => "changing files from the portal is not set up on this server; make the change in a working copy",
        UNREACHABLE | NOT_SENT => "the server could not be reached and nothing was changed; try again",
        _ => "the suggestion was not applied; try again, and make the change in a working copy if it stays so",
    }
}

fn reason_of(refusal: &SuggestionRefusal) -> &'static str {
    match refusal {
        SuggestionRefusal::HeadMoved { .. } => REFUSED_SOURCE_MOVED,
        SuggestionRefusal::LineChanged => REFUSED_LINE_CHANGED,
        SuggestionRefusal::NoLine => REFUSED_NO_LINE,
        SuggestionRefusal::NotText => REFUSED_NOT_TEXT,
        SuggestionRefusal::TooLarge { .. } => REFUSED_TOO_LARGE,
        SuggestionRefusal::File(_) => REFUSED_NO_FILE,
        SuggestionRefusal::NothingChanged => REFUSED_NOTHING_CHANGED,
        SuggestionRefusal::HistoryUnread => REFUSED_HISTORY_UNREAD,
        SuggestionRefusal::Busy => BUSY,
        SuggestionRefusal::TooSlow => TOO_SLOW,
        SuggestionRefusal::NotFound => NOT_FOUND,
        SuggestionRefusal::TokenRefused => TOKEN_REFUSED,
        SuggestionRefusal::Agent | SuggestionRefusal::NotAllowed => NOT_ALLOWED,
        SuggestionRefusal::NotSetUp { .. } => NOT_SET_UP,
        SuggestionRefusal::Unreachable => UNREACHABLE,
    }
}

/// The reason for a resolved thread: that it is resolved, once lorehub found no applied revision before it refused, else
/// what kept lorehub from telling.
fn reason_when_resolved(refusal: &SuggestionRefusal) -> &'static str {
    match refusal {
        SuggestionRefusal::HeadMoved { .. }
        | SuggestionRefusal::LineChanged
        | SuggestionRefusal::NoLine
        | SuggestionRefusal::NotText
        | SuggestionRefusal::TooLarge { .. }
        | SuggestionRefusal::File(_)
        | SuggestionRefusal::NothingChanged => REFUSED_THREAD_RESOLVED,
        other => reason_of(other),
    }
}

/// The line `comment` is on and the lines it suggests, or why there is nothing to apply.
fn placed(comment: &ReviewComment) -> Result<(u32, Vec<String>), &'static str> {
    let line = u32::try_from(comment.line).unwrap_or(0);
    if !comment.thread_root.is_empty() || line == 0 || comment.side != SIDE_NEW || comment.revision.is_empty() {
        return Err(REFUSED_NOT_A_LINE_COMMENT);
    }
    Ok((line, suggested(&comment.body)?))
}

/// [`reviewapi::MergeRequestView::applicable_suggestions`] of a page of comments.
pub(crate) fn applicable(merge_request: &MergeRequest, merge_running: bool, comments: &[ReviewComment]) -> Vec<String> {
    if merge_request.state != STATE_OPEN || !merge_request.source_deleted_at.is_empty() || merge_running {
        return Vec::new();
    }
    let offered = comments
        .iter()
        .filter(|comment| comment.resolved == 0 && placed(comment).is_ok());
    offered.map(|comment| comment.id.clone()).collect()
}

/// The last paragraph is ours, as in a merge's, and its last line is what lorehub finds the revision by.
fn message(comment: &ReviewComment, number: i64) -> String {
    let path = in_message(&comment.file);
    let by = match in_message(&comment.author_handle) {
        handle if handle.is_empty() => String::new(),
        handle => format!(" by {handle}"),
    };
    let id = &comment.id;
    format!(
        "Apply a suggestion to {path}\n\nSuggested{by} in merge request !{number}.\n\
         Applied in the portal from review comment {id}."
    )
}

const _: () = assert!(reviewapi::MAX_FILE_BYTES + 1024 + 256 < MAX_MERGE_MESSAGE_BYTES);

impl Service {
    pub(crate) async fn apply_as(
        &self,
        caller: &str,
        id: &str,
        comment: &str,
        head: &str,
        token: String,
    ) -> Result<SuggestionAnswer, Error> {
        let started = Instant::now();
        let id = merge_request_id(id)?;
        let comment = comment_id("comment_id", comment)?;
        check_revision(head)?;
        check_token(&token)?;
        let prepared = self.build_suggestion(caller, &id, &comment, head, token);
        let (press, built) = match tokio::time::timeout_at(started + BUILT_WITHIN, prepared).await {
            Ok(Ok(Prepared::Built(press, built))) => (press, built),
            Ok(Ok(Prepared::Refused(answer))) => return Ok(answer),
            Ok(Ok(Prepared::Already(revision, head))) => {
                let resolving = self.resolved_after(caller, &id, &comment);
                let resolved = tokio::time::timeout_at(started + ANSWER_WITHIN, resolving).await;
                return Ok(already(revision, head, resolved.unwrap_or(false)));
            }
            Ok(Err(e)) => return Err(e),
            Err(_) => {
                return Err(Error::unavailable(
                    "preparing the change took too long and nothing was changed; try again",
                ))
            }
        };
        let (tell, told) = oneshot::channel();
        let svc = self.clone();
        let running = async move {
            // Nobody listens once the caller was told that the outcome is unknown.
            let _ = tell.send(svc.push_suggestion(&press, &built).await);
        };
        if !self.merging.spawn(running) {
            return Err(Error::unavailable(
                "the server is restarting and nothing was changed; try again",
            ));
        }
        match tokio::time::timeout_at(started + ANSWER_WITHIN, told).await {
            Ok(Ok(answer)) => answer,
            Ok(Err(_)) | Err(_) => Ok(SuggestionAnswer {
                state: SUGGESTION_UNKNOWN.to_string(),
                ..SuggestionAnswer::default()
            }),
        }
    }

    async fn build_suggestion(
        &self,
        caller: &str,
        id: &str,
        comment: &str,
        head: &str,
        token: String,
    ) -> Result<Prepared, Error> {
        let merge_request = self.readable(Reader::User(caller), id).await?;
        self.refuse_running(id).await?;
        if merge_request.state != STATE_OPEN {
            return Err(Error::conflict(NOT_OPEN));
        }
        if !merge_request.source_deleted_at.is_empty() {
            return Err(Error::conflict(NO_SOURCE_TO_UPDATE));
        }
        in_time(self.may_update(caller, &merge_request.repository)).await?;
        let no_details = Details::default();
        let comment = self.suggestion_comment(id, comment).await?;
        let (line, lines) = match placed(&comment) {
            Ok(placed) => placed,
            Err(reason) => return Ok(Prepared::Refused(refused(reason, &no_details))),
        };
        let press = Press {
            merge_request,
            comment_id: comment.id.clone(),
            person: caller.to_string(),
            head: head.to_string(),
            token,
        };
        let resolved = comment.resolved != 0;
        Ok(match self.ask_lorehub(&press, comment, line, lines).await? {
            SuggestionOutcome::Already { revision, head } => Prepared::Already(revision, head),
            SuggestionOutcome::Built(_) if resolved => Prepared::Refused(refused(REFUSED_THREAD_RESOLVED, &no_details)),
            SuggestionOutcome::Built(built) => Prepared::Built(Box::new(press), built),
            SuggestionOutcome::Refused(refusal) if resolved => {
                Prepared::Refused(refused(reason_when_resolved(&refusal), &no_details))
            }
            SuggestionOutcome::Refused(refusal) => Prepared::Refused(refused(reason_of(&refusal), &no_details)),
        })
    }

    /// Looks for the suggestion in the branch's history and builds it when it is not there.
    async fn ask_lorehub(
        &self,
        press: &Press,
        comment: ReviewComment,
        line: u32,
        lines: Vec<String>,
    ) -> Result<SuggestionOutcome, Error> {
        let merge_request = &press.merge_request;
        // The request's own head is not compared: it follows a push only later, and after a lost answer the caller
        // still names the head from before.
        let asked = self.changes().build_suggestion(BuildSuggestion {
            repository: merge_request.repository.clone(),
            person: press.person.clone(),
            token: press.token.clone(),
            branch: merge_request.source_branch.clone(),
            head: press.head.clone(),
            message: message(&comment, merge_request.number),
            path: comment.file,
            seen: comment.revision,
            line,
            lines,
        });
        asked.await.map_err(|e| {
            tracing::warn!(merge_request_id = %merge_request.id, error = %e.msg, "review: lorehub did not build a suggestion");
            Error::unavailable("the server could not prepare the change and nothing was changed; try again")
        })
    }

    async fn suggestion_comment(&self, merge_request_id: &str, id: &str) -> Result<ReviewComment, Error> {
        let comment = self.store.comment_of(merge_request_id, id).await.map_err(internal)?;
        comment.ok_or_else(|| Error::invalid(NO_THREAD))
    }

    /// Checks once more what may have changed during the build, pushes, and resolves the thread once it landed.
    async fn push_suggestion(&self, press: &Press, built: &BuiltChange) -> Result<SuggestionAnswer, Error> {
        let merge_request = &press.merge_request;
        in_time(self.may_update(&press.person, &merge_request.repository)).await?;
        match self.store.state_and_merge(&merge_request.id).await.map_err(internal)? {
            None => return Err(Error::not_found(NO_MERGE_REQUEST)),
            Some((_, true)) => return Err(Error::conflict(MERGE_RUNNING)),
            Some((state, _)) if state != STATE_OPEN => return Err(Error::conflict(NOT_OPEN)),
            Some(_) => {}
        }
        let comment = self.suggestion_comment(&merge_request.id, &press.comment_id).await?;
        if comment.resolved != 0 {
            return self.resolved_meanwhile(press, comment).await;
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or(Duration::ZERO);
        let push = self.changes().push_change(PushChange {
            repository: merge_request.repository.clone(),
            person: press.person.clone(),
            token: press.token.clone(),
            branch: merge_request.source_branch.clone(),
            head: press.head.clone(),
            revision: built.revision.clone(),
            start_by: u64::try_from((now + START_WITHIN).as_millis()).unwrap_or(0),
        });
        let pushed = match tokio::time::timeout(PUSH_WITHIN, push).await {
            Ok(pushed) => pushed,
            Err(_) => Err(Error::unavailable("lorehub: push_change timed out")),
        };
        let settled = self
            .settle_push(merge_request, &press.head, &built.revision, pushed)
            .await;
        if settled.state == UPDATE_DONE {
            let resolved = self
                .resolved_after(&press.person, &merge_request.id, &press.comment_id)
                .await;
            return Ok(SuggestionAnswer {
                state: SUGGESTION_APPLIED.to_string(),
                revision: settled.head.clone(),
                head: settled.head,
                thread_resolved: resolved,
                refusal: None,
            });
        }
        Ok(match settled.refusal {
            Some(mut refusal) => {
                refusal.text = text(&refusal.reason).to_string();
                SuggestionAnswer {
                    state: SUGGESTION_REFUSED.to_string(),
                    refusal: Some(refusal),
                    ..SuggestionAnswer::default()
                }
            }
            None => SuggestionAnswer {
                state: SUGGESTION_UNKNOWN.to_string(),
                ..SuggestionAnswer::default()
            },
        })
    }

    /// The answer when the thread was resolved during the build, by a person or by another press that applied it.
    async fn resolved_meanwhile(&self, press: &Press, comment: ReviewComment) -> Result<SuggestionAnswer, Error> {
        let no_details = Details::default();
        let (line, lines) = match placed(&comment) {
            Ok(placed) => placed,
            Err(reason) => return Ok(refused(reason, &no_details)),
        };
        Ok(match self.ask_lorehub(press, comment, line, lines).await? {
            SuggestionOutcome::Already { revision, head } => already(revision, head, true),
            SuggestionOutcome::Built(_) => refused(REFUSED_THREAD_RESOLVED, &no_details),
            SuggestionOutcome::Refused(refusal) => refused(reason_when_resolved(&refusal), &no_details),
        })
    }

    /// Resolves the thread of an applied suggestion as the person who applied it. What fails is left to the next press.
    async fn resolved_after(&self, person: &str, merge_request_id: &str, comment_id: &str) -> bool {
        let resolving = self.resolve_thread(person.to_string(), merge_request_id.to_string(), comment_id.to_string());
        match resolving.await {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!(%merge_request_id, %comment_id, error = %e.msg,
                    "review: the thread of an applied suggestion was not resolved");
                false
            }
        }
    }
}
