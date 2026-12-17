//! `User::record_step_event` against the local Postgres, the in-memory authz and the in-memory directory: the event
//! and its extensions in one write, the item's version and history left alone, the refusals and the actor's purge.

use opsapi::{Error, Status};
use serde_json::{json, Value};
use sqlx::PgPool;
use trackerapi::{
    Item, StepEvent, StepExtension, User, CONTRIBUTOR_ROLE, MAX_STEP_DETAIL_BYTES, MAX_STEP_EXIT_CODE,
    MAX_STEP_EXTENSIONS, MAX_STEP_STATE_BYTES, MAX_STEP_VALUE_BYTES, MAX_STEP_WHY_BYTES, VIEWER_ROLE,
};

use crate::items::{MAY_NOT_WRITE, UNKNOWN_ITEM};
use crate::purge::{sweep_tx, PER_FIRE};
use crate::query::FOREIGN_CURSOR;
use crate::step_events::{DETAIL_HAS_NUL, DETAIL_NOT_OBJECT};
use crate::test_support::{assert_refused, fixture, new_item, who, Fixture, ALICE, BOB, CAROL};

async fn pool() -> PgPool {
    testdb::test_pool().await.expect("live Postgres required")
}

fn user(f: &Fixture) -> &dyn User {
    &f.projects
}

/// A granted project of ALICE keyed `SWG` in which BOB contributes, holding one task item; its id and the item.
async fn task(f: &Fixture) -> (String, Item) {
    let id = f.create(ALICE, "SWG", false).await.unwrap().id;
    f.authz.grants(BOB, &id, CONTRIBUTOR_ROLE);
    let item = f.create_item(ALICE, new_item(&id, "a step")).await.unwrap();
    (id, item)
}

fn ext(kind: &str, value: &str, why: &str) -> StepExtension {
    StepExtension {
        kind: kind.into(),
        value: value.into(),
        why: why.into(),
    }
}

async fn record(
    f: &Fixture,
    caller: &str,
    key: &str,
    command: &str,
    detail: Value,
    extensions: Vec<StepExtension>,
) -> Result<StepEvent, Error> {
    user(f)
        .record_step_event(
            who(caller),
            key.into(),
            command.into(),
            0,
            "waiting".into(),
            detail,
            extensions,
            "m".into(),
            String::new(),
        )
        .await
}

