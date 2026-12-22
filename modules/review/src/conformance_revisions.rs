//! The probes of the ops on a revision or on a repository's required checks, run as [`crate::conformance`] says.

use accountsapi::REPORT_TOKEN_REFUSED;
use opsapi::{Error, Status};
use reviewapi::{User as _, MAX_CURSOR_BYTES, STATUS_SUCCESS};

use crate::checks::{cursor_over_cap, id_over_cap};
use crate::conformance::{cap_verdict, hex, id, invalid, outcome, revision, user};

#[doc(hidden)]
pub fn conformance_revision_comments_repository_rejected(len: usize) -> bool {
    outcome(
        |svc| async move {
            svc.revision_comments(user(), hex(len), revision(), String::new(), 0)
                .await
        },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_revision_comments_revision_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.revision_comments(user(), id(), hex(len), String::new(), 0).await },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_revision_comments_cursor_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.revision_comments(user(), id(), revision(), hex(len), 0).await },
        |e| cap_verdict(e, cursor_over_cap(MAX_CURSOR_BYTES)),
    )
}

struct CommentRevision {
    repository: String,
    revision: String,
    body: String,
    file: String,
    thread_root: String,
}

impl Default for CommentRevision {
    fn default() -> CommentRevision {
        CommentRevision {
            repository: id(),
            revision: revision(),
            body: "conformance".into(),
            file: String::new(),
            thread_root: String::new(),
        }
    }
}

fn comment_revision_refused(input: CommentRevision, refused: impl Fn(&Error) -> bool) -> bool {
    outcome(
        |svc| async move {
            svc.comment_revision(
                user(),
                input.repository,
                input.revision,
                input.body,
                input.file,
                0,
                String::new(),
                input.thread_root,
            )
            .await
        },
        refused,
    )
}

#[doc(hidden)]
pub fn conformance_comment_revision_repository_rejected(len: usize) -> bool {
    comment_revision_refused(
        CommentRevision {
            repository: hex(len),
            ..CommentRevision::default()
        },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_comment_revision_revision_rejected(len: usize) -> bool {
    comment_revision_refused(
        CommentRevision {
            revision: hex(len),
            ..CommentRevision::default()
        },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_comment_revision_body_rejected(len: usize) -> bool {
    comment_revision_refused(
        CommentRevision {
            body: "b".repeat(len),
            ..CommentRevision::default()
        },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_comment_revision_file_rejected(len: usize) -> bool {
    comment_revision_refused(
        CommentRevision {
            file: "f".repeat(len),
            ..CommentRevision::default()
        },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_comment_revision_thread_root_rejected(len: usize) -> bool {
    comment_revision_refused(
        CommentRevision {
            thread_root: hex(len),
            ..CommentRevision::default()
        },
        |e| cap_verdict(e, id_over_cap("thread_root")),
    )
}

/// The inputs of a `report_status` that passes every check before the store.
struct ReportStatus {
    token: String,
    repository: String,
    revision: String,
    context: String,
    description: String,
    url: String,
}

impl Default for ReportStatus {
    fn default() -> ReportStatus {
        ReportStatus {
            token: "t".into(),
            repository: id(),
            revision: revision(),
            context: "build".into(),
            description: String::new(),
            url: String::new(),
        }
    }
}

fn report_refused(input: ReportStatus, refused: impl Fn(&Error) -> bool) -> bool {
    outcome(
        |svc| async move {
            svc.report_status(
                input.token,
                input.repository,
                input.revision,
                input.context,
                STATUS_SUCCESS.into(),
                input.description,
                input.url,
            )
            .await
        },
        refused,
    )
}

/// Past the cap the token gets the one refusal of every bad token.
#[doc(hidden)]
pub fn conformance_report_token_rejected(len: usize) -> bool {
    report_refused(
        ReportStatus {
            token: "t".repeat(len),
            ..ReportStatus::default()
        },
        |e| e.status == Status::Unauthorized && e.msg == REPORT_TOKEN_REFUSED,
    )
}

#[doc(hidden)]
pub fn conformance_report_repository_rejected(len: usize) -> bool {
    report_refused(
        ReportStatus {
            repository: hex(len),
            ..ReportStatus::default()
        },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_report_revision_rejected(len: usize) -> bool {
    report_refused(
        ReportStatus {
            revision: hex(len),
            ..ReportStatus::default()
        },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_report_context_rejected(len: usize) -> bool {
    report_refused(
        ReportStatus {
            context: "c".repeat(len),
            ..ReportStatus::default()
        },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_report_description_rejected(len: usize) -> bool {
    report_refused(
        ReportStatus {
            description: "d".repeat(len),
            ..ReportStatus::default()
        },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_report_url_rejected(len: usize) -> bool {
    report_refused(
        ReportStatus {
            url: format!("{:u<len$}", "https://ci.example/"),
            ..ReportStatus::default()
        },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_required_checks_repository_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.set_required_checks(user(), hex(len), Vec::new(), 0).await },
        invalid,
    )
}

/// One context of `len` bytes.
#[doc(hidden)]
pub fn conformance_required_checks_context_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.set_required_checks(user(), id(), vec!["c".repeat(len)], 0).await },
        invalid,
    )
}

/// `count` distinct contexts.
#[doc(hidden)]
pub fn conformance_required_checks_count_rejected(count: usize) -> bool {
    let contexts = (0..count).map(|i| format!("check-{i}")).collect();
    outcome(
        |svc| async move { svc.set_required_checks(user(), id(), contexts, 0).await },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_revision_statuses_repository_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.revision_statuses(user(), hex(len), revision()).await },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_revision_statuses_revision_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.revision_statuses(user(), id(), hex(len)).await },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_public_revision_statuses_repository_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.public_revision_statuses(hex(len), revision()).await },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_public_revision_statuses_revision_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.public_revision_statuses(id(), hex(len)).await },
        invalid,
    )
}
