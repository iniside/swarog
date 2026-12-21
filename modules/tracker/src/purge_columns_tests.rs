//! The purge sweep as a whole: every user column of every tracker table has a sweep entry, and one
//! user planted in every entry, in more rows than one fire takes, is swept as the entry says.

use std::collections::{BTreeMap, BTreeSet};

use sqlx::PgPool;

use crate::purge::{sweep_tx, PER_FIRE};
use crate::test_support::{fixture, ALICE, BOB, CAROL};

/// A uuid column that holds no user: row ids, the rows a row belongs to, a claim's token, a commit's task and a
/// duplicate pair's items.
const NOT_A_USER: [&str; 11] = [
    "id",
    "project_id",
    "item_id",
    "area_id",
    "claim_token",
    "task_item",
    "document_id",
    "milestone_id",
    "roadmap_id",
    "lower_item",
    "higher_item",
];

/// The one uuid column holding a user the sweep leaves: the tombstone itself.
const TOMBSTONE: (&str, &str) = ("purged_users", "user_id");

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
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.clone()))
        .fetch_one(pool)
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"))
}

async fn run(pool: &PgPool, sql: String) {
    sqlx::query(sqlx::AssertSqlSafe(sql.clone()))
        .execute(pool)
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"));
}

/// `(table, column)` of every uuid or uuid[] column of a tracker table that can hold a user, from information_schema.
async fn user_columns(pool: &PgPool) -> BTreeSet<(String, String)> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT c.table_name::text, c.column_name::text FROM information_schema.columns c          JOIN information_schema.tables t ON t.table_schema = c.table_schema AND t.table_name = c.table_name          WHERE c.table_schema = 'tracker' AND t.table_type = 'BASE TABLE' AND (c.data_type = 'uuid' OR c.udt_name = '_uuid')",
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