/// `(version, history rows)` of `item`.
async fn item_state(pool: &PgPool, item: &Item) -> (i64, i64) {
    sqlx::query_as(
        "SELECT i.version, (SELECT count(*) FROM tracker.item_history h WHERE h.item_id = i.id) \
         FROM tracker.items i WHERE i.id = $1::uuid",
    )
    .bind(&item.id)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// `(events, extensions)` logged on `item`.
async fn logged(pool: &PgPool, item: &Item) -> (i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM tracker.step_events WHERE item_id = $1::uuid), \
                (SELECT count(*) FROM tracker.step_extensions WHERE item_id = $1::uuid)",
    )
    .bind(&item.id)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn a_write_logs_the_event_with_its_extensions_and_leaves_the_items_version_and_history_alone() {
    let f = fixture().await;
    let pool = pool().await;
    let (_, item) = task(&f).await;
    let before = item_state(&pool, &item).await;
    let detail = json!({"changed": ["portal/a.rs", "docs/b.md"], "outside": ["docs/b.md"]});
    let extensions = vec![
        ext("path", "docs/b.md", "the reference names the new op"),
        ext("area", "portal", "the page"),
    ];

    let made = record(&f, BOB, &item.key, "submit", detail.clone(), extensions.clone())
        .await
        .unwrap();
    assert_eq!(
        (made.item.as_str(), made.command.as_str(), made.state.as_str()),
        (item.key.as_str(), "submit", "waiting")
    );
    assert_eq!(
        (
            made.recorded_by.as_str(),
            made.on_behalf_of.as_str(),
            made.model.as_str()
        ),
        ("Bob#0002", "", "m")
    );
    assert_eq!((&made.detail, &made.extensions), (&detail, &extensions));
    assert_eq!(
        item_state(&pool, &item).await,
        before,
        "the item's version and history are unchanged"
    );
    assert_eq!(logged(&pool, &item).await, (1, 2));

    let row: (i64, String, i32, String, String, Option<String>, String) = sqlx::query_as(
        "SELECT id, command, exit_code, state, detail::text, actor::text, model FROM tracker.step_events WHERE item_id = $1::uuid",
    )
    .bind(&item.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(row.0, made.id);
    assert_eq!(
        (row.1.as_str(), row.2, row.3.as_str(), row.5.as_deref(), row.6.as_str()),
        ("submit", 0, "waiting", Some(BOB), "m")
    );
    assert_eq!(serde_json::from_str::<Value>(&row.4).unwrap(), detail);
    let stored: Vec<(String, String, String)> =
        sqlx::query_as("SELECT kind, value, why FROM tracker.step_extensions WHERE event_id = $1 ORDER BY id")
            .bind(made.id)
            .fetch_all(&pool)
            .await
            .unwrap();
    let stored: Vec<StepExtension> = stored.into_iter().map(|(k, v, w)| ext(&k, &v, &w)).collect();
    assert_eq!(stored, extensions, "the extensions in their order, on the event");

    let second = record(&f, ALICE, &item.key, "finish", json!({}), Vec::new())
        .await
        .unwrap();
    assert!(second.id > made.id);
    assert_eq!(item_state(&pool, &item).await, before);
    assert_eq!(logged(&pool, &item).await, (2, 2));
}

#[tokio::test]
async fn the_event_and_its_extensions_land_together_or_not_at_all() {
    let f = fixture().await;
    let pool = pool().await;
    let (_, item) = task(&f).await;
    let write = |kind: &'static str| {
        sqlx::query(
            "SELECT * FROM tracker.record_step_event($1::uuid, $2::uuid, NULL, 'm', 'submit', 0, '', '{}'::jsonb, \
             ARRAY['path', $3], ARRAY['a.rs', 'b'], ARRAY['why', 'why'])",
        )
        .bind(item.id.clone())
        .bind(BOB)
        .bind(kind)
    };
    let refused = write("file").execute(&pool).await;
    assert!(refused.is_err(), "the second extension's kind breaks its CHECK");
    assert_eq!(
        logged(&pool, &item).await,
        (0, 0),
        "neither the event nor the first extension is written"
    );
    write("area").execute(&pool).await.unwrap();
    assert_eq!(logged(&pool, &item).await, (1, 2));
}

#[tokio::test]
async fn a_caller_without_write_is_refused_and_one_who_cannot_read_gets_not_found() {
    let f = fixture().await;
    let pool = pool().await;
    let (swg, item) = task(&f).await;
    assert_refused(
        record(&f, CAROL, &item.key, "start", json!({}), Vec::new()).await,
        Status::NotFound,
        UNKNOWN_ITEM,
    );
    f.authz.grants(CAROL, &swg, VIEWER_ROLE);
    assert_refused(
        record(&f, CAROL, &item.key, "start", json!({}), Vec::new()).await,
        Status::Forbidden,
        MAY_NOT_WRITE,
    );
    assert_refused(
        record(&f, BOB, "SWG-999", "start", json!({}), Vec::new()).await,
        Status::NotFound,
        UNKNOWN_ITEM,
    );
    assert_eq!(logged(&pool, &item).await, (0, 0), "nothing is written");
}

