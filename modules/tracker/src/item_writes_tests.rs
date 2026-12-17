//! The item writes against the local Postgres, the in-memory authz and the in-memory directory.

use opsapi::{Error, Status};
use sqlx::PgPool;
use trackerapi::{
    Item, Items, User, CLEARABLE, CONTRIBUTOR_ROLE, MAINTAINER_ROLE, STATE_BLOCKED, STATE_DUPLICATE, STATE_IN_PROGRESS,
    STATE_NEEDS_DECISION, STATE_OPEN, VIEWER_ROLE,
};

use crate::item_writes::{
    SetFields, MAY_NOT_DECIDE, NOTHING_TO_CHANGE, NO_VERSION, REPEATED_CLEAR, SUBJECT_NEEDED, SUBJECT_UNUSED,
};
use crate::items::{AGENT_FOR_OWNER, MAY_NOT_WRITE, UNKNOWN_ITEM};
use crate::service::USER_PURGED;
use crate::test_support::{assert_refused, fixture, new_item, who, Fixture, AGENT, AGENT2, ALICE, BOB, CAROL};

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
    let SetFields {
        key,
        expected_version,
        title,
        body,
        item_type,
        priority,
        flags,
        area,
        owner,
        delegate,
        clear,
        on_behalf_of,
        model,
    } = write;
    let items: &dyn Items = &f.projects;
    items
        .set_fields(
            who(user),
            key,
            expected_version,
            title,
            body,
            item_type,
            priority,
            flags,
            area,
            owner,
            delegate,
            clear,
            on_behalf_of,
            model,
        )
        .await
}

/// `item` to `state` at its version, with no `model`.
async fn set_state(
    f: &Fixture,
    user: &str,
    item: &Item,
    state: &str,
    subject: &str,
    on_behalf_of: &str,
) -> Result<Item, Error> {
    let items: &dyn Items = &f.projects;
    let none = String::new;
    items
        .set_state(
            who(user),
            item.key.clone(),
            item.version,
            state.into(),
            subject.into(),
            none(),
            none(),
            none(),
            on_behalf_of.into(),
            none(),
        )
        .await
}

async fn get(f: &Fixture, key: &str) -> Item {
    let items: &dyn Items = &f.projects;
    items.get_item(who(ALICE), key.into()).await.unwrap().item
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
    assert_refused(
        set_fields(&f, BOB, stale).await,
        Status::Conflict,
        "expected_version: the item is at version 2",
    );
    assert_refused(
        set_state(&f, BOB, &item, STATE_IN_PROGRESS, "", "").await,
        Status::Conflict,
        "expected_version: the item is at version 2",
    );

    let mut stale = fields(&item);
    stale.title = "stale".into();
    stale.on_behalf_of = "Nobody#9999".into();
    assert_refused(
        set_fields(&f, BOB, stale).await,
        Status::Conflict,
        "expected_version: the item is at version 2",
    );
    assert_refused(
        set_state(&f, BOB, &item, STATE_IN_PROGRESS, "", "Nobody#9999").await,
        Status::Conflict,
        "expected_version: the item is at version 2",
    );

    let items: &dyn Items = &f.projects;
    let none = String::new;
    let started = items
        .set_state(
            who(BOB),
            item.key.clone(),
            2,
            STATE_IN_PROGRESS.into(),
            none(),
            none(),
            none(),
            none(),
            none(),
            "model-2".into(),
        )
        .await
        .unwrap();
    assert_eq!((started.state.as_str(), started.version), (STATE_IN_PROGRESS, 3));
    assert_eq!(get(&f, &item.key).await, started);

    let rows = writes(&pool, &item.id).await;
    assert_eq!(
        rows,
        [
            (
                Some(BOB.into()),
                Some(CAROL.into()),
                "model-1".into(),
                "set-fields".into(),
                r#"{"title": ["t", "new"]}"#.into()
            ),
            (
                Some(BOB.into()),
                None,
                "model-2".into(),
                "set-state".into(),
                r#"{"state": ["open", "in-progress"]}"#.into()
            ),
        ]
    );
}

