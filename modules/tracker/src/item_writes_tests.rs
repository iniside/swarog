//! The item writes against the local Postgres, the in-memory authz and the in-memory directory.

use opsapi::{Error, Status};
use sqlx::PgPool;
use trackerapi::{
    Item, Items, User, CONTRIBUTOR_ROLE, MAINTAINER_ROLE, STATE_BLOCKED, STATE_DUPLICATE, STATE_IN_PROGRESS, STATE_NEEDS_DECISION,
    STATE_OPEN, VIEWER_ROLE,
};

use crate::item_writes::{SetFields, MAY_NOT_DECIDE, NOTHING_TO_CHANGE, REPEATED_CLEAR, SUBJECT_NEEDED, SUBJECT_UNUSED};
use crate::items::{MAY_NOT_WRITE, UNKNOWN_ITEM};
use crate::test_support::{assert_refused, fixture, new_item, who, Fixture, ALICE, BOB, CAROL};

async fn pool() -> PgPool {
    testdb::test_pool().await.expect("live Postgres required")
}

/// `(actor, on_behalf_of, model, reason, changes)` of every history row of the item after its create.
async fn writes(pool: &PgPool, item_id: &str) -> Vec<(Option<String>, Option<String>, String, String, String)> {
    sqlx::query_as(
        "SELECT actor::text, on_behalf_of::text, model, reason, changes::text FROM tracker.item_history \
         WHERE item_id = $1::uuid AND version > 1 ORDER BY version",
    )
    .bind(item_id)
    .fetch_all(pool)
    .await
    .unwrap()
}

/// A granted project of ALICE keyed `SWG` in which BOB and CAROL contribute; its id.
async fn project(f: &Fixture) -> String {
    let id = f.create(ALICE, "SWG", false).await.unwrap().id;
    f.authz.grants(BOB, &id, CONTRIBUTOR_ROLE);
    f.authz.grants(CAROL, &id, CONTRIBUTOR_ROLE);
    id
}

/// A field write of `item` at its version, every field not given.
fn fields(item: &Item) -> SetFields {
    SetFields {
        key: item.key.clone(),
        expected_version: item.version,
        title: String::new(),
        body: String::new(),
        item_type: String::new(),
        priority: String::new(),
        flags: Vec::new(),
        area: String::new(),
        owner: String::new(),
        delegate: String::new(),
        clear: Vec::new(),
        on_behalf_of: String::new(),
        model: String::new(),
    }
}

async fn set_fields(f: &Fixture, user: &str, write: SetFields) -> Result<Item, Error> {
    let SetFields { key, expected_version, title, body, item_type, priority, flags, area, owner, delegate, clear, on_behalf_of, model } =
        write;
    let items: &dyn Items = &f.projects;
    items
        .set_fields(who(user), key, expected_version, title, body, item_type, priority, flags, area, owner, delegate, clear, on_behalf_of, model)
        .await
}

/// `item` to `state` at its version, with no `model`.
async fn set_state(f: &Fixture, user: &str, item: &Item, state: &str, subject: &str, on_behalf_of: &str) -> Result<Item, Error> {
    let items: &dyn Items = &f.projects;
    items
        .set_state(who(user), item.key.clone(), item.version, state.into(), subject.into(), on_behalf_of.into(), String::new())
        .await
}

async fn get(f: &Fixture, key: &str) -> Item {
    let items: &dyn Items = &f.projects;
    items.get_item(who(ALICE), key.into()).await.unwrap()
}

