//! The decision records and the decision `set_state` needs to leave needs-decision, against the local
//! Postgres, the in-memory authz and the in-memory directory.

use opsapi::{Error, Status};
use sqlx::PgPool;
use std::time::Duration;

use trackerapi::{
    Decision, DecisionPage, Item, Items, CONTRIBUTOR_ROLE, MAINTAINER_ROLE, MAX_DECISION_BYTES, MAX_HANDLE_BYTES,
    MAX_SHOWN, READ, STATE_IN_PROGRESS, STATE_NEEDS_DECISION, STATE_OPEN,
};

use crate::decisions::{DECISION_NEEDED, DECISION_PARTS, DECISION_UNUSED, FOREIGN_ITEM, NOT_AN_ITEM, UNKNOWN_TOKEN};
use crate::item_writes::MAY_NOT_DECIDE;
use crate::items::AGENT_FOR_OWNER;
use crate::members::UNKNOWN_USER_NAME;
use crate::purge::sweep_tx;
use crate::query::{encode_cursor, FOREIGN_CURSOR};
use crate::service::{MALFORMED_CURSOR, NEGATIVE_LIMIT, REGISTRATION_PENDING, UNKNOWN_PROJECT};
use crate::test_support::{assert_refused, fixture, new_item, plan_body, who, Fixture, AGENT, ALICE, BOB, CAROL};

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
async fn set_state(
    f: &Fixture,
    user: &str,
    item: &Item,
    state: &str,
    decided_by: &str,
    what: &str,
) -> Result<Item, Error> {
    let subject = if state == STATE_NEEDS_DECISION {
        "which way?"
    } else {
        ""
    };
    let none = String::new;
    items(f)
        .set_state(
            who(user),
            item.key.clone(),
            item.version,
            state.into(),
            subject.into(),
            decided_by.into(),
            what.into(),
            none(),
            none(),
            none(),
        )
        .await
}

/// A new item of `project` titled `title` that BOB moved to needs-decision.
async fn waiting(f: &Fixture, project: &str, title: &str) -> Item {
    let item = f.create_item(ALICE, new_item(project, title)).await.unwrap();
    set_state(f, BOB, &item, STATE_NEEDS_DECISION, "", "").await.unwrap()
}

async fn record(f: &Fixture, user: &str, item: &Item, decided_by: &str, what: &str) -> Result<Decision, Error> {
    let none = String::new;
    items(f)
        .record_decision(
            who(user),
            item.key.clone(),
            decided_by.into(),
            what.into(),
            none(),
            none(),
            none(),
        )
        .await
}

