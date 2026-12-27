//! The rows of `review.mergeNow` and `review.updateBranch` in the input policy and cap cases (split from `policy.rs`, which only takes rows).

use std::sync::Arc;

use crate::input_inventory::{Exposure, InputKey};
use crate::model::{CapCase, InputPolicy};

pub(crate) fn input_policies() -> Vec<(InputKey, InputPolicy)> {
    use Exposure::External;
    use InputPolicy::{Opaque, Validated};

    let of = |method: &str, field: &str| InputKey {
        wire_method: method.to_owned(),
        wire_field_name: field.to_owned(),
        exposure: External,
    };
    let key = |field: &str| of("review.mergeNow", field);
    let update = |field: &str| of("review.updateBranch", field);
    vec![
        (key("merge_request_id"), Validated { cap: reviewapi::MAX_ID_BYTES, basis: "review::checks::merge_request_id is the SAME authority review.get's row states; User::merge_now calls it first. The \"review merge now merge request id\" CapCase drives User::merge_now itself" }),
        (key("head"), Validated { cap: reviewapi::REVISION_LEN, basis: "review::checks::check_revision admits only REVISION_LEN lowercase hex characters before the merge request is read or anybody is asked. The \"review merge now head\" CapCase drives User::merge_now itself (exact: one admitted length)" }),
        (key("kind"), Opaque { rationale: "a closed vocabulary, not free text: review::merging::kind_of admits only merge and squash and answers Status::Invalid for anything else before the merge request is read; what is stored is the matching constant, never the posted value" }),
        (key("token"), Validated { cap: reviewapi::MAX_MERGE_TOKEN_BYTES, basis: "review::merging::check_token refuses an empty token and one over MAX_MERGE_TOKEN_BYTES before the merge request is read; the token is passed to lorehubapi::Merges only, never bound, logged or echoed. The \"review merge now token\" CapCase drives User::merge_now itself" }),
        (update("merge_request_id"), Validated { cap: reviewapi::MAX_ID_BYTES, basis: "review::checks::merge_request_id, called first as in User::merge_now. The \"review update branch merge request id\" CapCase drives User::update_branch itself" }),
        (update("head"), Validated { cap: reviewapi::REVISION_LEN, basis: "review::checks::check_revision, before the merge request is read. The \"review update branch head\" CapCase drives User::update_branch itself (exact: one admitted length)" }),
        (update("token"), Validated { cap: reviewapi::MAX_MERGE_TOKEN_BYTES, basis: "review::merging::check_token, before the merge request is read; the token is passed to lorehubapi::Merges only, never bound, logged or echoed. The \"review update branch token\" CapCase drives User::update_branch itself" }),
    ]
}

/// The cap cases proving the `Validated` rows of [`input_policies`].
pub(crate) fn cap_cases() -> Vec<CapCase> {
    vec![
        CapCase {
            name: "review merge now merge request id",
            cap: reviewapi::MAX_ID_BYTES,
            exact: false,
            writer: None,
            credential: None,
            proves: &[("review.mergeNow", "merge_request_id")],
            probe: Arc::new(review::conformance::conformance_merge_merge_request_id_rejected),
        },
        CapCase {
            name: "review merge now head",
            cap: reviewapi::REVISION_LEN,
            exact: true,
            writer: None,
            credential: None,
            proves: &[("review.mergeNow", "head")],
            probe: Arc::new(review::conformance::conformance_merge_head_rejected),
        },
        CapCase {
            name: "review merge now token",
            cap: reviewapi::MAX_MERGE_TOKEN_BYTES,
            exact: false,
            writer: None,
            credential: None,
            proves: &[("review.mergeNow", "token")],
            probe: Arc::new(review::conformance::conformance_merge_token_rejected),
        },
        CapCase {
            name: "review update branch merge request id",
            cap: reviewapi::MAX_ID_BYTES,
            exact: false,
            writer: None,
            credential: None,
            proves: &[("review.updateBranch", "merge_request_id")],
            probe: Arc::new(review::conformance::conformance_update_merge_request_id_rejected),
        },
        CapCase {
            name: "review update branch head",
            cap: reviewapi::REVISION_LEN,
            exact: true,
            writer: None,
            credential: None,
            proves: &[("review.updateBranch", "head")],
            probe: Arc::new(review::conformance::conformance_update_head_rejected),
        },
        CapCase {
            name: "review update branch token",
            cap: reviewapi::MAX_MERGE_TOKEN_BYTES,
            exact: false,
            writer: None,
            credential: None,
            proves: &[("review.updateBranch", "token")],
            probe: Arc::new(review::conformance::conformance_update_token_rejected),
        },
    ]
}