#[tokio::test]
async fn a_stale_version_is_conflict_and_each_write_writes_one_history_row() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f).await;
    let item = f.create_item(ALICE, new_item(&swg, "t")).await.unwrap();

    let mut write = fields(&item);
    write.title = "new".into();
    write.on_behalf_of = "Carol#0003".into();
    write.model = "model-1".into();
    let titled = set_fields(&f, BOB, write).await.unwrap();
    assert_eq!((titled.title.as_str(), titled.version), ("new", 2));
    assert_eq!(get(&f, &item.key).await, titled);

    let mut stale = fields(&item);
    stale.title = "stale".into();
    assert_refused(set_fields(&f, BOB, stale).await, Status::Conflict, "expected_version: the item is at version 2");
    assert_refused(
        set_state(&f, BOB, &item, STATE_IN_PROGRESS, "", "").await,
        Status::Conflict,
        "expected_version: the item is at version 2",
    );

    let items: &dyn Items = &f.projects;
    let started = items
        .set_state(who(BOB), item.key.clone(), 2, STATE_IN_PROGRESS.into(), String::new(), String::new(), "model-2".into())
        .await
        .unwrap();
    assert_eq!((started.state.as_str(), started.version), (STATE_IN_PROGRESS, 3));
    assert_eq!(get(&f, &item.key).await, started);

    let rows = writes(&pool, &item.id).await;
    assert_eq!(
        rows,
        [
            (Some(BOB.into()), Some(CAROL.into()), "model-1".into(), "set-fields".into(), r#"{"title": ["t", "new"]}"#.into()),
            (Some(BOB.into()), None, "model-2".into(), "set-state".into(), r#"{"state": ["open", "in-progress"]}"#.into()),
        ]
    );
}

#[tokio::test]
async fn clear_clears_the_named_fields_and_refuses_a_bad_name() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f).await;
    let core = f.projects.add_area(who(ALICE), swg.clone(), "core".into()).await.unwrap();
    let mut new = new_item(&swg, "t");
    new.body = "b".into();
    new.priority = "now".into();
    new.flags = vec!["security".into()];
    new.area = core.id.clone();
    new.delegate = "Bob#0002".into();
    let item = f.create_item(ALICE, new).await.unwrap();

    let mut write = fields(&item);
    write.clear = vec!["delegate".into(), "priority".into()];
    let cleared = set_fields(&f, ALICE, write).await.unwrap();
    assert_eq!((cleared.delegate.as_str(), cleared.priority.as_str(), cleared.version), ("", "", 2));
    let mut write = fields(&cleared);
    write.clear = vec!["body".into(), "flags".into(), "area".into()];
    let emptied = set_fields(&f, ALICE, write).await.unwrap();
    assert_eq!((emptied.body.as_str(), emptied.area.as_str(), emptied.flags.len()), ("", "", 0));
    assert_eq!(get(&f, &item.key).await, emptied);
    let changes: Vec<String> = writes(&pool, &item.id).await.into_iter().map(|row| row.4).collect();
    assert_eq!(
        changes,
        [
            format!(r#"{{"delegate": ["{BOB}", null], "priority": ["now", null]}}"#),
            format!(r#"{{"area": ["{}", null], "body": ["b", ""], "flags": [["security"], []]}}"#, core.id),
        ]
    );

    let mut write = fields(&emptied);
    write.clear = vec!["delegate".into()];
    assert_refused(set_fields(&f, ALICE, write).await, Status::Invalid, NOTHING_TO_CHANGE);
    let mut write = fields(&emptied);
    write.delegate = "Bob#0002".into();
    write.clear = vec!["delegate".into()];
    assert_refused(set_fields(&f, ALICE, write).await, Status::Invalid, "delegate: both given and cleared");
    let mut write = fields(&emptied);
    write.clear = vec!["owner".into()];
    assert_refused(set_fields(&f, ALICE, write).await, Status::Invalid, "clear: each one of delegate, area, flags, body, priority");
    let mut write = fields(&emptied);
    write.clear = vec!["body".into(), "body".into()];
    assert_refused(set_fields(&f, ALICE, write).await, Status::Invalid, REPEATED_CLEAR);
    assert_eq!(get(&f, &item.key).await.version, 3);
}

#[tokio::test]
async fn a_write_that_changes_nothing_is_invalid() {
    let f = fixture().await;
    let swg = project(&f).await;
    let item = f.create_item(ALICE, new_item(&swg, "t")).await.unwrap();
    assert_refused(set_fields(&f, BOB, fields(&item)).await, Status::Invalid, NOTHING_TO_CHANGE);
    let mut write = fields(&item);
    write.title = "t".into();
    write.item_type = "bug".into();
    write.owner = "Alice#0001".into();
    assert_refused(set_fields(&f, BOB, write).await, Status::Invalid, NOTHING_TO_CHANGE);
    assert_refused(set_state(&f, BOB, &item, STATE_OPEN, "", "").await, Status::Invalid, NOTHING_TO_CHANGE);
    assert_eq!(get(&f, &item.key).await, item);
}

#[tokio::test]
async fn a_flag_kept_after_its_archive_stays_and_one_added_is_refused() {
    let f = fixture().await;
    let pool = pool().await;
    sqlx::query("INSERT INTO tracker.flags (name, position) VALUES ('test-kept', 98) ON CONFLICT (name) DO UPDATE SET archived = false")
        .execute(&pool)
        .await
        .unwrap();
    let swg = project(&f).await;
    let mut new = new_item(&swg, "flagged");
    new.flags = vec!["test-kept".into()];
    let flagged = f.create_item(ALICE, new).await.unwrap();
    let plain = f.create_item(ALICE, new_item(&swg, "plain")).await.unwrap();
    sqlx::query("UPDATE tracker.flags SET archived = true WHERE name = 'test-kept'").execute(&pool).await.unwrap();

    let mut write = fields(&flagged);
    write.flags = vec!["test-kept".into(), "security".into()];
    assert_eq!(set_fields(&f, BOB, write).await.unwrap().flags, ["test-kept", "security"]);
    let mut write = fields(&plain);
    write.flags = vec!["test-kept".into()];
    let err = set_fields(&f, BOB, write).await.unwrap_err();
    assert_eq!(err.status, Status::Invalid);
    assert!(err.msg.starts_with("flags: each one of ") && !err.msg.contains("test-kept"), "{}", err.msg);
    assert_eq!(get(&f, &plain.key).await, plain);

    sqlx::query("DELETE FROM tracker.items").execute(&pool).await.unwrap();
    sqlx::query("DELETE FROM tracker.flags WHERE name = 'test-kept'").execute(&pool).await.unwrap();
}

#[tokio::test]
async fn an_archived_area_is_refused() {
    let f = fixture().await;
    let swg = project(&f).await;
    let old = f.projects.add_area(who(ALICE), swg.clone(), "old".into()).await.unwrap();
    let api = f.projects.add_area(who(ALICE), swg.clone(), "api".into()).await.unwrap();
    f.projects.archive_area(who(ALICE), swg.clone(), old.id.clone()).await.unwrap();
    let item = f.create_item(ALICE, new_item(&swg, "t")).await.unwrap();
    let mut write = fields(&item);
    write.area = old.id.clone();
    let msg = format!("area: archived; one of {} (api)", api.id);
    assert_refused(set_fields(&f, BOB, write).await, Status::Invalid, &msg);
    let mut write = fields(&item);
    write.area = api.id.clone();
    assert_eq!(set_fields(&f, BOB, write).await.unwrap().area, api.id);
}

#[tokio::test]
async fn leaving_needs_decision_needs_decide_held_by_the_caller() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f).await;
    let item = f.create_item(ALICE, new_item(&swg, "t")).await.unwrap();

    let waiting = set_state(&f, BOB, &item, STATE_NEEDS_DECISION, "which way?", "Carol#0003").await.unwrap();
    assert_eq!((waiting.state.as_str(), waiting.decision_subject.as_str()), (STATE_NEEDS_DECISION, "which way?"));
    assert_eq!((waiting.owner.as_str(), waiting.on_behalf_of.as_str()), ("Carol#0003", ""));
    assert_eq!(get(&f, &item.key).await, waiting);
    let entered = writes(&pool, &item.id).await.remove(0);
    let changes = format!(
        r#"{{"owner": ["{ALICE}", "{CAROL}"], "state": ["open", "needs-decision"], "decision_subject": [null, "which way?"]}}"#
    );
    assert_eq!(entered, (Some(BOB.into()), Some(CAROL.into()), String::new(), "set-state".into(), changes));

    assert_refused(set_state(&f, BOB, &waiting, STATE_OPEN, "", "").await, Status::Forbidden, MAY_NOT_DECIDE);
    f.authz.grants(CAROL, &swg, MAINTAINER_ROLE);
    assert_refused(set_state(&f, BOB, &waiting, STATE_OPEN, "", "Carol#0003").await, Status::Forbidden, MAY_NOT_DECIDE);
    assert_eq!(get(&f, &item.key).await, waiting);

    let decided = set_state(&f, CAROL, &waiting, STATE_OPEN, "", "").await.unwrap();
    assert_eq!((decided.state.as_str(), decided.decision_subject.as_str(), decided.version), (STATE_OPEN, "", 3));
    let left = writes(&pool, &item.id).await.remove(1);
    assert_eq!(left.4, r#"{"state": ["needs-decision", "open"], "decision_subject": ["which way?", null]}"#);
}

