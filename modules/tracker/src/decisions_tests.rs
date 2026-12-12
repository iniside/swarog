//! The decision records and the decision `set_state` needs to leave needs-decision, against the local
//! Postgres, the in-memory authz and the in-memory directory.

use opsapi::{Error, Status};
use sqlx::PgPool;
use trackerapi::{
    Decision, DecisionPage, Item, Items, CONTRIBUTOR_ROLE, MAINTAINER_ROLE, MAX_DECISION_BYTES, STATE_IN_PROGRESS, STATE_NEEDS_DECISION,
    STATE_OPEN,
};

use crate::decisions::{DECISION_NEEDED, DECISION_PARTS, DECISION_UNUSED, FOREIGN_ITEM, NOT_AN_ITEM, UNKNOWN_TOKEN};
use crate::members::UNKNOWN_USER_NAME;
use crate::query::{encode_cursor, FOREIGN_CURSOR};
use crate::service::{MALFORMED_CURSOR, NEGATIVE_LIMIT, UNKNOWN_PROJECT};
use crate::item_writes::MAY_NOT_DECIDE;
use crate::purge::sweep_tx;
use crate::test_support::{assert_refused, fixture, new_item, who, Fixture, ALICE, BOB, CAROL};

/// One stored decision: `(recorded_by, on_behalf_of, on_behalf_of_deleted, decided_by, what, quote)`.
type Row = (Option<String>, Option<String>, bool, Option<String>, String, String);

async fn pool() -> PgPool {
    testdb::test_pool().await.expect("live Postgres required")
}

fn items(f: &Fixture) -> &dyn Items {
    &f.projects
}

/// A granted project of ALICE keyed `SWG` in which BOB contributes; its id.
async fn project(f: &Fixture) -> String {
    let id = f.create(ALICE, "SWG", false).await.unwrap().id;
    f.authz.grants(BOB, &id, CONTRIBUTOR_ROLE);
    id
}

/// `item` to `state` at its version, with the decision `what` by `decided_by` and no quote.
async fn set_state(f: &Fixture, user: &str, item: &Item, state: &str, decided_by: &str, what: &str) -> Result<Item, Error> {
    let subject = if state == STATE_NEEDS_DECISION { "which way?" } else { "" };
    let none = String::new;
    items(f)
        .set_state(who(user), item.key.clone(), item.version, state.into(), subject.into(), decided_by.into(), what.into(), none(), none(), none())
        .await
}

/// A new item of `project` titled `title` that BOB moved to needs-decision.
async fn waiting(f: &Fixture, project: &str, title: &str) -> Item {
    let item = f.create_item(ALICE, new_item(project, title)).await.unwrap();
    set_state(f, BOB, &item, STATE_NEEDS_DECISION, "", "").await.unwrap()
}

async fn record(f: &Fixture, user: &str, item: &Item, decided_by: &str, what: &str) -> Result<Decision, Error> {
    let none = String::new;
    items(f).record_decision(who(user), item.key.clone(), decided_by.into(), what.into(), none(), none(), none()).await
}

async fn current(f: &Fixture, item: &Item) -> Item {
    items(f).get_item(who(ALICE), item.key.clone()).await.unwrap().item
}

async fn rows(pool: &PgPool, item: &Item) -> Vec<Row> {
    sqlx::query_as(
        "SELECT recorded_by::text, on_behalf_of::text, on_behalf_of_deleted, decided_by::text, what, quote \
         FROM tracker.decisions WHERE item_id = $1::uuid ORDER BY what",
    )
    .bind(&item.id)
    .fetch_all(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn a_write_only_caller_records_a_decision_but_cannot_close() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f).await;
    f.authz.grants(CAROL, &swg, CONTRIBUTOR_ROLE);
    let item = waiting(&f, &swg, "t").await;

    let decided = items(&f)
        .record_decision(who(BOB), item.key.clone(), "Carol#0003".into(), "left".into(), "Carol: go left".into(), String::new(), "model-1".into())
        .await
        .unwrap();
    assert_eq!(decided.id.len(), 36);
    assert!(!decided.decided_at.is_empty());
    assert_eq!(
        (decided.item.as_str(), decided.recorded_by.as_str(), decided.decided_by.as_str(), decided.on_behalf_of.as_str()),
        (item.key.as_str(), "Bob#0002", "Carol#0003", "")
    );
    assert_eq!((decided.what.as_str(), decided.quote.as_str(), decided.model.as_str()), ("left", "Carol: go left", "model-1"));
    let own = record(&f, BOB, &item, "", "right").await.unwrap();
    assert_eq!(own.decided_by, "Bob#0002");
    assert_eq!(current(&f, &item).await, item);

    assert_refused(set_state(&f, BOB, &item, STATE_OPEN, "", "left").await, Status::Forbidden, MAY_NOT_DECIDE);
    assert_eq!(current(&f, &item).await, item);
    assert_eq!(rows(&pool, &item).await.len(), 2);
}

