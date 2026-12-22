//! The draft comment rows of the input policy and cap cases (split from `policy.rs`, which only takes rows).

use std::sync::Arc;

use crate::input_inventory::{Exposure, InputKey};
use crate::model::{CapCase, InputPolicy};

/// The input policy of every input of `review.saveDraft`, `review.deleteDraft` and `review.drafts`, and of the
/// drafts `review.review` sends.
pub(crate) fn input_policies() -> Vec<(InputKey, InputPolicy)> {
    use Exposure::External;
    use InputPolicy::{Opaque, Validated};

    let key = |method: &str, field: &str, exposure| InputKey {
        wire_method: method.to_owned(),
        wire_field_name: field.to_owned(),
        exposure,
    };
    vec![
        (key("review.saveDraft", "merge_request_id", External), Validated { cap: reviewapi::MAX_ID_BYTES, basis: "review::checks::merge_request_id is the SAME authority review.get's row states; User::save_draft calls it first. The \"review save draft merge request id\" CapCase drives User::save_draft itself" }),
        (key("review.saveDraft", "draft_id", External), Validated { cap: reviewapi::MAX_ID_BYTES, basis: "review::checks::draft_id refuses an id over MAX_ID_BYTES as Invalid and answers any other id that is not uuid text NotFound, before any store read; a uuid is bound, never interpolated, and an empty id saves a new draft. The \"review save draft draft id\" CapCase drives User::save_draft itself" }),
        (key("review.saveDraft", "body", External), Validated { cap: reviewapi::MAX_BODY_BYTES, basis: "review::checks::check_text refuses an empty body, one over MAX_BODY_BYTES and one holding a NUL, for a new draft (check_comment, which User::comment shares) and for an edit alike, before the merge request is read or any statement runs. The \"review save draft body\" CapCase drives User::save_draft itself" }),
        (key("review.saveDraft", "file", External), Validated { cap: reviewapi::MAX_FILE_BYTES, basis: "review::checks::check_comment is the authority User::comment shares: a new draft's file over MAX_FILE_BYTES or holding a NUL is Invalid before any store read; an edit ignores the field. The \"review save draft file\" CapCase drives User::save_draft itself" }),
        (key("review.saveDraft", "side", External), Opaque { rationale: "a closed vocabulary, not free text: a new draft admits only old or new with a line above 0 and only the empty side with line 0 (review::checks::check_comment_placement, shared with User::comment), Status::Invalid for anything else before the merge request is read; an edit ignores the field; the side is bound, never interpolated" }),
        (key("review.saveDraft", "revision", External), Validated { cap: reviewapi::REVISION_LEN, basis: "review::checks::check_comment admits only REVISION_LEN lowercase hex characters (an empty revision means none) for a new draft before any store read; an edit ignores the field. The \"review save draft revision\" CapCase drives User::save_draft itself" }),
        (key("review.saveDraft", "thread_root", External), Validated { cap: reviewapi::MAX_ID_BYTES, basis: "review::checks::comment_id refuses a new draft's thread root over MAX_ID_BYTES with the id_over_cap message and any other id that is not uuid text, both Invalid and before any store read; an edit ignores the field; a uuid is bound, never interpolated. The \"review save draft thread root\" CapCase drives User::save_draft itself" }),
        (key("review.deleteDraft", "merge_request_id", External), Validated { cap: reviewapi::MAX_ID_BYTES, basis: "review::checks::merge_request_id is the SAME authority review.get's row states; User::delete_draft calls it first. The \"review delete draft merge request id\" CapCase drives User::delete_draft itself" }),
        (key("review.deleteDraft", "draft_id", External), Validated { cap: reviewapi::MAX_ID_BYTES, basis: "review::checks::draft_id is the SAME authority review.saveDraft's row states; User::delete_draft calls it before any store read. The \"review delete draft draft id\" CapCase drives User::delete_draft itself" }),
        (key("review.drafts", "merge_request_id", External), Validated { cap: reviewapi::MAX_ID_BYTES, basis: "review::checks::merge_request_id is the SAME authority review.get's row states; User::drafts calls it first. The \"review drafts merge request id\" CapCase drives User::drafts itself" }),
        (key("review.review", "draft_ids", External), Validated { cap: reviewapi::MAX_ID_BYTES, basis: "review::checks::draft_ids refuses more than MAX_DRAFT_COMMENTS ids, one over MAX_ID_BYTES and one given twice as Invalid and answers any other id that is not uuid text Conflict, before the merge request is read or any statement runs; the uuids are bound as an array, never interpolated. The \"review review draft id\" CapCase drives User::review itself with one id at the probed length, and \"review review draft id count\" the count cap" }),
    ]
}

