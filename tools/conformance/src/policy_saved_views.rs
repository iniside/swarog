//! Tracker saved view rows of the input policy and cap cases (split from `policy.rs`, which only takes rows).

use std::sync::Arc;

use crate::input_inventory::{Exposure, InputKey};
use crate::model::{CapCase, InputPolicy};

/// The input policy of every input of the tracker saved view ops.
pub(crate) fn input_policies() -> Vec<(InputKey, InputPolicy)> {
    use Exposure::External;
    use InputPolicy::{Opaque, Validated};

    let key = |method: &str, field: &str, exposure| InputKey {
        wire_method: method.to_owned(),
        wire_field_name: field.to_owned(),
        exposure,
    };
    vec![
        (key("tracker.listViews", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement or authz call, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.publicViews", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement or authz call, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.createView", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement or authz call, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.createView", "name", External), Validated { cap: trackerapi::MAX_VIEW_NAME_BYTES, basis: "tracker validates the name (1 to MAX_VIEW_NAME_BYTES bytes, no control character, in tracker::saved_views::checked) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker create view name\" CapCase drives User::create_view itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.createView", "query", External), Validated { cap: trackerapi::MAX_QUERY_BYTES, basis: "tracker parses the query as listItems does (at most MAX_QUERY_BYTES and MAX_QUERY_TOKENS tokens, unknown fields and states Invalid, tracker::query::parse, through tracker::saved_views::checked) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker create view query\" CapCase drives User::create_view itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.createView", "columns", External), Validated { cap: trackerapi::MAX_VIEW_COLUMNS, basis: "tracker validates the columns (at most MAX_VIEW_COLUMNS, each one of trackerapi::SUMMARY_FIELDS or key, in tracker::saved_views::columns_of) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker create view columns\" CapCase drives User::create_view itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.editView", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement or authz call, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.editView", "view", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling: tracker::saved_views::check_target answers Invalid for anything else before any statement or authz call, and the value is only ever a bound parameter, never interpolated or echoed (the view id)" }),
        (key("tracker.editView", "name", External), Validated { cap: trackerapi::MAX_VIEW_NAME_BYTES, basis: "tracker validates the name (1 to MAX_VIEW_NAME_BYTES bytes, no control character, in tracker::saved_views::checked) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker edit view name\" CapCase drives User::edit_view itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.editView", "query", External), Validated { cap: trackerapi::MAX_QUERY_BYTES, basis: "tracker parses the query as listItems does (at most MAX_QUERY_BYTES and MAX_QUERY_TOKENS tokens, unknown fields and states Invalid, tracker::query::parse, through tracker::saved_views::checked) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker edit view query\" CapCase drives User::edit_view itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.editView", "columns", External), Validated { cap: trackerapi::MAX_VIEW_COLUMNS, basis: "tracker validates the columns (at most MAX_VIEW_COLUMNS, each one of trackerapi::SUMMARY_FIELDS or key, in tracker::saved_views::columns_of) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker edit view columns\" CapCase drives User::edit_view itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.deleteView", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement or authz call, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.deleteView", "view", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling: tracker::saved_views::check_target answers Invalid for anything else before any statement or authz call, and the value is only ever a bound parameter, never interpolated or echoed (the view id)" }),
        (key("tracker.shareView", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement or authz call, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.shareView", "view", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling: tracker::saved_views::check_target answers Invalid for anything else before any statement or authz call, and the value is only ever a bound parameter, never interpolated or echoed (the view id)" }),
    ]
}

/// The cap cases proving the `Validated` rows of [`input_policies`].
pub(crate) fn cap_cases() -> Vec<CapCase> {
    vec![
        CapCase {
            name: "tracker create view name",
            cap: trackerapi::MAX_VIEW_NAME_BYTES,
            exact: false,
            writer: None,
            credential: None,
            proves: &[("tracker.createView", "name")],
            probe: Arc::new(tracker::conformance::conformance_create_view_name_rejected),
        },
        CapCase {
            name: "tracker create view query",
            cap: trackerapi::MAX_QUERY_BYTES,
            exact: false,
            writer: None,
            credential: None,
            proves: &[("tracker.createView", "query")],
            probe: Arc::new(tracker::conformance::conformance_create_view_query_rejected),
        },
        CapCase {
            name: "tracker create view columns",
            cap: trackerapi::MAX_VIEW_COLUMNS,
            exact: false,
            writer: None,
            credential: None,
            proves: &[("tracker.createView", "columns")],
            probe: Arc::new(tracker::conformance::conformance_create_view_columns_rejected),
        },
        CapCase {
            name: "tracker edit view name",
            cap: trackerapi::MAX_VIEW_NAME_BYTES,
            exact: false,
            writer: None,
            credential: None,
            proves: &[("tracker.editView", "name")],
            probe: Arc::new(tracker::conformance::conformance_edit_view_name_rejected),
        },
        CapCase {
            name: "tracker edit view query",
            cap: trackerapi::MAX_QUERY_BYTES,
            exact: false,
            writer: None,
            credential: None,
            proves: &[("tracker.editView", "query")],
            probe: Arc::new(tracker::conformance::conformance_edit_view_query_rejected),
        },
        CapCase {
            name: "tracker edit view columns",
            cap: trackerapi::MAX_VIEW_COLUMNS,
            exact: false,
            writer: None,
            credential: None,
            proves: &[("tracker.editView", "columns")],
            probe: Arc::new(tracker::conformance::conformance_edit_view_columns_rejected),
        },
    ]
}