#[tokio::test]
async fn the_subject_goes_with_needs_decision_and_linked_states_are_refused() {
    let f = fixture().await;
    let swg = project(&f).await;
    let item = f.create_item(ALICE, new_item(&swg, "t")).await.unwrap();
    assert_refused(set_state(&f, BOB, &item, STATE_NEEDS_DECISION, "", "").await, Status::Invalid, SUBJECT_NEEDED);
    assert_refused(set_state(&f, BOB, &item, STATE_IN_PROGRESS, "q", "").await, Status::Invalid, SUBJECT_UNUSED);
    let err = set_state(&f, BOB, &item, "closed", "", "").await.unwrap_err();
    assert!(err.status == Status::Invalid && err.msg.starts_with("state: not one of ") && err.msg.contains(STATE_OPEN), "{err:?}");
    assert_refused(
        set_state(&f, BOB, &item, STATE_DUPLICATE, "", "").await,
        Status::Invalid,
        "state: duplicate needs an outgoing duplicates link",
    );
    assert_refused(
        set_state(&f, BOB, &item, STATE_BLOCKED, "", "").await,
        Status::Invalid,
        "state: blocked needs an incoming blocks link",
    );
    assert_eq!(get(&f, &item.key).await, item);
}

#[tokio::test]
async fn a_viewer_may_not_write_and_a_non_reader_finds_no_item() {
    let f = fixture().await;
    let id = f.create(ALICE, "SWG", false).await.unwrap().id;
    let item = f.create_item(ALICE, new_item(&id, "t")).await.unwrap();
    let mut write = fields(&item);
    write.title = "new".into();
    assert_refused(set_fields(&f, BOB, write).await, Status::NotFound, UNKNOWN_ITEM);
    assert_refused(set_state(&f, BOB, &item, STATE_IN_PROGRESS, "", "").await, Status::NotFound, UNKNOWN_ITEM);
    f.authz.grants(BOB, &id, VIEWER_ROLE);
    let mut write = fields(&item);
    write.title = "new".into();
    assert_refused(set_fields(&f, BOB, write).await, Status::Forbidden, MAY_NOT_WRITE);
    assert_refused(set_state(&f, BOB, &item, STATE_IN_PROGRESS, "", "").await, Status::Forbidden, MAY_NOT_WRITE);
    assert_eq!(get(&f, &item.key).await, item);
}
