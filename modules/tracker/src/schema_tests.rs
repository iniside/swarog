use sqlx::PgPool;

use crate::schema::migrate;
use crate::vocabulary_store::{
    valid_description, valid_name, Kind, MAX_DESCRIPTION_BYTES, MAX_FLAGS, MAX_NAME_BYTES, MAX_PRIORITIES, MAX_TYPES,
};

pub(crate) static DB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const DEFAULT_TYPES: [&str; 9] = [
    "feature", "bug", "limit", "perf", "test-gap", "debt", "chore", "content", "task",
];
const DEFAULT_FLAGS: [&str; 2] = ["security", "unconfirmed"];
const DEFAULT_PRIORITIES: [&str; 3] = ["now", "next", "later"];

async fn pool() -> PgPool {
    assert!(!testdb::skip_allowed(), "tracker tests require strict testdb");
    testdb::test_pool().await.expect("live Postgres required")
}

async fn drop_schema(pool: &PgPool) {
    sqlx::query("DROP SCHEMA IF EXISTS tracker CASCADE")
        .execute(pool)
        .await
        .unwrap();
}

async fn schema_exists(pool: &PgPool) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_namespace WHERE nspname = 'tracker')")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The schema holding `pg_trgm`, `None` when the database has no such extension.
async fn trgm_schema(pool: &PgPool) -> Option<String> {
    sqlx::query_scalar("SELECT extnamespace::regnamespace::text FROM pg_extension WHERE extname = 'pg_trgm'")
        .fetch_optional(pool)
        .await
        .unwrap()
}

async fn names(pool: &PgPool, table: &str) -> Vec<String> {
    let sql = match table {
        "types" => "SELECT name FROM tracker.types WHERE NOT archived ORDER BY position",
        "flags" => "SELECT name FROM tracker.flags WHERE NOT archived ORDER BY position",
        "priorities" => "SELECT name FROM tracker.priorities WHERE NOT archived ORDER BY position",
        other => panic!("no vocabulary table {other}"),
    };
    sqlx::query_scalar(sql).fetch_all(pool).await.unwrap()
}

/// Every relation of the schema with its oid, and every vocabulary row: equal snapshots mean
/// nothing was dropped, recreated, added or rewritten.
async fn snapshot(pool: &PgPool) -> String {
    sqlx::query_scalar(
        "SELECT concat_ws(E'\\n',
            (SELECT string_agg(relname || ':' || oid, ',' ORDER BY relname)
               FROM pg_class WHERE relnamespace = 'tracker'::regnamespace),
            (SELECT string_agg(extname || ':' || oid || ':' || extversion, ',') FROM pg_extension),
            (SELECT string_agg(t::text, ',' ORDER BY name) FROM tracker.types t),
            (SELECT string_agg(f::text, ',' ORDER BY name) FROM tracker.flags f),
            (SELECT string_agg(p::text, ',' ORDER BY name) FROM tracker.priorities p))",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn assert_booted(pool: &PgPool) {
    assert!(schema_exists(pool).await);
    assert_eq!(trgm_schema(pool).await.as_deref(), Some("tracker"));
    let similarity: f32 = sqlx::query_scalar("SELECT tracker.similarity('tracker', 'tracer')")
        .fetch_one(pool)
        .await
        .unwrap();
    assert!(similarity > 0.0);
    let trigram: Option<String> = sqlx::query_scalar(
        "SELECT indexdef FROM pg_indexes WHERE schemaname = 'tracker' AND indexname = 'items_title_trgm_idx'",
    )
    .fetch_optional(pool)
    .await
    .unwrap();
    assert!(trigram.is_some_and(|def| def.contains("tracker.gin_trgm_ops")));
    assert_eq!(names(pool, "types").await, DEFAULT_TYPES);
    assert_eq!(names(pool, "flags").await, DEFAULT_FLAGS);
    assert_eq!(names(pool, "priorities").await, DEFAULT_PRIORITIES);
}

