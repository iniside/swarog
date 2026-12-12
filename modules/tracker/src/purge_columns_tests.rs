//! The purge sweep as a whole: every user column of every tracker table has a sweep entry, and one
//! user planted in every entry, in more rows than one fire takes, is swept as the entry says.

use std::collections::BTreeSet;

use sqlx::PgPool;

use crate::purge::{sweep_tx, PER_FIRE};
use crate::test_support::{fixture, ALICE, BOB, CAROL};

/// A uuid column that holds no user: row ids, the rows a row belongs to, and a claim's token.
const NOT_A_USER: [&str; 5] = ["id", "project_id", "item_id", "area_id", "claim_token"];

/// The one uuid column holding a user the sweep leaves: the tombstone itself.
const TOMBSTONE: (&str, &str) = ("purged_users", "user_id");

/// The history keys that hold a user id (shared rules of the plan: ids only, never handles).
const HISTORY_USER_KEYS: [&str; 4] = ["owner", "delegate", "claimed_by", "claimed_for"];

async fn pool() -> PgPool {
    testdb::test_pool().await.expect("live Postgres required")
}

async fn sweep(pool: &PgPool) -> i64 {
    let mut tx = pool.begin().await.unwrap();
    let changed = sweep_tx(&mut tx, PER_FIRE).await.unwrap();
    tx.commit().await.unwrap();
    changed
}

async fn count(pool: &PgPool, sql: String) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.clone())).fetch_one(pool).await.unwrap_or_else(|e| panic!("{sql}: {e}"))
}

async fn run(pool: &PgPool, sql: String) {
    sqlx::query(sqlx::AssertSqlSafe(sql.clone())).execute(pool).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
}

/// `(table, column)` of every uuid column of a tracker table that can hold a user, from information_schema.
async fn user_columns(pool: &PgPool) -> BTreeSet<(String, String)> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT c.table_name::text, c.column_name::text FROM information_schema.columns c          JOIN information_schema.tables t ON t.table_schema = c.table_schema AND t.table_name = c.table_name          WHERE c.table_schema = 'tracker' AND t.table_type = 'BASE TABLE' AND c.data_type = 'uuid'",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    rows.into_iter()
        .filter(|(t, c)| !NOT_A_USER.contains(&c.as_str()) && (t.as_str(), c.as_str()) != TOMBSTONE)
        .collect()
}

/// `(table, column)` of every `<col>_deleted` boolean mark of a tracker table.
async fn mark_columns(pool: &PgPool) -> BTreeSet<(String, String)> {
    sqlx::query_as::<_, (String, String)>(
        "SELECT table_name::text, column_name::text FROM information_schema.columns          WHERE table_schema = 'tracker' AND data_type = 'boolean' AND column_name LIKE '%_deleted'",
    )
    .fetch_all(pool)
    .await
    .unwrap()
    .into_iter()
    .collect()
}

/// `(pos, table, column, action)` of every sweep entry.
async fn entries(pool: &PgPool) -> Vec<(i32, String, String, String)> {
    sqlx::query_as("SELECT pos, tbl, col, action FROM tracker.purge_entries() ORDER BY pos")
        .fetch_all(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn every_tracker_user_column_has_a_sweep_entry_and_every_entry_a_column() {
    let _f = fixture().await;
    let pool = pool().await;
    let columns = user_columns(&pool).await;
    let all = entries(&pool).await;
    let positions: Vec<i32> = all.iter().map(|e| e.0).collect();
    assert_eq!(positions, (1..=all.len() as i32).collect::<Vec<_>>(), "entry positions are 1..n");

    let swept_columns: Vec<(String, String)> =
        all.iter().filter(|e| e.3 != "null-history-key").map(|e| (e.1.clone(), e.2.clone())).collect();
    let swept_set: BTreeSet<(String, String)> = swept_columns.iter().cloned().collect();
    assert_eq!(swept_set.len(), swept_columns.len(), "one entry per column: {swept_columns:?}");
    assert_eq!(columns, swept_set, "a uuid column of a tracker table with no sweep entry (or the reverse)");

    let keys: BTreeSet<&str> = all.iter().filter(|e| e.3 == "null-history-key").map(|e| e.2.as_str()).collect();
    assert_eq!(keys, HISTORY_USER_KEYS.into_iter().collect::<BTreeSet<_>>(), "history jsonb user keys");
    assert!(all.iter().filter(|e| e.3 == "null-history-key").all(|e| e.1 == "item_history"));

    let marked: BTreeSet<(String, String)> = all
        .iter()
        .filter(|e| e.3.ends_with("-deleted"))
        .map(|e| (e.1.clone(), format!("{}_deleted", e.2)))
        .collect();
    assert_eq!(mark_columns(&pool).await, marked, "a _deleted mark with no entry that sets it (or the reverse)");
}

/// An md5 of every row of the bystander `CAROL` item and what hangs from it.
async fn bystander(pool: &PgPool) -> String {
    let item = "(SELECT id FROM tracker.items WHERE title = 'bystander')";
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT md5(concat_ws('|',            (SELECT string_agg(t::text, ',') FROM tracker.items t WHERE title = 'bystander'),            (SELECT string_agg(t::text, ',' ORDER BY version) FROM tracker.item_history t WHERE item_id = {item}),            (SELECT string_agg(t::text, ',') FROM tracker.comments t WHERE item_id = {item}),            (SELECT string_agg(t::text, ',') FROM tracker.links t WHERE from_id = {item}::text),            (SELECT string_agg(t::text, ',') FROM tracker.decisions t WHERE item_id = {item})))"
    )))
    .fetch_one(pool)
    .await
    .unwrap()
}

