//! The vocabulary read against the local Postgres.

use opsapi::{Identity, Status};
use pgpipe::tokio_postgres::types::Type;
use trackerapi::{Items, User, VocabularyValue, CONTRIBUTOR_ROLE};

use crate::service::MISSING_USER;
use crate::test_support::{assert_refused, fixture, new_item, who, Fixture, ALICE, BOB};
use crate::vocabulary_store::{self as store, Kind, Outcome, ValueRow, MAX_PRIORITIES};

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
            .execute(&sql, &[(&name, Type::TEXT), (&position, Type::INT2), (&archived, Type::BOOL)])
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
        ]
    );
    assert_eq!(names(&vocabulary.flags), [("security", false), ("unconfirmed", false)]);
    assert_eq!(
        names(&vocabulary.priorities),
        [("now", false), ("next", false), ("later", false), ("zz-archived", true)]
    );
    let later = &vocabulary.priorities[2];
    assert_eq!((later.description.as_str(), later.position), ("With a decision record, replaces Deferred.", 3));
}

#[tokio::test]
async fn the_vocabulary_needs_a_user_identity() {
    let f = fixture().await;
    assert_refused(f.projects.vocabulary(Identity::none()).await, Status::Invalid, MISSING_USER);
}

impl Fixture {
    async fn value_row(&self, kind: Kind, name: &str) -> Option<ValueRow> {
        store::values(&self.pipe, kind).await.unwrap().into_iter().find(|v| v.name == name)
    }

    async fn value_version(&self, kind: Kind, name: &str) -> i32 {
        self.value_row(kind, name).await.expect("the value exists").version
    }

    async fn add_value(&self, kind: Kind, name: &str, position: i16) -> Outcome {
        store::add(&self.pipe, kind, name, "test", position).await.unwrap()
    }

    async fn archive_value(&self, kind: Kind, name: &str, archived: bool) -> Outcome {
        let version = self.value_version(kind, name).await;
        store::set_archived(&self.pipe, kind, name, version, archived).await.unwrap()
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
    assert_eq!((flag.description.as_str(), flag.position, flag.archived, flag.version), ("test", 41, false, 1));
}

#[tokio::test]
async fn the_count_cap_counts_archived_values_and_a_delete_frees_a_slot() {
    let f = fixture().await;
    f.clear_test_values().await;
    let seeded = store::values(&f.pipe, Kind::Priority).await.unwrap().len();
    for n in seeded..MAX_PRIORITIES {
        assert_eq!(f.add_value(Kind::Priority, &format!("vt-cap-{n}"), 50).await, Outcome::Ok);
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
        [Outcome::CapReached, Outcome::Ok, Outcome::CapReached, Outcome::Ok, Outcome::Ok, Outcome::CapReached]
    );
}

#[tokio::test]
async fn an_edit_is_compare_and_set_on_the_version() {
    let f = fixture().await;
    f.clear_test_values().await;
    f.add_value(Kind::Flag, "vt-edit", 40).await;
    let edit = |version, description: &'static str, position| store::edit(&f.pipe, Kind::Flag, "vt-edit", version, description, position);
    let edited = edit(1, "new words", 42).await.unwrap();
    let row = f.value_row(Kind::Flag, "vt-edit").await.unwrap();
    let stale = edit(1, "other words", 42).await.unwrap();
    let unchanged = edit(1, "new words", 42).await.unwrap();
    let gone = store::edit(&f.pipe, Kind::Flag, "vt-absent", 1, "x", 1).await.unwrap();
    let after = f.value_row(Kind::Flag, "vt-edit").await.unwrap();
    f.clear_test_values().await;
    assert_eq!(edited, Outcome::Ok);
    assert_eq!((row.description.as_str(), row.position, row.version), ("new words", 42, 2));
    assert_eq!((stale, unchanged, gone), (Outcome::Stale(2), Outcome::NoOp, Outcome::Gone));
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
    let gone = store::set_archived(&f.pipe, Kind::Type, "vt-absent", 1, true).await.unwrap();
    let row = f.value_row(Kind::Type, "vt-arch").await.unwrap();
    f.clear_test_values().await;
    assert_eq!(
        [unarchive_live, archived, again, stale, unarchived, gone],
        [Outcome::NoOp, Outcome::Ok, Outcome::NoOp, Outcome::Stale(2), Outcome::Ok, Outcome::Gone]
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
    assert!(err.status == Status::Invalid && err.msg.starts_with("item_type: not one of ") && !err.msg.contains("vt-kept"), "{err:?}");
    assert_eq!(read, holder);
    let retitled = retitled.unwrap();
    assert_eq!((retitled.title.as_str(), retitled.item_type.as_str()), ("alpha hare renamed", "vt-kept"));
    assert_eq!(unarchived, Outcome::Ok);
    assert_eq!(writable.unwrap().item_type, "vt-kept");
}

#[tokio::test]
async fn a_delete_takes_only_an_archived_value_no_item_holds() {
    let f = fixture().await;
    f.clear_test_values().await;
    let values = [(Kind::Type, "vt-del-type"), (Kind::Priority, "vt-del-prio"), (Kind::Flag, "vt-del-flag")];
    for (kind, name) in values {
        f.add_value(kind, name, 40).await;
    }
    let p = f.voc_project().await;
    f.item_with(&p, "alpha hare", "vt-del-type", "vt-del-prio", &["vt-del-flag"]).await.unwrap();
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
    let before: Vec<String> = items.ready(who(BOB), p.clone(), 0).await.unwrap().items.into_iter().map(|it| it.key).collect();
    let moved = store::edit(&f.pipe, Kind::Priority, "vt-first", 1, "test", 42).await.unwrap();
    let after: Vec<String> = items.ready(who(BOB), p.clone(), 0).await.unwrap().items.into_iter().map(|it| it.key).collect();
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
    sqlx::query("SELECT * FROM tracker.add_value('priority', 'vt-held', '', 50::smallint, 16)").execute(&mut *tx).await.unwrap();
    let waited = store::add(&f.pipe, Kind::Priority, "vt-other", "", 50).await;
    tx.rollback().await.unwrap();
    f.clear_test_values().await;
    assert!(waited.is_err(), "{waited:?}");
}

#[tokio::test]
async fn the_vocabulary_and_a_refusal_order_a_position_tie_bytewise() {
    let f = fixture().await;
    f.clear_test_values().await;
    // A collation that skips the hyphen puts "vt-ab" first, a bytewise one "vt-a-c".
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