#[tokio::test]
async fn fresh_boot_creates_the_schema_the_extension_and_the_vocabulary() {
    let _lock = DB_LOCK.lock().await;
    let pool = pool().await;
    drop_schema(&pool).await;
    assert!(!schema_exists(&pool).await);
    migrate(&pool).await.unwrap();
    assert_booted(&pool).await;
}

#[tokio::test]
async fn second_migrate_changes_nothing_and_keeps_operator_edits() {
    let _lock = DB_LOCK.lock().await;
    let pool = pool().await;
    drop_schema(&pool).await;
    migrate(&pool).await.unwrap();
    sqlx::query("UPDATE tracker.types SET archived = true WHERE name = 'chore'")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE tracker.flags SET description = 'edited' WHERE name = 'security'")
        .execute(&pool)
        .await
        .unwrap();
    let before = snapshot(&pool).await;
    migrate(&pool).await.unwrap();
    assert_eq!(snapshot(&pool).await, before);
    let types: i64 = sqlx::query_scalar("SELECT count(*) FROM tracker.types")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(types, DEFAULT_TYPES.len() as i64);
    drop_schema(&pool).await;
    migrate(&pool).await.unwrap();
}

#[tokio::test]
async fn dropped_schema_takes_the_extension_and_boot_recreates_both() {
    let _lock = DB_LOCK.lock().await;
    let pool = pool().await;
    migrate(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO tracker.projects (id, key, name, registered_by) VALUES (gen_random_uuid(), 'DROPME', 'drop me', gen_random_uuid())",
    ).execute(&pool).await.unwrap();
    drop_schema(&pool).await;
    assert_eq!(trgm_schema(&pool).await, None);
    migrate(&pool).await.unwrap();
    assert_booted(&pool).await;
    let projects: i64 = sqlx::query_scalar("SELECT count(*) FROM tracker.projects")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(projects, 0);
}

/// A project insert with one column varied; the rest is valid.
async fn insert_project(pool: &PgPool, key: &str, name: &str, description: &str) -> Result<(), String> {
    sqlx::query(
        "INSERT INTO tracker.projects (id, key, name, description, registered_by) \
         VALUES (gen_random_uuid(), $1, $2, $3, gen_random_uuid())",
    )
    .bind(key)
    .bind(name)
    .bind(description)
    .execute(pool)
    .await
    .map(|_| ())
    .map_err(|e| {
        e.as_database_error()
            .and_then(|d| d.constraint())
            .unwrap_or_default()
            .to_owned()
    })
}

