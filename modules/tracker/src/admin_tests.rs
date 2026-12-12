//! The vocabulary page's read side against the local Postgres.

use std::collections::BTreeMap;

use std::collections::HashMap;

use controlplane::{
    ActionPoint, CellKind, FieldKind, InvokeCall, InvokeOutcome, Layout, PanelBody, PanelQuery,
    PrepareCall, Primitive, Provider, Role, Then, Tone,
};
use opsapi::{Error, Status};
use pgpipe::tokio_postgres::types::Type;

use crate::admin::{
    action_id, answer, manifest, panel_of, row_item, vocabulary_body, Target, TrackerAdmin, Verb,
    FIELD_DESCRIPTION, FIELD_NAME, FIELD_NEW_NAME, FIELD_POSITION, FIELD_TARGET, FLAGS, MODULE,
    NO_TARGET, PAGE, PRIORITIES, TYPES,
};
use crate::test_support::{fixture, new_item, Fixture, ALICE};
use crate::vocabulary_store::{self, Kind, Outcome, ValueRow};

fn query(contribution: &str) -> PanelQuery {
    PanelQuery {
        module: MODULE.to_string(),
        contribution: contribution.to_string(),
        entity: None,
        search: None,
        cursor: None,
        before: None,
        queue_state: None,
        range: None,
        params: BTreeMap::new(),
        refs: Vec::new(),
    }
}

fn table(body: PanelBody) -> controlplane::DataTable {
    match body.primitive {
        Primitive::DataTable(t) => t,
        other => panic!("expected a data table, got {other:?}"),
    }
}

impl Fixture {
    async fn clear_panel_values(&self) {
        self.pipe
            .execute("DELETE FROM tracker.items", &[])
            .await
            .unwrap();
        for table in ["tracker.types", "tracker.flags", "tracker.priorities"] {
            self.pipe
                .execute(&format!("DELETE FROM {table} WHERE name LIKE 'vp-%'"), &[])
                .await
                .unwrap();
        }
    }

    async fn insert_panel_value(&self, table: &str, name: &str, position: i16, archived: bool) {
        let sql = format!("INSERT INTO {table} (name, description, position, archived) VALUES ($1, 'panel test', $2, $3)");
        self.pipe
            .execute(
                &sql,
                &[
                    (&name, Type::TEXT),
                    (&position, Type::INT2),
                    (&archived, Type::BOOL),
                ],
            )
            .await
            .unwrap();
    }
}

#[test]
fn the_manifest_declares_one_stack_page_of_three_viewer_panels_and_writes() {
    let m = manifest();
    assert_eq!(m.entries.len(), 1);
    assert_eq!(m.entries[0].section, "platform");
    assert_eq!(
        m.entries[0].order,
        controlplane::order::platform_nav::TRACKER
    );
    assert_eq!(m.pages.len(), 1);
    assert_eq!(m.pages[0].id, PAGE);
    match &m.pages[0].layout {
        Layout::Stack(ids) => assert_eq!(
            ids,
            &[TYPES.to_string(), FLAGS.to_string(), PRIORITIES.to_string()]
        ),
        other => panic!("expected a stack, got {other:?}"),
    }
    assert_eq!(m.contributions.len(), 3);
    assert!(m.contributions.iter().all(|c| c.min_role == Role::Viewer));
    assert!(m.writes);
}