#[tokio::test]
async fn every_clearable_field_clears_and_clear_refuses_a_bad_name() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f).await;
    let core = f
        .projects
        .add_area(who(ALICE), swg.clone(), "core".into())
        .await
        .unwrap();
    let mut last = None;
    for name in CLEARABLE {
        let item = f.create_item(ALICE, new_item(&swg, name)).await.unwrap();
        let mut write = fields(&item);
        match name {
            "delegate" => write.delegate = "Bob#0002".into(),
            "area" => write.area = core.id.clone(),
            "flags" => write.flags = vec!["security".into()],
            "body" => write.body = "b".into(),
            "priority" => write.priority = "now".into(),
            other => panic!("no value to set for the clearable {other}"),
        }
        let value = |item: &Item| match name {
            "delegate" => item.delegate.clone(),
            "area" => item.area.clone(),
            "flags" => item.flags.join(","),
            "body" => item.body.clone(),
            _ => item.priority.clone(),
        };
        let set = set_fields(&f, ALICE, write).await.unwrap();
        assert!(!value(&set).is_empty(), "{name}");
        let mut write = fields(&set);
        write.clear = vec![name.into()];
        let cleared = set_fields(&f, ALICE, write).await.unwrap();
        assert_eq!((value(&cleared).as_str(), cleared.version), ("", 3), "{name}");
        assert_eq!(get(&f, &item.key).await, cleared);
        let changes = writes(&pool, &item.id).await.remove(1).4;
        assert!(changes.starts_with(&format!(r#"{{"{name}": ["#)), "{name}: {changes}");
        let mut write = fields(&cleared);
        write.clear = vec![name.into()];
        assert_refused(set_fields(&f, ALICE, write).await, Status::Invalid, NOTHING_TO_CHANGE);
        last = Some(cleared);
    }
    let emptied = last.unwrap();

    let mut write = fields(&emptied);
    write.delegate = "Bob#0002".into();
    write.clear = vec!["delegate".into()];
    assert_refused(
        set_fields(&f, ALICE, write).await,
        Status::Invalid,
        "delegate: both given and cleared",
    );
    let mut write = fields(&emptied);
    write.clear = vec!["owner".into()];
    let msg = format!("clear: each one of {}", CLEARABLE.join(", "));
    assert_refused(set_fields(&f, ALICE, write).await, Status::Invalid, &msg);
    let mut write = fields(&emptied);
    write.clear = vec!["body".into(), "body".into()];
    assert_refused(set_fields(&f, ALICE, write).await, Status::Invalid, REPEATED_CLEAR);
    assert_eq!(get(&f, &emptied.key).await, emptied);
}

#[tokio::test]
async fn a_write_that_changes_nothing_is_invalid() {
    let f = fixture().await;
    let swg = project(&f).await;
    let item = f.create_item(ALICE, new_item(&swg, "t")).await.unwrap();
    assert_refused(
        set_fields(&f, BOB, fields(&item)).await,
        Status::Invalid,
        NOTHING_TO_CHANGE,
    );
    let mut write = fields(&item);
    write.title = "t".into();
    write.item_type = "bug".into();
    write.owner = "Alice#0001".into();
    assert_refused(set_fields(&f, BOB, write).await, Status::Invalid, NOTHING_TO_CHANGE);
    assert_refused(
        set_state(&f, BOB, &item, STATE_OPEN, "", "").await,
        Status::Invalid,
        NOTHING_TO_CHANGE,
    );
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
    sqlx::query("UPDATE tracker.flags SET archived = true WHERE name = 'test-kept'")
        .execute(&pool)
        .await
        .unwrap();

    let mut write = fields(&flagged);
    write.flags = vec!["test-kept".into(), "security".into()];
    assert_eq!(
        set_fields(&f, BOB, write).await.unwrap().flags,
        ["security", "test-kept"]
    );
    let mut write = fields(&plain);
    write.flags = vec!["test-kept".into()];
    let err = set_fields(&f, BOB, write).await.unwrap_err();
    assert_eq!(err.status, Status::Invalid);
    assert!(
        err.msg.starts_with("flags: each one of ") && !err.msg.contains("test-kept"),
        "{}",
        err.msg
    );
    assert_eq!(get(&f, &plain.key).await, plain);

    sqlx::query("DELETE FROM tracker.items").execute(&pool).await.unwrap();
    sqlx::query("DELETE FROM tracker.flags WHERE name = 'test-kept'")
        .execute(&pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn an_archived_area_is_refused() {
    let f = fixture().await;
    let swg = project(&f).await;
    let old = f
        .projects
        .add_area(who(ALICE), swg.clone(), "old".into())
        .await
        .unwrap();
    let api = f
        .projects
        .add_area(who(ALICE), swg.clone(), "api".into())
        .await
        .unwrap();
    f.projects
        .archive_area(who(ALICE), swg.clone(), old.id.clone())
        .await
        .unwrap();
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

    let waiting = set_state(&f, BOB, &item, STATE_NEEDS_DECISION, "which way?", "Carol#0003")
        .await
        .unwrap();
    assert_eq!(
        (waiting.state.as_str(), waiting.decision_subject.as_str()),
        (STATE_NEEDS_DECISION, "which way?")
    );
    assert_eq!(
        (waiting.owner.as_str(), waiting.on_behalf_of.as_str()),
        ("Carol#0003", "")
    );
    assert_eq!(get(&f, &item.key).await, waiting);
    let entered = writes(&pool, &item.id).await.remove(0);
    let changes = format!(
        r#"{{"owner": ["{ALICE}", "{CAROL}"], "state": ["open", "needs-decision"], "decision_subject": [null, "which way?"]}}"#
    );
    assert_eq!(
        entered,
        (
            Some(BOB.into()),
            Some(CAROL.into()),
            String::new(),
            "set-state".into(),
            changes
        )
    );

    assert_refused(
        set_state(&f, BOB, &waiting, STATE_OPEN, "", "").await,
        Status::Forbidden,
        MAY_NOT_DECIDE,
    );
    f.authz.grants(CAROL, &swg, MAINTAINER_ROLE);
    assert_refused(
        set_state(&f, BOB, &waiting, STATE_OPEN, "", "Carol#0003").await,
        Status::Forbidden,
        MAY_NOT_DECIDE,
    );
    assert_eq!(get(&f, &item.key).await, waiting);

    let items: &dyn Items = &f.projects;
    let none = String::new;
    let decided = items
        .set_state(
            who(CAROL),
            item.key.clone(),
            2,
            STATE_OPEN.into(),
            none(),
            none(),
            "left".into(),
            none(),
            none(),
            none(),
        )
        .await
        .unwrap();
    assert_eq!(
        (
            decided.state.as_str(),
            decided.decision_subject.as_str(),
            decided.version
        ),
        (STATE_OPEN, "", 3)
    );
    let left = writes(&pool, &item.id).await.remove(1);
    let decision: String = sqlx::query_scalar("SELECT id::text FROM tracker.decisions WHERE item_id = $1::uuid")
        .bind(&item.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    let changes = format!(
        r#"{{"state": ["needs-decision", "open"], "decision": [null, "{decision}"], "decision_subject": ["which way?", null]}}"#
    );
    assert_eq!(left.4, changes);
}

#[tokio::test]
async fn the_subject_goes_with_needs_decision_and_linked_states_need_their_links() {
    let f = fixture().await;
    let swg = project(&f).await;
    let item = f.create_item(ALICE, new_item(&swg, "t")).await.unwrap();
    assert_refused(
        set_state(&f, BOB, &item, STATE_NEEDS_DECISION, "", "").await,
        Status::Invalid,
        SUBJECT_NEEDED,
    );
    assert_refused(
        set_state(&f, BOB, &item, STATE_IN_PROGRESS, "q", "").await,
        Status::Invalid,
        SUBJECT_UNUSED,
    );
    let err = set_state(&f, BOB, &item, "closed", "", "").await.unwrap_err();
    assert!(
        err.status == Status::Invalid && err.msg.starts_with("state: not one of ") && err.msg.contains(STATE_OPEN),
        "{err:?}"
    );
    assert_refused(
        set_state(&f, BOB, &item, STATE_DUPLICATE, "", "").await,
        Status::Invalid,
        "state: duplicate needs an outgoing duplicates link",
    );
    assert_refused(
        set_state(&f, BOB, &item, STATE_BLOCKED, "", "").await,
        Status::Invalid,
        "state: blocked needs an incoming blocks link from an item the caller reads",
    );
    assert_eq!(get(&f, &item.key).await, item);

    let items: &dyn Items = &f.projects;
    let other = f.create_item(ALICE, new_item(&swg, "u")).await.unwrap();
    let link = |from: &Item, kind: &str, to: &Item| {
        items.link(
            who(BOB),
            from.key.clone(),
            kind.into(),
            String::new(),
            to.key.clone(),
            String::new(),
            String::new(),
        )
    };
    link(&item, "duplicates", &other).await.unwrap();
    let item = get(&f, &item.key).await;
    assert_eq!(
        set_state(&f, BOB, &item, STATE_DUPLICATE, "", "").await.unwrap().state,
        STATE_DUPLICATE
    );
    link(&item, "blocks", &other).await.unwrap();
    let other = get(&f, &other.key).await;
    assert_eq!(
        set_state(&f, BOB, &other, STATE_BLOCKED, "", "").await.unwrap().state,
        STATE_BLOCKED
    );
}

#[tokio::test]
async fn a_viewer_may_not_write_and_a_non_reader_finds_no_item() {
    let f = fixture().await;
    let id = f.create(ALICE, "SWG", false).await.unwrap().id;
    let item = f.create_item(ALICE, new_item(&id, "t")).await.unwrap();
    let mut write = fields(&item);
    write.title = "new".into();
    assert_refused(set_fields(&f, BOB, write).await, Status::NotFound, UNKNOWN_ITEM);
    assert_refused(
        set_state(&f, BOB, &item, STATE_IN_PROGRESS, "", "").await,
        Status::NotFound,
        UNKNOWN_ITEM,
    );
    f.authz.grants(BOB, &id, VIEWER_ROLE);
    let mut write = fields(&item);
    write.title = "new".into();
    assert_refused(set_fields(&f, BOB, write).await, Status::Forbidden, MAY_NOT_WRITE);
    assert_refused(
        set_state(&f, BOB, &item, STATE_IN_PROGRESS, "", "").await,
        Status::Forbidden,
        MAY_NOT_WRITE,
    );
    assert_eq!(get(&f, &item.key).await, item);
}

async fn plant_tombstone(pool: &PgPool, user: &str) {
    sqlx::query("INSERT INTO tracker.purged_users (user_id) VALUES ($1::uuid)")
        .bind(user)
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_deleted_user_a_write_names_is_invalid_and_a_deleted_caller_forbidden() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f).await;
    let item = f.create_item(ALICE, new_item(&swg, "t")).await.unwrap();
    plant_tombstone(&pool, CAROL).await;

    let mut write = fields(&item);
    write.owner = "Carol#0003".into();
    assert_refused(
        set_fields(&f, BOB, write).await,
        Status::Invalid,
        "owner: the user is deleted",
    );
    let mut write = fields(&item);
    write.delegate = "Carol#0003".into();
    assert_refused(
        set_fields(&f, BOB, write).await,
        Status::Invalid,
        "delegate: the user is deleted",
    );
    assert_refused(
        set_state(&f, BOB, &item, STATE_IN_PROGRESS, "", "Carol#0003").await,
        Status::Invalid,
        "on_behalf_of: the user is deleted",
    );
    assert_eq!(get(&f, &item.key).await, item);

    plant_tombstone(&pool, BOB).await;
    let mut write = fields(&item);
    write.title = "new".into();
    assert_refused(set_fields(&f, BOB, write).await, Status::Forbidden, USER_PURGED);
    assert_refused(
        set_state(&f, BOB, &item, STATE_IN_PROGRESS, "", "").await,
        Status::Forbidden,
        USER_PURGED,
    );
    assert_eq!(get(&f, &item.key).await, item);
    assert!(writes(&pool, &item.id).await.is_empty());
}

#[tokio::test]
async fn set_fields_sets_the_owner_and_the_delegate() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f).await;
    let item = f.create_item(ALICE, new_item(&swg, "t")).await.unwrap();
    let mut write = fields(&item);
    write.owner = "Carol#0003".into();
    write.delegate = "Bob#0002".into();
    let moved = set_fields(&f, BOB, write).await.unwrap();
    assert_eq!(
        (moved.owner.as_str(), moved.delegate.as_str(), moved.version),
        ("Carol#0003", "Bob#0002", 2)
    );
    assert_eq!(get(&f, &item.key).await, moved);
    let changes = writes(&pool, &item.id).await.remove(0).4;
    assert_eq!(
        changes,
        format!(r#"{{"owner": ["{ALICE}", "{CAROL}"], "delegate": [null, "{BOB}"]}}"#)
    );
}

#[tokio::test]
async fn a_type_or_priority_given_must_be_live_and_an_archived_type_kept_stays() {
    let f = fixture().await;
    let pool = pool().await;
    sqlx::query("INSERT INTO tracker.types (name, position) VALUES ('test-old', 98) ON CONFLICT (name) DO UPDATE SET archived = false")
        .execute(&pool)
        .await
        .unwrap();
    let swg = project(&f).await;
    let mut new = new_item(&swg, "old");
    new.item_type = "test-old".into();
    let old = f.create_item(ALICE, new).await.unwrap();
    let plain = f.create_item(ALICE, new_item(&swg, "plain")).await.unwrap();
    sqlx::query("UPDATE tracker.types SET archived = true WHERE name = 'test-old'")
        .execute(&pool)
        .await
        .unwrap();

    let mut write = fields(&old);
    write.title = "renamed".into();
    let renamed = set_fields(&f, BOB, write).await.unwrap();
    assert_eq!(
        (renamed.title.as_str(), renamed.item_type.as_str()),
        ("renamed", "test-old")
    );
    let mut write = fields(&plain);
    write.item_type = "test-old".into();
    let err = set_fields(&f, BOB, write).await.unwrap_err();
    assert_eq!(err.status, Status::Invalid);
    assert!(
        err.msg.starts_with("item_type: not one of ") && !err.msg.contains("test-old"),
        "{}",
        err.msg
    );
    let mut write = fields(&plain);
    write.priority = "someday".into();
    let err = set_fields(&f, BOB, write).await.unwrap_err();
    assert!(
        err.status == Status::Invalid && err.msg.starts_with("priority: not one of ") && err.msg.contains("now"),
        "{err:?}"
    );
    assert_eq!(get(&f, &plain.key).await, plain);

    sqlx::query("DELETE FROM tracker.items").execute(&pool).await.unwrap();
    sqlx::query("DELETE FROM tracker.types WHERE name = 'test-old'")
        .execute(&pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn an_expected_version_below_one_is_invalid() {
    let f = fixture().await;
    let swg = project(&f).await;
    let item = f.create_item(ALICE, new_item(&swg, "t")).await.unwrap();
    let mut write = fields(&item);
    write.title = "new".into();
    write.expected_version = 0;
    assert_refused(set_fields(&f, BOB, write).await, Status::Invalid, NO_VERSION);
    let items: &dyn Items = &f.projects;
    let none = String::new;
    let moved = items
        .set_state(
            who(BOB),
            item.key.clone(),
            0,
            STATE_IN_PROGRESS.into(),
            none(),
            none(),
            none(),
            none(),
            none(),
            none(),
        )
        .await;
    assert_refused(moved, Status::Invalid, NO_VERSION);
    assert_eq!(get(&f, &item.key).await, item);
}

#[tokio::test]
async fn needs_decision_keeps_the_owner_without_on_behalf_of_and_a_new_subject_is_a_change() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f).await;
    let item = f.create_item(ALICE, new_item(&swg, "t")).await.unwrap();

    let waiting = set_state(&f, BOB, &item, STATE_NEEDS_DECISION, "which way?", "")
        .await
        .unwrap();
    assert_eq!(
        (waiting.owner.as_str(), waiting.decision_subject.as_str()),
        ("Alice#0001", "which way?")
    );
    assert_refused(
        set_state(&f, BOB, &waiting, STATE_NEEDS_DECISION, "which way?", "").await,
        Status::Invalid,
        NOTHING_TO_CHANGE,
    );

    let asked = set_state(&f, BOB, &waiting, STATE_NEEDS_DECISION, "left or right?", "")
        .await
        .unwrap();
    assert_eq!(
        (asked.state.as_str(), asked.decision_subject.as_str(), asked.version),
        (STATE_NEEDS_DECISION, "left or right?", 3)
    );
    assert_eq!(get(&f, &item.key).await, asked);
    let changes: Vec<String> = writes(&pool, &item.id).await.into_iter().map(|row| row.4).collect();
    assert_eq!(
        changes,
        [
            r#"{"state": ["open", "needs-decision"], "decision_subject": [null, "which way?"]}"#,
            r#"{"decision_subject": ["which way?", "left or right?"]}"#,
        ]
    );
}

#[tokio::test]
async fn flags_are_a_set_stored_sorted() {
    let f = fixture().await;
    let swg = project(&f).await;
    let mut new = new_item(&swg, "t");
    new.flags = vec!["unconfirmed".into(), "security".into()];
    let item = f.create_item(ALICE, new).await.unwrap();
    assert_eq!(item.flags, ["security", "unconfirmed"]);
    assert_eq!(get(&f, &item.key).await, item);
    for order in [["unconfirmed", "security"], ["security", "unconfirmed"]] {
        let mut write = fields(&item);
        write.flags = order.map(String::from).to_vec();
        assert_refused(set_fields(&f, BOB, write).await, Status::Invalid, NOTHING_TO_CHANGE);
    }
    assert_eq!(get(&f, &item.key).await, item);
}

/// A delegate may be an agent whose parent holds a role on the project (an agent's claim names it, and
/// the portal's edit form sends it back), with no role of its own; an agent whose parent holds none is
/// refused, in create and in set-fields.
#[tokio::test]
async fn an_agent_delegate_needs_a_parent_on_the_project() {
    let f = fixture().await;
    let swg = project(&f).await;
    f.agents.owns(BOB, AGENT);
    f.agents.owns("00000000-0000-4000-8000-00000000000f", AGENT2);
    let no_role = "delegate: holds no role on the project";

    let mut new = new_item(&swg, "agent delegate");
    new.delegate = "Agent#0004".into();
    let item = f.create_item(BOB, new).await.unwrap();
    assert_eq!(item.delegate, "Agent#0004");
    let item = set_fields(
        &f,
        BOB,
        SetFields {
            title: "kept".into(),
            delegate: "Agent#0004".into(),
            ..fields(&item)
        },
    )
    .await
    .unwrap();
    assert_eq!((item.title.as_str(), item.delegate.as_str()), ("kept", "Agent#0004"));

    let mut new = new_item(&swg, "stray agent delegate");
    new.delegate = "Agent#0005".into();
    assert_refused(f.create_item(BOB, new).await, Status::Invalid, no_role);
    assert_refused(
        set_fields(
            &f,
            BOB,
            SetFields {
                delegate: "Agent#0005".into(),
                ..fields(&item)
            },
        )
        .await,
        Status::Invalid,
        no_role,
    );
}

/// An agent's field and state writes are on behalf of its owner: none named is the owner, the owner
/// named is accepted, anyone else is Invalid; owner and delegate stay any member; a human is unchanged.
#[tokio::test]
async fn an_agent_sets_fields_and_state_on_behalf_of_its_owner_only() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f).await;
    f.authz.grants(AGENT, &swg, CONTRIBUTOR_ROLE);
    f.agents.owns(BOB, AGENT);
    let item = f.create_item(ALICE, new_item(&swg, "t")).await.unwrap();
    let titled = |item: &Item, title: &str, on_behalf_of: &str| SetFields {
        title: title.into(),
        on_behalf_of: on_behalf_of.into(),
        ..fields(item)
    };
    let for_owner = format!("on_behalf_of: {AGENT_FOR_OWNER}");

    let item = set_fields(&f, AGENT, titled(&item, "a", "")).await.unwrap();
    let item = set_fields(&f, AGENT, titled(&item, "b", "Bob#0002")).await.unwrap();
    assert_refused(
        set_fields(&f, AGENT, titled(&item, "c", "Carol#0003")).await,
        Status::Invalid,
        &for_owner,
    );
    let item = set_fields(
        &f,
        AGENT,
        SetFields {
            owner: "Carol#0003".into(),
            delegate: "Alice#0001".into(),
            ..fields(&item)
        },
    )
    .await
    .unwrap();
    let item = set_state(&f, AGENT, &item, STATE_IN_PROGRESS, "", "").await.unwrap();
    assert_refused(
        set_state(&f, AGENT, &item, STATE_OPEN, "", "Carol#0003").await,
        Status::Invalid,
        &for_owner,
    );
    let item = set_state(&f, AGENT, &item, STATE_OPEN, "", "Bob#0002").await.unwrap();
    // A human caller is unchanged.
    let item = set_fields(&f, BOB, titled(&item, "d", "Carol#0003")).await.unwrap();
    set_state(&f, BOB, &item, STATE_IN_PROGRESS, "", "").await.unwrap();

    let by: Vec<_> = writes(&pool, &item.id)
        .await
        .into_iter()
        .map(|(actor, on_behalf_of, ..)| (actor, on_behalf_of))
        .collect();
    let agent_for_bob = (Some(AGENT.to_string()), Some(BOB.to_string()));
    assert_eq!(
        by,
        [
            agent_for_bob.clone(),
            agent_for_bob.clone(),
            agent_for_bob.clone(),
            agent_for_bob.clone(),
            agent_for_bob,
            (Some(BOB.to_string()), Some(CAROL.to_string())),
            (Some(BOB.to_string()), None),
        ]
    );
}
