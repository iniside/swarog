//! The vocabulary read against the local Postgres.

use std::time::{Duration, Instant};

use opsapi::{Identity, Status};
use pgpipe::tokio_postgres::types::Type;
use trackerapi::{Items, User, VocabularyValue, CONTRIBUTOR_ROLE};

use crate::service::MISSING_USER;
use crate::test_support::{assert_refused, fixture, new_item, who, Fixture, ALICE, BOB};
use crate::vocabulary_store::{self as store, Kind, Outcome, ValueRow, MAX_PRIORITIES};

/// Asserts that a step blocked on a lock waited out its lock wait and still answered before the portal
/// invoke deadline: `took` under `REMAP_LOCK_TIMEOUT` less a little scheduling slack means it never
/// waited, past the deadline means the portal had already answered "timeout".
fn assert_waited_its_lock_timeout(took: Duration, what: &str) {
    let waited = store::REMAP_LOCK_TIMEOUT - Duration::from_millis(200);
    assert!(
        took >= waited && took < controlplane::INVOKE_DEADLINE,
        "{what} took {took:?}"
    );
}

/// Rows this file inserts, with every `vt-` name; deleted before and after each test, so the seeded
/// vocabulary stays as `migrate` left it for the other tests.
const TEST_VALUES: [&str; 2] = ["a-tie", "zz-archived"];

impl Fixture {
    async fn clear_test_values(&self) {
        for table in ["tracker.types", "tracker.flags", "tracker.priorities"] {
            let sql = format!("DELETE FROM {table} WHERE name = ANY($1) OR name LIKE 'vt-%'");
            let names: Vec<String> = TEST_VALUES.iter().map(|n| n.to_string()).collect();
            self.pipe.execute(&sql, &[(&names, Type::TEXT_ARRAY)]).await.unwrap();
        }
    }

    async fn insert_value(&self, table: &str, name: &str, position: i16, archived: bool) {
        let sql = format!("INSERT INTO {table} (name, description, position, archived) VALUES ($1, 'test', $2, $3)");
        self.pipe
            .execute(
                &sql,
                &[(&name, Type::TEXT), (&position, Type::INT2), (&archived, Type::BOOL)],
            )
            .await
            .unwrap();
    }
}

fn names(values: &[VocabularyValue]) -> Vec<(&str, bool)> {
    values.iter().map(|v| (v.name.as_str(), v.archived)).collect()
}

#[tokio::test]
async fn the_vocabulary_lists_every_value_by_position_then_name_and_marks_the_archived() {
    let f = fixture().await;
    f.clear_test_values().await;
    // "a-tie" shares position 2 with the seeded "bug" and sorts before it by name; the archived
    // value at position 0 comes first and is still listed.
    f.insert_value("tracker.types", "a-tie", 2, false).await;
    f.insert_value("tracker.types", "zz-archived", 0, true).await;
    f.insert_value("tracker.priorities", "zz-archived", 9, true).await;
    let read = f.projects.vocabulary(who(BOB)).await;
    f.clear_test_values().await;
    let vocabulary = read.unwrap();

    assert_eq!(
        names(&vocabulary.types),
        [
            ("zz-archived", true),
            ("feature", false),
            ("a-tie", false),
            ("bug", false),
            ("limit", false),
            ("perf", false),
            ("test-gap", false),
            ("debt", false),
            ("chore", false),
            ("content", false),
            ("task", false),
        ]
    );
    assert_eq!(names(&vocabulary.flags), [("security", false), ("unconfirmed", false)]);
    assert_eq!(
        names(&vocabulary.priorities),
        [("now", false), ("next", false), ("later", false), ("zz-archived", true)]
    );
    let later = &vocabulary.priorities[2];
    assert_eq!(
        (later.description.as_str(), later.position),
        ("With a decision record, replaces Deferred.", 3)
    );
}

#[tokio::test]
async fn the_vocabulary_needs_a_user_identity() {
    let f = fixture().await;
    assert_refused(
        f.projects.vocabulary(Identity::none()).await,
        Status::Invalid,
        MISSING_USER,
    );
}

impl Fixture {
    async fn value_row(&self, kind: Kind, name: &str) -> Option<ValueRow> {
        store::values(&self.pipe, kind)
            .await
            .unwrap()
            .into_iter()
            .find(|v| v.name == name)
    }

    async fn value_version(&self, kind: Kind, name: &str) -> i32 {
        self.value_row(kind, name).await.expect("the value exists").version
    }

    async fn add_value(&self, kind: Kind, name: &str, position: i16) -> Outcome {
        store::add(&self.pipe, kind, name, "test", position).await.unwrap()
    }

    async fn archive_value(&self, kind: Kind, name: &str, archived: bool) -> Outcome {
        let version = self.value_version(kind, name).await;
        store::set_archived(&self.pipe, kind, name, version, archived)
            .await
            .unwrap()
    }

    async fn delete_value(&self, kind: Kind, name: &str) -> Outcome {
        let version = self.value_version(kind, name).await;
        store::delete(&self.pipe, kind, name, version).await.unwrap()
    }

    async fn clear_items(&self) {
        self.pipe.execute("DELETE FROM tracker.items", &[]).await.unwrap();
    }

    /// A granted project of ALICE keyed `VOC` in which BOB contributes; its id.
    async fn voc_project(&self) -> String {
        let id = self.create(ALICE, "VOC", false).await.unwrap().id;
        self.authz.grants(BOB, &id, CONTRIBUTOR_ROLE);
        id
    }

    async fn item_with(
        &self,
        project: &str,
        title: &str,
        item_type: &str,
        priority: &str,
        flags: &[&str],
    ) -> Result<trackerapi::Item, opsapi::Error> {
        let mut new = new_item(project, title);
        new.item_type = item_type.into();
        new.priority = priority.into();
        new.flags = flags.iter().map(|f| f.to_string()).collect();
        new.distinct_because = "a test item".into();
        self.create_item(ALICE, new).await
    }
}

#[tokio::test]
async fn an_add_writes_a_live_value_at_version_one_and_a_taken_name_is_refused() {
    let f = fixture().await;
    f.clear_test_values().await;
    assert_eq!(f.add_value(Kind::Type, "vt-new", 40).await, Outcome::Ok);
    assert_eq!(f.add_value(Kind::Type, "vt-new", 41).await, Outcome::Taken);
    assert_eq!(f.archive_value(Kind::Type, "vt-new", true).await, Outcome::Ok);
    assert_eq!(f.add_value(Kind::Type, "vt-new", 41).await, Outcome::Taken);
    assert_eq!(f.add_value(Kind::Flag, "vt-new", 41).await, Outcome::Ok);
    let row = f.value_row(Kind::Type, "vt-new").await.unwrap();
    let flag = f.value_row(Kind::Flag, "vt-new").await.unwrap();
    f.clear_test_values().await;
    assert_eq!((row.position, row.archived, row.version), (40, true, 2));
    assert_eq!(
        (flag.description.as_str(), flag.position, flag.archived, flag.version),
        ("test", 41, false, 1)
    );
}

