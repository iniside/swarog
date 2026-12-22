//! The probes of the draft comment ops and of the drafts a review names, run as [`crate::conformance`] says.

use opsapi::Error;
use reviewapi::User as _;

use crate::checks::id_over_cap;
use crate::conformance::{cap_verdict, hex, invalid, outcome, user};

/// The inputs of a new draft that pass every check before the store read.
struct Draft {
    merge_request_id: String,
    draft_id: String,
    body: String,
    file: String,
    revision: String,
    thread_root: String,
}

impl Default for Draft {
    fn default() -> Draft {
        Draft {
            merge_request_id: MERGE_REQUEST_ID.into(),
            draft_id: String::new(),
            body: "conformance".into(),
            file: String::new(),
            revision: String::new(),
            thread_root: String::new(),
        }
    }
}

const MERGE_REQUEST_ID: &str = "00000000-0000-4000-8000-000000000000";

fn save_refused(input: Draft, refused: impl Fn(&Error) -> bool) -> bool {
    outcome(
        |svc| async move {
            svc.save_draft(
                user(),
                input.merge_request_id,
                input.draft_id,
                input.body,
                input.file,
                0,
                String::new(),
                input.revision,
                input.thread_root,
            )
            .await
        },
        refused,
    )
}

#[doc(hidden)]
pub fn conformance_save_draft_merge_request_id_rejected(len: usize) -> bool {
    save_refused(
        Draft {
            merge_request_id: hex(len),
            ..Draft::default()
        },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_save_draft_draft_id_rejected(len: usize) -> bool {
    save_refused(
        Draft {
            draft_id: hex(len),
            ..Draft::default()
        },
        invalid,
    )
}

/// The body of a new draft and of an edit, which are checked apart.
#[doc(hidden)]
pub fn conformance_save_draft_body_rejected(len: usize) -> bool {
    let refused = |draft_id: &str| {
        save_refused(
            Draft {
                draft_id: draft_id.into(),
                body: "b".repeat(len),
                ..Draft::default()
            },
            invalid,
        )
    };
    let (new, edit) = (refused(""), refused(MERGE_REQUEST_ID));
    assert_eq!(new, edit, "a new draft and an edit refuse the same body");
    new
}

#[doc(hidden)]
pub fn conformance_save_draft_file_rejected(len: usize) -> bool {
    save_refused(
        Draft {
            file: "f".repeat(len),
            ..Draft::default()
        },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_save_draft_revision_rejected(len: usize) -> bool {
    save_refused(
        Draft {
            revision: hex(len),
            ..Draft::default()
        },
        invalid,
    )
}

/// The cap's own Invalid only: an at-cap filler is no comment of ours, also Invalid.
#[doc(hidden)]
pub fn conformance_save_draft_thread_root_rejected(len: usize) -> bool {
    save_refused(
        Draft {
            thread_root: hex(len),
            ..Draft::default()
        },
        |e| cap_verdict(e, id_over_cap("thread_root")),
    )
}

#[doc(hidden)]
pub fn conformance_delete_draft_merge_request_id_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.delete_draft(user(), hex(len), MERGE_REQUEST_ID.into()).await },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_delete_draft_draft_id_rejected(len: usize) -> bool {
    outcome(
        |svc| async move { svc.delete_draft(user(), MERGE_REQUEST_ID.into(), hex(len)).await },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_drafts_merge_request_id_rejected(len: usize) -> bool {
    outcome(|svc| async move { svc.drafts(user(), hex(len)).await }, invalid)
}

fn send_refused(draft_ids: Vec<String>) -> bool {
    outcome(
        |svc| async move {
            svc.review(
                user(),
                MERGE_REQUEST_ID.into(),
                "comment".into(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                draft_ids,
            )
            .await
        },
        invalid,
    )
}

/// One draft id of `len` bytes; within the cap it is no id, a Conflict.
#[doc(hidden)]
pub fn conformance_review_draft_id_rejected(len: usize) -> bool {
    send_refused(vec![hex(len)])
}

/// `count` distinct draft ids.
#[doc(hidden)]
pub fn conformance_review_draft_id_count_rejected(count: usize) -> bool {
    send_refused(
        (0..count)
            .map(|i| format!("00000000-0000-4000-8000-{i:012x}"))
            .collect(),
    )
}
