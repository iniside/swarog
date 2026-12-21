//! Tracker roadmap rows of the input policy and cap cases (split from `policy.rs`, which only takes rows).

use std::sync::Arc;

use crate::input_inventory::{Exposure, InputKey};
use crate::model::{CapCase, InputPolicy};

/// The input policy of every input of the tracker roadmap ops and of the `roadmap` input of the milestone ops.
pub(crate) fn input_policies() -> Vec<(InputKey, InputPolicy)> {
    use Exposure::External;
    use InputPolicy::{Opaque, Validated};

    let key = |method: &str, field: &str, exposure| InputKey {
        wire_method: method.to_owned(),
        wire_field_name: field.to_owned(),
        exposure,
    };
    vec![
        (key("tracker.createRoadmap", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement or authz call, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.createRoadmap", "name", External), Validated { cap: trackerapi::MAX_ROADMAP_NAME_BYTES, basis: "tracker validates the name (at most MAX_ROADMAP_NAME_BYTES; empty only where it means unchanged, in tracker::roadmaps::check_fields) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker create roadmap name\" CapCase drives User::create_roadmap itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.createRoadmap", "description", External), Validated { cap: trackerapi::MAX_ROADMAP_DESCRIPTION_BYTES, basis: "tracker validates the description (at most MAX_ROADMAP_DESCRIPTION_BYTES, in tracker::roadmaps::check_fields) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker create roadmap description\" CapCase drives User::create_roadmap itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.createRoadmap", "on_behalf_of", External), Validated { cap: trackerapi::MAX_HANDLE_BYTES, basis: "tracker validates the on_behalf_of handle (at most MAX_HANDLE_BYTES, in tracker::milestones::check_writer, which the roadmap ops share) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker create roadmap on behalf of\" CapCase drives User::create_roadmap itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.createRoadmap", "model", External), Validated { cap: trackerapi::MAX_MODEL_BYTES, basis: "tracker validates the model (at most MAX_MODEL_BYTES, in tracker::milestones::check_writer, which the roadmap ops share) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker create roadmap model\" CapCase drives User::create_roadmap itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.editRoadmap", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement or authz call, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.editRoadmap", "roadmap", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling: tracker::roadmaps::check_roadmap answers Invalid for anything else before any statement or authz call, and the value is only ever a bound parameter, never interpolated or echoed (the roadmap id)" }),
        (key("tracker.editRoadmap", "name", External), Validated { cap: trackerapi::MAX_ROADMAP_NAME_BYTES, basis: "tracker validates the name (at most MAX_ROADMAP_NAME_BYTES; empty only where it means unchanged, in tracker::roadmaps::check_edit) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker edit roadmap name\" CapCase drives User::edit_roadmap itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.editRoadmap", "description", External), Validated { cap: trackerapi::MAX_ROADMAP_DESCRIPTION_BYTES, basis: "tracker validates the description (at most MAX_ROADMAP_DESCRIPTION_BYTES, in tracker::roadmaps::check_edit) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker edit roadmap description\" CapCase drives User::edit_roadmap itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.editRoadmap", "clear", External), Opaque { rationale: "a closed set of field names, not free text: tracker::roadmaps::check_edit answers Invalid for a name not in trackerapi::ROADMAP_CLEARABLE, a repeated name or a name also given, before any statement or authz call; the names are compared as bound parameters and never stored or echoed" }),
        (key("tracker.editRoadmap", "on_behalf_of", External), Validated { cap: trackerapi::MAX_HANDLE_BYTES, basis: "tracker validates the on_behalf_of handle (at most MAX_HANDLE_BYTES, in tracker::milestones::check_writer, which the roadmap ops share) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker edit roadmap on behalf of\" CapCase drives User::edit_roadmap itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.editRoadmap", "model", External), Validated { cap: trackerapi::MAX_MODEL_BYTES, basis: "tracker validates the model (at most MAX_MODEL_BYTES, in tracker::milestones::check_writer, which the roadmap ops share) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker edit roadmap model\" CapCase drives User::edit_roadmap itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.setRoadmapState", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement or authz call, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.setRoadmapState", "roadmap", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling: tracker::roadmaps::check_roadmap answers Invalid for anything else before any statement or authz call, and the value is only ever a bound parameter, never interpolated or echoed (the roadmap id)" }),
        (key("tracker.setRoadmapState", "state", External), Opaque { rationale: "a closed vocabulary, not free text: tracker::roadmaps::roadmap_set_state answers Invalid naming trackerapi::ROADMAP_STATES for anything else before any statement or authz call; the stored value is one of those states" }),
        (key("tracker.setRoadmapState", "on_behalf_of", External), Validated { cap: trackerapi::MAX_HANDLE_BYTES, basis: "tracker validates the on_behalf_of handle (at most MAX_HANDLE_BYTES, in tracker::milestones::check_writer, which the roadmap ops share) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker set roadmap state on behalf of\" CapCase drives User::set_roadmap_state itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.setRoadmapState", "model", External), Validated { cap: trackerapi::MAX_MODEL_BYTES, basis: "tracker validates the model (at most MAX_MODEL_BYTES, in tracker::milestones::check_writer, which the roadmap ops share) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker set roadmap state model\" CapCase drives User::set_roadmap_state itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.deleteRoadmap", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement or authz call, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.deleteRoadmap", "roadmap", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling: tracker::roadmaps::check_roadmap answers Invalid for anything else before any statement or authz call, and the value is only ever a bound parameter, never interpolated or echoed (the roadmap id)" }),
        (key("tracker.deleteRoadmap", "on_behalf_of", External), Validated { cap: trackerapi::MAX_HANDLE_BYTES, basis: "tracker validates the on_behalf_of handle (at most MAX_HANDLE_BYTES, in tracker::milestones::check_writer, which the roadmap ops share) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker delete roadmap on behalf of\" CapCase drives User::delete_roadmap itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.deleteRoadmap", "model", External), Validated { cap: trackerapi::MAX_MODEL_BYTES, basis: "tracker validates the model (at most MAX_MODEL_BYTES, in tracker::milestones::check_writer, which the roadmap ops share) before its first pool, authz or directory call and answers Invalid over the cap; the \"tracker delete roadmap model\" CapCase drives User::delete_roadmap itself against capabilities that are all unreachable, so at the cap the op passes its guard and answers NotFound, and over it Invalid" }),
        (key("tracker.getRoadmap", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement or authz call, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.getRoadmap", "roadmap", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling: tracker::roadmaps::check_roadmap answers Invalid for anything else before any statement or authz call, and the value is only ever a bound parameter, never interpolated or echoed (the roadmap id)" }),
        (key("tracker.publicRoadmap", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement or authz call, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.publicRoadmap", "roadmap", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling: tracker::roadmaps::check_roadmap answers Invalid for anything else before any statement or authz call, and the value is only ever a bound parameter, never interpolated or echoed (the roadmap id)" }),
        (key("tracker.listRoadmaps", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement or authz call, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.publicRoadmaps", "project", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or a project key: tracker::service::project_by_id_or_key answers NotFound for anything that is neither (trackerapi::check_key) before any statement or authz call, and reads the project by a bound parameter, so a malformed value is never persisted, interpolated or echoed" }),
        (key("tracker.createMilestone", "roadmap", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or absent: tracker::milestones::check_given_roadmap answers Invalid for anything else (tracker::roadmaps::check_roadmap) before any statement or authz call, and the value is only ever a bound parameter, never interpolated or echoed (the roadmap id); a roadmap the project lacks is NotFound, an archived one Invalid" }),
        (key("tracker.editMilestone", "roadmap", External), Opaque { rationale: "an opaque uuid in its canonical lowercase spelling, or absent: tracker::milestones::check_given_roadmap answers Invalid for anything else (tracker::roadmaps::check_roadmap) before any statement or authz call, and the value is only ever a bound parameter, never interpolated or echoed (the roadmap id); a roadmap the project lacks is NotFound, an archived one Invalid" }),
    ]
}

/// The cap cases proving the `Validated` rows of [`input_policies`].
pub(crate) fn cap_cases() -> Vec<CapCase> {
    vec![
        CapCase {
            name: "tracker create roadmap name",
            cap: trackerapi::MAX_ROADMAP_NAME_BYTES,
            exact: false,
            writer: None,
            credential: None,
            proves: &[("tracker.createRoadmap", "name")],
            probe: Arc::new(tracker::conformance::conformance_create_roadmap_name_rejected),
        },
        CapCase {
            name: "tracker create roadmap description",
            cap: trackerapi::MAX_ROADMAP_DESCRIPTION_BYTES,
            exact: false,
            writer: None,
            credential: None,
            proves: &[("tracker.createRoadmap", "description")],
            probe: Arc::new(tracker::conformance::conformance_create_roadmap_description_rejected),
        },
        CapCase {
            name: "tracker create roadmap on behalf of",
            cap: trackerapi::MAX_HANDLE_BYTES,
            exact: false,
            writer: None,
            credential: None,
            proves: &[("tracker.createRoadmap", "on_behalf_of")],
            probe: Arc::new(tracker::conformance::conformance_create_roadmap_on_behalf_of_rejected),
        },
        CapCase {
            name: "tracker create roadmap model",
            cap: trackerapi::MAX_MODEL_BYTES,
            exact: false,
            writer: None,
            credential: None,
            proves: &[("tracker.createRoadmap", "model")],
            probe: Arc::new(tracker::conformance::conformance_create_roadmap_model_rejected),
        },
        CapCase {
            name: "tracker edit roadmap name",
            cap: trackerapi::MAX_ROADMAP_NAME_BYTES,
            exact: false,
            writer: None,
            credential: None,
            proves: &[("tracker.editRoadmap", "name")],
            probe: Arc::new(tracker::conformance::conformance_edit_roadmap_name_rejected),
        },
        CapCase {
            name: "tracker edit roadmap description",
            cap: trackerapi::MAX_ROADMAP_DESCRIPTION_BYTES,
            exact: false,
            writer: None,
            credential: None,
            proves: &[("tracker.editRoadmap", "description")],
            probe: Arc::new(tracker::conformance::conformance_edit_roadmap_description_rejected),
        },
        CapCase {
            name: "tracker edit roadmap on behalf of",
            cap: trackerapi::MAX_HANDLE_BYTES,
            exact: false,
            writer: None,
            credential: None,
            proves: &[("tracker.editRoadmap", "on_behalf_of")],
            probe: Arc::new(tracker::conformance::conformance_edit_roadmap_on_behalf_of_rejected),
        },
        CapCase {
            name: "tracker edit roadmap model",
            cap: trackerapi::MAX_MODEL_BYTES,
            exact: false,
            writer: None,
            credential: None,
            proves: &[("tracker.editRoadmap", "model")],
            probe: Arc::new(tracker::conformance::conformance_edit_roadmap_model_rejected),
        },
        CapCase {
            name: "tracker set roadmap state on behalf of",
            cap: trackerapi::MAX_HANDLE_BYTES,
            exact: false,
            writer: None,
            credential: None,
            proves: &[("tracker.setRoadmapState", "on_behalf_of")],
            probe: Arc::new(tracker::conformance::conformance_set_roadmap_state_on_behalf_of_rejected),
        },
        CapCase {
            name: "tracker set roadmap state model",
            cap: trackerapi::MAX_MODEL_BYTES,
            exact: false,
            writer: None,
            credential: None,
            proves: &[("tracker.setRoadmapState", "model")],
            probe: Arc::new(tracker::conformance::conformance_set_roadmap_state_model_rejected),
        },
        CapCase {
            name: "tracker delete roadmap on behalf of",
            cap: trackerapi::MAX_HANDLE_BYTES,
            exact: false,
            writer: None,
            credential: None,
            proves: &[("tracker.deleteRoadmap", "on_behalf_of")],
            probe: Arc::new(tracker::conformance::conformance_delete_roadmap_on_behalf_of_rejected),
        },
        CapCase {
            name: "tracker delete roadmap model",
            cap: trackerapi::MAX_MODEL_BYTES,
            exact: false,
            writer: None,
            credential: None,
            proves: &[("tracker.deleteRoadmap", "model")],
            probe: Arc::new(tracker::conformance::conformance_delete_roadmap_model_rejected),
        },
    ]
}