#[tokio::test]
async fn the_panels_list_every_value_by_position_then_name_with_exact_item_counts_and_state() {
    let f = fixture().await;
    f.clear_panel_values().await;
    // Positions 1000 and up sort after every seeded value; "vp-b" ties "vp-a" at 1001 and sorts after it.
    f.insert_panel_value("tracker.types", "vp-ty-late", 1002, true)
        .await;
    f.insert_panel_value("tracker.types", "vp-ty", 1000, false)
        .await;
    f.insert_panel_value("tracker.flags", "vp-fl-b", 1001, false)
        .await;
    f.insert_panel_value("tracker.flags", "vp-fl-a", 1001, false)
        .await;
    f.insert_panel_value("tracker.priorities", "vp-pr", 1000, false)
        .await;
    let project = f.create(ALICE, "VPPROJ", false).await.unwrap().id;
    let mut first = new_item(&project, "first");
    first.item_type = "vp-ty".into();
    first.priority = "vp-pr".into();
    first.flags = vec!["vp-fl-a".into(), "vp-fl-b".into()];
    f.create_item(ALICE, first).await.unwrap();
    let mut second = new_item(&project, "second");
    second.item_type = "vp-ty".into();
    second.flags = vec!["vp-fl-b".into()];
    f.create_item(ALICE, second).await.unwrap();

    // An archived value can no longer be written, so the flag is archived after its item holds it.
    f.pipe
        .execute(
            "UPDATE tracker.flags SET archived = true WHERE name = 'vp-fl-a'",
            &[],
        )
        .await
        .unwrap();
    let admin = TrackerAdmin::new(f.pipe.clone());
    let types = admin.panel(query(TYPES)).await.map(table);
    let flags = admin.panel(query(FLAGS)).await.map(table);
    let priorities = admin.panel(query(PRIORITIES)).await.map(table);
    let unknown = admin.panel(query("nope")).await.unwrap_err();
    f.clear_panel_values().await;
    let (types, flags, priorities) = (types.unwrap(), flags.unwrap(), priorities.unwrap());
    assert_eq!(unknown.status, Status::NotFound);

    // Every row is a full row of five cells, in position-then-name order.
    for t in [&types, &flags, &priorities] {
        assert!(t.rows.iter().all(|r| r.cells.len() == t.columns.len()));
        let keys: Vec<(i16, String)> = t
            .rows
            .iter()
            .map(|r| (r.cells[2].value.parse().unwrap(), r.cells[0].value.clone()))
            .collect();
        let mut sorted = keys.clone();
        sorted.sort();
        assert_eq!(keys, sorted);
        assert!(t.rows.iter().all(|r| r.cells[3].kind == CellKind::Number));
    }
    let mine = |t: &controlplane::DataTable| -> Vec<(String, String, String)> {
        t.rows
            .iter()
            .filter(|r| r.cells[0].value.starts_with("vp-"))
            .map(|r| {
                (
                    r.cells[0].value.clone(),
                    r.cells[3].value.clone(),
                    r.cells[4].value.clone(),
                )
            })
            .collect()
    };
    let row = |n: &str, c: &str, s: &str| (n.to_string(), c.to_string(), s.to_string());
    assert_eq!(
        mine(&types),
        [
            row("vp-ty", "2", "live"),
            row("vp-ty-late", "0", "archived")
        ]
    );
    assert_eq!(
        mine(&flags),
        [row("vp-fl-a", "1", "archived"), row("vp-fl-b", "2", "live")]
    );
    assert_eq!(mine(&priorities), [row("vp-pr", "1", "live")]);
    // A seeded value no item holds counts 0, and the badge tone follows the state.
    let seeded = types
        .rows
        .iter()
        .find(|r| r.cells[0].value == "feature")
        .expect("seeded type");
    assert_eq!(seeded.cells[3].value, "0");
    assert_eq!(seeded.cells[4].tone, Some(Tone::Ok));
    let archived = types
        .rows
        .iter()
        .find(|r| r.cells[0].value == "vp-ty-late")
        .unwrap();
    assert_eq!(archived.cells[4].tone, Some(Tone::Warn));
}

// ---------------------------------------------------------------------------
// Actions
// ---------------------------------------------------------------------------

const OPERATOR: &str = "ops-alice";

fn call(
    action: String,
    item: Option<String>,
    revision: Option<u64>,
    input: &[(&str, &str)],
) -> InvokeCall {
    InvokeCall {
        module: MODULE.to_string(),
        action,
        entity: None,
        input: input
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        expected_revision: revision,
        reason: None,
        operator: OPERATOR.to_string(),
        item,
        items: Vec::new(),
        request_id: None,
    }
}

fn field_errors(outcome: Result<InvokeOutcome, Error>) -> BTreeMap<String, String> {
    match outcome {
        Ok(InvokeOutcome::FieldErrors(errors)) => errors,
        other => panic!("expected field errors, got {other:?}"),
    }
}

fn message(outcome: Result<InvokeOutcome, Error>) -> String {
    match outcome {
        Ok(InvokeOutcome::Ok { message, .. }) => message,
        other => panic!("expected Ok, got {other:?}"),
    }
}

