//! The probes of `apply_suggestion`, run as [`crate::conformance`] says.

use reviewapi::User as _;

use crate::checks::id_over_cap;
use crate::conformance::{cap_verdict, hex, invalid, outcome, revision, user, MERGE_REQUEST_ID};

fn rejected(id: String, comment: String, head: String, token: String) -> bool {
    outcome(
        |svc| async move { svc.apply_suggestion(user(), id, comment, head, token).await },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_suggestion_merge_request_id_rejected(len: usize) -> bool {
    rejected(hex(len), MERGE_REQUEST_ID.into(), revision(), "t".into())
}

#[doc(hidden)]
pub fn conformance_suggestion_comment_id_rejected(len: usize) -> bool {
    outcome(
        |svc| async move {
            svc.apply_suggestion(user(), MERGE_REQUEST_ID.into(), hex(len), revision(), "t".into())
                .await
        },
        |e| cap_verdict(e, id_over_cap("comment_id")),
    )
}

#[doc(hidden)]
pub fn conformance_suggestion_head_rejected(len: usize) -> bool {
    rejected(MERGE_REQUEST_ID.into(), MERGE_REQUEST_ID.into(), hex(len), "t".into())
}

#[doc(hidden)]
pub fn conformance_suggestion_token_rejected(len: usize) -> bool {
    rejected(
        MERGE_REQUEST_ID.into(),
        MERGE_REQUEST_ID.into(),
        revision(),
        "t".repeat(len),
    )
}