async fn history_rows(pool: &PgPool, item: &Item) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM tracker.item_history WHERE item_id = $1::uuid")
        .bind(&item.id)
        .fetch_one(pool)
        .await
        .unwrap()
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
        .record_decision(
            who(BOB),
            item.key.clone(),
            "Carol#0003".into(),
            "left".into(),
            "Carol: go left".into(),
            String::new(),
            "model-1".into(),
        )
        .await
        .unwrap();
    assert_eq!(decided.id.len(), 36);
    assert!(!decided.decided_at.is_empty());
    assert_eq!(
        (
            decided.item.as_str(),
            decided.recorded_by.as_str(),
            decided.decided_by.as_str(),
            decided.on_behalf_of.as_str()
        ),
        (item.key.as_str(), "Bob#0002", "Carol#0003", "")
    );
    assert_eq!(
        (decided.what.as_str(), decided.quote.as_str(), decided.model.as_str()),
        ("left", "Carol: go left", "model-1")
    );
    let own = record(&f, BOB, &item, "", "right").await.unwrap();
    assert_eq!(own.decided_by, "Bob#0002");
    assert_eq!(current(&f, &item).await, item);

    assert_refused(
        set_state(&f, BOB, &item, STATE_OPEN, "", "left").await,
        Status::Forbidden,
        MAY_NOT_DECIDE,
    );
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

    assert_refused(
        set_state(&f, CAROL, &item, STATE_OPEN, "", "").await,
        Status::Invalid,
        DECISION_NEEDED,
    );
    assert_refused(
        set_state(&f, CAROL, &item, STATE_OPEN, "Bob#0002", "").await,
        Status::Invalid,
        DECISION_PARTS,
    );
    assert_refused(
        set_state(&f, CAROL, &item, STATE_NEEDS_DECISION, "", "left").await,
        Status::Invalid,
        DECISION_UNUSED,
    );
    assert_eq!(current(&f, &item).await, item);
    let open = f.create_item(ALICE, new_item(&swg, "u")).await.unwrap();
    assert_refused(
        set_state(&f, CAROL, &open, STATE_IN_PROGRESS, "", "left").await,
        Status::Invalid,
        DECISION_UNUSED,
    );
    assert_eq!(current(&f, &open).await, open);
    assert!(rows(&pool, &item).await.is_empty() && rows(&pool, &open).await.is_empty());

    let over = "x".repeat(MAX_DECISION_BYTES + 1);
    let what = format!("what: 1 to {MAX_DECISION_BYTES} bytes");
    assert_refused(record(&f, BOB, &item, "", "").await, Status::Invalid, &what);
    assert_refused(record(&f, BOB, &item, "", &over).await, Status::Invalid, &what);
    assert_refused(
        set_state(&f, CAROL, &item, STATE_OPEN, "", &over).await,
        Status::Invalid,
        &what,
    );
    let quoted = items(&f)
        .record_decision(
            who(BOB),
            item.key.clone(),
            String::new(),
            "left".into(),
            over,
            String::new(),
            String::new(),
        )
        .await;
    assert_refused(
        quoted,
        Status::Invalid,
        &format!("quote: at most {MAX_DECISION_BYTES} bytes"),
    );
    assert!(record(&f, BOB, &item, "", &"x".repeat(MAX_DECISION_BYTES))
        .await
        .is_ok());
}

#[tokio::test]
async fn a_decider_without_a_role_on_the_project_is_invalid() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f).await;
    let item = waiting(&f, &swg, "t").await;

    let no_role = "decided_by: holds no role on the project";
    assert_refused(
        record(&f, BOB, &item, "Carol#0003", "left").await,
        Status::Invalid,
        no_role,
    );
    assert_refused(
        set_state(&f, ALICE, &item, STATE_OPEN, "Carol#0003", "left").await,
        Status::Invalid,
        no_role,
    );
    assert_refused(
        record(&f, BOB, &item, "Nobody#9999", "left").await,
        Status::Invalid,
        "decided_by: no user has the handle",
    );
    f.authz.grants(CAROL, &swg, CONTRIBUTOR_ROLE);
    sqlx::query("INSERT INTO tracker.purged_users (user_id) VALUES ($1::uuid)")
        .bind(BOB)
        .execute(&pool)
        .await
        .unwrap();
    assert_refused(
        record(&f, CAROL, &item, "Bob#0002", "left").await,
        Status::Invalid,
        "decided_by: the user is deleted",
    );
    assert_eq!(current(&f, &item).await, item);
    assert!(rows(&pool, &item).await.is_empty());
}

/// Runs `write` while a transaction holds `project`'s row FOR NO KEY UPDATE, as `create_item` does, and
/// commits once `write` waits on it; answers whether it waited and what it answered.
async fn under_project_lock<T>(pool: &PgPool, project: &str, write: impl std::future::Future<Output = T>) -> (bool, T) {
    let mut holder = pool.begin().await.unwrap();
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *holder)
        .await
        .unwrap();
    sqlx::query("SELECT 1 FROM tracker.projects WHERE id = $1::uuid FOR NO KEY UPDATE")
        .bind(project)
        .execute(&mut *holder)
        .await
        .unwrap();
    let release = async {
        let mut waited = false;
        for _ in 0..200 {
            waited = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid)))",
            )
            .bind(pid)
            .fetch_one(pool)
            .await
            .unwrap();
            if waited {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        holder.commit().await.unwrap();
        waited
    };
    tokio::join!(release, write)
}