#[tokio::test]
async fn the_count_cap_counts_archived_values_and_a_delete_frees_a_slot() {
    let f = fixture().await;
    f.clear_test_values().await;
    let seeded = store::values(&f.pipe, Kind::Priority).await.unwrap().len();
    for n in seeded..MAX_PRIORITIES {
        assert_eq!(
            f.add_value(Kind::Priority, &format!("vt-cap-{n}"), 50).await,
            Outcome::Ok
        );
    }
    let full = f.add_value(Kind::Priority, "vt-over", 50).await;
    let first = format!("vt-cap-{seeded}");
    let archived = f.archive_value(Kind::Priority, &first, true).await;
    let still_full = f.add_value(Kind::Priority, "vt-over", 50).await;
    let deleted = f.delete_value(Kind::Priority, &first).await;
    let freed = f.add_value(Kind::Priority, "vt-over", 50).await;
    let full_again = f.add_value(Kind::Priority, "vt-over-2", 50).await;
    f.clear_test_values().await;
    assert_eq!(
        [full, archived, still_full, deleted, freed, full_again],
        [
            Outcome::CapReached,
            Outcome::Ok,
            Outcome::CapReached,
            Outcome::Ok,
            Outcome::Ok,
            Outcome::CapReached
        ]
    );
}

#[tokio::test]
async fn an_edit_is_compare_and_set_on_the_version() {
    let f = fixture().await;
    f.clear_test_values().await;
    f.add_value(Kind::Flag, "vt-edit", 40).await;
    let edit = |version, description: &'static str, position| {
        store::edit(&f.pipe, Kind::Flag, "vt-edit", version, description, position)
    };
    let edited = edit(1, "new words", 42).await.unwrap();
    let row = f.value_row(Kind::Flag, "vt-edit").await.unwrap();
    let stale = edit(1, "other words", 42).await.unwrap();
    let unchanged = edit(1, "new words", 42).await.unwrap();
    let gone = store::edit(&f.pipe, Kind::Flag, "vt-absent", 1, "x", 1).await.unwrap();
    let after = f.value_row(Kind::Flag, "vt-edit").await.unwrap();
    f.clear_test_values().await;
    assert_eq!(edited, Outcome::Ok);
    assert_eq!(
        (row.description.as_str(), row.position, row.version),
        ("new words", 42, 2)
    );
    assert_eq!(
        (stale, unchanged, gone),
        (Outcome::Stale(2), Outcome::NoOp, Outcome::Gone)
    );
    assert_eq!(after, row);
}

#[tokio::test]
async fn archive_and_unarchive_are_compare_and_set_and_a_repeat_is_a_no_op() {
    let f = fixture().await;
    f.clear_test_values().await;
    f.add_value(Kind::Type, "vt-arch", 40).await;
    let archive = |version, archived| store::set_archived(&f.pipe, Kind::Type, "vt-arch", version, archived);
    let unarchive_live = archive(1, false).await.unwrap();
    let archived = archive(1, true).await.unwrap();
    let again = archive(1, true).await.unwrap();
    let stale = archive(1, false).await.unwrap();
    let unarchived = archive(2, false).await.unwrap();
    let gone = store::set_archived(&f.pipe, Kind::Type, "vt-absent", 1, true)
        .await
        .unwrap();
    let row = f.value_row(Kind::Type, "vt-arch").await.unwrap();
    f.clear_test_values().await;
    assert_eq!(
        [unarchive_live, archived, again, stale, unarchived, gone],
        [
            Outcome::NoOp,
            Outcome::Ok,
            Outcome::NoOp,
            Outcome::Stale(2),
            Outcome::Ok,
            Outcome::Gone
        ]
    );
    assert_eq!((row.archived, row.version), (false, 3));
}

#[tokio::test]
async fn an_archived_value_is_refused_on_write_and_kept_on_the_items_holding_it() {
    let f = fixture().await;
    f.clear_test_values().await;
    f.add_value(Kind::Type, "vt-kept", 40).await;
    let p = f.voc_project().await;
    let holder = f.item_with(&p, "alpha hare", "vt-kept", "", &[]).await.unwrap();
    let archived = f.archive_value(Kind::Type, "vt-kept", true).await;
    let refused = f.item_with(&p, "beta caracal", "vt-kept", "", &[]).await;
    let items: &dyn Items = &f.projects;
    let read = items.get_item(who(BOB), holder.key.clone()).await.unwrap().item;
    let none = String::new;
    let retitled = items
        .set_fields(
            who(BOB),
            holder.key.clone(),
            holder.version,
            "alpha hare renamed".into(),
            none(),
            none(),
            none(),
            Vec::new(),
            none(),
            none(),
            none(),
            Vec::new(),
            none(),
            none(),
        )
        .await;
    let unarchived = f.archive_value(Kind::Type, "vt-kept", false).await;
    let writable = f.item_with(&p, "gamma okapi", "vt-kept", "", &[]).await;
    f.clear_items().await;
    f.clear_test_values().await;
    assert_eq!(archived, Outcome::Ok);
    let err = refused.unwrap_err();
    assert!(
        err.status == Status::Invalid && err.msg.starts_with("item_type: not one of ") && !err.msg.contains("vt-kept"),
        "{err:?}"
    );
    assert_eq!(read, holder);
    let retitled = retitled.unwrap();
    assert_eq!(
        (retitled.title.as_str(), retitled.item_type.as_str()),
        ("alpha hare renamed", "vt-kept")
    );
    assert_eq!(unarchived, Outcome::Ok);
    assert_eq!(writable.unwrap().item_type, "vt-kept");
}