impl Fixture {
    /// Removes every `va-` value this file's action tests add, items first (they reference them).
    async fn clear_action_values(&self) {
        self.pipe
            .execute("DELETE FROM tracker.items", &[])
            .await
            .unwrap();
        for table in ["tracker.types", "tracker.flags", "tracker.priorities"] {
            self.pipe
                .execute(&format!("DELETE FROM {table} WHERE name LIKE 'va-%'"), &[])
                .await
                .unwrap();
        }
    }

    async fn version_of(&self, table: &str, name: &str) -> Option<i32> {
        let sql = format!("SELECT version FROM {table} WHERE name = $1");
        self.pipe
            .query_opt(&sql, &[(&name, Type::TEXT)])
            .await
            .unwrap()
            .map(|row| row.get(0))
    }

    /// The newest history row of the item titled `title`: (operator, reason, actor is null).
    async fn last_history(&self, title: &str) -> (Option<String>, String, bool) {
        let row = self
            .pipe
            .query_one(
                "SELECT h.operator, h.reason, h.actor IS NULL FROM tracker.item_history h \
                 JOIN tracker.items i ON i.id = h.item_id WHERE i.title = $1 ORDER BY h.version DESC LIMIT 1",
                &[(&title, Type::TEXT)],
            )
            .await
            .unwrap();
        (row.get(0), row.get(1), row.get(2))
    }
}

#[test]
fn every_write_is_an_operator_action_one_per_panel_with_valid_forms() {
    let m = manifest();
    assert_eq!(m.actions.len(), Verb::ALL.len() * Kind::ALL.len());
    for a in &m.actions {
        // The portal refuses a Viewer every action whose min_role is Operator.
        assert_eq!(a.min_role, Role::Operator, "{}", a.id);
        assert!(a.implemented, "{}", a.id);
        let danger =
            a.id.contains(".rename.") || a.id.contains(".remap.") || a.id.contains(".delete.");
        assert_eq!(a.danger, danger, "{}", a.id);
        assert_eq!(a.prepare, !a.id.contains(".add."), "{}", a.id);
        if let Then::Form(spec) = &a.then {
            assert!(
                controlplane::form_spec_errors(spec).is_empty(),
                "{}: {:?}",
                a.id,
                controlplane::form_spec_errors(spec)
            );
        }
    }
    for kind in Kind::ALL {
        let add = m
            .actions
            .iter()
            .find(|a| a.id == action_id(Verb::Add, kind))
            .unwrap();
        assert_eq!(
            add.point,
            ActionPoint::PanelTool(panel_of(kind).to_string())
        );
        let rename = m
            .actions
            .iter()
            .find(|a| a.id == action_id(Verb::Rename, kind))
            .unwrap();
        assert_eq!(
            rename.point,
            ActionPoint::TableRow(panel_of(kind).to_string())
        );
    }
    assert_eq!(m.entries[0].icon, "list");
}

#[test]
fn a_live_row_offers_rename_an_archived_one_remap_and_delete_and_both_carry_the_version() {
    let row = |name: &str, archived: bool, version: i32| ValueRow {
        name: name.into(),
        description: String::new(),
        position: 1,
        archived,
        version,
    };
    let body = vocabulary_body(
        Kind::Flag,
        &[row("va-live", false, 3), row("va-old", true, 7)],
        &HashMap::new(),
    );
    let t = table(body);
    let ids = |verbs: &[Verb]| {
        verbs
            .iter()
            .map(|v| action_id(*v, Kind::Flag))
            .collect::<Vec<_>>()
    };
    assert_eq!(t.rows[0].item.as_deref(), Some("va-live@3"));
    assert_eq!(
        t.rows[0].actions,
        ids(&[Verb::Edit, Verb::Archive, Verb::Rename])
    );
    assert_eq!(t.rows[1].item.as_deref(), Some("va-old@7"));
    assert_eq!(
        t.rows[1].actions,
        ids(&[Verb::Edit, Verb::Unarchive, Verb::Remap, Verb::Delete])
    );
}