/// The cap cases proving the `Validated` rows of [`input_policies`].
pub(crate) fn cap_cases() -> Vec<CapCase> {
    vec![
        CapCase {
            name: "review save draft merge request id",
            cap: reviewapi::MAX_ID_BYTES,
            exact: false,
            writer: None,
            credential: None,
            proves: &[("review.saveDraft", "merge_request_id")],
            probe: Arc::new(review::conformance::conformance_save_draft_merge_request_id_rejected),
        },
        CapCase {
            name: "review save draft draft id",
            cap: reviewapi::MAX_ID_BYTES,
            exact: false,
            writer: None,
            credential: None,
            proves: &[("review.saveDraft", "draft_id")],
            probe: Arc::new(review::conformance::conformance_save_draft_draft_id_rejected),
        },
        CapCase {
            name: "review save draft body",
            cap: reviewapi::MAX_BODY_BYTES,
            exact: false,
            writer: None,
            credential: None,
            proves: &[("review.saveDraft", "body")],
            probe: Arc::new(review::conformance::conformance_save_draft_body_rejected),
        },
        CapCase {
            name: "review save draft file",
            cap: reviewapi::MAX_FILE_BYTES,
            exact: false,
            writer: None,
            credential: None,
            proves: &[("review.saveDraft", "file")],
            probe: Arc::new(review::conformance::conformance_save_draft_file_rejected),
        },
        CapCase {
            name: "review save draft revision",
            cap: reviewapi::REVISION_LEN,
            exact: true,
            writer: None,
            credential: None,
            proves: &[("review.saveDraft", "revision")],
            probe: Arc::new(review::conformance::conformance_save_draft_revision_rejected),
        },
        CapCase {
            name: "review save draft thread root",
            cap: reviewapi::MAX_ID_BYTES,
            exact: false,
            writer: None,
            credential: None,
            proves: &[("review.saveDraft", "thread_root")],
            probe: Arc::new(review::conformance::conformance_save_draft_thread_root_rejected),
        },
        CapCase {
            name: "review delete draft merge request id",
            cap: reviewapi::MAX_ID_BYTES,
            exact: false,
            writer: None,
            credential: None,
            proves: &[("review.deleteDraft", "merge_request_id")],
            probe: Arc::new(review::conformance::conformance_delete_draft_merge_request_id_rejected),
        },
        CapCase {
            name: "review delete draft draft id",
            cap: reviewapi::MAX_ID_BYTES,
            exact: false,
            writer: None,
            credential: None,
            proves: &[("review.deleteDraft", "draft_id")],
            probe: Arc::new(review::conformance::conformance_delete_draft_draft_id_rejected),
        },
        CapCase {
            name: "review drafts merge request id",
            cap: reviewapi::MAX_ID_BYTES,
            exact: false,
            writer: None,
            credential: None,
            proves: &[("review.drafts", "merge_request_id")],
            probe: Arc::new(review::conformance::conformance_drafts_merge_request_id_rejected),
        },
        CapCase {
            name: "review review draft id",
            cap: reviewapi::MAX_ID_BYTES,
            exact: false,
            writer: None,
            credential: None,
            proves: &[("review.review", "draft_ids")],
            probe: Arc::new(review::conformance::conformance_review_draft_id_rejected),
        },
        CapCase {
            name: "review review draft id count",
            cap: reviewapi::MAX_DRAFT_COMMENTS,
            exact: false,
            writer: None,
            credential: None,
            proves: &[],
            probe: Arc::new(review::conformance::conformance_review_draft_id_count_rejected),
        },
    ]
}