#[tokio::test]
async fn project_checks_match_the_contract_limits() {
    let _lock = DB_LOCK.lock().await;
    let pool = pool().await;
    drop_schema(&pool).await;
    migrate(&pool).await.unwrap();
    let longest = "K".repeat(trackerapi::MAX_KEY_LEN);
    for key in ["KK", longest.as_str()] {
        assert!(trackerapi::check_key(key).is_ok());
        insert_project(&pool, key, "n", "").await.unwrap();
    }
    let too_long = "K".repeat(trackerapi::MAX_KEY_LEN + 1);
    for key in ["K", too_long.as_str(), "kk", "K1", "KÉ"] {
        assert!(trackerapi::check_key(key).is_err(), "{key}");
        assert_eq!(
            insert_project(&pool, key, "n", "").await.unwrap_err(),
            "projects_key_check",
            "{key}"
        );
    }
    assert_eq!(
        insert_project(&pool, "KK", "n", "").await.unwrap_err(),
        "projects_key_idx"
    );
    let name = "n".repeat(trackerapi::MAX_NAME_BYTES);
    let description = "d".repeat(trackerapi::MAX_DESCRIPTION_BYTES);
    insert_project(&pool, "NAME", &name, &description).await.unwrap();
    let name = "n".repeat(trackerapi::MAX_NAME_BYTES + 1);
    assert_eq!(
        insert_project(&pool, "LONGNAME", &name, "").await.unwrap_err(),
        "projects_name_check"
    );
    assert_eq!(
        insert_project(&pool, "EMPTY", "", "").await.unwrap_err(),
        "projects_name_check"
    );
    let description = "d".repeat(trackerapi::MAX_DESCRIPTION_BYTES + 1);
    assert_eq!(
        insert_project(&pool, "LONGDESC", "n", &description).await.unwrap_err(),
        "projects_description_check"
    );
    let link = |key: &'static str, repository: String| {
        let pool = pool.clone();
        async move {
            sqlx::query("UPDATE tracker.projects SET repository = $2 WHERE key = $1")
                .bind(key)
                .bind(repository)
                .execute(&pool)
                .await
                .map(|_| ())
                .map_err(|e| {
                    e.as_database_error()
                        .and_then(|d| d.constraint())
                        .unwrap_or_default()
                        .to_owned()
                })
        }
    };
    let repository = "0123456789abcdef".repeat(2);
    link("KK", repository.clone()).await.unwrap();
    for malformed in [
        "0123456789ABCDEF".repeat(2),
        "0".repeat(31),
        "0".repeat(33),
        String::new(),
    ] {
        assert_eq!(
            link("NAME", malformed.clone()).await.unwrap_err(),
            "projects_repository_check",
            "{malformed}"
        );
    }
    assert_eq!(link("NAME", repository).await.unwrap_err(), "projects_repository");
    sqlx::query("UPDATE tracker.projects SET repository = NULL")
        .execute(&pool)
        .await
        .unwrap();
    drop_schema(&pool).await;
    migrate(&pool).await.unwrap();
}

/// An item insert into a fresh project with the varied columns; the rest is valid, a
/// `needs-decision` item having a subject.
async fn insert_item(
    pool: &PgPool,
    title: &str,
    body: &str,
    flags: usize,
    state: &str,
    model: &str,
) -> Result<(), String> {
    let subject = (state == trackerapi::STATE_NEEDS_DECISION).then_some("q");
    insert_decision_item(pool, title, body, flags, state, model, subject).await
}

async fn insert_decision_item(
    pool: &PgPool,
    title: &str,
    body: &str,
    flags: usize,
    state: &str,
    model: &str,
    subject: Option<&str>,
) -> Result<(), String> {
    let flags: Vec<String> = (0..flags).map(|i| format!("f{i}")).collect();
    sqlx::query(
        "WITH p AS (INSERT INTO tracker.projects (id, key, name, registered_by) \
                    VALUES (gen_random_uuid(), translate(substr(md5(random()::text), 1, 9), '0123456789abcdef', 'ABCDEFGHIJKLMNOP'), \
                            'n', gen_random_uuid()) RETURNING id) \
         INSERT INTO tracker.items (id, project_id, n, title, body, type, flags, state, model, decision_subject) \
         SELECT gen_random_uuid(), p.id, 1, $1, $2, 'bug', $3, $4, $5, $6 FROM p",
    ).bind(title).bind(body).bind(&flags).bind(state).bind(model).bind(subject).execute(pool).await
        .map(|_| ())
        .map_err(|e| e.as_database_error().and_then(|d| d.constraint()).unwrap_or_default().to_owned())
}