#[test]
fn each_store_outcome_maps_to_its_portal_answer() {
    let t = |verb: Verb| Target {
        kind: Kind::Flag,
        verb,
        name: "va-old",
        to: "va-new",
    };
    let errors = |verb: Verb, outcome: Outcome| field_errors(answer(&t(verb), Ok(outcome)));
    let only = |key: &str, msg: &str| BTreeMap::from([(key.to_string(), msg.to_string())]);
    assert_eq!(
        message(answer(&t(Verb::Remap), Ok(Outcome::Remapped(0)))),
        "0 items moved"
    );
    assert_eq!(
        message(answer(&t(Verb::Rename), Ok(Outcome::Renamed(3)))),
        "3 items moved"
    );
    assert_eq!(
        errors(Verb::Add, Outcome::Taken),
        only(FIELD_NAME, "A value with this name already exists.")
    );
    assert_eq!(
        errors(Verb::Rename, Outcome::CapReached),
        only(
            FIELD_NEW_NAME,
            "The table is full (64 flags; archived rows count): delete an archived value first."
        )
    );
    assert_eq!(
        errors(Verb::Rename, Outcome::Archived),
        only(FIELD_NEW_NAME, "Unarchive it first.")
    );
    assert_eq!(
        errors(Verb::Remap, Outcome::NotArchived),
        only(FIELD_TARGET, "Archive va-old first.")
    );
    assert_eq!(
        errors(Verb::Remap, Outcome::BadTarget),
        only(FIELD_TARGET, "Pick a live flag or (none).")
    );
    assert_eq!(
        errors(Verb::Remap, Outcome::SameValue),
        only(FIELD_TARGET, "Pick a value other than va-old.")
    );
    // A confirm has no field: the refusal is keyed by the value, drawn as "va-old: ...".
    assert_eq!(
        errors(Verb::Delete, Outcome::Live),
        only("va-old", "Archive it first.")
    );
    assert_eq!(
        errors(Verb::Delete, Outcome::InUse),
        only(
            "va-old",
            "Delete refused: items still hold this value. Remap them first."
        )
    );
    assert_eq!(
        answer(&t(Verb::Edit), Ok(Outcome::Stale(4))).unwrap(),
        InvokeOutcome::Conflict {
            current_revision: 4
        }
    );
    assert_eq!(
        answer(&t(Verb::Archive), Ok(Outcome::NoOp)).unwrap(),
        InvokeOutcome::NoOp {
            message: "va-old is already archived".into()
        }
    );
    assert_eq!(
        answer(&t(Verb::Edit), Ok(Outcome::Gone))
            .unwrap_err()
            .status,
        Status::NotFound
    );
    let busy = answer(&t(Verb::Remap), Ok(Outcome::Busy)).unwrap_err();
    assert_eq!(
        (busy.status, busy.msg.as_str()),
        (Status::Unavailable, "Items busy, retry.")
    );
    let cut = |remapped, cause| Outcome::RenameUnfinished {
        remapped,
        cause: Box::new(cause),
    };
    let before_remap = answer(&t(Verb::Rename), Ok(cut(None, Outcome::Busy))).unwrap_err();
    assert_eq!(before_remap.status, Status::Unavailable);
    assert!(
        before_remap
            .msg
            .ends_with("Finish with Remap va-old → va-new, then Delete va-old."),
        "{}",
        before_remap.msg
    );
    assert_eq!(
        message(answer(&t(Verb::Rename), Ok(Outcome::Ok))),
        "Done: va-old"
    );
    assert_eq!(
        message(answer(&t(Verb::Remap), Ok(Outcome::Ok))),
        "Done: va-old"
    );
    assert_eq!(
        message(answer(&t(Verb::Unarchive), Ok(Outcome::Ok))),
        "Unarchived va-old"
    );
    assert_eq!(
        answer(&t(Verb::Unarchive), Ok(Outcome::NoOp)).unwrap(),
        InvokeOutcome::NoOp {
            message: "va-old is already live".into()
        }
    );
    let type_target = Target {
        kind: Kind::Type,
        ..t(Verb::Remap)
    };
    assert_eq!(
        field_errors(answer(&type_target, Ok(Outcome::BadTarget))),
        only(FIELD_TARGET, "Pick a live type.")
    );
    let raw = "ERROR: relation tracker.flags does not exist".to_string();
    let failed = answer(&t(Verb::Delete), Err(pgpipe::Error::Config(raw.clone()))).unwrap_err();
    assert_eq!(
        (failed.status, failed.msg.as_str()),
        (
            Status::Unavailable,
            "The delete of flag va-old failed: retry"
        )
    );
    let after_remap = answer(
        &t(Verb::Rename),
        Ok(cut(Some(2), Outcome::Unexpected(raw.clone()))),
    )
    .unwrap_err();
    assert_eq!(after_remap.status, Status::Unavailable);
    assert!(
        after_remap
            .msg
            .ends_with("2 items moved to va-new. Finish with Delete va-old."),
        "{}",
        after_remap.msg
    );
    assert!(!after_remap.msg.contains("Remap") && !after_remap.msg.contains(&raw));
    let odd = answer(&t(Verb::Edit), Ok(Outcome::Unexpected(raw.clone()))).unwrap_err();
    assert_eq!(odd.status, Status::Internal);
    assert!(!odd.msg.contains(&raw));
}