#[tokio::test]
async fn closing_without_a_decision_is_invalid_and_a_decision_goes_only_with_closing() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f).await;
    f.authz.grants(CAROL, &swg, MAINTAINER_ROLE);
    let item = waiting(&f, &swg, "t").await;

    assert_refused(set_state(&f, CAROL, &item, STATE_OPEN, "", "").await, Status::Invalid, DECISION_NEEDED);
    assert_refused(set_state(&f, CAROL, &item, STATE_OPEN, "Bob#0002", "").await, Status::Invalid, DECISION_PARTS);
    assert_refused(set_state(&f, CAROL, &item, STATE_NEEDS_DECISION, "", "left").await, Status::Invalid, DECISION_UNUSED);
    assert_eq!(current(&f, &item).await, item);
    let open = f.create_item(ALICE, new_item(&swg, "u")).await.unwrap();
    assert_refused(set_state(&f, CAROL, &open, STATE_IN_PROGRESS, "", "left").await, Status::Invalid, DECISION_UNUSED);
    assert_eq!(current(&f, &open).await, open);
    assert!(rows(&pool, &item).await.is_empty() && rows(&pool, &open).await.is_empty());

    let over = "x".repeat(MAX_DECISION_BYTES + 1);
    let what = format!("what: 1 to {MAX_DECISION_BYTES} bytes");
    assert_refused(record(&f, BOB, &item, "", "").await, Status::Invalid, &what);
    assert_refused(record(&f, BOB, &item, "", &over).await, Status::Invalid, &what);
    assert_refused(set_state(&f, CAROL, &item, STATE_OPEN, "", &over).await, Status::Invalid, &what);
    let quoted = items(&f)
        .record_decision(who(BOB), item.key.clone(), String::new(), "left".into(), over, String::new(), String::new())
        .await;
    assert_refused(quoted, Status::Invalid, &format!("quote: at most {MAX_DECISION_BYTES} bytes"));
    assert!(record(&f, BOB, &item, "", &"x".repeat(MAX_DECISION_BYTES)).await.is_ok());
}

#[tokio::test]
async fn a_decider_without_a_role_on_the_project_is_invalid() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f).await;
    let item = waiting(&f, &swg, "t").await;

    let no_role = "decided_by: holds no role on the project";
    assert_refused(record(&f, BOB, &item, "Carol#0003", "left").await, Status::Invalid, no_role);
    assert_refused(set_state(&f, ALICE, &item, STATE_OPEN, "Carol#0003", "left").await, Status::Invalid, no_role);
    assert_refused(
        record(&f, BOB, &item, "Nobody#9999", "left").await,
        Status::Invalid,
        "decided_by: no user has the handle",
    );
    assert_eq!(current(&f, &item).await, item);
    assert!(rows(&pool, &item).await.is_empty());
}