#[tokio::test]
async fn an_over_cap_or_malformed_write_is_invalid_before_any_io_and_the_caps_themselves_pass() {
    let f = fixture().await;
    let pool = pool().await;
    // NOPE-1 names no project: each refusal comes before the item is read.
    let over = json!({"x": "a".repeat(MAX_STEP_DETAIL_BYTES)});
    let named = format!("detail: at most {MAX_STEP_DETAIL_BYTES} bytes of JSON");
    assert_refused(
        record(&f, BOB, "NOPE-1", "submit", over, Vec::new()).await,
        Status::Invalid,
        &named,
    );
    assert_refused(
        record(&f, BOB, "NOPE-1", "submit", json!([1]), Vec::new()).await,
        Status::Invalid,
        DETAIL_NOT_OBJECT,
    );
    let many = vec![ext("path", "a.rs", "why"); MAX_STEP_EXTENSIONS + 1];
    let named = format!("extensions: at most {MAX_STEP_EXTENSIONS}");
    assert_refused(
        record(&f, BOB, "NOPE-1", "submit", json!({}), many).await,
        Status::Invalid,
        &named,
    );
    let blank = vec![ext("path", "a.rs", " ")];
    let named = format!("extensions[0].why: 1 to {MAX_STEP_WHY_BYTES} bytes, not blank, no control character");
    assert_refused(
        record(&f, BOB, "NOPE-1", "submit", json!({}), blank).await,
        Status::Invalid,
        &named,
    );
    let long = vec![ext("path", "a.rs", &"w".repeat(MAX_STEP_WHY_BYTES + 1))];
    assert_refused(
        record(&f, BOB, "NOPE-1", "submit", json!({}), long).await,
        Status::Invalid,
        &named,
    );
    for bad in ["a\0b", "a\nb"] {
        let control = vec![ext("path", "a.rs", bad)];
        assert_refused(
            record(&f, BOB, "NOPE-1", "submit", json!({}), control).await,
            Status::Invalid,
            &named,
        );
    }
    for detail in [json!({"x": "a\0b"}), json!({"k\0": 1}), json!({"x": [{"y": ["\0"]}]})] {
        assert_refused(
            record(&f, BOB, "NOPE-1", "submit", detail, Vec::new()).await,
            Status::Invalid,
            DETAIL_HAS_NUL,
        );
    }
    let kind = vec![ext("file", "a.rs", "why")];
    assert_refused(
        record(&f, BOB, "NOPE-1", "submit", json!({}), kind).await,
        Status::Invalid,
        "extensions[0].kind: one of path, area",
    );
    assert_refused(
        record(&f, BOB, "NOPE-1", "merge", json!({}), Vec::new()).await,
        Status::Invalid,
        "command: one of start, submit, finish, status",
    );

    let (_, item) = task(&f).await;
    let fill = MAX_STEP_DETAIL_BYTES - json!({"x": ""}).to_string().len();
    let at_cap = json!({"x": "a".repeat(fill)});
    assert_eq!(at_cap.to_string().len(), MAX_STEP_DETAIL_BYTES);
    let full = vec![ext("path", "a.rs", &"w".repeat(MAX_STEP_WHY_BYTES)); MAX_STEP_EXTENSIONS];
    record(&f, BOB, &item.key, "submit", at_cap, full).await.unwrap();
    assert_eq!(logged(&pool, &item).await, (1, MAX_STEP_EXTENSIONS as i64));

    // The state, extension value and exit code caps, which the table CHECKs repeat, pass at their values.
    let state = "s".repeat(MAX_STEP_STATE_BYTES);
    let value = vec![ext("path", &"v".repeat(MAX_STEP_VALUE_BYTES), "why")];
    let made = user(&f)
        .record_step_event(
            who(BOB),
            item.key.clone(),
            "finish".into(),
            MAX_STEP_EXIT_CODE,
            state.clone(),
            json!({}),
            value.clone(),
            "m".into(),
            String::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        (made.exit_code, made.state, made.extensions),
        (MAX_STEP_EXIT_CODE, state, value)
    );
    assert_eq!(logged(&pool, &item).await, (2, MAX_STEP_EXTENSIONS as i64 + 1));
}

