//! The weekly duplicate scan and the pair ops against the local Postgres.

use std::time::Duration;

use bus::{AnyTx, Delivery};
use opsapi::Status;
use sqlx::PgPool;
use trackerapi::{DuplicatePairs, Items, ADMIN_ROLE, CLOSED_STATES, CONTRIBUTOR_ROLE, SIMILARITY_THRESHOLD};

use crate::dedupe::{on_fired, scan, PROJECTS_PER_FIRE};
use crate::items::AGENT_FOR_OWNER;
use crate::test_support::{fixture, new_item, who, Fixture, AGENT, ALICE, BOB, CAROL};
use crate::vocabulary_tests::lock_waiter;

const FULL: Duration = Duration::from_secs(5);

async fn pool() -> PgPool {
    testdb::test_pool().await.expect("live Postgres required")
}

/// A granted project of ALICE keyed `key` in which BOB contributes; its id.
async fn project(f: &Fixture, key: &str) -> String {
    let id = f.create(ALICE, key, false).await.unwrap().id;
    f.authz.grants(BOB, &id, CONTRIBUTOR_ROLE);
    id
}

/// An item past the create-time duplicate check; its id.
async fn item(f: &Fixture, project: &str, title: &str) -> String {
    let mut new = new_item(project, title);
    new.distinct_because = "the scan finds it".into();
    f.create_item(ALICE, new).await.unwrap().id
}

async fn pairs(f: &Fixture, key: &str) -> DuplicatePairs {
    let items: &dyn Items = &f.projects;
    items
        .duplicate_pairs(who(ALICE), key.into(), String::new(), 0)
        .await
        .unwrap()
}

async fn resolve(f: &Fixture, key: &str, pair: &str, action: &str) -> Result<trackerapi::DuplicatePair, opsapi::Error> {
    let items: &dyn Items = &f.projects;
    items
        .resolve_pair(
            who(ALICE),
            key.into(),
            pair.into(),
            action.into(),
            String::new(),
            String::new(),
        )
        .await
}

/// Moves the project's last scan past the week, so the next scan takes it.
async fn age(pool: &PgPool, project: &str) {
    sqlx::query("UPDATE tracker.dedupe_runs SET scanned_at = now() - interval '8 days' WHERE project_id = $1::uuid")
        .bind(project)
        .execute(pool)
        .await
        .unwrap();
}

async fn pair_states(pool: &PgPool, project: &str) -> Vec<String> {
    sqlx::query_scalar("SELECT state FROM tracker.duplicate_pairs WHERE project_id = $1::uuid ORDER BY state")
        .bind(project)
        .fetch_all(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_scan_pairs_alike_open_items_and_a_refire_inside_seven_days_changes_nothing() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f, "SWG").await;
    item(&f, &swg, "Gateway drops the socket on reconnect").await;
    item(&f, &swg, "Gateway drops the socket on reconnects").await;
    item(&f, &swg, "Inventory sort order ignores rarity").await;
    let closed = item(&f, &swg, "Gateway drops the sockets on reconnect").await;
    sqlx::query("UPDATE tracker.items SET state = $2 WHERE id = $1::uuid")
        .bind(&closed)
        .bind(CLOSED_STATES[0])
        .execute(&pool)
        .await
        .unwrap();

    let never = pairs(&f, "SWG").await;
    assert_eq!((never.pairs.len(), never.last_scan.as_str()), (0, ""));
    assert_eq!(
        scan(&f.pipe, FULL, PROJECTS_PER_FIRE).await.unwrap(),
        std::slice::from_ref(&swg)
    );
    let found = pairs(&f, "SWG").await;
    assert_eq!(found.pairs.len(), 1, "{found:?}");
    let pair = &found.pairs[0];
    assert_eq!((pair.lower.key.as_str(), pair.higher.key.as_str()), ("SWG-1", "SWG-2"));
    assert_eq!((pair.state.as_str(), pair.resolved_by.as_str()), ("pending", ""));
    assert!(
        pair.similarity >= SIMILARITY_THRESHOLD && pair.similarity <= 1.0,
        "{}",
        pair.similarity
    );
    assert!(
        !found.last_scan.is_empty() && found.next_scan > found.last_scan,
        "{found:?}"
    );

    item(&f, &swg, "Gateway drops a socket on reconnect").await;
    assert!(scan(&f.pipe, FULL, PROJECTS_PER_FIRE).await.unwrap().is_empty());
    let again = pairs(&f, "SWG").await;
    assert_eq!((again.pairs, again.last_scan), (found.pairs, found.last_scan));
    assert_eq!(pair_states(&pool, &swg).await, ["pending"]);
}

