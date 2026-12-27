//! The rows of `review.applySuggestion` in the input policy and cap cases (split from `policy.rs`, which only takes rows).

use std::sync::Arc;

use crate::input_inventory::{Exposure, InputKey};
use crate::model::{CapCase, InputPolicy};

pub(crate) fn input_policies() -> Vec<(InputKey, InputPolicy)> {
    use InputPolicy::Validated;

    let key = |field: &str| InputKey {
        wire_method: "review.applySuggestion".to_owned(),
        wire_field_name: field.to_owned(),
        exposure: Exposure::External,
    };
    vec![
        (key("merge_request_id"), Validated { cap: reviewapi::MAX_ID_BYTES, basis: "review::checks::merge_request_id, called first as in User::merge_now. The \"review apply suggestion merge request id\" CapCase drives User::apply_suggestion itself" }),
        (key("comment_id"), Validated { cap: reviewapi::MAX_ID_BYTES, basis: "review::checks::comment_id, before the merge request is read. The \"review apply suggestion comment id\" CapCase drives User::apply_suggestion itself" }),
        (key("head"), Validated { cap: reviewapi::REVISION_LEN, basis: "review::checks::check_revision, before the merge request is read. The \"review apply suggestion head\" CapCase drives User::apply_suggestion itself (exact: one admitted length)" }),
        (key("token"), Validated { cap: reviewapi::MAX_MERGE_TOKEN_BYTES, basis: "review::merging::check_token, before the merge request is read; the token is passed to lorehubapi::Changes only, never bound, logged or echoed. The \"review apply suggestion token\" CapCase drives User::apply_suggestion itself" }),
    ]
}

/// The cap cases proving the `Validated` rows of [`input_policies`].
pub(crate) fn cap_cases() -> Vec<CapCase> {
    vec![
        CapCase {
            name: "review apply suggestion merge request id",
            cap: reviewapi::MAX_ID_BYTES,
            exact: false,
            writer: None,
            credential: None,
            proves: &[("review.applySuggestion", "merge_request_id")],
            probe: Arc::new(review::conformance::conformance_suggestion_merge_request_id_rejected),
        },
        CapCase {
            name: "review apply suggestion comment id",
            cap: reviewapi::MAX_ID_BYTES,
            exact: false,
            writer: None,
            credential: None,
            proves: &[("review.applySuggestion", "comment_id")],
            probe: Arc::new(review::conformance::conformance_suggestion_comment_id_rejected),
        },
        CapCase {
            name: "review apply suggestion head",
            cap: reviewapi::REVISION_LEN,
            exact: true,
            writer: None,
            credential: None,
            proves: &[("review.applySuggestion", "head")],
            probe: Arc::new(review::conformance::conformance_suggestion_head_rejected),
        },
        CapCase {
            name: "review apply suggestion token",
            cap: reviewapi::MAX_MERGE_TOKEN_BYTES,
            exact: false,
            writer: None,
            credential: None,
            proves: &[("review.applySuggestion", "token")],
            probe: Arc::new(review::conformance::conformance_suggestion_token_rejected),
        },
    ]
}