/// The history keys that hold a user, from production: `tracker.item_changes` from an item with every
/// user column NULL to one with each user column of `items` a distinct id; a key whose pair carries
/// one of those ids holds a user.
async fn history_user_keys(pool: &PgPool, columns: &BTreeSet<(String, String)>) -> BTreeSet<String> {
    let item_columns: Vec<&str> = columns
        .iter()
        .filter(|(t, _)| t == "items")
        .map(|(_, c)| c.as_str())
        .collect();
    assert!(!item_columns.is_empty(), "items has no user column");
    let ids: Vec<String> = (1..=item_columns.len())
        .map(|i| format!("00000000-0000-4000-9000-{i:012x}"))
        .collect();
    let new = format!(
        "{{{}}}",
        item_columns
            .iter()
            .zip(&ids)
            .map(|(c, id)| format!("\"{c}\": \"{id}\""))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let keys: Vec<String> = sqlx::query_scalar(
        "SELECT e.key FROM jsonb_each(tracker.item_changes(\
             jsonb_populate_record(NULL::tracker.items, '{}'::jsonb), \
             jsonb_populate_record(NULL::tracker.items, $1::text::jsonb))) e \
         WHERE e.value::text ~ $2",
    )
    .bind(&new)
    .bind(ids.join("|"))
    .fetch_all(pool)
    .await
    .unwrap();
    keys.into_iter().collect()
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
    assert_eq!(
        positions,
        (1..=all.len() as i32).collect::<Vec<_>>(),
        "entry positions are 1..n"
    );

    let swept_columns: Vec<(String, String)> = all
        .iter()
        .filter(|e| e.3 != "null-history-key")
        .map(|e| (e.1.clone(), e.2.clone()))
        .collect();
    let swept_set: BTreeSet<(String, String)> = swept_columns.iter().cloned().collect();
    assert_eq!(
        swept_set.len(),
        swept_columns.len(),
        "one entry per column: {swept_columns:?}"
    );
    assert_eq!(
        columns, swept_set,
        "a uuid column of a tracker table with no sweep entry (or the reverse)"
    );

    let keys: BTreeSet<String> = all
        .iter()
        .filter(|e| e.3 == "null-history-key")
        .map(|e| e.2.clone())
        .collect();
    let derived = history_user_keys(&pool, &columns).await;
    assert!(!derived.is_empty(), "item_changes names no user key");
    assert_eq!(
        keys, derived,
        "a history key holding a user with no null-history-key entry (or the reverse)"
    );
    assert!(all
        .iter()
        .filter(|e| e.3 == "null-history-key")
        .all(|e| e.1 == "item_history"));

    let marked: BTreeSet<(String, String)> = all
        .iter()
        .filter(|e| e.3.ends_with("-deleted"))
        .map(|e| (e.1.clone(), format!("{}_deleted", e.2)))
        .collect();
    assert_eq!(
        mark_columns(&pool).await,
        marked,
        "a _deleted mark with no entry that sets it (or the reverse)"
    );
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

/// Every base table of schema tracker, from information_schema.
async fn tables(pool: &PgPool) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT table_name::text FROM information_schema.tables \
         WHERE table_schema = 'tracker' AND table_type = 'BASE TABLE' ORDER BY table_name",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

/// An md5 of every row of every tracker table, by table; a tombstone's `swept_at` is left out.
async fn everything(pool: &PgPool) -> BTreeMap<String, String> {
    let mut hashes = BTreeMap::new();
    for table in tables(pool).await {
        let row = if table == TOMBSTONE.0 {
            "(to_jsonb(t) - 'swept_at')::text"
        } else {
            "t::text"
        };
        let hash: String = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT coalesce(md5(string_agg({row}, ',' ORDER BY {row})), '') FROM tracker.{table} t"
        )))
        .fetch_one(pool)
        .await
        .unwrap();
        hashes.insert(table, hash);
    }
    hashes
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
        if who == BOB {
            run(pool, format!(
                "INSERT INTO tracker.commits (project_id, repository, signature, pushed_by, trailers, metadata_read)                  SELECT '{big}', '0123456789abcdef0123456789abcdef', lpad(to_hex(n), 64, '0'), '{who}', '[]', true                  FROM tracker.items WHERE title LIKE '{title}'"
            ))
            .await;
        }
        run(pool, format!(
            "INSERT INTO tracker.decisions (id, project_id, item_id, recorded_by, on_behalf_of, decided_by, decided_at, what)              SELECT gen_random_uuid(), project_id, id, '{who}', '{who}', '{who}', now(), 'w'              FROM tracker.items WHERE title LIKE '{title}'"
        ))
        .await;
        run(pool, format!(
            "INSERT INTO tracker.documents (id, project_id, slug, doc_type, title, created_by, updated_by, on_behalf_of)              SELECT id, project_id, 'doc-' || n, 'plan', title, '{who}', '{who}', '{who}'              FROM tracker.items WHERE title LIKE '{title}'"
        ))
        .await;
        run(pool, format!(
            "INSERT INTO tracker.document_status_changes (document_id, from_status, to_status, actor, on_behalf_of) \
             SELECT d.id, 'draft', 'done', '{who}', '{who}' FROM tracker.documents d JOIN tracker.items i ON i.id = d.id \
             WHERE i.title LIKE '{title}'"
        ))
        .await;
        run(
            pool,
            format!(
                "INSERT INTO tracker.step_events (item_id, command, exit_code, actor, on_behalf_of) \
             SELECT id, 'submit', 0, '{who}', '{who}' FROM tracker.items WHERE title LIKE '{title}'"
            ),
        )
        .await;
        if who == BOB {
            run(
                pool,
                format!(
                    "INSERT INTO tracker.project_scope (project_id, mode, updated_by) \
                 SELECT id, 'enforce', '{who}' FROM tracker.projects WHERE key IN ('BIG', 'KEPT')"
                ),
            )
            .await;
        }
        run(
            pool,
            format!(
                "INSERT INTO tracker.milestones (id, project_id, title, created_by) \
             SELECT id, project_id, 'milestone ' || n, '{who}' FROM tracker.items WHERE title LIKE '{title}'"
            ),
        )
        .await;
        run(
            pool,
            format!(
                "INSERT INTO tracker.milestone_history (milestone_id, version, actor, on_behalf_of, reason, changes) \
             SELECT m.id, 1, '{who}', '{who}', 'create', '{{}}' FROM tracker.milestones m \
             JOIN tracker.items i ON i.id = m.id WHERE i.title LIKE '{title}'"
            ),
        )
        .await;
        run(
            pool,
            format!(
                "INSERT INTO tracker.roadmaps (id, project_id, name, created_by) \
             SELECT id, project_id, 'roadmap ' || n, '{who}' FROM tracker.items WHERE title LIKE '{title}'"
            ),
        )
        .await;
        run(
            pool,
            format!(
                "INSERT INTO tracker.roadmap_history (roadmap_id, version, actor, on_behalf_of, reason, changes) \
             SELECT r.id, 1, '{who}', '{who}', 'create', '{{}}' FROM tracker.roadmaps r \
             JOIN tracker.items i ON i.id = r.id WHERE i.title LIKE '{title}'"
            ),
        )
        .await;
        // The private views of BOB name another creator, so a delete of them takes no row of the created_by entry.
        run(
            pool,
            format!(
                "INSERT INTO tracker.saved_views (id, project_id, owner_user_id, name, query, columns, created_by) \
             SELECT gen_random_uuid(), i.project_id, v.owner, v.kind || i.n, '', '{{}}', v.creator FROM tracker.items i \
             CROSS JOIN (VALUES ('private ', '{who}'::uuid, '{CAROL}'::uuid), ('shared ', NULL, '{who}'::uuid)) \
                 AS v(kind, owner, creator) WHERE i.title LIKE '{title}'"
            ),
        )
        .await;
        run(pool, format!(
            "INSERT INTO tracker.duplicate_pairs (id, project_id, lower_item, higher_item, similarity, state, resolved_by, \
             on_behalf_of) \
             SELECT gen_random_uuid(), i.project_id, least(i.id, c.id), greatest(i.id, c.id), 0.5, 'dismissed', '{who}', \
             '{who}' \
             FROM tracker.items i JOIN tracker.items c ON c.project_id = i.project_id AND c.title = 'claim by bob' \
             WHERE i.title LIKE '{title}'"
        ))
        .await;
        run(pool, format!(
            "INSERT INTO tracker.document_revisions (document_id, version, title, body, author, on_behalf_of)              SELECT d.id, 1, d.title, 'b', '{who}', '{who}' FROM tracker.documents d JOIN tracker.items i ON i.id = d.id              WHERE i.title LIKE '{title}'"
        ))
        .await;
    }
}