#[tokio::test]
async fn the_decision_and_the_state_change_land_together_or_not_at_all() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f).await;
    f.authz.grants(CAROL, &swg, MAINTAINER_ROLE);
    let item = waiting(&f, &swg, "t").await;

    let none = String::new;
    let closed = items(&f)
        .set_state(who(CAROL), item.key.clone(), item.version, STATE_OPEN.into(), none(), "Bob#0002".into(), "left".into(), "Bob: left".into(), none(), none())
        .await
        .unwrap();
    assert_eq!((closed.state.as_str(), closed.version), (STATE_OPEN, item.version + 1));
    let row: Row = (Some(CAROL.into()), None, false, Some(BOB.into()), "left".into(), "Bob: left".into());
    assert_eq!(rows(&pool, &item).await, [row]);
    let joined: bool = sqlx::query_scalar(
        "SELECT d.decided_at = h.at AND d.project_id = $2::uuid AND h.changes -> 'decision' ->> 1 = d.id::text \
         FROM tracker.decisions d JOIN tracker.item_history h ON h.item_id = d.item_id AND h.version = $3 \
         WHERE d.item_id = $1::uuid",
    )
    .bind(&item.id)
    .bind(&swg)
    .bind(closed.version)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(joined);

    // A decision the table refuses fails the whole statement, the move with it.
    let other = waiting(&f, &swg, "the other fossa").await;
    let failed = sqlx::query(
        "SELECT * FROM tracker.set_item_state($1::uuid, $2::uuid, $3, 'open', NULL, true, $4::uuid, NULL, '', false, \
         '{}'::uuid[], $4::uuid, $5, '')",
    )
    .bind(&other.id)
    .bind(&swg)
    .bind(other.version)
    .bind(CAROL)
    .bind("x".repeat(MAX_DECISION_BYTES + 1))
    .execute(&pool)
    .await;
    assert!(failed.is_err());
    assert_eq!(current(&f, &other).await, other);

    sqlx::query("INSERT INTO tracker.purged_users (user_id) VALUES ($1::uuid)").bind(BOB).execute(&pool).await.unwrap();
    assert_refused(
        set_state(&f, CAROL, &other, STATE_OPEN, "Bob#0002", "left").await,
        Status::Invalid,
        "decided_by: the user is deleted",
    );
    assert_eq!(current(&f, &other).await, other);
    assert!(rows(&pool, &other).await.is_empty());
}

#[tokio::test]
async fn the_sweep_anonymises_recorders_and_deciders() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f).await;
    f.authz.grants(CAROL, &swg, CONTRIBUTOR_ROLE);
    let item = waiting(&f, &swg, "t").await;
    record(&f, BOB, &item, "Carol#0003", "a").await.unwrap();
    items(&f)
        .record_decision(who(CAROL), item.key.clone(), "Bob#0002".into(), "b".into(), String::new(), "Bob#0002".into(), String::new())
        .await
        .unwrap();
    record(&f, CAROL, &item, "", "c").await.unwrap();

    sqlx::query("INSERT INTO tracker.purged_users (user_id) VALUES ($1::uuid)").bind(BOB).execute(&pool).await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    sweep_tx(&mut tx, 64).await.unwrap();
    tx.commit().await.unwrap();

    let carol = || Some(CAROL.to_string());
    assert_eq!(
        rows(&pool, &item).await,
        [
            (None, None, false, carol(), "a".into(), String::new()),
            (carol(), None, true, None, "b".into(), String::new()),
            (carol(), None, false, carol(), "c".into(), String::new()),
        ]
    );
    let shown: Vec<(String, String, String)> = items(&f)
        .get_item(who(ALICE), item.key.clone())
        .await
        .unwrap()
        .decisions
        .into_iter()
        .map(|d| (d.recorded_by, d.on_behalf_of, d.decided_by))
        .collect();
    let (gone, carol) = (UNKNOWN_USER_NAME.to_string(), "Carol#0003".to_string());
    assert_eq!(
        shown,
        [(gone.clone(), String::new(), carol.clone()), (carol.clone(), gone.clone(), gone), (carol.clone(), String::new(), carol)]
    );
    let swept: bool = sqlx::query_scalar("SELECT swept_at IS NOT NULL FROM tracker.purged_users WHERE user_id = $1::uuid")
        .bind(BOB)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(swept);
}

async fn list(f: &Fixture, user: &str, project: &str, query: &str, cursor: &str, limit: i64) -> Result<DecisionPage, Error> {
    items(f).decisions(who(user), project.into(), query.into(), cursor.into(), limit).await
}

fn whats(page: &DecisionPage) -> Vec<&str> {
    page.decisions.iter().map(|d| d.what.as_str()).collect()
}