#[tokio::test]
async fn a_call_is_refused_before_the_store_for_an_unknown_action_a_bad_item_no_revision_or_an_over_cap_value(
) {
    let f = fixture().await;
    let admin = TrackerAdmin::new(f.pipe.clone());
    let edit = action_id(Verb::Edit, Kind::Type);
    let unknown = admin
        .invoke(call("vocabulary.add.colour".into(), None, None, &[]))
        .await
        .unwrap_err();
    assert_eq!(unknown.status, Status::NotFound);
    for item in [
        None,
        Some("bug".to_string()),
        Some("bug@x".to_string()),
        Some("Bug@1".to_string()),
        Some("bug@0".to_string()),
    ] {
        let e = admin
            .invoke(call(edit.clone(), item.clone(), Some(1), &[]))
            .await
            .unwrap_err();
        assert_eq!(e.status, Status::Invalid, "{item:?}");
    }
    let e = admin
        .invoke(call(
            edit.clone(),
            Some("bug@1".into()),
            None,
            &[(FIELD_POSITION, "1")],
        ))
        .await
        .unwrap_err();
    assert_eq!(e.status, Status::Invalid);
    let long = "a".repeat(controlplane::MAX_INPUT_VALUE_BYTES + 1);
    let e = admin
        .invoke(call(
            action_id(Verb::Add, Kind::Type),
            None,
            None,
            &[(FIELD_DESCRIPTION, &long)],
        ))
        .await
        .unwrap_err();
    assert_eq!(e.status, Status::Invalid);
    let errors = field_errors(
        admin
            .invoke(call(
                action_id(Verb::Add, Kind::Type),
                None,
                None,
                &[
                    (FIELD_NAME, "Not_A_Name"),
                    (FIELD_DESCRIPTION, &"d".repeat(513)),
                    (FIELD_POSITION, "99999"),
                ],
            ))
            .await,
    );
    assert_eq!(
        errors.keys().cloned().collect::<Vec<_>>(),
        [FIELD_DESCRIPTION, FIELD_NAME, FIELD_POSITION].map(String::from)
    );
}