#[tokio::test]
async fn a_decision_waits_for_the_projects_numbering_lock_and_other_writes_do_not() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f).await;
    f.authz.grants(CAROL, &swg, MAINTAINER_ROLE);
    let item = waiting(&f, &swg, "t").await;

    let (waited, recorded) = under_project_lock(&pool, &swg, record(&f, BOB, &item, "", "left")).await;
    assert!(waited, "record_decision must take the project row FOR NO KEY UPDATE");
    recorded.unwrap();
    let (waited, closed) = under_project_lock(&pool, &swg, set_state(&f, CAROL, &item, STATE_OPEN, "", "right")).await;
    assert!(
        waited,
        "a closing set_state must take the project row FOR NO KEY UPDATE"
    );
    let closed = closed.unwrap();

    // A move that writes no decision keeps the shared lock and goes on under the creator's.
    let mut holder = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM tracker.projects WHERE id = $1::uuid FOR NO KEY UPDATE")
        .bind(&swg)
        .execute(&mut *holder)
        .await
        .unwrap();
    let moved = tokio::time::timeout(
        Duration::from_secs(10),
        set_state(&f, CAROL, &closed, STATE_IN_PROGRESS, "", ""),
    )
    .await;
    holder.commit().await.unwrap();
    assert_eq!(
        moved.expect("a move without a decision must not wait").unwrap().state,
        STATE_IN_PROGRESS
    );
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
        .set_state(
            who(CAROL),
            item.key.clone(),
            item.version,
            STATE_OPEN.into(),
            none(),
            "Bob#0002".into(),
            "left".into(),
            "Bob: left".into(),
            none(),
            none(),
        )
        .await
        .unwrap();
    assert_eq!((closed.state.as_str(), closed.version), (STATE_OPEN, item.version + 1));
    let row: Row = (
        Some(CAROL.into()),
        None,
        false,
        Some(BOB.into()),
        "left".into(),
        "Bob: left".into(),
    );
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

    sqlx::query("INSERT INTO tracker.purged_users (user_id) VALUES ($1::uuid)")
        .bind(BOB)
        .execute(&pool)
        .await
        .unwrap();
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
        .record_decision(
            who(CAROL),
            item.key.clone(),
            "Bob#0002".into(),
            "b".into(),
            String::new(),
            "Bob#0002".into(),
            String::new(),
        )
        .await
        .unwrap();
    record(&f, CAROL, &item, "", "c").await.unwrap();

    let before = history_rows(&pool, &item).await;

    sqlx::query("INSERT INTO tracker.purged_users (user_id) VALUES ($1::uuid)")
        .bind(BOB)
        .execute(&pool)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    sweep_tx(&mut tx, 64).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        current(&f, &item).await.version,
        item.version,
        "the sweep bumps no version"
    );
    assert_eq!(history_rows(&pool, &item).await, before, "the sweep writes no history");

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
        [
            (gone.clone(), String::new(), carol.clone()),
            (carol.clone(), gone.clone(), gone),
            (carol.clone(), String::new(), carol)
        ]
    );
    let swept: bool =
        sqlx::query_scalar("SELECT swept_at IS NOT NULL FROM tracker.purged_users WHERE user_id = $1::uuid")
            .bind(BOB)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(swept);
}