#[tokio::test]
async fn decisions_list_newest_first_in_pages_and_get_lists_an_items_own() {
    let f = fixture().await;
    let swg = project(&f).await;
    f.authz.grants(CAROL, &swg, CONTRIBUTOR_ROLE);
    let a = waiting(&f, &swg, "alpha").await;
    let b = waiting(&f, &swg, "zebra quokka").await;
    let one = record(&f, BOB, &a, "", "1").await.unwrap();
    record(&f, BOB, &a, "", "2").await.unwrap();
    record(&f, BOB, &b, "Carol#0003", "3").await.unwrap();

    let first = list(&f, ALICE, &swg, "", "", 2).await.unwrap();
    assert_eq!(whats(&first), ["3", "2"]);
    assert_eq!(first.decisions[0].item, b.key);
    let second = list(&f, ALICE, &swg, "", &first.next, 2).await.unwrap();
    assert_eq!((whats(&second), second.next.as_str()), (vec!["1"], ""));
    assert_eq!(second.decisions[0], one);

    assert_eq!(whats(&list(&f, CAROL, &swg, &format!("item:{}", a.key), "", 0).await.unwrap()), ["2", "1"]);
    assert_eq!(whats(&list(&f, CAROL, &swg, "decided_by:Carol#0003", "", 0).await.unwrap()), ["3"]);
    let both = format!("item:{} decided_by:Carol#0003", a.key);
    assert!(list(&f, CAROL, &swg, &both, "", 0).await.unwrap().decisions.is_empty());
    let twice = format!("item:{} item:{}", a.key, b.key);
    assert!(list(&f, CAROL, &swg, &twice, "", 0).await.unwrap().decisions.is_empty());

    let got = items(&f).get_item(who(ALICE), a.key.clone()).await.unwrap();
    assert_eq!(got.decisions.iter().map(|d| d.what.as_str()).collect::<Vec<_>>(), ["1", "2"]);
    assert!(!got.more_decisions);
    assert_eq!(got.decisions[0], one);
    let other = items(&f).get_item(who(ALICE), b.key.clone()).await.unwrap();
    assert_eq!(other.decisions.iter().map(|d| d.decided_by.as_str()).collect::<Vec<_>>(), ["Carol#0003"]);
}

#[tokio::test]
async fn decisions_refuse_a_bad_query_a_foreign_cursor_and_an_unreadable_project() {
    let f = fixture().await;
    let swg = project(&f).await;
    let other = f.create(ALICE, "ABC", false).await.unwrap().id;
    let a = waiting(&f, &swg, "t").await;
    record(&f, BOB, &a, "", "1").await.unwrap();
    record(&f, BOB, &a, "", "2").await.unwrap();
    let first = list(&f, ALICE, &swg, "", "", 1).await.unwrap();
    assert!(!first.next.is_empty());

    assert_refused(list(&f, ALICE, &other, "", &first.next, 0).await, Status::Invalid, FOREIGN_CURSOR);
    let items_cursor = encode_cursor(&swg, 1);
    assert_refused(list(&f, ALICE, &swg, "", &items_cursor, 0).await, Status::Invalid, MALFORMED_CURSOR);
    assert_refused(list(&f, ALICE, &swg, "", "", -1).await, Status::Invalid, NEGATIVE_LIMIT);
    assert_refused(list(&f, ALICE, &swg, "ABC-1", "", 0).await, Status::Invalid, UNKNOWN_TOKEN);
    assert_refused(list(&f, ALICE, &swg, "state:open", "", 0).await, Status::Invalid, UNKNOWN_TOKEN);
    assert_refused(list(&f, ALICE, &swg, "item:SWG", "", 0).await, Status::Invalid, NOT_AN_ITEM);
    assert_refused(list(&f, ALICE, &swg, "item:ABC-1", "", 0).await, Status::Invalid, FOREIGN_ITEM);
    assert_refused(
        list(&f, ALICE, &swg, "decided_by:Nobody#9999", "", 0).await,
        Status::Invalid,
        "decided_by: no user has the handle Nobody#9999",
    );

    assert_refused(list(&f, CAROL, &swg, "", "", 0).await, Status::NotFound, UNKNOWN_PROJECT);
    assert_refused(list(&f, CAROL, &swg, "", &first.next, 0).await, Status::NotFound, UNKNOWN_PROJECT);
    assert_refused(list(&f, ALICE, "not-a-project", "", "", 0).await, Status::NotFound, UNKNOWN_PROJECT);
}