#[tokio::test]
async fn purging_the_actor_clears_it_and_keeps_the_event_and_its_extensions() {
    let f = fixture().await;
    let pool = pool().await;
    let (_, item) = task(&f).await;
    let made = record(
        &f,
        BOB,
        &item.key,
        "submit",
        json!({"changed": ["a.rs"]}),
        vec![ext("path", "a.rs", "why")],
    )
    .await
    .unwrap();
    sqlx::query("INSERT INTO tracker.purged_users (user_id) VALUES ($1::uuid)")
        .bind(BOB)
        .execute(&pool)
        .await
        .unwrap();
    loop {
        let mut tx = pool.begin().await.unwrap();
        let changed = sweep_tx(&mut tx, PER_FIRE).await.unwrap();
        tx.commit().await.unwrap();
        if changed == 0 {
            break;
        }
    }
    let row: (Option<String>, String, String) =
        sqlx::query_as("SELECT actor::text, command, model FROM tracker.step_events WHERE id = $1")
            .bind(made.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        row,
        (None, "submit".into(), "m".into()),
        "the actor is cleared, the row kept"
    );
    assert_eq!(logged(&pool, &item).await, (1, 1));
}

#[tokio::test]
async fn step_events_page_newest_first_with_their_extensions_and_a_cursor() {
    let f = fixture().await;
    let (swg, item) = task(&f).await;
    let other = f.create_item(ALICE, new_item(&swg, "zebra quartz")).await.unwrap();
    let first = record(
        &f,
        BOB,
        &item.key,
        "start",
        json!({"n": 1}),
        vec![ext("area", "portal", "the page")],
    )
    .await
    .unwrap();
    let second = record(
        &f,
        ALICE,
        &item.key,
        "submit",
        json!({"n": 2}),
        vec![ext("path", "a.rs", "one"), ext("path", "b.rs", "two")],
    )
    .await
    .unwrap();
    let third = record(&f, BOB, &item.key, "finish", json!({"n": 3}), Vec::new())
        .await
        .unwrap();
    record(
        &f,
        BOB,
        &other.key,
        "start",
        json!({}),
        vec![ext("path", "z.rs", "other item")],
    )
    .await
    .unwrap();

    let page = user(&f)
        .step_events(who(BOB), item.key.clone(), String::new(), 2)
        .await
        .unwrap();
    assert_eq!(
        page.events,
        vec![third.clone(), second.clone()],
        "newest first, extensions attached in order"
    );
    assert!(!page.next.is_empty());
    let rest = user(&f)
        .step_events(who(BOB), item.key.clone(), page.next.clone(), 2)
        .await
        .unwrap();
    assert_eq!(rest.events, vec![first.clone()]);
    assert!(rest.next.is_empty());
    assert_eq!(rest.events[0].at, first.at);

    let all = user(&f)
        .step_events(who(ALICE), item.key.clone(), String::new(), 50)
        .await
        .unwrap();
    assert_eq!(
        all.events.iter().map(|e| e.id).collect::<Vec<_>>(),
        vec![third.id, second.id, first.id]
    );
    assert_eq!(all.events[1].recorded_by, "Alice#0001");
    assert!(all.next.is_empty());

    assert_refused(
        user(&f)
            .step_events(who(BOB), item.key.clone(), "garbage".into(), 2)
            .await,
        Status::Invalid,
        "cursor: malformed",
    );
    assert_refused(
        user(&f).step_events(who(BOB), other.key.clone(), page.next, 2).await,
        Status::Invalid,
        FOREIGN_CURSOR,
    );
}

#[tokio::test]
async fn a_reader_reads_the_events_and_one_without_access_gets_not_found() {
    let f = fixture().await;
    let (swg, item) = task(&f).await;
    record(&f, BOB, &item.key, "start", json!({}), Vec::new())
        .await
        .unwrap();
    assert_refused(
        user(&f)
            .step_events(who(CAROL), item.key.clone(), String::new(), 10)
            .await,
        Status::NotFound,
        UNKNOWN_ITEM,
    );
    f.authz.grants(CAROL, &swg, VIEWER_ROLE);
    assert_eq!(
        user(&f)
            .step_events(who(CAROL), item.key.clone(), String::new(), 10)
            .await
            .unwrap()
            .events
            .len(),
        1
    );
    assert_refused(
        user(&f)
            .step_events(who(BOB), "SWG-999".into(), String::new(), 10)
            .await,
        Status::NotFound,
        UNKNOWN_ITEM,
    );
    assert_refused(
        user(&f)
            .step_events(who(BOB), item.key.clone(), String::new(), -1)
            .await,
        Status::Invalid,
        "limit: negative",
    );
}
