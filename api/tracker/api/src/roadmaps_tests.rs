use super::*;

#[test]
fn roadmap_constants_are_pinned() {
    assert_eq!(ROADMAP_STATES, ["open", "archived"]);
    assert_eq!(
        (
            MAX_ROADMAP_NAME_BYTES,
            MAX_ROADMAP_DESCRIPTION_BYTES,
            MAX_ROADMAPS_PER_PROJECT
        ),
        (255, 4096, 50)
    );
    assert_eq!(ROADMAP_CLEARABLE, ["description"]);
    assert!(MILESTONE_CLEARABLE.contains(&"roadmap"));
}

fn round_trip<T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug>(value: &T) {
    let json = serde_json::to_string(value).unwrap();
    assert_eq!(&serde_json::from_str::<T>(&json).unwrap(), value, "{json}");
}

fn milestone_row(roadmap: Option<RoadmapRef>) -> MilestoneRow {
    MilestoneRow {
        milestone: Milestone {
            roadmap,
            ..crate::milestones_tests::milestone()
        },
        done: 2,
        total: 5,
        not_done: Vec::new(),
        top: Vec::new(),
    }
}

#[test]
fn roadmap_types_round_trip() {
    let roadmap = Roadmap {
        id: "00000000-0000-0000-0000-000000000003".into(),
        project: "00000000-0000-0000-0000-000000000002".into(),
        name: "Ashfall 1.0".into(),
        description: "Everything that ships in 1.0".into(),
        state: ROADMAP_OPEN.into(),
        version: 2,
        created_by: "lukas".into(),
        created_at: "2026-12-21T10:00:00Z".into(),
        updated_at: "2026-12-21T11:00:00Z".into(),
    };
    let on = RoadmapRef {
        id: roadmap.id.clone(),
        name: roadmap.name.clone(),
    };
    let row = RoadmapRow {
        roadmap: roadmap.clone(),
        open: 2,
        closed: 1,
        done: 24,
        total: 36,
        next_due: Some(RoadmapDue {
            id: "00000000-0000-0000-0000-000000000001".into(),
            title: "Ashfall Alpha".into(),
            due_date: "2027-01-31".into(),
        }),
    };
    let empty = RoadmapRow {
        roadmap: Roadmap {
            state: ROADMAP_ARCHIVED.into(),
            ..roadmap
        },
        open: 0,
        closed: 0,
        done: 0,
        total: 0,
        next_due: None,
    };
    round_trip(&Roadmaps {
        roadmaps: vec![row.clone(), empty],
        no_roadmap: vec![milestone_row(None)],
        unassigned_open: 4,
    });
    round_trip(&RoadmapDetail {
        row,
        milestones: vec![milestone_row(Some(on))],
    });
}

/// A milestone on no roadmap carries `roadmap: null`, and one on a roadmap names it by id and name.
#[test]
fn a_milestone_names_its_roadmap_or_null() {
    let off = serde_json::to_value(milestone_row(None).milestone).unwrap();
    assert_eq!(off["roadmap"], serde_json::Value::Null);
    let on = serde_json::to_value(crate::milestones_tests::milestone()).unwrap();
    assert_eq!(
        on["roadmap"],
        serde_json::json!({"id": "00000000-0000-0000-0000-000000000003", "name": "Ashfall 1.0"})
    );
}

/// A client that predates roadmaps sends no `roadmap` key: the milestone writes read it as None (no roadmap,
/// unchanged), not as a malformed request.
#[test]
fn the_milestone_writes_take_a_missing_roadmap_as_none() {
    let create: user_rpc::CreateMilestoneRequest =
        serde_json::from_value(serde_json::json!({"project": "SWG", "title": "Alpha"})).unwrap();
    assert_eq!(create.roadmap, None);
    let edit: user_rpc::EditMilestoneRequest = serde_json::from_value(serde_json::json!({
        "project": "SWG",
        "milestone": "00000000-0000-0000-0000-000000000001",
        "expected_version": 1,
        "title": "Beta"
    }))
    .unwrap();
    assert_eq!(edit.roadmap, None);
    let set: user_rpc::EditMilestoneRequest = serde_json::from_value(serde_json::json!({
        "project": "SWG",
        "milestone": "00000000-0000-0000-0000-000000000001",
        "expected_version": 1,
        "roadmap": "00000000-0000-0000-0000-000000000003"
    }))
    .unwrap();
    assert_eq!(set.roadmap.as_deref(), Some("00000000-0000-0000-0000-000000000003"));
}

/// The id arguments the contract checks as a canonical lowercase uuid before any I/O travel under these wire
/// names, so a rename of one is a contract change this test names.
#[test]
fn the_uuid_checked_roadmap_ids_are_wire_arguments_of_their_ops() {
    let expected = [
        ("tracker.getRoadmap", "roadmap"),
        ("tracker.publicRoadmap", "roadmap"),
        ("tracker.editRoadmap", "roadmap"),
        ("tracker.setRoadmapState", "roadmap"),
        ("tracker.deleteRoadmap", "roadmap"),
        ("tracker.createMilestone", "roadmap"),
        ("tracker.editMilestone", "roadmap"),
    ];
    let ops = user_rpc::describe().ops;
    for (method, arg) in expected {
        let op = ops
            .iter()
            .find(|o| o.method == method)
            .unwrap_or_else(|| panic!("{method} described"));
        let args = serde_json::to_value(&op.args).unwrap();
        assert!(
            args.as_array()
                .unwrap()
                .iter()
                .any(|a| a.as_object().unwrap().values().any(|v| v == arg)),
            "{method} takes {arg}: {args}"
        );
    }
}

/// The roadmap ops sit on `User` beside the milestone ops: reads are retry-safe, writes are not, and only the
/// public twins skip the user token.
#[test]
fn roadmap_ops_are_described_on_user() {
    let expected = [
        (
            "tracker.listRoadmaps",
            "/tracker/projects/{id}/roadmaps/list",
            true,
            true,
        ),
        (
            "tracker.publicRoadmaps",
            "/tracker/public/projects/{id}/roadmaps/list",
            false,
            true,
        ),
        ("tracker.getRoadmap", "/tracker/projects/{id}/roadmaps/get", true, true),
        (
            "tracker.publicRoadmap",
            "/tracker/public/projects/{id}/roadmaps/get",
            false,
            true,
        ),
        ("tracker.createRoadmap", "/tracker/projects/{id}/roadmaps", true, false),
        (
            "tracker.editRoadmap",
            "/tracker/projects/{id}/roadmaps/edit",
            true,
            false,
        ),
        (
            "tracker.setRoadmapState",
            "/tracker/projects/{id}/roadmaps/state",
            true,
            false,
        ),
        (
            "tracker.deleteRoadmap",
            "/tracker/projects/{id}/roadmaps/delete",
            true,
            false,
        ),
    ];
    let ops = user_rpc::describe().ops;
    for (method, path, signed_in, read) in expected {
        let op = ops
            .iter()
            .find(|o| o.method == method)
            .unwrap_or_else(|| panic!("{method} described"));
        assert_eq!((op.verb.as_str(), op.path.as_str()), ("POST", path), "{method}");
        let auth = if signed_in {
            opsapi::AuthReq::User
        } else {
            opsapi::AuthReq::None
        };
        assert_eq!(op.auth, auth, "{method}");
        let retry = if read {
            opsapi::RetryMode::OnceAfterReconnect
        } else {
            opsapi::RetryMode::Never
        };
        assert_eq!(op.retry_mode, retry, "{method}");
    }
}