async fn list(
    f: &Fixture,
    user: &str,
    project: &str,
    query: &str,
    cursor: &str,
    limit: i64,
) -> Result<DecisionPage, Error> {
    items(f)
        .decisions(who(user), project.into(), query.into(), cursor.into(), limit)
        .await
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

    assert_eq!(
        whats(&list(&f, CAROL, &swg, &format!("item:{}", a.key), "", 0).await.unwrap()),
        ["2", "1"]
    );
    assert_eq!(
        whats(&list(&f, CAROL, &swg, "decided_by:Carol#0003", "", 0).await.unwrap()),
        ["3"]
    );
    let both = format!("item:{} decided_by:Carol#0003", a.key);
    assert!(list(&f, CAROL, &swg, &both, "", 0).await.unwrap().decisions.is_empty());
    let twice = format!("item:{} item:{}", a.key, b.key);
    assert!(list(&f, CAROL, &swg, &twice, "", 0).await.unwrap().decisions.is_empty());

    let got = items(&f).get_item(who(ALICE), a.key.clone()).await.unwrap();
    assert_eq!(
        got.decisions.iter().map(|d| d.what.as_str()).collect::<Vec<_>>(),
        ["1", "2"]
    );
    assert!(!got.more_decisions);
    assert_eq!(got.decisions[0], one);
    let other = items(&f).get_item(who(ALICE), b.key.clone()).await.unwrap();
    assert_eq!(
        other
            .decisions
            .iter()
            .map(|d| d.decided_by.as_str())
            .collect::<Vec<_>>(),
        ["Carol#0003"]
    );
}