#[tokio::test]
async fn item_checks_match_the_contract_limits() {
    let _lock = DB_LOCK.lock().await;
    let pool = pool().await;
    drop_schema(&pool).await;
    migrate(&pool).await.unwrap();
    let title = "t".repeat(trackerapi::MAX_TITLE_BYTES);
    let body = "b".repeat(trackerapi::MAX_BODY_BYTES);
    let model = "m".repeat(trackerapi::MAX_MODEL_BYTES);
    insert_item(&pool, &title, &body, trackerapi::MAX_FLAGS, "open", &model)
        .await
        .unwrap();
    let title = "t".repeat(trackerapi::MAX_TITLE_BYTES + 1);
    assert_eq!(
        insert_item(&pool, &title, "", 0, "open", "").await.unwrap_err(),
        "items_title_check"
    );
    assert_eq!(
        insert_item(&pool, "", "", 0, "open", "").await.unwrap_err(),
        "items_title_check"
    );
    let title = "é".repeat(trackerapi::MAX_TITLE_BYTES / 2 + 1);
    assert_eq!(
        insert_item(&pool, &title, "", 0, "open", "").await.unwrap_err(),
        "items_title_check"
    );
    let body = "b".repeat(trackerapi::MAX_BODY_BYTES + 1);
    assert_eq!(
        insert_item(&pool, "t", &body, 0, "open", "").await.unwrap_err(),
        "items_body_check"
    );
    assert_eq!(
        insert_item(&pool, "t", "", trackerapi::MAX_FLAGS + 1, "open", "")
            .await
            .unwrap_err(),
        "items_flags_check"
    );
    let model = "m".repeat(trackerapi::MAX_MODEL_BYTES + 1);
    assert_eq!(
        insert_item(&pool, "t", "", 0, "open", &model).await.unwrap_err(),
        "items_model_check"
    );

    let check: String = sqlx::query_scalar(
        "SELECT pg_get_constraintdef(c.oid) FROM pg_constraint c \
         WHERE c.conname = 'items_state_check' AND c.conrelid = 'tracker.items'::regclass",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let states: Vec<&str> = check.split('\'').skip(1).step_by(2).collect();
    assert_eq!(states, trackerapi::STATES, "{check}");
    for state in trackerapi::STATES {
        insert_item(&pool, "t", "", 0, state, "").await.unwrap();
    }
    assert_eq!(
        insert_item(&pool, "t", "", 0, "closed", "").await.unwrap_err(),
        "items_state_check"
    );

    let needs = trackerapi::STATE_NEEDS_DECISION;
    let subject = "s".repeat(trackerapi::MAX_SUBJECT_BYTES);
    insert_decision_item(&pool, "t", "", 0, needs, "", Some(&subject))
        .await
        .unwrap();
    for (state, subject) in [(needs, None), (needs, Some("")), (trackerapi::STATE_OPEN, Some("q"))] {
        let err = insert_decision_item(&pool, "t", "", 0, state, "", subject)
            .await
            .unwrap_err();
        assert_eq!(err, "items_decision_subject_check", "{state} {subject:?}");
    }
    let subject = "s".repeat(trackerapi::MAX_SUBJECT_BYTES + 1);
    let err = insert_decision_item(&pool, "t", "", 0, needs, "", Some(&subject))
        .await
        .unwrap_err();
    assert_eq!(err, "items_decision_subject_check");
    drop_schema(&pool).await;
    migrate(&pool).await.unwrap();
}

/// A vocabulary insert; the refusing constraint's name on error.
async fn insert_vocabulary(pool: &PgPool, kind: Kind, name: &str, description: &str) -> Result<(), String> {
    let sql = format!(
        "INSERT INTO {} (name, description, position) VALUES ($1, $2, 99)",
        kind.table()
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(name)
        .bind(description)
        .execute(pool)
        .await
        .map(|_| ())
        .map_err(|e| {
            e.as_database_error()
                .and_then(|d| d.constraint())
                .unwrap_or_default()
                .to_owned()
        })
}

/// A history row of a fresh item, with an actor or none; the refusing constraint's name on error.
async fn insert_history(pool: &PgPool, actor: bool, operator: Option<&str>) -> Result<(), String> {
    sqlx::query(
        "WITH p AS (INSERT INTO tracker.projects (id, key, name, registered_by) \
                    VALUES (gen_random_uuid(), translate(substr(md5(random()::text), 1, 9), '0123456789abcdef', 'ABCDEFGHIJKLMNOP'), \
                            'n', gen_random_uuid()) RETURNING id), \
              i AS (INSERT INTO tracker.items (id, project_id, n, title, type, state) \
                    SELECT gen_random_uuid(), p.id, 1, 't', 'bug', 'open' FROM p RETURNING id) \
         INSERT INTO tracker.item_history (item_id, version, actor, reason, changes, operator) \
         SELECT i.id, 2, CASE WHEN $1 THEN gen_random_uuid() END, 'remap', '{}', $2 FROM i",
    ).bind(actor).bind(operator).execute(pool).await
        .map(|_| ())
        .map_err(|e| e.as_database_error().and_then(|d| d.constraint()).unwrap_or_default().to_owned())
}

#[tokio::test]
async fn vocabulary_and_history_checks_match_the_caps() {
    let _lock = DB_LOCK.lock().await;
    let pool = pool().await;
    drop_schema(&pool).await;
    migrate(&pool).await.unwrap();
    let longest = "a".repeat(MAX_NAME_BYTES);
    let too_long = "a".repeat(MAX_NAME_BYTES + 1);
    let names = [
        "x", "0-9", "a-", "re-name2", &longest, "", "-a", "Bug", "a_b", "a b", "é", &too_long,
    ];
    for kind in Kind::ALL {
        let table = kind.table().trim_start_matches("tracker.");
        for name in names {
            let inserted = insert_vocabulary(&pool, kind, name, "").await;
            if valid_name(name) {
                inserted.unwrap_or_else(|e| panic!("{table} refused {name:?}: {e}"));
            } else {
                assert_eq!(inserted.unwrap_err(), format!("{table}_name_check"), "{name:?}");
            }
        }
        let description = "d".repeat(MAX_DESCRIPTION_BYTES);
        assert!(valid_description(&description));
        insert_vocabulary(&pool, kind, "longest-description", &description)
            .await
            .unwrap();
        let description = "é".repeat(MAX_DESCRIPTION_BYTES / 2 + 1);
        assert!(!valid_description(&description));
        let err = insert_vocabulary(&pool, kind, "too-long-description", &description)
            .await
            .unwrap_err();
        assert_eq!(err, format!("{table}_description_check"));
        let version: i32 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT version FROM {} WHERE name = 'x'",
            kind.table()
        )))
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(version, 1);
        assert_eq!(Kind::parse(kind.as_str()), Some(kind));
    }
    assert_eq!(Kind::parse("types"), None);
    assert_eq!(Kind::ALL.map(Kind::cap), [MAX_TYPES, MAX_FLAGS, MAX_PRIORITIES]);

    let operator = "o".repeat(controlplane::MAX_OPERATOR_BYTES);
    insert_history(&pool, false, Some(&operator)).await.unwrap();
    insert_history(&pool, true, None).await.unwrap();
    insert_history(&pool, false, None).await.unwrap();
    let operator = "o".repeat(controlplane::MAX_OPERATOR_BYTES + 1);
    for (actor, operator) in [
        (false, Some(operator.as_str())),
        (false, Some("")),
        (true, Some("admin")),
    ] {
        let err = insert_history(&pool, actor, operator).await.unwrap_err();
        assert_eq!(err, "item_history_operator_check", "{actor} {operator:?}");
    }
    drop_schema(&pool).await;
    migrate(&pool).await.unwrap();
}