#[tokio::test]
async fn a_delete_takes_only_an_archived_value_no_item_holds() {
    let f = fixture().await;
    f.clear_test_values().await;
    let values = [
        (Kind::Type, "vt-del-type"),
        (Kind::Priority, "vt-del-prio"),
        (Kind::Flag, "vt-del-flag"),
    ];
    for (kind, name) in values {
        f.add_value(kind, name, 40).await;
    }
    let p = f.voc_project().await;
    f.item_with(&p, "alpha hare", "vt-del-type", "vt-del-prio", &["vt-del-flag"])
        .await
        .unwrap();
    let mut live = Vec::new();
    let mut in_use = Vec::new();
    let mut deleted = Vec::new();
    for (kind, name) in values {
        live.push(f.delete_value(kind, name).await);
        f.archive_value(kind, name, true).await;
        in_use.push(f.delete_value(kind, name).await);
    }
    f.clear_items().await;
    let stale = store::delete(&f.pipe, Kind::Flag, "vt-del-flag", 1).await.unwrap();
    for (kind, name) in values {
        deleted.push(f.delete_value(kind, name).await);
    }
    let gone = store::delete(&f.pipe, Kind::Flag, "vt-del-flag", 2).await.unwrap();
    let left = f.value_row(Kind::Flag, "vt-del-flag").await;
    f.clear_test_values().await;
    assert_eq!(live, [Outcome::Live, Outcome::Live, Outcome::Live]);
    assert_eq!(in_use, [Outcome::InUse, Outcome::InUse, Outcome::InUse]);
    assert_eq!(stale, Outcome::Stale(2));
    assert_eq!(deleted, [Outcome::Ok, Outcome::Ok, Outcome::Ok]);
    assert_eq!((gone, left), (Outcome::Gone, None));
}

#[tokio::test]
async fn a_priority_reorder_changes_the_ready_order() {
    let f = fixture().await;
    f.clear_test_values().await;
    f.add_value(Kind::Priority, "vt-first", 40).await;
    f.add_value(Kind::Priority, "vt-second", 41).await;
    let p = f.voc_project().await;
    let a = f.item_with(&p, "alpha hare", "bug", "vt-first", &[]).await.unwrap();
    let b = f.item_with(&p, "beta caracal", "bug", "vt-second", &[]).await.unwrap();
    let items: &dyn Items = &f.projects;
    let before: Vec<String> = items
        .ready(who(BOB), p.clone(), 0)
        .await
        .unwrap()
        .items
        .into_iter()
        .map(|it| it.key)
        .collect();
    let moved = store::edit(&f.pipe, Kind::Priority, "vt-first", 1, "test", 42)
        .await
        .unwrap();
    let after: Vec<String> = items
        .ready(who(BOB), p.clone(), 0)
        .await
        .unwrap()
        .items
        .into_iter()
        .map(|it| it.key)
        .collect();
    f.clear_items().await;
    f.clear_test_values().await;
    assert_eq!(before, [a.key.clone(), b.key.clone()]);
    assert_eq!(moved, Outcome::Ok);
    assert_eq!(after, [b.key, a.key]);
}

#[tokio::test]
async fn an_add_holds_the_table_lock_so_a_concurrent_add_waits() {
    let f = fixture().await;
    f.clear_test_values().await;
    let pool = testdb::test_pool().await.expect("live Postgres required");
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SELECT * FROM tracker.add_value('priority', 'vt-held', '', 50::smallint, 16)")
        .execute(&mut *tx)
        .await
        .unwrap();
    let waited = store::add(&f.pipe, Kind::Priority, "vt-other", "", 50).await;
    tx.rollback().await.unwrap();
    f.clear_test_values().await;
    assert!(waited.is_err(), "{waited:?}");
}

#[tokio::test]
async fn the_vocabulary_and_a_refusal_order_a_position_tie_bytewise() {
    let f = fixture().await;
    f.clear_test_values().await;
    // A collation that skips hyphens (glibc en_US.UTF-8) puts "vt-ab" first, a bytewise one "vt-a-c", so
    // this catches a missing COLLATE "C" only on a host with such a collation, not under English_Europe.1252.
    f.insert_value("tracker.types", "vt-ab", 2, false).await;
    f.insert_value("tracker.types", "vt-a-c", 2, false).await;
    let read = f.projects.vocabulary(who(BOB)).await;
    let p = f.voc_project().await;
    let refused = f.item_with(&p, "alpha hare", "no-such", "", &[]).await;
    f.clear_test_values().await;
    let types: Vec<String> = read.unwrap().types.into_iter().map(|v| v.name).collect();
    assert_eq!(types[1..4], ["bug", "vt-a-c", "vt-ab"]);
    let err = refused.unwrap_err();
    assert!(err.msg.contains("feature, bug, vt-a-c, vt-ab, limit"), "{}", err.msg);
}

type HistoryRow = (String, i64, Option<String>, String, String, String, Option<String>);
type ItemRow = (String, i64, String, Option<String>, Vec<String>);

const OPERATOR: &str = "op-ada";

impl Fixture {
    async fn history(&self) -> Vec<HistoryRow> {
        let rows = self
            .pipe
            .query(
                "SELECT item_id::text, version, actor::text, at::text, reason, changes::text, operator \
                 FROM tracker.item_history ORDER BY item_id, version",
                &[],
            )
            .await
            .unwrap();
        rows.iter()
            .map(|r| (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4), r.get(5), r.get(6)))
            .collect()
    }

    async fn item_rows(&self) -> Vec<ItemRow> {
        let rows = self
            .pipe
            .query(
                "SELECT id::text, version, type, priority, flags FROM tracker.items ORDER BY id",
                &[],
            )
            .await
            .unwrap();
        rows.iter()
            .map(|r| (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4)))
            .collect()
    }

    /// Remaps `from` at its current version.
    async fn remap(&self, kind: Kind, from: &str, to: &str) -> Outcome {
        let version = self.value_version(kind, from).await;
        store::remap(&self.pipe, kind, from, to, version, OPERATOR)
            .await
            .unwrap()
    }

    /// An item of type `item_type` with the id `id`, written straight into the table.
    async fn insert_item(&self, id: &str, project: &str, n: i64, item_type: &str) {
        self.pipe
            .execute(
                "INSERT INTO tracker.items (id, project_id, n, title, type) VALUES ($1::uuid, $2::uuid, $3, 'held', $4)",
                &[(&id, Type::TEXT), (&project, Type::TEXT), (&n, Type::INT8), (&item_type, Type::TEXT)],
            )
            .await
            .unwrap();
    }
}

/// Waits until a backend running a statement containing `text` waits for a lock.
pub(crate) async fn lock_waiter(text: &str) {
    lock_waiter_for(text, 200).await
}

