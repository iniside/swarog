use super::*;

#[test]
fn milestone_and_pair_constants_are_pinned() {
    assert_eq!((LINK_MILESTONE, OBJECT_MILESTONE), ("milestone", "milestone"));
    assert_eq!(MILESTONE_STATES, ["open", "closed"]);
    assert_eq!(
        (
            MAX_MILESTONE_TITLE_BYTES,
            MAX_MILESTONE_DESCRIPTION_BYTES,
            MAX_MILESTONES_PER_PROJECT
        ),
        (255, 4096, 200)
    );
    assert_eq!(MILESTONE_CLEARABLE, ["description", "due_date", "roadmap"]);
    assert_eq!((MILESTONE_TOP_ITEMS, MILESTONE_ACTIVITY), (3, 10));
    assert_eq!(PAIR_STATES, ["pending", "dismissed", "later", "merged"]);
    assert_eq!(RESOLVE_ACTIONS, ["dismiss", "later"]);
    assert!(SUMMARY_FIELDS.contains(&"milestone"));
    assert!(!DEFAULT_SUMMARY_FIELDS.contains(&"milestone"));
}

/// The pair `link` checks against (`modules/tracker/src/links.rs` `check_link`): an item's milestone link is
/// an item-start pair, so it is in `LINK_PAIRS`, and no document pair shares its kind.
#[test]
fn the_milestone_pair_is_a_link_pair_with_a_declared_kind_and_end() {
    assert!(LINK_KINDS.contains(&LINK_MILESTONE));
    assert!(OBJECT_KINDS.contains(&OBJECT_MILESTONE));
    assert!(LINK_PAIRS.contains(&(LINK_MILESTONE, OBJECT_MILESTONE)));
    assert!(DOC_LINK_PAIRS.iter().all(|(_, kind, _)| *kind != LINK_MILESTONE));
}

pub(crate) fn milestone() -> Milestone {
    Milestone {
        id: "00000000-0000-0000-0000-000000000001".into(),
        project: "00000000-0000-0000-0000-000000000002".into(),
        title: "Ashfall Alpha".into(),
        description: "First playable".into(),
        due_date: "2027-03-01".into(),
        state: MILESTONE_OPEN.into(),
        roadmap: Some(RoadmapRef {
            id: "00000000-0000-0000-0000-000000000003".into(),
            name: "Ashfall 1.0".into(),
        }),
        version: 3,
        created_by: "lukas".into(),
        created_at: "2026-12-18T10:00:00Z".into(),
        updated_at: "2026-12-18T11:00:00Z".into(),
    }
}

fn round_trip<T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug>(value: &T) {
    let json = serde_json::to_string(value).unwrap();
    assert_eq!(&serde_json::from_str::<T>(&json).unwrap(), value, "{json}");
}

#[test]
fn milestone_types_round_trip() {
    let row = MilestoneRow {
        milestone: milestone(),
        done: 2,
        total: 5,
        not_done: vec![StateCount {
            state: STATE_OPEN.into(),
            count: 3,
        }],
        top: vec![MilestoneItem {
            key: "SWG-7".into(),
            title: "Spawn points".into(),
            state: STATE_OPEN.into(),
            priority: "now".into(),
        }],
    };
    round_trip(&Milestones {
        milestones: vec![row.clone()],
        unassigned_open: 4,
    });
    let mut changes = std::collections::BTreeMap::new();
    changes.insert(
        "milestone".to_string(),
        vec![serde_json::Value::Null, "Ashfall Alpha".into()],
    );
    round_trip(&MilestoneDetail {
        row,
        plans: vec![MilestonePlan {
            slug: "ashfall".into(),
            title: "Ashfall".into(),
            status: "in progress".into(),
            done_steps: 1,
            total_steps: 4,
            addressed: vec!["SWG-7".into()],
        }],
        activity: vec![MilestoneActivity {
            item: "SWG-7".into(),
            actor: "agent-7".into(),
            on_behalf_of: "lukas".into(),
            model: "claude-opus-5-5".into(),
            at: "2026-12-18T12:00:00Z".into(),
            changes,
        }],
    });
}

#[test]
fn duplicate_pair_types_round_trip() {
    let summary = |key: &str| ItemSummary {
        key: key.into(),
        title: Some("Spawn points".into()),
        ..ItemSummary::default()
    };
    let pair = DuplicatePair {
        id: "00000000-0000-0000-0000-000000000003".into(),
        project: "00000000-0000-0000-0000-000000000002".into(),
        lower: summary("SWG-7"),
        higher: summary("SWG-9"),
        similarity: 0.75,
        state: PAIR_PENDING.into(),
        resolved_by: String::new(),
        found_at: "2026-12-18T12:00:00Z".into(),
    };
    round_trip(&DuplicatePairs {
        pairs: vec![pair],
        last_scan: "2026-12-18T12:00:00Z".into(),
        next_scan: "2026-12-25T12:00:00Z".into(),
        next: String::new(),
    });
}