#[tokio::test]
async fn get_shows_the_newest_decisions_oldest_first_with_a_more_flag() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f).await;
    let item = waiting(&f, &swg, "t").await;
    sqlx::query(
        "INSERT INTO tracker.decisions (id, project_id, item_id, recorded_by, decided_by, decided_at, what) \
         SELECT gen_random_uuid(), $1::uuid, $2::uuid, $3::uuid, $3::uuid, now(), n::text FROM generate_series(1, $4) AS n",
    )
    .bind(&swg)
    .bind(&item.id)
    .bind(BOB)
    .bind(i32::try_from(MAX_SHOWN).unwrap() + 1)
    .execute(&pool)
    .await
    .unwrap();
    let got = items(&f).get_item(who(ALICE), item.key.clone()).await.unwrap();
    assert!(got.more_decisions);
    assert_eq!(got.decisions.len(), MAX_SHOWN);
    assert_eq!(
        (
            got.decisions[0].what.as_str(),
            got.decisions[MAX_SHOWN - 1].what.as_str()
        ),
        ("2", "201")
    );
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

    assert_refused(
        list(&f, ALICE, &other, "", &first.next, 0).await,
        Status::Invalid,
        FOREIGN_CURSOR,
    );
    let items_cursor = encode_cursor(&swg, 1);
    assert_refused(
        list(&f, ALICE, &swg, "", &items_cursor, 0).await,
        Status::Invalid,
        MALFORMED_CURSOR,
    );
    assert_refused(list(&f, ALICE, &swg, "", "", -1).await, Status::Invalid, NEGATIVE_LIMIT);
    assert_refused(
        list(&f, ALICE, &swg, "ABC-1", "", 0).await,
        Status::Invalid,
        UNKNOWN_TOKEN,
    );
    assert_refused(
        list(&f, ALICE, &swg, "state:open", "", 0).await,
        Status::Invalid,
        UNKNOWN_TOKEN,
    );
    assert_refused(
        list(&f, ALICE, &swg, "item:SWG", "", 0).await,
        Status::Invalid,
        NOT_AN_ITEM,
    );
    assert_refused(
        list(&f, ALICE, &swg, "item:ABC-1", "", 0).await,
        Status::Invalid,
        FOREIGN_ITEM,
    );
    assert_refused(
        list(&f, ALICE, &swg, "decided_by:Nobody#9999", "", 0).await,
        Status::Invalid,
        "decided_by: no user has the handle Nobody#9999",
    );
    assert_refused(
        list(&f, ALICE, &swg, "decided_by:", "", 0).await,
        Status::Invalid,
        "decided_by: a value is needed",
    );
    let long = format!("decided_by:{}", "a".repeat(MAX_HANDLE_BYTES + 1));
    assert_refused(
        list(&f, ALICE, &swg, &long, "", 0).await,
        Status::Invalid,
        &format!("decided_by: at most {MAX_HANDLE_BYTES} bytes"),
    );

    assert_refused(
        list(&f, CAROL, &swg, "", "", 0).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_refused(
        list(&f, CAROL, &swg, "", &first.next, 0).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert_refused(
        list(&f, ALICE, "not-a-project", "", "", 0).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );

    let pending = f.pending("PEND", false).await;
    f.authz.holds_globally(ALICE, &[READ]);
    assert_refused(
        list(&f, ALICE, &pending.id, "", "", 0).await,
        Status::Unavailable,
        REGISTRATION_PENDING,
    );
}

async fn record_for(
    f: &Fixture,
    user: &str,
    item: &Item,
    decided_by: &str,
    on_behalf_of: &str,
) -> Result<Decision, Error> {
    let none = String::new;
    items(f)
        .record_decision(
            who(user),
            item.key.clone(),
            decided_by.into(),
            "go".into(),
            none(),
            on_behalf_of.into(),
            none(),
        )
        .await
}

/// For an agent both `decided_by` and `on_behalf_of` of a decision name its owner: none named is the
/// owner (not the agent), anyone else is Invalid; the decision leaving needs-decision too.
#[tokio::test]
async fn an_agents_decision_is_decided_by_and_on_behalf_of_its_owner() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f).await;
    f.authz.grants(AGENT, &swg, MAINTAINER_ROLE);
    f.agents.owns(BOB, AGENT);
    let item = waiting(&f, &swg, "t").await;

    let unnamed = record_for(&f, AGENT, &item, "", "").await.unwrap();
    assert_eq!(
        (
            unnamed.recorded_by.as_str(),
            unnamed.decided_by.as_str(),
            unnamed.on_behalf_of.as_str()
        ),
        ("Agent#0004", "Bob#0002", "Bob#0002")
    );
    let named = record_for(&f, AGENT, &item, "Bob#0002", "Bob#0002").await.unwrap();
    assert_eq!(
        (named.decided_by.as_str(), named.on_behalf_of.as_str()),
        ("Bob#0002", "Bob#0002")
    );
    assert_refused(
        record_for(&f, AGENT, &item, "Alice#0001", "").await,
        Status::Invalid,
        &format!("decided_by: {AGENT_FOR_OWNER}"),
    );
    assert_refused(
        record_for(&f, AGENT, &item, "", "Alice#0001").await,
        Status::Invalid,
        &format!("on_behalf_of: {AGENT_FOR_OWNER}"),
    );
    // A human caller is unchanged: no decider named is the caller.
    let human = record_for(&f, BOB, &item, "", "Alice#0001").await.unwrap();
    assert_eq!(
        (human.decided_by.as_str(), human.on_behalf_of.as_str()),
        ("Bob#0002", "Alice#0001")
    );

    let left = waiting(&f, &swg, "u").await;
    assert_refused(
        set_state(&f, AGENT, &left, STATE_OPEN, "Alice#0001", "go").await,
        Status::Invalid,
        &format!("decided_by: {AGENT_FOR_OWNER}"),
    );
    set_state(&f, AGENT, &left, STATE_OPEN, "", "go").await.unwrap();
    let stored: Vec<_> = rows(&pool, &left)
        .await
        .into_iter()
        .map(|(by, _, _, decided_by, ..)| (by, decided_by))
        .collect();
    assert_eq!(stored, [(Some(AGENT.to_string()), Some(BOB.to_string()))]);
}

/// The document `a-plan` of `project`, synced by ALICE with no steps.
async fn document(f: &Fixture, project: &str) {
    let none = String::new;
    let (body, steps, sections) = plan_body("A plan", "", "", "", &[]);
    items(f)
        .sync_document(
            who(ALICE),
            project.into(),
            "a-plan".into(),
            "plan".into(),
            "draft".into(),
            "A plan".into(),
            body,
            steps,
            0,
            none(),
            none(),
            none(),
            none(),
            sections,
        )
        .await
        .unwrap();
}