/// [`lock_waiter`] looking `tries` times, 25 ms apart.
pub(crate) async fn lock_waiter_for(text: &str, tries: u32) {
    let pool = testdb::test_pool().await.expect("live Postgres required");
    let pattern = format!("%{text}%");
    for _ in 0..tries {
        let (waiting,): (i64,) = sqlx::query_as(
            "SELECT count(*) FROM pg_stat_activity WHERE wait_event_type = 'Lock' AND query LIKE $1 AND pid <> pg_backend_pid()",
        )
        .bind(&pattern)
        .fetch_one(&pool)
        .await
        .unwrap();
        if waiting > 0 {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("no statement like {text} waits for a lock");
}

fn sqlstate(e: &sqlx::Error) -> Option<String> {
    e.as_database_error().and_then(|d| d.code()).map(|c| c.to_string())
}

#[tokio::test]
async fn a_remap_rewrites_the_items_of_every_project_with_one_history_row_by_the_operator() {
    let f = fixture().await;
    f.clear_test_values().await;
    f.add_value(Kind::Type, "vt-src", 40).await;
    f.add_value(Kind::Type, "vt-dst", 41).await;
    let private = f.voc_project().await;
    let public = f.create(ALICE, "VOP", true).await.unwrap().id;
    let a = f.item_with(&private, "alpha hare", "vt-src", "", &[]).await.unwrap();
    f.item_with(&public, "beta caracal", "vt-src", "", &[]).await.unwrap();
    let other = f.item_with(&private, "gamma okapi", "bug", "", &[]).await.unwrap();
    f.archive_value(Kind::Type, "vt-src", true).await;
    let history_before = f.history().await;
    let remapped = f.remap(Kind::Type, "vt-src", "vt-dst").await;
    let history_after = f.history().await;
    let items = f.item_rows().await;
    let none = String::new;
    let stale = (&f.projects as &dyn Items)
        .set_fields(
            who(ALICE),
            a.key.clone(),
            a.version,
            "alpha hare renamed".into(),
            none(),
            none(),
            none(),
            Vec::new(),
            none(),
            none(),
            none(),
            Vec::new(),
            none(),
            none(),
        )
        .await;
    f.clear_items().await;
    f.clear_test_values().await;
    assert_eq!(remapped, Outcome::Remapped(2));
    let kept: Vec<&HistoryRow> = history_after
        .iter()
        .filter(|row| history_before.contains(row))
        .collect();
    assert_eq!(kept.len(), history_before.len(), "an earlier history row changed");
    let added: Vec<&HistoryRow> = history_after
        .iter()
        .filter(|row| !history_before.contains(row))
        .collect();
    assert_eq!(added.len(), 2, "{added:?}");
    for row in added {
        assert_eq!(
            (
                row.1,
                row.2.as_deref(),
                row.4.as_str(),
                row.5.as_str(),
                row.6.as_deref()
            ),
            (2, None, "remap", r#"{"type": ["vt-src", "vt-dst"]}"#, Some(OPERATOR))
        );
    }
    let mut types: Vec<(i64, &str)> = items.iter().map(|it| (it.1, it.2.as_str())).collect();
    types.sort();
    assert_eq!(types, [(1, "bug"), (2, "vt-dst"), (2, "vt-dst")]);
    assert_eq!(other.version, 1);
    assert_eq!(stale.unwrap_err().status, Status::Conflict);
}

#[tokio::test]
async fn a_flag_remap_dedupes_and_sorts_and_an_empty_target_clears_a_flag_or_a_priority() {
    let f = fixture().await;
    f.clear_test_values().await;
    for (kind, name) in [
        (Kind::Flag, "vt-fz"),
        (Kind::Flag, "vt-fa"),
        (Kind::Flag, "vt-fm"),
        (Kind::Priority, "vt-pz"),
    ] {
        f.add_value(kind, name, 40).await;
    }
    f.add_value(Kind::Type, "vt-tz", 40).await;
    let p = f.voc_project().await;
    f.item_with(&p, "alpha hare", "bug", "", &["vt-fa", "vt-fz"])
        .await
        .unwrap();
    f.item_with(&p, "beta caracal", "bug", "vt-pz", &["vt-fm", "vt-fz"])
        .await
        .unwrap();
    for (kind, name) in [
        (Kind::Flag, "vt-fz"),
        (Kind::Flag, "vt-fm"),
        (Kind::Priority, "vt-pz"),
        (Kind::Type, "vt-tz"),
    ] {
        f.archive_value(kind, name, true).await;
    }
    let onto_flag = f.remap(Kind::Flag, "vt-fz", "vt-fa").await;
    let after_flag = f.item_rows().await;
    let cleared_flag = f.remap(Kind::Flag, "vt-fm", "").await;
    let cleared_priority = f.remap(Kind::Priority, "vt-pz", "").await;
    let no_type = f.remap(Kind::Type, "vt-tz", "").await;
    let after_clear = f.item_rows().await;
    f.clear_items().await;
    f.clear_test_values().await;
    assert_eq!(onto_flag, Outcome::Remapped(2));
    let mut flags: Vec<Vec<String>> = after_flag.into_iter().map(|it| it.4).collect();
    flags.sort();
    assert_eq!(
        flags,
        [
            vec!["vt-fa".to_string()],
            vec!["vt-fa".to_string(), "vt-fm".to_string()]
        ]
    );
    assert_eq!(
        (cleared_flag, cleared_priority, no_type),
        (Outcome::Remapped(1), Outcome::Remapped(1), Outcome::BadTarget)
    );
    let mut cleared: Vec<(i64, Option<String>, Vec<String>)> =
        after_clear.into_iter().map(|it| (it.1, it.3, it.4)).collect();
    cleared.sort();
    assert_eq!(
        cleared,
        [
            (2, None, vec!["vt-fa".to_string()]),
            (4, None, vec!["vt-fa".to_string()])
        ]
    );
}

#[tokio::test]
async fn a_remap_refuses_a_live_source_a_bad_target_itself_and_a_stale_version() {
    let f = fixture().await;
    f.clear_test_values().await;
    for name in ["vt-live", "vt-old", "vt-dst", "vt-arch"] {
        f.add_value(Kind::Type, name, 40).await;
    }
    let p = f.voc_project().await;
    f.item_with(&p, "alpha hare", "vt-live", "", &[]).await.unwrap();
    f.item_with(&p, "beta caracal", "vt-old", "", &[]).await.unwrap();
    f.archive_value(Kind::Type, "vt-old", true).await;
    f.archive_value(Kind::Type, "vt-arch", true).await;
    let items_before = f.item_rows().await;
    let history_before = f.history().await;
    let remap =
        |from: &'static str, to: &'static str, version| store::remap(&f.pipe, Kind::Type, from, to, version, OPERATOR);
    let answers = [
        remap("vt-live", "vt-dst", 1).await.unwrap(),
        remap("vt-old", "vt-none", 2).await.unwrap(),
        remap("vt-old", "vt-arch", 2).await.unwrap(),
        remap("vt-old", "vt-old", 2).await.unwrap(),
        remap("vt-old", "vt-dst", 1).await.unwrap(),
        remap("vt-absent", "vt-dst", 1).await.unwrap(),
        remap("vt-old", "", 2).await.unwrap(),
    ];
    let items_after = f.item_rows().await;
    let history_after = f.history().await;
    f.clear_items().await;
    f.clear_test_values().await;
    assert_eq!(
        answers,
        [
            Outcome::NotArchived,
            Outcome::BadTarget,
            Outcome::BadTarget,
            Outcome::SameValue,
            Outcome::Stale(2),
            Outcome::Gone,
            Outcome::BadTarget,
        ]
    );
    assert_eq!((items_after, history_after), (items_before, history_before));
}

#[tokio::test]
async fn a_remap_with_no_items_rewrites_none_and_writes_no_history() {
    let f = fixture().await;
    f.clear_test_values().await;
    f.add_value(Kind::Type, "vt-src", 40).await;
    f.add_value(Kind::Type, "vt-dst", 41).await;
    let p = f.voc_project().await;
    f.item_with(&p, "alpha hare", "bug", "", &[]).await.unwrap();
    f.archive_value(Kind::Type, "vt-src", true).await;
    let history_before = f.history().await;
    let remapped = f.remap(Kind::Type, "vt-src", "vt-dst").await;
    let history_after = f.history().await;
    f.clear_items().await;
    f.clear_test_values().await;
    assert_eq!(remapped, Outcome::Remapped(0));
    assert_eq!(history_after, history_before);
}

#[tokio::test]
async fn an_archive_of_the_target_waits_for_the_remap_holding_it() {
    let f = fixture().await;
    f.clear_test_values().await;
    f.add_value(Kind::Type, "vt-src", 40).await;
    f.add_value(Kind::Type, "vt-dst", 41).await;
    let p = f.voc_project().await;
    f.item_with(&p, "alpha hare", "vt-src", "", &[]).await.unwrap();
    f.archive_value(Kind::Type, "vt-src", true).await;
    let pool = testdb::test_pool().await.expect("live Postgres required");
    let mut holder = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM tracker.items WHERE type = 'vt-src' FOR UPDATE")
        .execute(&mut *holder)
        .await
        .unwrap();
    let pipe = f.pipe.clone();
    let remap = tokio::spawn(async move { store::remap(&pipe, Kind::Type, "vt-src", "vt-dst", 2, OPERATOR).await });
    lock_waiter("tracker.remap_value").await;
    let mut archiver = pool.begin().await.unwrap();
    sqlx::query("SET LOCAL lock_timeout = '300ms'")
        .execute(&mut *archiver)
        .await
        .unwrap();
    let blocked = sqlx::query("SELECT * FROM tracker.set_value_archived('type', 'vt-dst', 1, true)")
        .execute(&mut *archiver)
        .await;
    archiver.rollback().await.unwrap();
    holder.rollback().await.unwrap();
    let remapped = remap.await.unwrap().unwrap();
    let archived = f.archive_value(Kind::Type, "vt-dst", true).await;
    let items = f.item_rows().await;
    f.clear_items().await;
    f.clear_test_values().await;
    assert_eq!(sqlstate(&blocked.unwrap_err()).as_deref(), Some("55P03"));
    assert_eq!((remapped, archived), (Outcome::Remapped(1), Outcome::Ok));
    assert_eq!(items[0].2, "vt-dst");
}

#[tokio::test]
async fn a_remap_blocked_past_its_lock_timeout_is_busy_and_writes_nothing() {
    let f = fixture().await;
    f.clear_test_values().await;
    f.add_value(Kind::Type, "vt-src", 40).await;
    f.add_value(Kind::Type, "vt-dst", 41).await;
    let p = f.voc_project().await;
    f.item_with(&p, "alpha hare", "vt-src", "", &[]).await.unwrap();
    let held = f.item_with(&p, "beta caracal", "vt-src", "", &[]).await.unwrap();
    f.archive_value(Kind::Type, "vt-src", true).await;
    let items_before = f.item_rows().await;
    let history_before = f.history().await;
    let pool = testdb::test_pool().await.expect("live Postgres required");
    let mut holder = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM tracker.items WHERE title = $1 FOR UPDATE")
        .bind(&held.title)
        .execute(&mut *holder)
        .await
        .unwrap();
    let started = Instant::now();
    let busy = f.remap(Kind::Type, "vt-src", "vt-dst").await;
    let took = started.elapsed();
    holder.rollback().await.unwrap();
    let items_after = f.item_rows().await;
    let history_after = f.history().await;
    f.clear_items().await;
    f.clear_test_values().await;
    assert_eq!(busy, Outcome::Busy);
    assert_waited_its_lock_timeout(took, "the remap");
    assert_eq!((items_after, history_after), (items_before, history_before));
}

#[tokio::test]
async fn a_project_delete_and_a_remap_over_the_same_items_both_finish() {
    // The remap locks LO, then waits for MID; the delete must not take HI (first in its scan) before LO.
    const LO: &str = "00000000-0000-4000-8000-000000000001";
    const MID: &str = "00000000-0000-4000-8000-000000000080";
    const HI: &str = "00000000-0000-4000-8000-0000000000ff";
    let f = fixture().await;
    f.clear_test_values().await;
    f.add_value(Kind::Type, "vt-src", 40).await;
    f.add_value(Kind::Type, "vt-dst", 41).await;
    let doomed = f.voc_project().await;
    let kept = f.create(ALICE, "VOP", true).await.unwrap().id;
    f.insert_item(HI, &doomed, 1001, "vt-src").await;
    f.insert_item(LO, &doomed, 1002, "vt-src").await;
    f.insert_item(MID, &kept, 1001, "vt-src").await;
    f.archive_value(Kind::Type, "vt-src", true).await;
    let pool = testdb::test_pool().await.expect("live Postgres required");
    let mut holder = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM tracker.items WHERE id = $1::uuid FOR UPDATE")
        .bind(MID)
        .execute(&mut *holder)
        .await
        .unwrap();
    let pipe = f.pipe.clone();
    let remap = tokio::spawn(async move { store::remap(&pipe, Kind::Type, "vt-src", "vt-dst", 2, OPERATOR).await });
    lock_waiter("tracker.remap_value").await;
    let deleter = pool.clone();
    let id = doomed.clone();
    let delete = tokio::spawn(async move {
        let mut tx = deleter.begin().await?;
        sqlx::query("SET LOCAL lock_timeout = '20s'").execute(&mut *tx).await?;
        let (deleted,): (bool,) = sqlx::query_as("SELECT tracker.delete_project($1::uuid)")
            .bind(&id)
            .fetch_one(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok::<bool, sqlx::Error>(deleted)
    });
    lock_waiter("tracker.delete_project").await;
    holder.rollback().await.unwrap();
    let remapped = remap.await.unwrap();
    let deleted = delete.await.unwrap();
    let items = f.item_rows().await;
    f.clear_items().await;
    f.clear_test_values().await;
    assert_eq!(remapped.unwrap(), Outcome::Remapped(3));
    assert!(deleted.unwrap());
    assert_eq!(items, [(MID.to_string(), 2, "vt-dst".to_string(), None, Vec::new())]);
}

impl Fixture {
    /// Renames `from` at its current version.
    async fn rename(&self, kind: Kind, from: &str, to: &str) -> Outcome {
        let version = self.value_version(kind, from).await;
        store::rename(&self.pipe, kind, from, to, version, OPERATOR)
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn a_rename_moves_the_items_with_a_rename_history_row_and_frees_the_old_name() {
    let f = fixture().await;
    f.clear_test_values().await;
    f.add_value(Kind::Type, "vt-old", 42).await;
    f.add_value(Kind::Flag, "vt-flag-old", 43).await;
    let p = f.voc_project().await;
    f.item_with(&p, "alpha hare", "vt-old", "", &["vt-flag-old"])
        .await
        .unwrap();
    f.item_with(&p, "beta caracal", "vt-old", "", &[]).await.unwrap();
    let other = f.item_with(&p, "gamma okapi", "bug", "", &[]).await.unwrap();
    let old = f.value_row(Kind::Type, "vt-old").await.unwrap();
    let history_before = f.history().await;
    let renamed = f.rename(Kind::Type, "vt-old", "vt-new").await;
    let flag_renamed = f.rename(Kind::Flag, "vt-flag-old", "vt-flag-new").await;
    let history_after = f.history().await;
    let items = f.item_rows().await;
    let new = f.value_row(Kind::Type, "vt-new").await;
    let old_after = f.value_row(Kind::Type, "vt-old").await;
    let old_again = f.add_value(Kind::Type, "vt-old", 44).await;
    f.clear_items().await;
    f.clear_test_values().await;
    assert_eq!((renamed, flag_renamed), (Outcome::Renamed(2), Outcome::Renamed(1)));
    assert_eq!(old_after, None, "the old name is deleted");
    assert_eq!(old_again, Outcome::Ok, "the old name is free");
    let new = new.expect("the new name exists");
    assert_eq!(
        (new.description.as_str(), new.position, new.archived, new.version),
        (old.description.as_str(), old.position, false, 1)
    );
    assert!(history_after.iter().filter(|row| history_before.contains(row)).count() == history_before.len());
    let mut added: Vec<(i64, &str, &str, Option<&str>)> = history_after
        .iter()
        .filter(|row| !history_before.contains(row))
        .map(|row| (row.1, row.4.as_str(), row.5.as_str(), row.6.as_deref()))
        .collect();
    added.sort();
    assert_eq!(
        added,
        [
            (2, "rename", r#"{"type": ["vt-old", "vt-new"]}"#, Some(OPERATOR)),
            (2, "rename", r#"{"type": ["vt-old", "vt-new"]}"#, Some(OPERATOR)),
            (
                3,
                "rename",
                r#"{"flags": [["vt-flag-old"], ["vt-flag-new"]]}"#,
                Some(OPERATOR)
            ),
        ]
    );
    let mut held: Vec<(&str, &[String])> = items.iter().map(|it| (it.2.as_str(), it.4.as_slice())).collect();
    held.sort();
    assert_eq!(
        held,
        [
            ("bug", &[][..]),
            ("vt-new", &[][..]),
            ("vt-new", &["vt-flag-new".to_string()][..])
        ]
    );
    assert_eq!(other.version, 1);
}

#[tokio::test]
async fn a_rename_refuses_before_it_writes() {
    let f = fixture().await;
    f.clear_test_values().await;
    f.add_value(Kind::Type, "vt-a", 40).await;
    f.add_value(Kind::Type, "vt-b", 41).await;
    f.add_value(Kind::Type, "vt-gone", 42).await;
    f.archive_value(Kind::Type, "vt-gone", true).await;
    let version = f.value_version(Kind::Type, "vt-a").await;
    let before = store::values(&f.pipe, Kind::Type).await.unwrap();
    let taken = f.rename(Kind::Type, "vt-a", "vt-b").await;
    let same = f.rename(Kind::Type, "vt-a", "vt-a").await;
    let stale = store::rename(&f.pipe, Kind::Type, "vt-a", "vt-c", version + 1, OPERATOR)
        .await
        .unwrap();
    let archived = f.rename(Kind::Type, "vt-gone", "vt-c").await;
    let gone = store::rename(&f.pipe, Kind::Type, "vt-none", "vt-c", 1, OPERATOR)
        .await
        .unwrap();
    let after = store::values(&f.pipe, Kind::Type).await.unwrap();
    let seeded = store::values(&f.pipe, Kind::Priority).await.unwrap().len();
    for n in seeded..MAX_PRIORITIES {
        assert_eq!(
            f.add_value(Kind::Priority, &format!("vt-cap-{n}"), 50).await,
            Outcome::Ok
        );
    }
    let full = f
        .rename(Kind::Priority, &format!("vt-cap-{seeded}"), "vt-cap-new")
        .await;
    let renamed_value = f.value_row(Kind::Priority, "vt-cap-new").await;
    f.clear_test_values().await;
    assert_eq!(
        [taken, same, stale, archived, gone, full],
        [
            Outcome::Taken,
            Outcome::SameValue,
            Outcome::Stale(version),
            Outcome::Archived,
            Outcome::Gone,
            Outcome::CapReached
        ]
    );
    assert_eq!(after, before);
    assert_eq!(renamed_value, None);
}

#[tokio::test]
async fn a_rename_cut_off_after_its_first_transaction_leaves_a_state_remap_and_delete_finish() {
    let f = fixture().await;
    f.clear_test_values().await;
    f.add_value(Kind::Type, "vt-old", 42).await;
    let p = f.voc_project().await;
    let held = f.item_with(&p, "alpha hare", "vt-old", "", &[]).await.unwrap();
    let items_before = f.item_rows().await;
    let history_before = f.history().await;
    let pool = testdb::test_pool().await.expect("live Postgres required");
    let mut holder = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM tracker.items WHERE title = $1 FOR UPDATE")
        .bind(&held.title)
        .execute(&mut *holder)
        .await
        .unwrap();
    let started = Instant::now();
    let cut = f.rename(Kind::Type, "vt-old", "vt-new").await;
    let took = started.elapsed();
    holder.rollback().await.unwrap();
    let old = f.value_row(Kind::Type, "vt-old").await;
    let new = f.value_row(Kind::Type, "vt-new").await;
    let items_cut = f.item_rows().await;
    let history_cut = f.history().await;
    let remapped = f.remap(Kind::Type, "vt-old", "vt-new").await;
    let deleted = f.delete_value(Kind::Type, "vt-old").await;
    let items_done = f.item_rows().await;
    let old_done = f.value_row(Kind::Type, "vt-old").await;
    f.clear_items().await;
    f.clear_test_values().await;
    assert_eq!(
        cut,
        Outcome::RenameUnfinished {
            remapped: None,
            cause: Box::new(Outcome::Busy)
        }
    );
    assert_waited_its_lock_timeout(took, "the rename's remap");
    let (old, new) = (old.expect("the old value stays"), new.expect("the new value exists"));
    assert_eq!((old.archived, old.version), (true, 2));
    assert_eq!((new.archived, new.version, new.position), (false, 1, 42));
    assert_eq!((items_cut, history_cut), (items_before, history_before));
    assert_eq!((remapped, deleted, old_done), (Outcome::Remapped(1), Outcome::Ok, None));
    assert_eq!(
        items_done.iter().map(|it| it.2.as_str()).collect::<Vec<_>>(),
        ["vt-new"]
    );
}

#[tokio::test]
async fn a_rename_blocked_in_its_first_transaction_is_busy_and_writes_nothing() {
    let f = fixture().await;
    f.clear_test_values().await;
    f.add_value(Kind::Type, "vt-old", 42).await;
    let before = store::values(&f.pipe, Kind::Type).await.unwrap();
    let pool = testdb::test_pool().await.expect("live Postgres required");
    let mut holder = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM tracker.types WHERE name = 'vt-old' FOR UPDATE")
        .execute(&mut *holder)
        .await
        .unwrap();
    let started = Instant::now();
    let busy = f.rename(Kind::Type, "vt-old", "vt-new").await;
    let took = started.elapsed();
    holder.rollback().await.unwrap();
    let after = store::values(&f.pipe, Kind::Type).await.unwrap();
    f.clear_test_values().await;
    assert_eq!(busy, Outcome::Busy);
    assert_waited_its_lock_timeout(took, "begin_rename");
    assert_eq!(after, before);
}

#[tokio::test]
async fn a_remap_waiting_for_a_pool_connection_past_its_budget_is_busy() {
    let f = fixture().await;
    // One pool connection and the production wait for it (`core/app` config: 30 s), held below.
    let config = pgpipe::Config {
        clients: 1,
        tx_connections: 1,
        connect_timeout: Duration::from_secs(5),
        tx_wait_timeout: Duration::from_secs(30),
        lock_timeout: Duration::from_millis(250),
        statement_timeout: Duration::from_secs(30),
    };
    let pipe = pgpipe::Pipe::new(&testdb::dsn(), config).unwrap();
    let held = pipe.transaction().await.unwrap();
    let started = Instant::now();
    let busy = store::remap(&pipe, Kind::Type, "vt-src", "vt-dst", 1, OPERATOR).await;
    let took = started.elapsed();
    drop(held);
    drop(f);
    assert_eq!(busy.unwrap(), Outcome::Busy);
    let waited = store::REMAP_BUDGET - Duration::from_millis(200);
    assert!(
        took >= waited && took < controlplane::INVOKE_DEADLINE,
        "the remap took {took:?}"
    );
}

#[tokio::test]
async fn a_rename_whose_delete_is_blocked_is_unfinished_with_its_items_moved() {
    let f = fixture().await;
    f.clear_test_values().await;
    f.add_value(Kind::Type, "vt-old", 42).await;
    let p = f.voc_project().await;
    let held = f.item_with(&p, "alpha hare", "vt-old", "", &[]).await.unwrap();
    let pool = testdb::test_pool().await.expect("live Postgres required");
    let mut item_holder = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM tracker.items WHERE title = $1 FOR UPDATE")
        .bind(&held.title)
        .execute(&mut *item_holder)
        .await
        .unwrap();
    // The remap waits on the held item, so begin_rename has committed: a FOR SHARE of the old row
    // lets the remap through and blocks the delete's FOR UPDATE.
    let block_the_delete = async {
        lock_waiter("remap_value").await;
        let mut row_holder = pool.begin().await.unwrap();
        sqlx::query("SELECT 1 FROM tracker.types WHERE name = 'vt-old' FOR SHARE")
            .execute(&mut *row_holder)
            .await
            .unwrap();
        item_holder.rollback().await.unwrap();
        row_holder
    };
    let (cut, row_holder) = tokio::join!(f.rename(Kind::Type, "vt-old", "vt-new"), block_the_delete);
    row_holder.rollback().await.unwrap();
    let old = f.value_row(Kind::Type, "vt-old").await;
    let items = f.item_rows().await;
    let deleted = f.delete_value(Kind::Type, "vt-old").await;
    f.clear_items().await;
    f.clear_test_values().await;
    assert_eq!(
        cut,
        Outcome::RenameUnfinished {
            remapped: Some(1),
            cause: Box::new(Outcome::Busy)
        }
    );
    assert!(old.expect("the old value stays").archived);
    assert_eq!(items.iter().map(|it| it.2.as_str()).collect::<Vec<_>>(), ["vt-new"]);
    assert_eq!(deleted, Outcome::Ok);
}

#[tokio::test]
async fn a_purge_sweep_and_a_remap_over_the_same_items_both_finish() {
    use std::sync::atomic::{AtomicBool, Ordering};

    use crate::purge::{sweep_tx, PER_FIRE};

    const PURGED: &str = "00000000-0000-4000-8000-00000000d00e";
    const LOW: &str = "00000000-0000-4000-8000-0000000000a1";
    const MID: &str = "00000000-0000-4000-8000-0000000000a2";
    const HIGH: &str = "00000000-0000-4000-8000-0000000000a3";
    let f = fixture().await;
    f.clear_test_values().await;
    f.add_value(Kind::Type, "vt-src", 40).await;
    f.add_value(Kind::Type, "vt-dst", 41).await;
    let p = f.voc_project().await;
    f.insert_item(LOW, &p, 1, "bug").await;
    f.insert_item(MID, &p, 2, "vt-src").await;
    f.insert_item(HIGH, &p, 3, "vt-src").await;
    let pool = testdb::test_pool().await.expect("live Postgres required");
    // The old sweep locked HIGH through its owner entry, then LOW and MID through its delegate entry.
    sqlx::query("UPDATE tracker.items SET delegate = $1::uuid WHERE id IN ($2::uuid, $3::uuid)")
        .bind(PURGED)
        .bind(LOW)
        .bind(MID)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE tracker.items SET owner = $1::uuid WHERE id = $2::uuid")
        .bind(PURGED)
        .bind(HIGH)
        .execute(&pool)
        .await
        .unwrap();
    f.archive_value(Kind::Type, "vt-src", true).await;
    let version = f.value_version(Kind::Type, "vt-src").await;
    sqlx::query("INSERT INTO tracker.purged_users (user_id) VALUES ($1::uuid)")
        .bind(PURGED)
        .execute(&pool)
        .await
        .unwrap();
    let mut holder = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM tracker.items WHERE id = $1::uuid FOR UPDATE")
        .bind(LOW)
        .execute(&mut *holder)
        .await
        .unwrap();
    let remap_done = AtomicBool::new(false);
    let sweep = async {
        let mut tx = pool.begin().await.unwrap();
        let swept = sweep_tx(&mut tx, PER_FIRE).await;
        if swept.is_ok() {
            tx.commit().await.unwrap();
        }
        swept.map_err(|e| sqlstate(&e))
    };
    let remap = async {
        lock_waiter("sweep_purged_users").await;
        let remapped = store::remap(&f.pipe, Kind::Type, "vt-src", "vt-dst", version, OPERATOR).await;
        remap_done.store(true, Ordering::SeqCst);
        remapped.map_err(|e| format!("{e:?}"))
    };
    let release = async {
        lock_waiter("sweep_purged_users").await;
        // Until the remap waits for HIGH holding MID (the old sweep) or finishes (one id order).
        for _ in 0..200 {
            let (waiting,): (i64,) = sqlx::query_as(
                "SELECT count(*) FROM pg_stat_activity WHERE wait_event_type = 'Lock' AND query LIKE '%remap_value%'",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            if waiting > 0 || remap_done.load(Ordering::SeqCst) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        holder.rollback().await.unwrap();
    };
    let (swept, remapped, ()) = tokio::join!(sweep, remap, release);
    let items = f.item_rows().await;
    sqlx::query("DELETE FROM tracker.purged_users WHERE user_id = $1::uuid")
        .bind(PURGED)
        .execute(&pool)
        .await
        .unwrap();
    f.clear_items().await;
    f.clear_test_values().await;
    assert!(swept.is_ok(), "the sweep failed: {swept:?}");
    assert_eq!(remapped, Ok(Outcome::Remapped(2)));
    let types: Vec<&str> = items.iter().map(|it| it.2.as_str()).collect();
    assert_eq!(types, ["bug", "vt-dst", "vt-dst"]);
}

#[tokio::test]
async fn a_purge_fire_locks_only_the_items_its_entries_may_change() {
    use crate::purge::sweep_tx;

    // Sorts before any other tombstone, so a fire of two takes it.
    const PURGED: &str = "00000000-0000-0000-0000-000000000001";
    const IDS: [&str; 3] = [
        "00000000-0000-4000-8000-0000000000b1",
        "00000000-0000-4000-8000-0000000000b2",
        "00000000-0000-4000-8000-0000000000b3",
    ];
    let f = fixture().await;
    let p = f.voc_project().await;
    for (n, id) in IDS.iter().enumerate() {
        f.insert_item(id, &p, n as i64 + 1, "bug").await;
    }
    let pool = testdb::test_pool().await.expect("live Postgres required");
    sqlx::query("UPDATE tracker.items SET owner = $1::uuid")
        .bind(PURGED)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO tracker.purged_users (user_id) VALUES ($1::uuid)")
        .bind(PURGED)
        .execute(&pool)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    let swept = sweep_tx(&mut tx, 2).await;
    let mut lock = Vec::new();
    for id in IDS {
        let locked = sqlx::query("SELECT 1 FROM tracker.items WHERE id = $1::uuid FOR UPDATE NOWAIT")
            .bind(id)
            .execute(&pool)
            .await;
        lock.push(locked.map(|_| ()).map_err(|e| sqlstate(&e)));
    }
    tx.rollback().await.unwrap();
    sqlx::query("DELETE FROM tracker.purged_users WHERE user_id = $1::uuid")
        .bind(PURGED)
        .execute(&pool)
        .await
        .unwrap();
    f.clear_items().await;
    // The owner entry clears the two lowest ids; the third, past the fire's bound, stays free.
    assert_eq!(swept.map_err(|e| sqlstate(&e)), Ok(2));
    let busy = Err(Some("55P03".to_string()));
    assert_eq!(lock, [busy.clone(), busy, Ok(())]);
}

#[tokio::test]
async fn an_item_purge_entry_changes_only_the_items_the_sweep_locked() {
    const PURGED: &str = "00000000-0000-4000-8000-00000000d0e1";
    const LOW: &str = "00000000-0000-4000-8000-0000000000c1";
    const HIGH: &str = "00000000-0000-4000-8000-0000000000c2";
    let f = fixture().await;
    let p = f.voc_project().await;
    f.insert_item(LOW, &p, 1, "bug").await;
    f.insert_item(HIGH, &p, 2, "bug").await;
    let pool = testdb::test_pool().await.expect("live Postgres required");
    sqlx::query(
        "UPDATE tracker.items SET owner = $1::uuid, claimed_by = $1::uuid, state = 'in-progress', \
         claim_token = gen_random_uuid(), claim_expires_at = now() + interval '1 hour'",
    )
    .bind(PURGED)
    .execute(&pool)
    .await
    .unwrap();
    let mut done = Vec::new();
    for (col, action) in [("owner", "clear-item"), ("claimed_by", "release-claim")] {
        let (n,): (i64,) =
            sqlx::query_as("SELECT tracker.purge_entry('items', $1, $2, ARRAY[$3::uuid], 10, ARRAY[$4::uuid])")
                .bind(col)
                .bind(action)
                .bind(PURGED)
                .bind(HIGH)
                .fetch_one(&pool)
                .await
                .unwrap();
        done.push(n);
    }
    let left: Vec<(String, Option<String>, Option<String>)> =
        sqlx::query_as("SELECT id::text, owner::text, claimed_by::text FROM tracker.items ORDER BY id")
            .fetch_all(&pool)
            .await
            .unwrap();
    f.clear_items().await;
    // LOW matches both entries but is not in the locked set, so both leave it.
    assert_eq!(done, [1, 1]);
    assert_eq!(
        left,
        [
            (LOW.to_string(), Some(PURGED.to_string()), Some(PURGED.to_string())),
            (HIGH.to_string(), None, None)
        ]
    );
}