/// An item on no milestone leaves the field out, and an answer of a tracker without milestones still reads.
#[test]
fn an_item_shows_its_milestone_only_when_it_has_one() {
    let item = Item {
        id: "00000000-0000-0000-0000-000000000004".into(),
        key: "SWG-7".into(),
        project: "00000000-0000-0000-0000-000000000002".into(),
        title: "Spawn points".into(),
        body: String::new(),
        item_type: "feature".into(),
        priority: String::new(),
        flags: vec![],
        area: String::new(),
        state: STATE_OPEN.into(),
        decision_subject: String::new(),
        owner: "lukas".into(),
        delegate: String::new(),
        version: 1,
        created_by: "lukas".into(),
        on_behalf_of: String::new(),
        model: String::new(),
        created_at: "2026-12-18T10:00:00Z".into(),
        updated_at: "2026-12-18T10:00:00Z".into(),
        claimed_by: String::new(),
        claimed_for: String::new(),
        claim_model: String::new(),
        claim_expires_at: String::new(),
        milestone: None,
    };
    let json = serde_json::to_value(&item).unwrap();
    assert!(json.get("milestone").is_none(), "{json}");
    assert_eq!(serde_json::from_value::<Item>(json).unwrap(), item);
    let on = Item {
        milestone: Some(ItemMilestone {
            id: milestone().id,
            title: milestone().title,
        }),
        ..item
    };
    round_trip(&on);
    round_trip(&Merged {
        merged: on.clone(),
        into: on,
        moved_links: 2,
        moved_comments: 1,
    });
    let summary = ItemSummary {
        key: "SWG-7".into(),
        milestone: Some(ItemMilestone::default()),
        ..ItemSummary::default()
    };
    assert_eq!(
        serde_json::to_value(&summary).unwrap(),
        serde_json::json!({"key": "SWG-7", "milestone": {"id": "", "title": ""}})
    );
}

/// A client that predates the argument sends no `milestone` key: the create reads it as none.
#[test]
fn a_create_takes_a_missing_milestone_as_none() {
    let without: items_rpc::CreateItemRequest =
        serde_json::from_value(serde_json::json!({"project": "SWG", "title": "t", "item_type": "bug"})).unwrap();
    assert_eq!(without.milestone, None);
    let with: items_rpc::CreateItemRequest = serde_json::from_value(serde_json::json!({
        "project": "SWG",
        "title": "t",
        "item_type": "bug",
        "milestone": "00000000-0000-0000-0000-000000000001"
    }))
    .unwrap();
    assert_eq!(with.milestone.as_deref(), Some("00000000-0000-0000-0000-000000000001"));
}

/// The id arguments the contract checks as a canonical lowercase uuid before any I/O travel under these wire
/// names, so a rename of one is a contract change this test names.
#[test]
fn the_uuid_checked_ids_are_wire_arguments_of_their_ops() {
    let expected = [
        ("tracker.getMilestone", "milestone"),
        ("tracker.publicMilestone", "milestone"),
        ("tracker.editMilestone", "milestone"),
        ("tracker.setMilestoneState", "milestone"),
        ("tracker.deleteMilestone", "milestone"),
        ("tracker.setItemMilestone", "milestone"),
        ("tracker.createItem", "milestone"),
        ("tracker.resolvePair", "pair"),
    ];
    let ops: Vec<_> = user_rpc::describe()
        .ops
        .into_iter()
        .chain(items_rpc::describe().ops)
        .collect();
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

/// The milestone ops sit on `User` and the item's milestone, pair and merge ops on `Items` (D11): reads are
/// retry-safe, writes are not, and only the public twins skip the user token.
#[test]
fn milestone_and_pair_ops_are_described_on_the_existing_traits() {
    let user = [
        (
            "tracker.listMilestones",
            "/tracker/projects/{id}/milestones/list",
            true,
            true,
        ),
        (
            "tracker.publicMilestones",
            "/tracker/public/projects/{id}/milestones/list",
            false,
            true,
        ),
        (
            "tracker.getMilestone",
            "/tracker/projects/{id}/milestones/get",
            true,
            true,
        ),
        (
            "tracker.publicMilestone",
            "/tracker/public/projects/{id}/milestones/get",
            false,
            true,
        ),
        (
            "tracker.createMilestone",
            "/tracker/projects/{id}/milestones",
            true,
            false,
        ),
        (
            "tracker.editMilestone",
            "/tracker/projects/{id}/milestones/edit",
            true,
            false,
        ),
        (
            "tracker.setMilestoneState",
            "/tracker/projects/{id}/milestones/state",
            true,
            false,
        ),
        (
            "tracker.deleteMilestone",
            "/tracker/projects/{id}/milestones/delete",
            true,
            false,
        ),
    ];
    let items = [
        (
            "tracker.setItemMilestone",
            "/tracker/items/{key}/milestone",
            true,
            false,
        ),
        (
            "tracker.duplicatePairs",
            "/tracker/projects/{id}/duplicates/list",
            true,
            true,
        ),
        (
            "tracker.resolvePair",
            "/tracker/projects/{id}/duplicates/resolve",
            true,
            false,
        ),
        ("tracker.mergeItems", "/tracker/items/{key}/merge", true, false),
    ];
    for (ops, expected) in [
        (user_rpc::describe().ops, &user[..]),
        (items_rpc::describe().ops, &items[..]),
    ] {
        for (method, path, signed_in, read) in expected {
            let op = ops
                .iter()
                .find(|o| o.method == *method)
                .unwrap_or_else(|| panic!("{method} described"));
            assert_eq!((op.verb.as_str(), op.path.as_str()), ("POST", *path), "{method}");
            let auth = if *signed_in {
                opsapi::AuthReq::User
            } else {
                opsapi::AuthReq::None
            };
            assert_eq!(op.auth, auth, "{method}");
            let retry = if *read {
                opsapi::RetryMode::OnceAfterReconnect
            } else {
                opsapi::RetryMode::Never
            };
            assert_eq!(op.retry_mode, retry, "{method}");
        }
    }
}
