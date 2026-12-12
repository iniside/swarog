//! The vocabulary page's read side against the local Postgres.

use std::collections::BTreeMap;

use controlplane::{CellKind, Layout, PanelBody, PanelQuery, Primitive, Provider, Role, Tone};
use opsapi::Status;
use pgpipe::tokio_postgres::types::Type;

use crate::admin::{manifest, TrackerAdmin, FLAGS, MODULE, PAGE, PRIORITIES, TYPES};
use crate::test_support::{fixture, new_item, Fixture, ALICE};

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