#[tokio::test]
async fn add_edit_archive_and_delete_map_their_outcomes_and_a_stale_revision_is_a_conflict() {
    let f = fixture().await;
    f.clear_action_values().await;
    let admin = TrackerAdmin::new(f.pipe.clone());
    let kind = Kind::Type;
    let add = |name: &str| {
        call(
            action_id(Verb::Add, kind),
            None,
            None,
            &[
                (FIELD_NAME, name),
                (FIELD_DESCRIPTION, "first"),
                (FIELD_POSITION, "900"),
            ],
        )
    };
    assert_eq!(
        message(admin.invoke(add("va-chore")).await),
        "Added type va-chore"
    );
    assert_eq!(
        field_errors(admin.invoke(add("va-chore")).await)[FIELD_NAME],
        "A value with this name already exists."
    );

    // Edit at version 1, then again at the stale version 1: a Conflict naming version 2.
    let edit = |version: u64, description: &str| {
        call(
            action_id(Verb::Edit, kind),
            Some("va-chore@1".into()),
            Some(version),
            &[(FIELD_DESCRIPTION, description), (FIELD_POSITION, "901")],
        )
    };
    assert_eq!(
        message(admin.invoke(edit(1, "second")).await),
        "Saved va-chore"
    );
    assert_eq!(
        admin.invoke(edit(1, "third")).await.unwrap(),
        InvokeOutcome::Conflict {
            current_revision: 2
        }
    );

    // Archive and delete are confirms: the version rides the row's item.
    let row_call = |verb: Verb, version: i32| {
        call(
            action_id(verb, kind),
            Some(row_item("va-chore", version)),
            None,
            &[],
        )
    };
    assert_eq!(
        field_errors(admin.invoke(row_call(Verb::Delete, 2)).await)["va-chore"],
        "Archive it first."
    );
    assert_eq!(
        admin.invoke(row_call(Verb::Archive, 1)).await.unwrap(),
        InvokeOutcome::Conflict {
            current_revision: 2
        }
    );
    assert_eq!(
        message(admin.invoke(row_call(Verb::Archive, 2)).await),
        "Archived va-chore"
    );
    assert!(matches!(
        admin.invoke(row_call(Verb::Archive, 3)).await,
        Ok(InvokeOutcome::NoOp { .. })
    ));
    let rename = call(
        action_id(Verb::Rename, kind),
        Some("va-chore@3".into()),
        Some(3),
        &[(FIELD_NEW_NAME, "va-task")],
    );
    assert_eq!(
        field_errors(admin.invoke(rename).await)[FIELD_NEW_NAME],
        "Unarchive it first."
    );

    // An item holds the archived type: Delete is refused until a remap moves it.
    let project = f.create(ALICE, "VAPROJ", false).await.unwrap().id;
    f.pipe
        .execute(
            "UPDATE tracker.types SET archived = false WHERE name = 'va-chore'",
            &[],
        )
        .await
        .unwrap();
    let mut held = new_item(&project, "va-held");
    held.item_type = "va-chore".into();
    f.create_item(ALICE, held).await.unwrap();
    f.pipe
        .execute(
            "UPDATE tracker.types SET archived = true WHERE name = 'va-chore'",
            &[],
        )
        .await
        .unwrap();
    let version = f.version_of("tracker.types", "va-chore").await.unwrap();
    assert_eq!(
        field_errors(admin.invoke(row_call(Verb::Delete, version)).await)["va-chore"],
        "Delete refused: items still hold this value. Remap them first."
    );
    let remap = call(
        action_id(Verb::Remap, kind),
        Some(row_item("va-chore", version)),
        Some(version as u64),
        &[(FIELD_TARGET, "bug")],
    );
    let moved = admin.invoke(remap).await;
    let version = f.version_of("tracker.types", "va-chore").await.unwrap();
    let deleted = admin.invoke(row_call(Verb::Delete, version)).await;
    let after = f.version_of("tracker.types", "va-chore").await;
    let gone = admin.invoke(row_call(Verb::Unarchive, version)).await;
    let history = f.last_history("va-held").await;
    f.clear_action_values().await;
    assert_eq!(message(moved), "1 item moved");
    assert_eq!(
        history,
        (Some(OPERATOR.to_string()), "remap".to_string(), true)
    );
    assert_eq!(message(deleted), "Deleted va-chore");
    assert_eq!(after, None);
    assert_eq!(gone.unwrap_err().status, Status::NotFound);
}

