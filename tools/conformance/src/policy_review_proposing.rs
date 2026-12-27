//! The rows of `review.proposeChange` in the input policy and cap cases, as `policy_review_merging.rs`.

use std::sync::Arc;

use crate::input_inventory::{Exposure, InputKey};
use crate::model::{CapCase, InputPolicy};

const OP: &str = "review.proposeChange";

const ID: &str = "review::checks::check_lore_id admits only LORE_ID_LEN lowercase hex characters before the caller's rights are asked. The case named after the field drives User::propose_change itself (exact: one admitted length)";

const START: &str = "review::checks::check_revision admits only REVISION_LEN lowercase hex characters before the caller's rights are asked. The case named after the field drives User::propose_change itself (exact: one admitted length)";

const TEXT: &str = "review refuses the text over its cap and one with a NUL, and an empty one where the field needs a value, with Invalid before the caller's rights are asked; it is a bound parameter of review.branch_changes. The case named after the field drives User::propose_change itself";

const MESSAGE: &str = "review::proposing::message refuses a blank message, one with a NUL and one over MAX_CHANGE_MESSAGE_BYTES before the caller's rights are asked; it is passed to lorehubapi::Changes only and stored as part of a digest. The case named after the field drives User::propose_change itself";

const PATH: &str = "review::proposing::checked_files refuses more than MAX_CHANGED_FILES files, an empty path and one over MAX_CHANGED_PATH_BYTES before the caller's rights are asked; the path is passed to lorehubapi::Changes only and stored as part of a digest. The case named after the field drives User::propose_change itself, and the file count case the most files and one more";

const TOKEN: &str = "review::merging::check_token refuses an empty token and one over MAX_MERGE_TOKEN_BYTES before the caller's rights are asked; the token is passed to lorehubapi::Changes only, never bound, logged or echoed. The case named after the field drives User::propose_change itself";

const CONTENT: &str = "The gateway's 1 MiB body bounds it and review::proposing::checked_files refuses what is no base64 with Invalid. Contents of one change together over MAX_CHANGED_BYTES are answered as the refusal too_large before the caller's rights are asked, not as Invalid; review's test who_may_not_change_files_and_what_is_no_change drives it. It is passed to lorehubapi::Changes only and stored as part of a digest";

const ACTION: &str =
    "a unit enum of reviewapi (add, replace, delete): any other value fails to decode before review runs";

/// `(case, wire field, the probe's name of it, cap, exact, basis)`.
type Field = (
    &'static str,
    &'static [(&'static str, &'static str)],
    &'static str,
    usize,
    bool,
    &'static str,
);

const FIELDS: [Field; 11] = [
    (
        "review propose change repository",
        &[(OP, "change.repository")],
        "repository",
        reviewapi::LORE_ID_LEN,
        true,
        ID,
    ),
    (
        "review propose change branch",
        &[(OP, "change.branch")],
        "branch",
        reviewapi::LORE_ID_LEN,
        true,
        ID,
    ),
    (
        "review propose change parent",
        &[(OP, "change.parent")],
        "parent",
        reviewapi::LORE_ID_LEN,
        true,
        ID,
    ),
    (
        "review propose change target branch",
        &[(OP, "change.target_branch")],
        "target_branch",
        reviewapi::LORE_ID_LEN,
        true,
        ID,
    ),
    (
        "review propose change start",
        &[(OP, "change.start")],
        "start",
        reviewapi::REVISION_LEN,
        true,
        START,
    ),
    (
        "review propose change name",
        &[(OP, "change.name")],
        "name",
        reviewapi::MAX_CHANGE_BRANCH_NAME_BYTES,
        false,
        TEXT,
    ),
    (
        "review propose change title",
        &[(OP, "change.title")],
        "title",
        reviewapi::MAX_TITLE_BYTES,
        false,
        TEXT,
    ),
    (
        "review propose change description",
        &[(OP, "change.description")],
        "description",
        reviewapi::MAX_DESCRIPTION_BYTES,
        false,
        TEXT,
    ),
    (
        "review propose change message",
        &[(OP, "change.message")],
        "message",
        reviewapi::MAX_CHANGE_MESSAGE_BYTES,
        false,
        MESSAGE,
    ),
    (
        "review propose change path",
        &[(OP, "change.files.path")],
        "path",
        reviewapi::MAX_CHANGED_PATH_BYTES,
        false,
        PATH,
    ),
    (
        "review propose change token",
        &[(OP, "token")],
        "token",
        reviewapi::MAX_MERGE_TOKEN_BYTES,
        false,
        TOKEN,
    ),
];

/// Proves no field of its own.
const COUNT: Field = (
    "review propose change file count",
    &[],
    "files",
    reviewapi::MAX_CHANGED_FILES,
    false,
    PATH,
);

pub(crate) fn input_policies() -> Vec<(InputKey, InputPolicy)> {
    let key = |field: &str| InputKey {
        wire_method: OP.to_owned(),
        wire_field_name: field.to_owned(),
        exposure: Exposure::External,
    };
    let checked = FIELDS.iter().map(|(_, proves, _, cap, _, basis)| {
        let policy = InputPolicy::Validated { cap: *cap, basis };
        (key(proves[0].1), policy)
    });
    let opaque = [("change.files.action", ACTION), ("change.files.content", CONTENT)];
    let opaque = opaque.map(|(field, rationale)| (key(field), InputPolicy::Opaque { rationale }));
    checked.chain(opaque).collect()
}

/// The cap cases proving the `Validated` rows of [`input_policies`].
pub(crate) fn cap_cases() -> Vec<CapCase> {
    let cases = FIELDS.into_iter().chain([COUNT]);
    let cases = cases.map(|(name, proves, field, cap, exact, _)| CapCase {
        name,
        cap,
        exact,
        writer: None,
        credential: None,
        proves,
        probe: Arc::new(move |len| review::conformance::conformance_propose_change_rejected(field, len)),
    });
    cases.collect()
}