#[tokio::test]
async fn dismissed_stays_dismissed_and_later_returns_after_the_next_scan() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f, "SWG").await;
    item(&f, &swg, "Gateway drops the socket on reconnect").await;
    item(&f, &swg, "Gateway drops the socket on reconnects").await;
    item(&f, &swg, "Gateway drops a socket on reconnect").await;
    scan(&f.pipe, FULL, PROJECTS_PER_FIRE).await.unwrap();
    let found = pairs(&f, "SWG").await;
    assert_eq!(found.pairs.len(), 3, "{found:?}");
    let (dismissed, later, kept) = (&found.pairs[0].id, &found.pairs[1].id, &found.pairs[2].id);

    let answer = resolve(&f, "SWG", dismissed, "dismiss").await.unwrap();
    assert_eq!(
        (answer.state.as_str(), answer.resolved_by.as_str()),
        ("dismissed", "Alice#0001")
    );
    resolve(&f, "SWG", later, "later").await.unwrap();
    let again = resolve(&f, "SWG", dismissed, "later").await.unwrap_err();
    assert_eq!(again.status, Status::Conflict, "{again:?}");
    let ids: Vec<String> = pairs(&f, "SWG").await.pairs.into_iter().map(|p| p.id).collect();
    assert_eq!(ids, std::slice::from_ref(kept));

    age(&pool, &swg).await;
    assert_eq!(
        scan(&f.pipe, FULL, PROJECTS_PER_FIRE).await.unwrap(),
        std::slice::from_ref(&swg)
    );
    let after = pairs(&f, "SWG").await;
    let mut ids: Vec<&str> = after.pairs.iter().map(|p| p.id.as_str()).collect();
    ids.sort();
    let mut want = vec![later.as_str(), kept.as_str()];
    want.sort();
    assert_eq!(ids, want);
    assert!(
        after
            .pairs
            .iter()
            .all(|p| p.state == "pending" && p.resolved_by.is_empty()),
        "{after:?}"
    );
    assert_eq!(pair_states(&pool, &swg).await, ["dismissed", "pending", "pending"]);
}

#[tokio::test]
async fn pages_follow_the_similarity_and_a_malformed_cursor_is_invalid() {
    let f = fixture().await;
    let swg = project(&f, "SWG").await;
    item(&f, &swg, "Gateway drops the socket on reconnect").await;
    item(&f, &swg, "Gateway drops the socket on reconnects").await;
    item(&f, &swg, "Gateway drops a socket on reconnect").await;
    scan(&f.pipe, FULL, PROJECTS_PER_FIRE).await.unwrap();
    let items: &dyn Items = &f.projects;
    let mut cursor = String::new();
    let mut seen = Vec::new();
    loop {
        let page = items
            .duplicate_pairs(who(ALICE), "SWG".into(), cursor, 1)
            .await
            .unwrap();
        assert!(page.pairs.len() <= 1);
        seen.extend(page.pairs.into_iter().map(|p| (p.similarity, p.id)));
        if page.next.is_empty() {
            break;
        }
        cursor = page.next;
    }
    let all: Vec<(f32, String)> = pairs(&f, "SWG")
        .await
        .pairs
        .into_iter()
        .map(|p| (p.similarity, p.id))
        .collect();
    assert_eq!(seen, all);
    assert_eq!(seen.len(), 3);
    assert!(seen.windows(2).all(|w| w[0].0 >= w[1].0), "{seen:?}");
    for bad in ["x", "0.5", "2:00000000-0000-0000-0000-000000000000", "0.5:nope"] {
        let err = items
            .duplicate_pairs(who(ALICE), "SWG".into(), bad.into(), 0)
            .await
            .unwrap_err();
        assert_eq!(err.status, Status::Invalid, "{bad}");
    }
}

#[tokio::test]
async fn the_budget_stops_between_projects() {
    let f = fixture().await;
    let pool = pool().await;
    for key in ["AAA", "BBB", "CCC"] {
        let id = project(&f, key).await;
        item(&f, &id, "Gateway drops the socket on reconnect").await;
        item(&f, &id, "Gateway drops the socket on reconnects").await;
    }
    assert_eq!(scan(&f.pipe, Duration::ZERO, PROJECTS_PER_FIRE).await.unwrap().len(), 1);
    assert_eq!(scan(&f.pipe, FULL, 1).await.unwrap().len(), 1);
    let runs: i64 = sqlx::query_scalar("SELECT count(*) FROM tracker.dedupe_runs")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(runs, 2);
    assert_eq!(scan(&f.pipe, FULL, PROJECTS_PER_FIRE).await.unwrap().len(), 1);
    let found: i64 = sqlx::query_scalar("SELECT count(*) FROM tracker.duplicate_pairs")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(found, 3);
}