async fn document_record(
    f: &Fixture,
    user: &str,
    project: &str,
    slug: &str,
    decided_by: &str,
    what: &str,
) -> Result<Decision, Error> {
    let none = String::new;
    items(f)
        .document_decision(
            who(user),
            project.into(),
            slug.into(),
            decided_by.into(),
            what.into(),
            "q".into(),
            none(),
            none(),
        )
        .await
}

#[tokio::test]
async fn a_decision_on_a_document_is_listed_with_its_slug_and_a_reader_reads_it() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f).await;
    f.authz.grants(CAROL, &swg, trackerapi::VIEWER_ROLE);
    document(&f, &swg).await;
    let item = waiting(&f, &swg, "t").await;
    record(&f, BOB, &item, "", "on the item").await.unwrap();

    let made = document_record(&f, BOB, "SWG", "a-plan", "", "on the document")
        .await
        .unwrap();
    assert_eq!(
        (made.item.as_str(), made.document.as_str(), made.quote.as_str()),
        ("", "a-plan", "q")
    );
    assert_eq!(made.recorded_by, "Bob#0002");
    let stored: (i64, i64) =
        sqlx::query_as("SELECT count(*), count(document_id) FROM tracker.decisions WHERE project_id = $1::uuid")
            .bind(&swg)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(stored, (2, 1));
    let version: i64 = sqlx::query_scalar("SELECT version FROM tracker.documents WHERE project_id = $1::uuid")
        .bind(&swg)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(version, 1, "a decision leaves the document's version alone");

    // The reader (the reviewer's access) lists both, newest first, the document's with its slug and no item key.
    let page = items(&f)
        .decisions(who(CAROL), swg.clone(), String::new(), String::new(), 0)
        .await
        .unwrap();
    let shown: Vec<(&str, &str, &str)> = page
        .decisions
        .iter()
        .map(|d| (d.item.as_str(), d.document.as_str(), d.what.as_str()))
        .collect();
    assert_eq!(
        shown,
        vec![("", "a-plan", "on the document"), ("SWG-1", "", "on the item")]
    );
    // An item filter keeps only item decisions.
    let page = items(&f)
        .decisions(who(CAROL), swg.clone(), "item:SWG-1".into(), String::new(), 0)
        .await
        .unwrap();
    assert_eq!(page.decisions.len(), 1);
    assert_eq!(page.decisions[0].document, "");
    // The item's own detail still shows its decision only.
    assert_eq!(
        items(&f)
            .get_item(who(CAROL), item.key.clone())
            .await
            .unwrap()
            .decisions
            .len(),
        1
    );

    // A reader may not write; an unknown or malformed document is refused.
    assert_refused(
        document_record(&f, CAROL, "SWG", "a-plan", "", "no").await,
        Status::Forbidden,
        crate::items::MAY_NOT_WRITE,
    );
    assert_refused(
        document_record(&f, BOB, "SWG", "no-plan", "", "no").await,
        Status::NotFound,
        crate::document_reads::UNKNOWN_DOCUMENT,
    );
    assert_refused(
        document_record(&f, BOB, "SWG", "A-plan", "", "no").await,
        Status::Invalid,
        crate::documents::MALFORMED_SLUG,
    );
    assert_refused(
        document_record(&f, BOB, "SWG", "a-plan", "", "").await,
        Status::Invalid,
        "what: 1 to 4096 bytes",
    );
}

#[tokio::test]
async fn a_document_decision_waits_for_the_projects_numbering_lock() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f).await;
    document(&f, &swg).await;
    let (waited, recorded) =
        under_project_lock(&pool, &swg, document_record(&f, BOB, &swg, "a-plan", "", "left")).await;
    assert!(waited, "document_decision must take the project row FOR NO KEY UPDATE");
    recorded.unwrap();
}