#[tokio::test]
async fn rename_moves_the_items_writes_the_operator_and_a_full_table_refuses_it_as_an_add() {
    let f = fixture().await;
    f.clear_action_values().await;
    let admin = TrackerAdmin::new(f.pipe.clone());
    let kind = Kind::Priority;
    let add = |name: &str| {
        call(
            action_id(Verb::Add, kind),
            None,
            None,
            &[(FIELD_NAME, name), (FIELD_POSITION, "900")],
        )
    };
    assert_eq!(
        message(admin.invoke(add("va-p0")).await),
        "Added priority va-p0"
    );
    let project = f.create(ALICE, "VAREN", false).await.unwrap().id;
    let mut item = new_item(&project, "va-ranked");
    item.priority = "va-p0".into();
    f.create_item(ALICE, item).await.unwrap();

    let rename = |to: &str| {
        call(
            action_id(Verb::Rename, kind),
            Some("va-p0@1".into()),
            Some(1),
            &[(FIELD_NEW_NAME, to)],
        )
    };
    assert_eq!(
        field_errors(admin.invoke(rename("Bad Name")).await).len(),
        1
    );
    let renamed = admin.invoke(rename("va-p1")).await;
    let history = f.last_history("va-ranked").await;
    let old = f.version_of("tracker.priorities", "va-p0").await;
    let new = f.version_of("tracker.priorities", "va-p1").await;

    // Fill the table to its cap: an add and a rename are both refused on their name field.
    let count: i64 = f
        .pipe
        .query_one("SELECT count(*) FROM tracker.priorities", &[])
        .await
        .unwrap()
        .get(0);
    for n in count as usize..vocabulary_store::MAX_PRIORITIES {
        assert_eq!(
            message(admin.invoke(add(&format!("va-fill-{n}"))).await),
            format!("Added priority va-fill-{n}")
        );
    }
    let full =
        "The table is full (16 priorities; archived rows count): delete an archived value first.";
    let add_refused = field_errors(admin.invoke(add("va-extra")).await);
    let rename_refused = field_errors(
        admin
            .invoke(call(
                action_id(Verb::Rename, kind),
                Some(row_item("va-p1", new.unwrap())),
                new.map(|v| v as u64),
                &[(FIELD_NEW_NAME, "va-p2")],
            ))
            .await,
    );
    f.clear_action_values().await;
    assert_eq!(message(renamed), "1 item moved");
    assert_eq!(
        history,
        (Some(OPERATOR.to_string()), "rename".to_string(), true)
    );
    assert_eq!((old, new.is_some()), (None, true));
    assert_eq!(add_refused[FIELD_NAME], full);
    assert_eq!(rename_refused[FIELD_NEW_NAME], full);
}

/// The conformance gate's two cp.invoke cap probes: within the cap neither is Invalid, one byte
/// over both are, the second only while the cap runs before `parse_action`.
#[test]
fn the_cp_invoke_cap_probes_refuse_only_over_the_cap() {
    use crate::conformance::{
        conformance_cp_invoke_input_before_action_rejected, conformance_cp_invoke_input_rejected,
        CP_INVOKE_INPUT_VALUE_BYTES as CAP,
    };
    for probe in [
        conformance_cp_invoke_input_rejected as fn(usize) -> bool,
        conformance_cp_invoke_input_before_action_rejected,
    ] {
        assert_eq!((probe(CAP), probe(CAP + 1)), (false, true));
    }
}

#[tokio::test]
async fn remap_to_none_clears_a_flag_and_a_priority_and_is_refused_on_a_type() {
    let f = fixture().await;
    f.clear_action_values().await;
    let admin = TrackerAdmin::new(f.pipe.clone());
    let added_flag = admin
        .invoke(call(
            action_id(Verb::Add, Kind::Flag),
            None,
            None,
            &[(FIELD_NAME, "va-f0"), (FIELD_POSITION, "900")],
        ))
        .await;
    let added_priority = admin
        .invoke(call(
            action_id(Verb::Add, Kind::Priority),
            None,
            None,
            &[(FIELD_NAME, "va-p0"), (FIELD_POSITION, "900")],
        ))
        .await;
    let project = f.create(ALICE, "VAREM", false).await.unwrap().id;
    let mut item = new_item(&project, "va-cleared");
    item.flags = vec!["va-f0".into()];
    item.priority = "va-p0".into();
    f.create_item(ALICE, item).await.unwrap();

    // Archive, then remap onto (none), drawn at the version the archive left.
    let mut cleared = Vec::new();
    for (kind, table, name) in [
        (Kind::Flag, "tracker.flags", "va-f0"),
        (Kind::Priority, "tracker.priorities", "va-p0"),
    ] {
        let archived = admin
            .invoke(call(
                action_id(Verb::Archive, kind),
                Some(row_item(name, 1)),
                None,
                &[],
            ))
            .await;
        let version = f.version_of(table, name).await.unwrap();
        let remapped = admin
            .invoke(call(
                action_id(Verb::Remap, kind),
                Some(row_item(name, version)),
                Some(version as u64),
                &[(FIELD_TARGET, NO_TARGET)],
            ))
            .await;
        let row = f
            .pipe
            .query_one(
                "SELECT priority, flags FROM tracker.items WHERE title = 'va-cleared'",
                &[],
            )
            .await
            .unwrap();
        let state: (Option<String>, Vec<String>) = (row.get(0), row.get(1));
        cleared.push((
            archived,
            remapped,
            state,
            f.last_history("va-cleared").await,
        ));
    }
    let type_refused = admin
        .invoke(call(
            action_id(Verb::Remap, Kind::Type),
            Some(row_item("bug", 1)),
            Some(1),
            &[(FIELD_TARGET, NO_TARGET)],
        ))
        .await;
    f.clear_action_values().await;

    assert_eq!(message(added_flag), "Added flag va-f0");
    assert_eq!(message(added_priority), "Added priority va-p0");
    let history = (Some(OPERATOR.to_string()), "remap".to_string(), true);
    let mut cleared = cleared.into_iter();
    let (archived, remapped, state, last) = cleared.next().unwrap();
    assert_eq!(message(archived), "Archived va-f0");
    assert_eq!(message(remapped), "1 item moved");
    assert_eq!(state, (Some("va-p0".to_string()), Vec::<String>::new()));
    assert_eq!(last, history);
    let (archived, remapped, state, last) = cleared.next().unwrap();
    assert_eq!(message(archived), "Archived va-p0");
    assert_eq!(message(remapped), "1 item moved");
    assert_eq!(state, (None, Vec::<String>::new()));
    assert_eq!(last, history);
    assert_eq!(
        field_errors(type_refused),
        BTreeMap::from([(
            FIELD_TARGET.to_string(),
            "A type cannot be cleared: pick a live type.".to_string()
        )])
    );
}

