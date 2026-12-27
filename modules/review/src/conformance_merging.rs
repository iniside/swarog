//! The probes of `merge_now` and `update_branch`, run as [`crate::conformance`] says.

use reviewapi::{User as _, MERGE_KIND_MERGE};

use crate::conformance::{hex, invalid, outcome, revision, user, MERGE_REQUEST_ID};

fn rejected(id: String, head: String, token: String) -> bool {
    outcome(
        |svc| async move { svc.merge_now(user(), id, head, MERGE_KIND_MERGE.into(), token).await },
        invalid,
    )
}

fn update_rejected(id: String, head: String, token: String) -> bool {
    outcome(
        |svc| async move { svc.update_branch(user(), id, head, token).await },
        invalid,
    )
}

#[doc(hidden)]
pub fn conformance_update_merge_request_id_rejected(len: usize) -> bool {
    update_rejected(hex(len), revision(), "t".into())
}

#[doc(hidden)]
pub fn conformance_update_head_rejected(len: usize) -> bool {
    update_rejected(MERGE_REQUEST_ID.into(), hex(len), "t".into())
}

#[doc(hidden)]
pub fn conformance_update_token_rejected(len: usize) -> bool {
    update_rejected(MERGE_REQUEST_ID.into(), revision(), "t".repeat(len))
}

#[doc(hidden)]
pub fn conformance_merge_merge_request_id_rejected(len: usize) -> bool {
    rejected(hex(len), revision(), "t".into())
}

#[doc(hidden)]
pub fn conformance_merge_head_rejected(len: usize) -> bool {
    rejected(MERGE_REQUEST_ID.into(), hex(len), "t".into())
}

#[doc(hidden)]
pub fn conformance_merge_token_rejected(len: usize) -> bool {
    rejected(MERGE_REQUEST_ID.into(), revision(), "t".repeat(len))
}