#[tokio::test]
async fn migrate_refuses_a_table_without_an_added_column() {
    let _lock = DB_LOCK.lock().await;
    let pool = pool().await;
    for (table, column) in crate::schema::ADDED_COLUMNS {
        drop_schema(&pool).await;
        sqlx::query("CREATE SCHEMA tracker").execute(&pool).await.unwrap();
        let others: String = crate::schema::ADDED_COLUMNS
            .iter()
            .filter(|(t, c)| *t == table && *c != column)
            .map(|(_, c)| format!(", {c} text"))
            .collect();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE TABLE tracker.{table} (id uuid PRIMARY KEY{others})"
        )))
        .execute(&pool)
        .await
        .unwrap();
        let err = migrate(&pool).await.unwrap_err().to_string();
        assert_eq!(
            err,
            format!(
                "tracker: tracker.{table} has no {column} column. Remedy: DROP SCHEMA tracker CASCADE; and reboot."
            )
        );
    }
    drop_schema(&pool).await;
    migrate(&pool).await.unwrap();
    assert_booted(&pool).await;
}

/// Every milestone row without its `roadmap_id`, so a row reads the same before and after the column exists.
async fn milestone_rows(pool: &PgPool) -> String {
    sqlx::query_scalar(
        "SELECT string_agg((to_jsonb(m) - 'roadmap_id')::text, ',' ORDER BY id) FROM tracker.milestones m",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn boot_over_milestones_without_roadmap_id_adds_it_and_keeps_every_row_on_no_roadmap() {
    let _lock = DB_LOCK.lock().await;
    let pool = pool().await;
    drop_schema(&pool).await;
    migrate(&pool).await.unwrap();
    // The live host's last release: tracker.milestones as MILESTONE_DDL creates it, no roadmap tables and no
    // roadmap functions (CASCADE takes tracker.roadmap_changes, which takes the tracker.roadmaps row type).
    for sql in [
        "DROP TABLE tracker.roadmap_history, tracker.roadmaps CASCADE",
        "ALTER TABLE tracker.milestones DROP COLUMN roadmap_id",
        "INSERT INTO tracker.projects (id, key, name, registered_by, granted) \
         VALUES ('00000000-0000-4000-8000-000000000001', 'RMMIG', 'n', gen_random_uuid(), true)",
        "INSERT INTO tracker.milestones (id, project_id, title, due_date, state, version) VALUES \
         (gen_random_uuid(), '00000000-0000-4000-8000-000000000001', 'v1', '2027-01-01', 'closed', 3), \
         (gen_random_uuid(), '00000000-0000-4000-8000-000000000001', 'v2', NULL, 'open', 1)",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    let before = milestone_rows(&pool).await;

    migrate(&pool).await.unwrap();
    let on_no_roadmap: i64 = sqlx::query_scalar("SELECT count(*) FROM tracker.milestones WHERE roadmap_id IS NULL")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(on_no_roadmap, 2, "every milestone is kept, on no roadmap");
    assert_eq!(milestone_rows(&pool).await, before, "no milestone row changed");
    let created: (bool, bool, bool) = sqlx::query_as(
        "SELECT to_regclass('tracker.milestones_roadmap_id_idx') IS NOT NULL, \
                to_regclass('tracker.roadmaps') IS NOT NULL, to_regclass('tracker.roadmap_history') IS NOT NULL",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(created, (true, true, true), "the index and the roadmap tables");

    let settled = snapshot(&pool).await;
    migrate(&pool).await.unwrap();
    assert_eq!(snapshot(&pool).await, settled, "a second boot changes nothing");
    assert_eq!(milestone_rows(&pool).await, before);
    drop_schema(&pool).await;
    migrate(&pool).await.unwrap();
}

#[tokio::test]
async fn migrate_refuses_a_check_that_does_not_admit_an_added_value() {
    let _lock = DB_LOCK.lock().await;
    let pool = pool().await;
    let old = [
        ("commit", "CHECK (source IN ('manual', 'mention', 'discovered'))"),
        (
            "review",
            "CHECK (source IN ('manual', 'mention', 'discovered', 'commit'))",
        ),
        (
            "sync",
            "CHECK (source IN ('manual', 'mention', 'discovered', 'commit', 'review'))",
        ),
    ];
    for (missing, check) in old {
        drop_schema(&pool).await;
        migrate(&pool).await.unwrap();
        let sql = format!(
            "ALTER TABLE tracker.links DROP CONSTRAINT links_source_check, ADD CONSTRAINT links_source_check {check}"
        );
        sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&pool).await.unwrap();
        let err = migrate(&pool).await.unwrap_err().to_string();
        assert_eq!(
            err,
            format!(
                "tracker: tracker.links has a links_source_check that does not admit '{missing}'. \
                 Remedy: DROP SCHEMA tracker CASCADE; and reboot."
            )
        );
    }
    sqlx::query("ALTER TABLE tracker.links DROP CONSTRAINT links_source_check")
        .execute(&pool)
        .await
        .unwrap();
    assert!(migrate(&pool)
        .await
        .unwrap_err()
        .to_string()
        .contains("does not admit 'commit'"));
    drop_schema(&pool).await;
    migrate(&pool).await.unwrap();
    assert_booted(&pool).await;
}

#[tokio::test]
async fn migrate_refuses_a_close_intents_key_without_the_branch() {
    let _lock = DB_LOCK.lock().await;
    let pool = pool().await;
    drop_schema(&pool).await;
    migrate(&pool).await.unwrap();
    sqlx::query(
        "ALTER TABLE tracker.close_intents DROP CONSTRAINT close_intents_pkey, \
         ADD CONSTRAINT close_intents_pkey PRIMARY KEY (item_id, source_ref)",
    )
    .execute(&pool)
    .await
    .unwrap();
    let err = migrate(&pool).await.unwrap_err().to_string();
    assert_eq!(
        err,
        "tracker: tracker.close_intents has a close_intents_pkey without branch. Remedy: DROP SCHEMA tracker CASCADE; and reboot."
    );
    sqlx::query("ALTER TABLE tracker.close_intents DROP CONSTRAINT close_intents_pkey")
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        migrate(&pool)
            .await
            .unwrap_err()
            .to_string()
            .contains("close_intents_pkey without branch"),
        "a missing key too"
    );
    drop_schema(&pool).await;
    migrate(&pool).await.unwrap();
    assert_booted(&pool).await;
}

#[tokio::test]
async fn migrate_refuses_a_table_without_an_added_constraint() {
    let _lock = DB_LOCK.lock().await;
    let pool = pool().await;
    for (table, constraint) in crate::schema::ADDED_CONSTRAINTS {
        drop_schema(&pool).await;
        migrate(&pool).await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE tracker.{table} DROP CONSTRAINT {constraint}"
        )))
        .execute(&pool)
        .await
        .unwrap();
        let err = migrate(&pool).await.unwrap_err().to_string();
        assert_eq!(
            err,
            format!("tracker: tracker.{table} has no {constraint}. Remedy: DROP SCHEMA tracker CASCADE; and reboot.")
        );
    }
    drop_schema(&pool).await;
    migrate(&pool).await.unwrap();
    assert_booted(&pool).await;
}