/// An md5 of every row of every tracker table a sweep may change.
async fn everything(pool: &PgPool) -> String {
    let mut parts = Vec::new();
    for table in ["projects", "items", "item_history", "comments", "links", "decisions", "purged_users"] {
        parts.push(count_text(pool, table).await);
    }
    parts.join("|")
}

async fn count_text(pool: &PgPool, table: &str) -> String {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT coalesce(md5(string_agg(t::text, ',' ORDER BY t::text)), '') FROM tracker.{table} t")))
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Plants `BOB` in every user column and history key, in `rows` rows each, and `CAROL` in a bystander item.
async fn plant(pool: &PgPool, rows: i64) {
    let big: String = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "INSERT INTO tracker.projects (id, key, name, registered_by, granted)          VALUES (gen_random_uuid(), 'BIG', 'big', '{ALICE}', true) RETURNING id::text"
    )))
    .fetch_one(pool)
    .await
    .unwrap();
    run(pool, format!(
        "INSERT INTO tracker.projects (id, key, name, registered_by, granted) VALUES          (gen_random_uuid(), 'PEND', 'pending', '{BOB}', false), (gen_random_uuid(), 'KEPT', 'granted', '{BOB}', true)"
    ))
    .await;
    run(pool, format!(
        "INSERT INTO tracker.items (id, project_id, n, title, type, owner, delegate, created_by, on_behalf_of)          SELECT gen_random_uuid(), '{big}', g, 'bob ' || g, 'bug', '{BOB}', '{BOB}', '{BOB}', '{BOB}'          FROM generate_series(1, {rows}) g"
    ))
    .await;
    run(pool, format!(
        "INSERT INTO tracker.items (id, project_id, n, title, type, state, claimed_by, claimed_for, claim_model,                                     claim_token, claim_expires_at) VALUES          (gen_random_uuid(), '{big}', 1001, 'claim by bob', 'bug', 'in-progress', '{BOB}', '{CAROL}', 'm',           gen_random_uuid(), now() + interval '1 hour'),          (gen_random_uuid(), '{big}', 1002, 'claim for bob', 'bug', 'in-progress', '{CAROL}', '{BOB}', 'm',           gen_random_uuid(), now() + interval '1 hour')"
    ))
    .await;
    run(pool, format!(
        "INSERT INTO tracker.items (id, project_id, n, title, type, state, owner, delegate, created_by, on_behalf_of,                                     claimed_by, claimed_for, claim_model, claim_token, claim_expires_at) VALUES          (gen_random_uuid(), '{big}', 2000, 'bystander', 'bug', 'in-progress', '{CAROL}', '{CAROL}', '{CAROL}',           '{CAROL}', '{CAROL}', '{CAROL}', 'm', gen_random_uuid(), now() + interval '1 hour')"
    ))
    .await;
    for (who, title, other) in [(BOB, "bob %", CAROL), (CAROL, "bystander", CAROL)] {
        run(pool, format!(
            "INSERT INTO tracker.item_history (item_id, version, actor, on_behalf_of, reason, changes)              SELECT id, 1, '{who}', '{who}', 'create', jsonb_build_object(                'owner', jsonb_build_array('{who}'::text, '{other}'::text),                'delegate', jsonb_build_array('{other}'::text, '{who}'::text),                'claimed_by', jsonb_build_array('{who}'::text, null::text),                'claimed_for', jsonb_build_array('{other}'::text, '{who}'::text),                'title', jsonb_build_array('a'::text, 'b'::text))              FROM tracker.items WHERE title LIKE '{title}'"
        ))
        .await;
        run(pool, format!(
            "INSERT INTO tracker.comments (id, item_id, author, on_behalf_of, body)              SELECT gen_random_uuid(), id, '{who}', '{who}', 'c' FROM tracker.items WHERE title LIKE '{title}'"
        ))
        .await;
        run(pool, format!(
            "INSERT INTO tracker.links (id, from_kind, from_id, kind, to_kind, to_id, source, created_by, on_behalf_of)              SELECT gen_random_uuid(), 'item', id::text, 'relates', 'external', 'x' || n, 'manual', '{who}', '{who}'              FROM tracker.items WHERE title LIKE '{title}'"
        ))
        .await;
        run(pool, format!(
            "INSERT INTO tracker.decisions (id, project_id, item_id, recorded_by, on_behalf_of, decided_by, decided_at, what)              SELECT gen_random_uuid(), project_id, id, '{who}', '{who}', '{who}', now(), 'w'              FROM tracker.items WHERE title LIKE '{title}'"
        ))
        .await;
    }
}