#[tokio::test]
async fn a_document_decision_is_scoped_to_its_project_and_refuses_a_non_member_and_a_purged_decider() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f).await;
    document(&f, &swg).await;
    // A second project with its own a-plan.
    let other = f.create(ALICE, "OTH", false).await.unwrap().id;
    f.authz.grants(BOB, &other, CONTRIBUTOR_ROLE);
    document(&f, &other).await;

    document_record(&f, BOB, "SWG", "a-plan", "", "left").await.unwrap();
    let per_project: Vec<(String, i64)> = sqlx::query_as(
        "SELECT d.project_id::text, count(*) FROM tracker.decisions x JOIN tracker.documents d ON d.id = x.document_id GROUP BY 1",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        per_project,
        vec![(swg.clone(), 1)],
        "the other project's a-plan has no decision row"
    );

    // A non-member of a private project learns nothing of it.
    assert_refused(
        document_record(&f, CAROL, "SWG", "a-plan", "", "no").await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );

    // A decider purged since is refused, and nothing is written.
    f.authz.grants(CAROL, &swg, CONTRIBUTOR_ROLE);
    sqlx::query("INSERT INTO tracker.purged_users (user_id) VALUES ($1::uuid)")
        .bind(BOB)
        .execute(&pool)
        .await
        .unwrap();
    assert_refused(
        document_record(&f, CAROL, "SWG", "a-plan", "Bob#0002", "left").await,
        Status::Invalid,
        "decided_by: the user is deleted",
    );
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM tracker.decisions WHERE document_id IS NOT NULL")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(total, 1);
}

#[tokio::test]
async fn decisions_doc_filter_and_project_key_lookup() {
    let f = fixture().await;
    let swg = project(&f).await;
    f.authz.grants(CAROL, &swg, CONTRIBUTOR_ROLE);
    document(&f, &swg).await;
    let (other_doc, steps, sections) = plan_body("B", "", "", "", &[]);
    items(&f)
        .sync_document(
            who(ALICE),
            "SWG".into(),
            "b-plan".into(),
            "plan".into(),
            "draft".into(),
            "B".into(),
            other_doc,
            steps,
            0,
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            sections,
        )
        .await
        .unwrap();
    let item = waiting(&f, &swg, "t").await;
    record(&f, BOB, &item, "", "item dec").await.unwrap();
    document_record(&f, BOB, "SWG", "a-plan", "", "doc a bob")
        .await
        .unwrap();
    document_record(&f, CAROL, "SWG", "a-plan", "", "doc a carol")
        .await
        .unwrap();
    document_record(&f, BOB, "SWG", "b-plan", "", "doc b bob")
        .await
        .unwrap();

    // Filter by doc:a-plan using project key "SWG".
    let a_only = items(&f)
        .decisions(who(BOB), "SWG".into(), "doc:a-plan".into(), String::new(), 0)
        .await
        .unwrap();
    let whats: Vec<&str> = a_only.decisions.iter().map(|d| d.what.as_str()).collect();
    assert_eq!(whats, ["doc a carol", "doc a bob"]);

    // Combine doc:a-plan and decided_by:Bob#0002.
    let combined = items(&f)
        .decisions(
            who(BOB),
            "SWG".into(),
            "doc:a-plan decided_by:Bob#0002".into(),
            String::new(),
            0,
        )
        .await
        .unwrap();
    assert_eq!(combined.decisions.len(), 1);
    assert_eq!(combined.decisions[0].what, "doc a bob");

    // Malformed doc: slug refused pre-I/O even by non-member.
    assert_refused(
        items(&f)
            .decisions(who(CAROL), "NOPE".into(), "doc:BadSlug".into(), String::new(), 0)
            .await,
        Status::Invalid,
        crate::documents::MALFORMED_SLUG,
    );
    assert_refused(
        items(&f)
            .decisions(who(CAROL), "NOPE".into(), "doc:".into(), String::new(), 0)
            .await,
        Status::Invalid,
        crate::documents::MALFORMED_SLUG,
    );
}