#[tokio::test]
async fn a_non_admin_is_forbidden_and_a_stranger_meets_not_found() {
    let f = fixture().await;
    let swg = project(&f, "SWG").await;
    item(&f, &swg, "Gateway drops the socket on reconnect").await;
    item(&f, &swg, "Gateway drops the socket on reconnects").await;
    scan(&f.pipe, FULL, PROJECTS_PER_FIRE).await.unwrap();
    let pair = pairs(&f, "SWG").await.pairs[0].id.clone();
    let items: &dyn Items = &f.projects;
    for (user, status) in [(BOB, Status::Forbidden), (CAROL, Status::NotFound)] {
        let list = items
            .duplicate_pairs(who(user), "SWG".into(), String::new(), 0)
            .await
            .unwrap_err();
        assert_eq!(list.status, status, "{user}: {list:?}");
        let resolved = items
            .resolve_pair(
                who(user),
                "SWG".into(),
                pair.clone(),
                "dismiss".into(),
                String::new(),
                String::new(),
            )
            .await
            .unwrap_err();
        assert_eq!(resolved.status, status, "{user}: {resolved:?}");
    }
    for (pair, action) in [(pair.as_str(), "merge"), ("not-a-uuid", "dismiss")] {
        let err = resolve(&f, "SWG", pair, action).await.unwrap_err();
        assert_eq!(err.status, Status::Invalid, "{pair} {action}");
    }
    let unknown = resolve(&f, "SWG", "00000000-0000-0000-0000-000000000000", "dismiss")
        .await
        .unwrap_err();
    assert_eq!(unknown.status, Status::NotFound);
    assert_eq!(pairs(&f, "SWG").await.pairs.len(), 1);
}

/// The pair's stored `on_behalf_of` (as text), its deleted mark and `model`.
async fn pair_writer(pool: &PgPool, pair: &str) -> (Option<String>, bool, Option<String>) {
    sqlx::query_as(
        "SELECT on_behalf_of::text, on_behalf_of_deleted, model FROM tracker.duplicate_pairs WHERE id = $1::uuid",
    )
    .bind(pair)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn an_agent_resolves_a_pair_only_for_its_owner_and_the_pair_records_owner_and_model() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f, "SWG").await;
    f.authz.grants(AGENT, &swg, ADMIN_ROLE);
    f.agents.owns(ALICE, AGENT);
    item(&f, &swg, "Gateway drops the socket on reconnect").await;
    item(&f, &swg, "Gateway drops the socket on reconnects").await;
    item(&f, &swg, "Gateway drops the sockets on reconnect").await;
    scan(&f.pipe, FULL, PROJECTS_PER_FIRE).await.unwrap();
    let found = pairs(&f, "SWG").await.pairs;
    assert!(found.len() >= 2, "{found:?}");
    let (dismissed, later) = (found[0].id.clone(), found[1].id.clone());
    let items: &dyn Items = &f.projects;
    let model = "claude-opus-5-5";

    let refused = items
        .resolve_pair(
            who(AGENT),
            "SWG".into(),
            dismissed.clone(),
            "dismiss".into(),
            "Bob#0002".into(),
            model.into(),
        )
        .await
        .unwrap_err();
    assert_eq!(
        (refused.status, refused.msg.as_str()),
        (Status::Invalid, format!("on_behalf_of: {AGENT_FOR_OWNER}").as_str())
    );
    assert_eq!(pair_writer(&pool, &dismissed).await, (None, false, None));

    let answer = items
        .resolve_pair(
            who(AGENT),
            "SWG".into(),
            dismissed.clone(),
            "dismiss".into(),
            String::new(),
            model.into(),
        )
        .await
        .unwrap();
    assert_eq!(
        (answer.state.as_str(), answer.resolved_by.as_str()),
        ("dismissed", "Agent#0004")
    );
    assert_eq!(
        pair_writer(&pool, &dismissed).await,
        (Some(ALICE.into()), false, Some(model.into()))
    );

    // A later pair turned pending by the next scan clears who it was put off for, with resolved_by.
    items
        .resolve_pair(
            who(AGENT),
            "SWG".into(),
            later.clone(),
            "later".into(),
            "Alice#0001".into(),
            model.into(),
        )
        .await
        .unwrap();
    assert_eq!(
        pair_writer(&pool, &later).await,
        (Some(ALICE.into()), false, Some(model.into()))
    );
    age(&pool, &swg).await;
    scan(&f.pipe, FULL, PROJECTS_PER_FIRE).await.unwrap();
    let back = pairs(&f, "SWG").await.pairs;
    let back = back
        .iter()
        .find(|p| p.id == later)
        .expect("the later pair is pending again");
    assert_eq!(back.resolved_by, "");
    assert_eq!(pair_writer(&pool, &later).await, (None, false, None));
}

