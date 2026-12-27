//! The rows of `lorehubapi::Changes::build_suggestion` in the input policy and cap cases, as `policy_lorehub_changes.rs`.

use std::sync::Arc;

use lorehub::conformance::{
    ID_HEX_BYTES, MAX_CHANGE_PATH_BYTES, MAX_MERGE_MESSAGE_BYTES, MAX_REPOSITORY_TOKEN_BYTES, MAX_USER_ID_BYTES,
    REVISION_HEX_BYTES,
};

use crate::input_inventory::{Exposure, InputKey};
use crate::model::{CapCase, InputPolicy};

const BASIS: &str = "lorehub checks it before accounts or loreserver is asked and binds it to no statement. The \"lorehub build suggestion\" case of the field drives the op itself, every other field valid: at the cap it passes its checks, over it Invalid; an id or a revision has exactly that length";

const LINES: &str = "The edge's frame bounds it and lorehub refuses a line with a line end or a NUL with Invalid. A file over lorehubapi::MAX_CHANGE_BYTES once the lines are in it is answered as the refusal too_large and nothing is built; the text goes into the file only, never into a statement";

type Proves = &'static [(&'static str, &'static str)];

/// The case, the op and field it proves, the name the probe knows the field by, the cap and whether it is exact.
const FIELDS: [(&str, Proves, &str, usize, bool); 8] = [
    (
        "lorehub build suggestion repository",
        &[("lorehub.buildSuggestion", "suggestion.repository")],
        "repository",
        ID_HEX_BYTES,
        true,
    ),
    (
        "lorehub build suggestion person",
        &[("lorehub.buildSuggestion", "suggestion.person")],
        "person",
        MAX_USER_ID_BYTES,
        false,
    ),
    (
        "lorehub build suggestion token",
        &[("lorehub.buildSuggestion", "suggestion.token")],
        "token",
        MAX_REPOSITORY_TOKEN_BYTES,
        false,
    ),
    (
        "lorehub build suggestion branch",
        &[("lorehub.buildSuggestion", "suggestion.branch")],
        "branch",
        ID_HEX_BYTES,
        true,
    ),
    (
        "lorehub build suggestion head",
        &[("lorehub.buildSuggestion", "suggestion.head")],
        "head",
        REVISION_HEX_BYTES,
        true,
    ),
    (
        "lorehub build suggestion path",
        &[("lorehub.buildSuggestion", "suggestion.path")],
        "path",
        MAX_CHANGE_PATH_BYTES,
        false,
    ),
    (
        "lorehub build suggestion seen",
        &[("lorehub.buildSuggestion", "suggestion.seen")],
        "seen",
        REVISION_HEX_BYTES,
        true,
    ),
    (
        "lorehub build suggestion message",
        &[("lorehub.buildSuggestion", "suggestion.message")],
        "message",
        MAX_MERGE_MESSAGE_BYTES,
        false,
    ),
];

pub(crate) fn input_policies() -> Vec<(InputKey, InputPolicy)> {
    let key = |name: &str| InputKey {
        wire_method: "lorehub.buildSuggestion".to_owned(),
        wire_field_name: name.to_owned(),
        exposure: Exposure::Wire,
    };
    let mut rows: Vec<_> = FIELDS
        .iter()
        .map(|(_, proves, _, cap, _)| {
            (
                key(proves[0].1),
                InputPolicy::Validated {
                    cap: *cap,
                    basis: BASIS,
                },
            )
        })
        .collect();
    rows.push((key("suggestion.lines"), InputPolicy::Opaque { rationale: LINES }));
    rows
}

pub(crate) fn cap_cases() -> Vec<CapCase> {
    FIELDS
        .map(|(name, proves, field, cap, exact)| CapCase {
            name,
            cap,
            exact,
            writer: None,
            credential: None,
            proves,
            probe: Arc::new(move |len| lorehub::conformance::conformance_build_suggestion_rejected(field, len)),
        })
        .into()
}