/// The sweep's own history rows have no actor by design, so a null count leaves them out.
fn own_rows(tbl: &str) -> &'static str {
    if tbl == "item_history" {
        " AND reason <> 'purge'"
    } else {
        ""
    }
}

/// Rows of the entry holding `BOB`: a column, or a history key naming him anywhere.
fn holds_bob(tbl: &str, col: &str, action: &str, filter: &str) -> String {
    match action {
        "null-history-key" => {
            format!("SELECT count(*) FROM tracker.{tbl} WHERE (changes -> '{col}')::text LIKE '%{BOB}%'{filter}")
        }
        _ => format!("SELECT count(*) FROM tracker.{tbl} WHERE {col} = '{BOB}'{filter}"),
    }
}

#[tokio::test]
async fn one_user_planted_in_every_entry_in_more_rows_than_per_fire_is_swept_as_each_entry_says() {
    let _f = fixture().await;
    let pool = pool().await;
    let rows = PER_FIRE + 6;
    plant(&pool, rows).await;
    run(
        &pool,
        format!("INSERT INTO tracker.purged_users (user_id) VALUES ('{BOB}')"),
    )
    .await;
    let all = entries(&pool).await;

    // Before: every entry has rows of the user; the ones with a mark or a null column are measured.
    let mut before = Vec::new();
    for (_, tbl, col, action) in &all {
        let held = count(&pool, holds_bob(tbl, col, action, "")).await;
        assert!(held > 0, "{tbl}.{col} ({action}): nothing planted");
        let nulls = if action == "null-history-key" || action == "delete-pending" {
            0
        } else {
            count(
                &pool,
                format!(
                    "SELECT count(*) FROM tracker.{tbl} WHERE {col} IS NULL{}",
                    own_rows(tbl)
                ),
            )
            .await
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
            let swept: bool = sqlx::query_scalar("SELECT swept_at IS NOT NULL FROM tracker.purged_users")
                .fetch_one(&pool)
                .await
                .unwrap();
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
    let swept: bool = sqlx::query_scalar("SELECT swept_at IS NOT NULL FROM tracker.purged_users")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(swept, "marked once no entry has a row left");

    for ((_, tbl, col, action), (held, nulls, carol_keys)) in all.iter().zip(&before) {
        let what = format!("{tbl}.{col} ({action})");
        if action != "delete-pending" {
            assert_eq!(
                count(&pool, holds_bob(tbl, col, action, "")).await,
                0,
                "{what}: the user is still there"
            );
        }
        match action.as_str() {
            "delete-pending" => {
                assert_eq!(
                    count(&pool, holds_bob(tbl, col, action, " AND NOT granted")).await,
                    0,
                    "{what}: a pending row is left"
                );
                assert_eq!(
                    count(&pool, format!("SELECT count(*) FROM tracker.{tbl} WHERE key = 'PEND'")).await,
                    0,
                    "{what}"
                );
                assert_eq!(
                    count(&pool, format!("SELECT count(*) FROM tracker.{tbl} WHERE key = 'KEPT'")).await,
                    1,
                    "{what}: a granted project stays"
                );
            }
            "clear-item" | "clear-history" | "clear-row" => {
                let now = count(
                    &pool,
                    format!(
                        "SELECT count(*) FROM tracker.{tbl} WHERE {col} IS NULL{}",
                        own_rows(tbl)
                    ),
                )
                .await;
                assert_eq!(now, nulls + held, "{what}: the column is cleared, nothing else");
            }
            "clear-item-deleted" | "clear-history-deleted" | "clear-row-deleted" => {
                let now = count(
                    &pool,
                    format!(
                        "SELECT count(*) FROM tracker.{tbl} WHERE {col} IS NULL{}",
                        own_rows(tbl)
                    ),
                )
                .await;
                assert_eq!(now, nulls + held, "{what}: the column is cleared, nothing else");
                let marked = count(&pool, format!("SELECT count(*) FROM tracker.{tbl} WHERE {col}_deleted")).await;
                assert_eq!(marked, *held, "{what}: the mark is set with the NULL and nowhere else");
                let both = count(
                    &pool,
                    format!("SELECT count(*) FROM tracker.{tbl} WHERE {col}_deleted AND {col} IS NULL"),
                )
                .await;
                assert_eq!(both, *held, "{what}");
            }
            "delete-row" => {
                let shared = format!("SELECT count(*) FROM tracker.{tbl} WHERE {col} IS NULL");
                assert_eq!(
                    count(&pool, shared).await,
                    *nulls,
                    "{what}: no row lost its owner instead"
                );
                let others = format!("SELECT count(*) FROM tracker.{tbl} WHERE {col} = '{CAROL}'");
                assert_eq!(count(&pool, others).await, 1, "{what}: another user's row stays");
            }
            "null-history-key" => {
                let kept = count(&pool, format!("SELECT count(*) FROM tracker.item_history WHERE reason <> 'purge' AND (changes -> '{col}')::text LIKE '%{CAROL}%'")).await;
                assert_eq!(kept, *carol_keys, "{what}: another user's id stays");
                let short = count(
                    &pool,
                    format!(
                        "SELECT count(*) FROM tracker.item_history WHERE jsonb_array_length(changes -> '{col}') <> 2"
                    ),
                )
                .await;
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
    assert_eq!(
        count(
            &pool,
            format!("SELECT count(*) FROM tracker.item_history WHERE position('{BOB}' in changes::text) > 0")
        )
        .await,
        0
    );
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) FROM tracker.item_history WHERE reason = 'purge' AND actor IS NOT NULL".into()
        )
        .await,
        0
    );
    assert!(
        count(
            &pool,
            "SELECT count(*) FROM tracker.item_history WHERE reason = 'purge'".into()
        )
        .await
            >= rows * 4
    );
    assert_eq!(bystander(&pool).await, carol, "another user's rows are untouched");
    let ids = count(
        &pool,
        "SELECT count(*) FROM tracker.items WHERE title LIKE 'bob %' AND version = 1".into(),
    )
    .await;
    assert_eq!(ids, 0, "every item that held the user was versioned");

    // No row of any tracker table names the user but the tombstone and a granted project's registrant.
    for table in tables(&pool).await {
        if table == TOMBSTONE.0 {
            continue;
        }
        let kept = if table == "projects" { " AND key <> 'KEPT'" } else { "" };
        let left = count(
            &pool,
            format!("SELECT count(*) FROM tracker.{table} x WHERE x::text LIKE '%{BOB}%'{kept}"),
        )
        .await;
        assert_eq!(left, 0, "tracker.{table}: a row still names the user");
    }
    // A granted project keeps its registrant (docs/todo/tracker.md, a known limit).
    let registrant: String = sqlx::query_scalar("SELECT registered_by::text FROM tracker.projects WHERE key = 'KEPT'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(registrant, BOB.to_string(), "a granted project's registered_by");

    // A second sweep of the same user, unmarked so every entry runs again, finds nothing to change.
    run(&pool, "UPDATE tracker.purged_users SET swept_at = NULL".into()).await;
    let settled = everything(&pool).await;
    assert_eq!(sweep(&pool).await, 0, "a second sweep changes no row");
    assert_eq!(everything(&pool).await, settled, "a second sweep changed a row");
    let swept: bool = sqlx::query_scalar("SELECT swept_at IS NOT NULL FROM tracker.purged_users")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(swept, "the second sweep marks the tombstone again");
}