/// The sweep's own history rows have no actor by design, so a null count leaves them out.
fn own_rows(tbl: &str) -> &'static str {
    if tbl == "item_history" { " AND reason <> 'purge'" } else { "" }
}

/// Rows of the entry holding `BOB`: a column, or a history key naming him anywhere.
fn holds_bob(tbl: &str, col: &str, action: &str, filter: &str) -> String {
    match action {
        "null-history-key" => format!("SELECT count(*) FROM tracker.{tbl} WHERE (changes -> '{col}')::text LIKE '%{BOB}%'{filter}"),
        _ => format!("SELECT count(*) FROM tracker.{tbl} WHERE {col} = '{BOB}'{filter}"),
    }
}

#[tokio::test]
async fn one_user_planted_in_every_entry_in_more_rows_than_per_fire_is_swept_as_each_entry_says() {
    let _f = fixture().await;
    let pool = pool().await;
    let rows = PER_FIRE + 6;
    plant(&pool, rows).await;
    run(&pool, format!("INSERT INTO tracker.purged_users (user_id) VALUES ('{BOB}')")).await;
    let all = entries(&pool).await;

    // Before: every entry has rows of the user; the ones with a mark or a null column are measured.
    let mut before = Vec::new();
    for (_, tbl, col, action) in &all {
        let held = count(&pool, holds_bob(tbl, col, action, "")).await;
        assert!(held > 0, "{tbl}.{col} ({action}): nothing planted");
        let nulls = if action == "null-history-key" || action == "delete-pending" {
            0
        } else {
            count(&pool, format!("SELECT count(*) FROM tracker.{tbl} WHERE {col} IS NULL{}", own_rows(tbl))).await
        };
        let carol_keys = if action == "null-history-key" {
            count(&pool, format!("SELECT count(*) FROM tracker.item_history WHERE reason <> 'purge' AND (changes -> '{col}')::text LIKE '%{CAROL}%'")).await
        } else {
            0
        };
        before.push((held, nulls, carol_keys));
    }
    assert!(before[1].0 > PER_FIRE, "items.owner: more rows than one fire takes");
    let carol = bystander(&pool).await;

    let mut fires = 0;
    let mut first = true;
    loop {
        let changed = sweep(&pool).await;
        if first {
            assert_eq!(changed, PER_FIRE, "the first fire takes exactly its budget");
            let swept: bool = sqlx::query_scalar("SELECT swept_at IS NOT NULL FROM tracker.purged_users").fetch_one(&pool).await.unwrap();
            assert!(!swept, "not marked while rows are left");
            first = false;
        }
        if changed == 0 {
            break;
        }
        fires += 1;
        assert!(fires < 200, "the sweep does not finish");
    }
    assert!(fires > 5, "the planted rows need several fires, got {fires}");
    let swept: bool = sqlx::query_scalar("SELECT swept_at IS NOT NULL FROM tracker.purged_users").fetch_one(&pool).await.unwrap();
    assert!(swept, "marked once no entry has a row left");

    for ((_, tbl, col, action), (held, nulls, carol_keys)) in all.iter().zip(&before) {
        let what = format!("{tbl}.{col} ({action})");
        if action != "delete-pending" {
            assert_eq!(count(&pool, holds_bob(tbl, col, action, "")).await, 0, "{what}: the user is still there");
        }
        match action.as_str() {
            "delete-pending" => {
                assert_eq!(count(&pool, holds_bob(tbl, col, action, " AND NOT granted")).await, 0, "{what}: a pending row is left");
                assert_eq!(count(&pool, format!("SELECT count(*) FROM tracker.{tbl} WHERE key = 'PEND'")).await, 0, "{what}");
                assert_eq!(count(&pool, format!("SELECT count(*) FROM tracker.{tbl} WHERE key = 'KEPT'")).await, 1, "{what}: a granted project stays");
            }
            "clear-item" | "clear-history" | "clear-row" => {
                let now = count(&pool, format!("SELECT count(*) FROM tracker.{tbl} WHERE {col} IS NULL{}", own_rows(tbl))).await;
                assert_eq!(now, nulls + held, "{what}: the column is cleared, nothing else");
            }
            "clear-item-deleted" | "clear-history-deleted" | "clear-row-deleted" => {
                let now = count(&pool, format!("SELECT count(*) FROM tracker.{tbl} WHERE {col} IS NULL{}", own_rows(tbl))).await;
                assert_eq!(now, nulls + held, "{what}: the column is cleared, nothing else");
                let marked = count(&pool, format!("SELECT count(*) FROM tracker.{tbl} WHERE {col}_deleted")).await;
                assert_eq!(marked, *held, "{what}: the mark is set with the NULL and nowhere else");
                let both = count(&pool, format!("SELECT count(*) FROM tracker.{tbl} WHERE {col}_deleted AND {col} IS NULL")).await;
                assert_eq!(both, *held, "{what}");
            }
            "null-history-key" => {
                let kept = count(&pool, format!("SELECT count(*) FROM tracker.item_history WHERE reason <> 'purge' AND (changes -> '{col}')::text LIKE '%{CAROL}%'")).await;
                assert_eq!(kept, *carol_keys, "{what}: another user's id stays");
                let short = count(&pool, format!("SELECT count(*) FROM tracker.item_history WHERE jsonb_array_length(changes -> '{col}') <> 2")).await;
                assert_eq!(short, 0, "{what}: the pair keeps its shape");
                let nulled = count(&pool, format!("SELECT count(*) FROM tracker.item_history WHERE reason <> 'purge' AND changes -> '{col}' @> 'null'::jsonb")).await;
                assert!(nulled >= *held, "{what}: the id became JSON null, {nulled} < {held}");
            }
            "release-claim" => {
                let open = count(&pool, "SELECT count(*) FROM tracker.items WHERE title LIKE 'claim %' AND state = 'open' AND claimed_by IS NULL AND claimed_for IS NULL AND claim_token IS NULL AND claim_expires_at IS NULL AND claim_model = ''".into()).await;
                assert_eq!(open, 2, "{what}: both claims released, the item back in the pool");
            }
            other => panic!("{what}: no check for the action {other}"),
        }
    }
    // The sweep names the field cleared, never the id, and bumps each item.
    assert_eq!(count(&pool, format!("SELECT count(*) FROM tracker.item_history WHERE position('{BOB}' in changes::text) > 0")).await, 0);
    assert_eq!(count(&pool, "SELECT count(*) FROM tracker.item_history WHERE reason = 'purge' AND actor IS NOT NULL".into()).await, 0);
    assert!(count(&pool, "SELECT count(*) FROM tracker.item_history WHERE reason = 'purge'".into()).await >= rows * 4);
    assert_eq!(bystander(&pool).await, carol, "another user's rows are untouched");
    let ids = count(&pool, "SELECT count(*) FROM tracker.items WHERE title LIKE 'bob %' AND version = 1".into()).await;
    assert_eq!(ids, 0, "every item that held the user was versioned");

    let settled = everything(&pool).await;
    assert_eq!(sweep(&pool).await, 0, "a second sweep changes no row");
    assert_eq!(everything(&pool).await, settled);
}