#[tokio::test]
async fn prepare_draws_the_edit_values_and_the_live_remap_targets_with_the_row_version() {
    let f = fixture().await;
    f.clear_action_values().await;
    f.pipe
        .execute(
            "INSERT INTO tracker.flags (name, description, position, archived) VALUES ('va-old', 'gone soon', 77, true), ('va-dead', '', 78, true)",
            &[],
        )
        .await
        .unwrap();
    let admin = TrackerAdmin::new(f.pipe.clone());
    let prepare = |verb: Verb, kind: Kind, item: &str| PrepareCall {
        module: MODULE.to_string(),
        action: action_id(verb, kind),
        entity: None,
        item: Some(item.to_string()),
        items: Vec::new(),
        operator: OPERATOR.to_string(),
    };
    let edit = admin
        .prepare(prepare(Verb::Edit, Kind::Flag, "va-old@5"))
        .await;
    let remap = admin
        .prepare(prepare(Verb::Remap, Kind::Flag, "va-old@5"))
        .await;
    let type_remap = admin
        .prepare(prepare(Verb::Remap, Kind::Type, "bug@1"))
        .await;
    let missing = admin
        .prepare(prepare(Verb::Edit, Kind::Flag, "va-none@1"))
        .await;
    f.clear_action_values().await;
    let Ok(Then::Form(edit)) = edit else {
        panic!("expected a form, got {edit:?}")
    };
    assert_eq!(edit.revision, Some(5));
    let defaults: Vec<_> = edit
        .fields
        .iter()
        .map(|fl| (fl.key.as_str(), fl.default.as_deref()))
        .collect();
    assert_eq!(
        defaults,
        [
            (FIELD_DESCRIPTION, Some("gone soon")),
            (FIELD_POSITION, Some("77"))
        ]
    );
    let Ok(Then::Form(remap)) = remap else {
        panic!("expected a form, got {remap:?}")
    };
    assert_eq!(remap.revision, Some(5));
    let FieldKind::Enum(targets) = &remap.fields[0].kind else {
        panic!("expected an enum")
    };
    assert!(
        !targets.iter().any(|t| t == "va-old" || t == "va-dead"),
        "{targets:?}"
    );
    assert_eq!(targets.last().map(String::as_str), Some(NO_TARGET));
    let Ok(Then::Form(type_remap)) = type_remap else {
        panic!("expected a form")
    };
    let FieldKind::Enum(types) = &type_remap.fields[0].kind else {
        panic!("expected an enum")
    };
    assert!(
        !types.iter().any(|t| t == NO_TARGET || t == "bug"),
        "{types:?}"
    );
    assert_eq!(missing.unwrap_err().status, Status::NotFound);
}