#[tokio::test]
async fn an_item_closed_while_the_scan_waits_for_it_gets_no_pending_pair() {
    let f = fixture().await.patient();
    let pool = pool().await;
    let swg = project(&f, "SWG").await;
    item(&f, &swg, "Inventory loses the stack count on split").await;
    let put_off = item(&f, &swg, "Inventory loses the stack count on splits").await;
    scan(&f.pipe, FULL, PROJECTS_PER_FIRE).await.unwrap();
    let later = pairs(&f, "SWG").await.pairs[0].id.clone();
    resolve(&f, "SWG", &later, "later").await.unwrap();
    item(&f, &swg, "Gateway drops the socket on reconnect").await;
    let candidate = item(&f, &swg, "Gateway drops the socket on reconnects").await;
    age(&pool, &swg).await;

    // The scan waits on both items' locks; they close before it gets them.
    let held = vec![put_off, candidate];
    let mut holder = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM tracker.items WHERE id = ANY($1::text[]::uuid[]) FOR UPDATE")
        .bind(&held)
        .execute(&mut *holder)
        .await
        .unwrap();
    let close_once_waited = async {
        lock_waiter("tracker.dedupe_scan_next").await;
        sqlx::query("UPDATE tracker.items SET state = $2 WHERE id = ANY($1::text[]::uuid[])")
            .bind(&held)
            .bind(CLOSED_STATES[0])
            .execute(&mut *holder)
            .await
            .unwrap();
        holder.commit().await.unwrap();
    };
    let (scanned, ()) = tokio::join!(scan(&f.pipe, FULL, PROJECTS_PER_FIRE), close_once_waited);
    scanned.unwrap();
    assert_eq!(pair_states(&pool, &swg).await, vec!["later".to_string()]);
}

#[tokio::test]
async fn only_a_tracker_dedupe_fire_scans() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f, "SWG").await;
    item(&f, &swg, "Gateway drops the socket on reconnect").await;
    item(&f, &swg, "Gateway drops the socket on reconnects").await;
    for name in [
        schedulerevents::schedule_names::USER_PURGE,
        schedulerevents::schedule_names::TRACKER_DEDUPE,
    ] {
        let mut tx = pool.begin().await.unwrap();
        on_fired(
            f.pipe.clone(),
            Delivery {
                event_id: "tracker-test",
                tx: AnyTx::new(&mut *tx),
            },
            schedulerevents::Fired { name: name.to_string() },
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let runs: i64 = sqlx::query_scalar("SELECT count(*) FROM tracker.dedupe_runs")
            .fetch_one(&pool)
            .await
            .unwrap();
        let want = i64::from(name == schedulerevents::schedule_names::TRACKER_DEDUPE);
        assert_eq!(runs, want, "{name}");
    }
    assert_eq!(pairs(&f, "SWG").await.pairs.len(), 1);
}

#[tokio::test]
async fn a_project_deleted_while_a_scan_of_it_waits_ends_without_deadlock() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f, "SWG").await;
    item(&f, &swg, "Gateway drops the socket on reconnect").await;
    item(&f, &swg, "Gateway drops the socket on reconnects").await;
    let mut delete = pool.begin().await.unwrap();
    let deleted: bool = sqlx::query_scalar("SELECT tracker.delete_project($1::uuid)")
        .bind(&swg)
        .fetch_one(&mut *delete)
        .await
        .unwrap();
    assert!(deleted);
    let pipe = f.pipe.clone();
    let scanning = tokio::spawn(async move { scan(&pipe, FULL, PROJECTS_PER_FIRE).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!scanning.is_finished(), "the scan waits on the project row");
    delete.commit().await.unwrap();
    let scanned = tokio::time::timeout(Duration::from_secs(10), scanning)
        .await
        .expect("the scan ends once the delete commits")
        .unwrap()
        .unwrap();
    assert!(scanned.is_empty(), "{scanned:?}");
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM tracker.duplicate_pairs WHERE project_id = $1::uuid")
        .bind(&swg)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
}