/// A `pg_trgm` in another schema of a throwaway database refuses the boot by name, before the
/// trigram index would fail on a missing operator class.
#[tokio::test]
async fn boot_refuses_pg_trgm_outside_schema_tracker() {
    let pool = pool().await;
    let database: String = sqlx::query_scalar("SELECT 'tracker_trgm_' || replace(gen_random_uuid()::text, '-', '')")
        .fetch_one(&pool)
        .await
        .unwrap();
    let run = |pool: PgPool, sql: String| async move {
        sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&pool).await.unwrap();
    };
    run(pool.clone(), format!("CREATE DATABASE {database}")).await;
    let options = testdb::dsn()
        .parse::<sqlx::postgres::PgConnectOptions>()
        .unwrap()
        .database(&database);
    let scratch = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect_with(options)
        .await
        .unwrap();
    run(scratch.clone(), "CREATE EXTENSION pg_trgm WITH SCHEMA public".into()).await;
    let migrated = migrate(&scratch).await;
    scratch.close().await;
    run(pool.clone(), format!("DROP DATABASE {database} WITH (FORCE)")).await;
    let refused = format!("{:#}", migrated.expect_err("pg_trgm in public refuses the boot"));
    assert!(
        refused.contains("pg_trgm is installed in schema public")
            && refused.contains("ALTER EXTENSION pg_trgm SET SCHEMA tracker"),
        "{refused}"
    );
}
