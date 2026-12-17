use super::*;

use std::time::Duration;

use sqlx::postgres::PgListener;
use sqlx::Row;

/// A cacheless service over a lazy pool (never connects until a query) — for
/// unit tests that only read the cache or validate ids before any DB work.
fn lazy_service() -> Arc<Service> {
    Arc::new(Service::new(PgPool::connect_lazy(DEFAULT_DSN).unwrap()))
}

/// Preloads one coherent read-cache revision for unit tests that never touch the DB.
fn preload(svc: &Service, entries: &[(&str, &str, &str)]) {
    let mut guard = svc.cache.write().unwrap();
    guard.revision = 7;
    for (ns, key, val) in entries {
        guard.map.insert((ns.to_string(), key.to_string()), val.to_string());
    }
}

/// PULL demonstration: typed getters over a preloaded cache, each hitting and
/// falling back on a miss. No DB.
// `#[tokio::test]`: `PgPool::connect_lazy` needs a Tokio context (it spawns the
// pool's background worker), even though these tests never issue a query.
#[tokio::test]
async fn getters_hit_and_default() {
    use configapi::Config as _;
    let svc = lazy_service();
    preload(
        &svc,
        &[
            ("game", "name", "arena"),
            ("game", "max_players", "8"),
            ("game", "hardcore", "true"),
            ("game", "pvp", "ON"),
        ],
    );

    assert_eq!(svc.get_string("game", "name", "def"), "arena");
    assert_eq!(svc.get_string("game", "missing", "def"), "def");
    assert!(svc.get_bool("game", "hardcore", false));
    assert!(svc.get_bool("game", "pvp", false)); // case-insensitive "on"
    assert!(!svc.get_bool("game", "missing", false));
    assert!(svc.get_bool("game", "missing", true)); // default honoured
    assert_eq!(svc.get_int("game", "max_players", 1), 8);
    assert_eq!(svc.get_int("game", "missing", 3), 3);
    assert_eq!(svc.get_int("game", "name", 5), 5); // parse-fail -> default
    assert_eq!(svc.get("game", "name").as_deref(), Some("arena"));
    assert_eq!(svc.get("game", "missing"), None);
}

/// `set` validates ids BEFORE any DB work, so a bad id errors even over a lazy
/// pool that would fail on connect.
#[tokio::test]
async fn set_rejects_invalid_identifiers() {
    let svc = lazy_service();
    assert!(svc.set("bad ns", "k", "v").await.is_err());
    assert!(svc.set("UPPER", "k", "v").await.is_err());
    assert!(svc.set("ok", "Bad Key", "v").await.is_err());
    assert!(svc.set("", "k", "v").await.is_err());
}

#[test]
fn valid_ident_matches_go_regex() {
    assert!(valid_ident("game"));
    assert!(valid_ident("max_players2"));
    assert!(!valid_ident(""));
    assert!(!valid_ident("Bad"));
    assert!(!valid_ident("a:b"));
    assert!(!valid_ident("a b"));
}

/// The revision gate: [`Service::apply`] installs a snapshot only when its revision
/// is strictly newer than the one held, so a stale/duplicate refresh is a no-op. No
/// DB — drives `apply` directly.
#[tokio::test]
async fn apply_installs_only_newer_revisions() {
    use configapi::Config as _;
    let svc = lazy_service();

    svc.apply(5, vec![setting("game", "name", "v5")]);
    assert_eq!(svc.get("game", "name").as_deref(), Some("v5"));

    // A STALE snapshot (older revision) is ignored, even though its contents differ.
    svc.apply(3, vec![setting("game", "name", "v3")]);
    assert_eq!(
        svc.get("game", "name").as_deref(),
        Some("v5"),
        "stale revision must not apply"
    );

    // A DUPLICATE (same revision) is also a no-op.
    svc.apply(5, vec![setting("game", "name", "dup")]);
    assert_eq!(
        svc.get("game", "name").as_deref(),
        Some("v5"),
        "duplicate revision must not apply"
    );

    // A newer revision applies (and a dropped key disappears — full-map swap).
    svc.apply(6, vec![setting("game", "region", "eu")]);
    assert_eq!(svc.get("game", "region").as_deref(), Some("eu"));
    assert_eq!(svc.get("game", "name"), None, "full-map swap drops removed keys");
}

fn setting(ns: &str, key: &str, value: &str) -> Setting {
    Setting {
        namespace: ns.to_string(),
        key: key.to_string(),
        value: value.to_string(),
    }
}

/// `register` provides the reader capability under `"config.reader"`, downcasting
/// back to `Arc<dyn configapi::Config>`. No DB (lazy pool, no query).
#[tokio::test]
async fn register_provides_reader_capability() {
    let ctx = Context::with_db(PgPool::connect_lazy(DEFAULT_DSN).unwrap());
    let m = Config::new();
    m.register(&ctx).unwrap();
    let reader = ctx
        .registry()
        .try_require::<dyn configapi::Config>(&registry::key("config", "reader"));
    assert!(reader.is_some(), "config.reader capability not provided");
    // A miss degrades to the default through the trait object.
    assert_eq!(reader.unwrap().get_string("x", "y", "def"), "def");
}

// ---- Live Postgres integration (the local DB is the test DB) ----------

/// Serializes this binary's DB-writing tests so their writes do not contend on the one
/// `config.revision` row every write locks. Each test reads only its own namespace's rows
/// and events and asserts only strict revision increase, so the guard is not what keeps
/// the checks race-free.
pub(crate) static CONFIG_DB_TEST_GUARD: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn ensure_asyncevents_schema(pool: &PgPool) {
    let dsn = std::env::var("DATABASE_URL").unwrap_or_else(|_| DEFAULT_DSN.to_string());
    asyncevents::Plane::new(pool.clone(), dsn)
        .unwrap()
        .migrate()
        .await
        .unwrap();
}

/// Migrates BOTH the asyncevents plane (so the config trigger's
/// `asyncevents.append_event` call resolves on every `config.settings` write) and the
/// config schema, on top of the shared pool.
pub(crate) async fn test_pool() -> Option<PgPool> {
    let pool = testdb::test_pool().await?;
    ensure_asyncevents_schema(&pool).await;
    let ctx = Context::with_db(pool.clone());
    Config::new().migrate(&ctx).await.expect("migrate config schema");
    Some(pool)
}

/// A fresh, unique namespace that is a VALID identifier (uuid hyphens stripped).
pub(crate) async fn unique_ns(pool: &PgPool) -> String {
    let (ns,): (String,) = sqlx::query_as("SELECT 'test_' || replace(gen_random_uuid()::text, '-', '')")
        .fetch_one(pool)
        .await
        .unwrap();
    ns
}

pub(crate) async fn cleanup(pool: &PgPool, ns: &str) {
    let _ = sqlx::query("DELETE FROM config.settings WHERE namespace = $1")
        .bind(ns)
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM config.setting_history WHERE namespace = $1")
        .bind(ns)
        .execute(pool)
        .await;
    let _ = asyncevents::testing::cleanup_events(pool, "namespace", ns).await;
}

/// Counts durable `config.changed` log events for a namespace.
pub(crate) async fn changed_event_count(pool: &PgPool, ns: &str) -> i64 {
    asyncevents::testing::events_count(pool, "config.changed", "namespace", ns)
        .await
        .unwrap()
}

/// The DB round-trip: `set` persists, a fresh `load_snapshot` + `apply` makes the
/// value readable through the getters at the revision the write produced.
#[tokio::test]
async fn set_then_snapshot_reads_back() {
    use configapi::Config as _;
    let _guard = CONFIG_DB_TEST_GUARD.lock().await;
    let Some(pool) = test_pool().await else { return };
    let ns = unique_ns(&pool).await;
    let svc = Arc::new(Service::new(pool.clone()));

    svc.set(&ns, "limit", "42").await.unwrap();
    let (revision, settings) = svc.load_snapshot().await.unwrap();
    assert!(revision >= 1, "the first write must produce a revision >= 1");
    svc.apply(revision, settings);

    assert_eq!(svc.get(&ns, "limit").as_deref(), Some("42"));
    assert_eq!(svc.get_int(&ns, "limit", 0), 42);
    cleanup(&pool, &ns).await;
}

/// One mutation ⇒ exactly one durable `config.changed` event (no double emission),
/// across INSERT/UPDATE/DELETE. The per-namespace events carry the operation, the new
/// value (`null` on DELETE), and a STRICTLY increasing revision — read straight off the
/// log, so the assertions are race-free against concurrent tests bumping the singleton.
#[tokio::test]
async fn each_mutation_emits_one_event_with_operation_value_and_revision() {
    let _guard = CONFIG_DB_TEST_GUARD.lock().await;
    let Some(pool) = test_pool().await else { return };
    let ns = unique_ns(&pool).await;
    let svc = Arc::new(Service::new(pool.clone()));

    // The trigger runs in each write's autocommit tx, so the event is committed by the
    // time the write returns — no polling.
    svc.set(&ns, "k", "1").await.unwrap(); // insert
    svc.set(&ns, "k", "2").await.unwrap(); // update
    sqlx::query("DELETE FROM config.settings WHERE namespace = $1 AND key = 'k'")
        .bind(&ns)
        .execute(&pool)
        .await
        .unwrap(); // delete

    assert_eq!(
        changed_event_count(&pool, &ns).await,
        3,
        "exactly one event per mutation (no double emission)"
    );

    let rows = sqlx::query(
        "SELECT payload->>'operation' AS op, payload->>'value' AS val, \
                (payload->>'revision')::bigint AS rev \
         FROM asyncevents.events WHERE topic = 'config.changed' AND payload->>'namespace' = $1 \
         ORDER BY generation, producer_xid, tie_breaker",
    )
    .bind(&ns)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 3);

    let ops: Vec<String> = rows.iter().map(|r| r.get::<String, _>("op")).collect();
    assert_eq!(ops, vec!["insert", "update", "delete"]);

    // DELETE carries `value: null` (a NULL jsonb field → SQL NULL out of `->>`).
    assert_eq!(rows[0].get::<Option<String>, _>("val").as_deref(), Some("1"));
    assert_eq!(rows[1].get::<Option<String>, _>("val").as_deref(), Some("2"));
    assert_eq!(
        rows[2].get::<Option<String>, _>("val"),
        None,
        "DELETE value must be null"
    );

    let revs: Vec<i64> = rows.iter().map(|r| r.get::<i64, _>("rev")).collect();
    assert!(
        revs[0] < revs[1] && revs[1] < revs[2],
        "revision must strictly increment: {revs:?}"
    );

    cleanup(&pool, &ns).await;
}

/// Step 5b, item 3 — SQL-trigger shape drift closure. `config.changed`'s PRODUCTION
/// payload is hand-built JSON in the trigger's `jsonb_build_object` (see `SCHEMA_DDL`),
/// NOT serialized from `configevents::Changed` — so the two could drift while the
/// contract-golden gate (which fingerprints only the Rust-built samples) stayed green.
/// This drives all three trigger branches (INSERT/UPDATE/DELETE) against live PG,
/// captures each durable payload actually appended, and pins it to the Rust contract
/// two ways:
///
/// 1. Deserializes the raw payload into `configevents::Changed` (field-name + kind
///    compatibility, including DELETE's `value: null` → `None`).
/// 2. Rebuilds the SAME logical `Changed` in Rust and asserts EXACT
///    `serde_json::to_value` equality against the trigger's JSON — strictly stronger
///    than the golden's flattened key:kind comparison (`flatten_shape` lives in the
///    topiccheck bin and is not importable; exact value equality subsumes it).
#[tokio::test]
async fn trigger_payload_matches_rust_contract_shape() {
    let _guard = CONFIG_DB_TEST_GUARD.lock().await;
    let Some(pool) = test_pool().await else { return };
    let ns = unique_ns(&pool).await;
    let svc = Arc::new(Service::new(pool.clone()));

    svc.set(&ns, "k", "1").await.unwrap(); // insert
    svc.set(&ns, "k", "2").await.unwrap(); // update
    sqlx::query("DELETE FROM config.settings WHERE namespace = $1 AND key = 'k'")
        .bind(&ns)
        .execute(&pool)
        .await
        .unwrap(); // delete

    let raw: Vec<String> = sqlx::query_scalar(
        "SELECT payload::text FROM asyncevents.events \
         WHERE topic = 'config.changed' AND payload->>'namespace' = $1 \
         ORDER BY generation, producer_xid, tie_breaker",
    )
    .bind(&ns)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(raw.len(), 3, "one durable event per mutation");

    let expected = [("insert", Some("1")), ("update", Some("2")), ("delete", None)];
    for (raw_payload, (op, value)) in raw.iter().zip(expected) {
        // (1) The trigger's JSON deserializes into the Rust contract type — proves
        // field-name compatibility and the DELETE null → Option::None round-trip.
        let changed: configevents::Changed = serde_json::from_str(raw_payload).unwrap_or_else(|e| {
            panic!("trigger payload must deserialize into configevents::Changed ({op}): {e}\n{raw_payload}")
        });
        assert_eq!(changed.namespace, ns);
        assert_eq!(changed.key, "k");
        assert_eq!(changed.operation, op);
        assert_eq!(changed.value.as_deref(), value, "value mismatch for {op}");

        // (2) EXACT shape equality: a Rust-built Changed with the same logical values
        // must serialize to byte-identical JSON structure (keys AND value kinds). Any
        // trigger-vs-struct drift (renamed key, retyped field, added/dropped key)
        // fails here even while the golden (Rust-samples-only) stays green.
        let rust_built = configevents::Changed {
            namespace: ns.clone(),
            key: "k".to_string(),
            value: value.map(str::to_string),
            operation: op.to_string(),
            revision: changed.revision,
        };
        let trigger_json: serde_json::Value = serde_json::from_str(raw_payload).unwrap();
        assert_eq!(
            serde_json::to_value(&rust_built).unwrap(),
            trigger_json,
            "trigger jsonb_build_object shape drifted from configevents::Changed ({op})"
        );
    }

    cleanup(&pool, &ns).await;
}

/// A config value larger than `pg_notify`'s 8000-byte payload cap must NOT abort the
/// writing transaction: the NOTIFY payload is value-less by design (the invalidation
/// callback re-reads the whole snapshot and never reads the NOTIFY payload itself), so
/// only the durable `config.changed` event — not the NOTIFY — carries `value`. Confirms
/// the revision still increments, the oversized value is stored and readable back
/// through the getters, and a normal (small) write still refreshes fine afterwards.
#[tokio::test]
async fn large_value_write_does_not_abort_on_notify_cap() {
    use configapi::Config as _;
    let _guard = CONFIG_DB_TEST_GUARD.lock().await;
    let Some(pool) = test_pool().await else { return };
    let ns = unique_ns(&pool).await;
    let svc = Arc::new(Service::new(pool.clone()));

    // Comfortably over pg_notify's 8000-byte payload cap; the OLD code (value inside the
    // NOTIFY payload) would RAISE and abort this write's transaction.
    let big_value = "x".repeat(10_000);

    svc.set(&ns, "big", &big_value)
        .await
        .expect("a write with a >8KB value must not abort");

    let (revision, settings) = svc.load_snapshot().await.unwrap();
    assert!(revision >= 1, "the write must produce a revision >= 1");
    svc.apply(revision, settings);
    assert_eq!(svc.get(&ns, "big").as_deref(), Some(big_value.as_str()));

    // The durable `config.changed` event still carries the FULL value — only the
    // (unconsumed) NOTIFY payload dropped it.
    let (val,): (Option<String>,) = sqlx::query_as(
        "SELECT payload->>'value' FROM asyncevents.events \
         WHERE topic = 'config.changed' AND payload->>'namespace' = $1 AND payload->>'key' = 'big' \
         ORDER BY generation, producer_xid, tie_breaker DESC LIMIT 1",
    )
    .bind(&ns)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        val.as_deref(),
        Some(big_value.as_str()),
        "durable event must keep the full value"
    );

    // A normal small write on the same namespace still round-trips (revision/refresh not
    // wedged by the earlier large write).
    svc.set(&ns, "small", "ok").await.unwrap();
    let (revision2, settings2) = svc.load_snapshot().await.unwrap();
    assert!(
        revision2 > revision,
        "a later write must yield a strictly greater revision"
    );
    svc.apply(revision2, settings2);
    assert_eq!(svc.get(&ns, "small").as_deref(), Some("ok"));

    cleanup(&pool, &ns).await;
}

/// `snapshot()` reports the revision and settings from ONE statement: the revision
/// tracks writes (a second write yields a strictly greater snapshot revision) and the
/// settings reflect the store.
#[tokio::test]
async fn snapshot_reports_revision_and_settings() {
    let _guard = CONFIG_DB_TEST_GUARD.lock().await;
    let Some(pool) = test_pool().await else { return };
    let ns = unique_ns(&pool).await;
    let svc = Arc::new(Service::new(pool.clone()));

    svc.set(&ns, "a", "1").await.unwrap();
    let snap1 = configapi::ConfigSnapshot::snapshot(&*svc).await.unwrap();
    let mine = |s: &configapi::Setting| s.namespace == ns;
    assert!(
        snap1
            .settings
            .iter()
            .filter(|s| mine(s))
            .any(|s| s.key == "a" && s.value == "1"),
        "snapshot must include the just-written setting"
    );
    assert!(snap1.revision >= 1);

    svc.set(&ns, "b", "2").await.unwrap();
    let snap2 = configapi::ConfigSnapshot::snapshot(&*svc).await.unwrap();
    assert!(
        snap2.revision > snap1.revision,
        "a later write must yield a strictly greater snapshot revision ({} !> {})",
        snap2.revision,
        snap1.revision
    );

    cleanup(&pool, &ns).await;
}

/// `set_tx` labels only its own write: a plain write later in the same caller transaction
/// records the database role, not "system".
#[tokio::test]
async fn set_tx_writer_label_does_not_leak_into_later_writes() {
    let _guard = CONFIG_DB_TEST_GUARD.lock().await;
    let Some(pool) = test_pool().await else { return };
    let ns = unique_ns(&pool).await;
    let svc = Service::new(pool.clone());

    let mut tx = pool.begin().await.unwrap();
    svc.set_tx(&mut tx, &ns, "k", "1").await.unwrap();
    sqlx::query("UPDATE config.settings SET value = '2' WHERE namespace = $1 AND key = 'k'")
        .bind(&ns)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT operation, by FROM config.setting_history WHERE namespace = $1 ORDER BY revision")
            .bind(&ns)
            .fetch_all(&pool)
            .await
            .unwrap();
    let (role,): (String,) = sqlx::query_as("SELECT session_user::text")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        rows,
        vec![
            ("insert".to_string(), SYSTEM_WRITER.to_string()),
            ("update".to_string(), role),
        ]
    );
    cleanup(&pool, &ns).await;
}

/// A raw SQL write (the psql / another-service path — NOT `Service::set`) still fires
/// the trigger: it produces the durable event AND a `config_changed` NOTIFY, so a
/// config cache LISTENing on the invalidation channel refreshes regardless of who wrote.
#[tokio::test]
async fn psql_style_write_emits_event_and_notify() {
    let _guard = CONFIG_DB_TEST_GUARD.lock().await;
    let Some(pool) = test_pool().await else { return };
    let dsn = std::env::var("DATABASE_URL").unwrap_or_else(|_| DEFAULT_DSN.to_string());
    let ns = unique_ns(&pool).await;

    let mut listener = PgListener::connect(&dsn).await.unwrap();
    listener.listen(NOTIFY_CHANNEL).await.unwrap();

    // A plain SQL write, exactly what `psql` (or a peer service) issues.
    sqlx::query("INSERT INTO config.settings (namespace, key, value) VALUES ($1, 'raw', 'yes')")
        .bind(&ns)
        .execute(&pool)
        .await
        .unwrap();

    // The channel is process-global (concurrent tests write other namespaces), so
    // recv until we see OUR namespace's notification, or a generous overall deadline
    // expires. A lone recv timeout is keep-waiting (the contended shared Postgres can
    // exceed one 200ms window for a NOTIFY round-trip) — we only give up past the 5s
    // deadline, so this can't collapse to a single 200ms window under load.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut got = false;
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(200), listener.recv()).await {
            Ok(Ok(notif)) => {
                if notif.payload().contains(&ns) {
                    assert!(
                        notif.payload().contains("\"operation\""),
                        "NOTIFY payload must carry the operation: {}",
                        notif.payload()
                    );
                    got = true;
                    break;
                }
                // A different namespace's notification — skip and keep waiting.
            }
            Ok(Err(e)) => panic!("config_changed listener errored: {e}"),
            Err(_timeout) => continue, // no notification this window — keep waiting
        }
    }
    assert!(got, "a raw write did not deliver a config_changed NOTIFY for {ns}");
    assert_eq!(
        changed_event_count(&pool, &ns).await,
        1,
        "a raw write must append exactly one durable event"
    );

    cleanup(&pool, &ns).await;
}

/// The trigger and the native Rust writer are ONE writer protocol: both stamp
/// `producer_xid = pg_current_xact_id()` of their own transaction, read the same
/// generation under the shared advisory lock, and order same-tx appends by
/// `tie_breaker`. Drives both in controlled transactions and asserts identical
/// position/locking semantics.
#[tokio::test]
async fn trigger_and_native_writer_share_position_semantics() {
    let _guard = CONFIG_DB_TEST_GUARD.lock().await;
    let Some(pool) = test_pool().await else { return };
    let ns = unique_ns(&pool).await;

    let generation: i64 = sqlx::query_scalar("SELECT generation FROM asyncevents.plane_meta WHERE singleton")
        .fetch_one(&pool)
        .await
        .unwrap();

    // Writer B — the config trigger: two settings in ONE transaction. Both events must
    // carry this tx's xid and increasing tie_breakers (append order).
    let mut tx_b = pool.begin().await.unwrap();
    sqlx::query("INSERT INTO config.settings (namespace, key, value) VALUES ($1, 'a', '1')")
        .bind(&ns)
        .execute(&mut *tx_b)
        .await
        .unwrap();
    sqlx::query("INSERT INTO config.settings (namespace, key, value) VALUES ($1, 'b', '2')")
        .bind(&ns)
        .execute(&mut *tx_b)
        .await
        .unwrap();
    let xid_b: String = sqlx::query_scalar("SELECT pg_current_xact_id()::text")
        .fetch_one(&mut *tx_b)
        .await
        .unwrap();
    tx_b.commit().await.unwrap();

    // Writer A — the native Rust writer (`store::append`) via config.changed's contract,
    // in its own transaction. Different xid, same generation and codec.
    let mut tx_a = pool.begin().await.unwrap();
    let payload = serde_json::to_vec(&configevents::Changed {
        namespace: ns.clone(),
        key: "native".into(),
        value: Some("3".into()),
        operation: "insert".into(),
        revision: 0,
    })
    .unwrap();
    asyncevents::store::append(&mut tx_a, configevents::CHANGED.contract(), &payload)
        .await
        .unwrap();
    let xid_a: String = sqlx::query_scalar("SELECT pg_current_xact_id()::text")
        .fetch_one(&mut *tx_a)
        .await
        .unwrap();
    tx_a.commit().await.unwrap();

    let rows = sqlx::query(
        "SELECT payload->>'key' AS key, producer_xid::text AS xid, generation, tie_breaker \
         FROM asyncevents.events WHERE topic = 'config.changed' AND payload->>'namespace' = $1 \
         ORDER BY generation, producer_xid, tie_breaker",
    )
    .bind(&ns)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 3, "two trigger events + one native event");

    let by_key = |k: &str| rows.iter().find(|r| r.get::<String, _>("key") == k).unwrap();
    let (a, b, native) = (by_key("a"), by_key("b"), by_key("native"));

    // Every writer reads the SAME generation under the shared advisory lock.
    for r in [a, b, native] {
        assert_eq!(
            r.get::<i64, _>("generation"),
            generation,
            "generation mismatch across writers"
        );
    }
    // xid = pg_current_xact_id() of the writing tx: the two trigger events share tx B's
    // xid; the native event carries tx A's xid; the two are distinct transactions.
    assert_eq!(a.get::<String, _>("xid"), xid_b);
    assert_eq!(b.get::<String, _>("xid"), xid_b);
    assert_eq!(native.get::<String, _>("xid"), xid_a);
    assert_ne!(xid_a, xid_b, "distinct transactions must have distinct xids");
    // tie_breaker orders same-tx appends: 'a' was inserted before 'b'.
    assert!(
        a.get::<i64, _>("tie_breaker") < b.get::<i64, _>("tie_breaker"),
        "tie_breaker must order same-tx appends"
    );

    cleanup(&pool, &ns).await;
}

/// Step 8 carry-over: `Module::migrate` seeds `config.changed`'s row in
/// `asyncevents.history_contracts`. The write trigger emits via the plane-owned
/// `asyncevents.append_event` SQL function directly, bypassing both Rust seed paths
/// (native writer, typed-subscription reconcile) every OTHER topic gets seeded
/// through — without this, retention's conservative "no row = never GC" rule would
/// keep `config.changed` history forever. This test re-runs
/// `Module::migrate` and reads the row back to pin that `seed_history_contract` lands
/// the declared policy and a second run stays idempotent.
#[tokio::test]
async fn migrate_seeds_config_changed_history_contract() {
    let _guard = CONFIG_DB_TEST_GUARD.lock().await;
    let Some(pool) = test_pool().await else { return };
    let ctx = Context::with_db(pool.clone());
    let m = Config::new();
    m.register(&ctx).unwrap();
    m.migrate(&ctx).await.unwrap();

    let row: Option<(String, i32)> = sqlx::query_as(
        "SELECT policy, min_retention_days FROM asyncevents.history_contracts \
         WHERE topic = 'config.changed' AND contract_version = 1",
    )
    .fetch_optional(&pool)
    .await
    .unwrap();
    let (policy, days) = row.expect("config.changed history_contracts row must exist after Module::migrate");
    assert_eq!(policy, "min_retention");
    assert_eq!(
        days, 7,
        "must match configevents::CHANGED's declared HistoryPolicy::MinRetention{{days:7}}"
    );

    // Idempotent: migrating again must not error (ON CONFLICT DO NOTHING + a matching
    // read-back never drifts against its own contract).
    m.migrate(&ctx).await.unwrap();
}

// ---- Per-key revision stamp (D1) ---------------------------------------

/// The `(key, operation, revision)` of every `config.changed` event for a namespace, in
/// log order.
async fn changed_events(pool: &PgPool, ns: &str) -> Vec<(String, String, i64)> {
    sqlx::query_as(
        "SELECT payload->>'key', payload->>'operation', (payload->>'revision')::bigint \
         FROM asyncevents.events WHERE topic = 'config.changed' AND payload->>'namespace' = $1 \
         ORDER BY generation, producer_xid, tie_breaker",
    )
    .bind(ns)
    .fetch_all(pool)
    .await
    .unwrap()
}

/// A row's stamped `revision`.
async fn row_revision(pool: &PgPool, ns: &str, key: &str) -> i64 {
    sqlx::query_scalar("SELECT revision FROM config.settings WHERE namespace = $1 AND key = $2")
        .bind(ns)
        .bind(key)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The row's stamp IS the event's revision, for the insert and for an upsert that hits
/// ON CONFLICT DO UPDATE (`Service::set` on an existing key): that path fires BEFORE
/// INSERT and BEFORE UPDATE, yet emits exactly one event, carrying the UPDATE's stamp,
/// strictly greater than the row's previous one.
#[tokio::test]
async fn stamp_equals_event_revision_and_upsert_conflict_emits_once() {
    let _guard = CONFIG_DB_TEST_GUARD.lock().await;
    let Some(pool) = test_pool().await else { return };
    let ns = unique_ns(&pool).await;
    let svc = Arc::new(Service::new(pool.clone()));

    svc.set(&ns, "k", "1").await.unwrap(); // insert
    let rev1 = row_revision(&pool, &ns, "k").await;
    assert!(rev1 >= 1, "a stamped revision is >= 1: {rev1}");
    assert_eq!(
        changed_events(&pool, &ns).await,
        vec![("k".into(), "insert".into(), rev1)]
    );

    svc.set(&ns, "k", "2").await.unwrap(); // upsert hitting ON CONFLICT DO UPDATE
    let rev2 = row_revision(&pool, &ns, "k").await;
    assert!(
        rev2 > rev1,
        "the conflict path must stamp a greater revision: {rev2} !> {rev1}"
    );
    assert_eq!(
        changed_events(&pool, &ns).await,
        vec![("k".into(), "insert".into(), rev1), ("k".into(), "update".into(), rev2)],
        "the upsert-on-conflict emits exactly one event, with the row's new stamp"
    );

    cleanup(&pool, &ns).await;
}

/// `INSERT … ON CONFLICT DO NOTHING` on an existing key writes nothing, so the row keeps
/// its value and stamp and no event is emitted.
#[tokio::test]
async fn insert_do_nothing_on_existing_key_leaves_row_and_emits_nothing() {
    let _guard = CONFIG_DB_TEST_GUARD.lock().await;
    let Some(pool) = test_pool().await else { return };
    let ns = unique_ns(&pool).await;

    sqlx::query("INSERT INTO config.settings (namespace, key, value) VALUES ($1, 'k', 'orig')")
        .bind(&ns)
        .execute(&pool)
        .await
        .unwrap();
    let stamp = row_revision(&pool, &ns, "k").await;

    let affected = sqlx::query(
        "INSERT INTO config.settings (namespace, key, value) VALUES ($1, 'k', 'other') \
         ON CONFLICT (namespace, key) DO NOTHING",
    )
    .bind(&ns)
    .execute(&pool)
    .await
    .unwrap()
    .rows_affected();
    assert_eq!(affected, 0, "DO NOTHING on an existing key writes no row");

    let (value, revision): (String, i64) =
        sqlx::query_as("SELECT value, revision FROM config.settings WHERE namespace = $1 AND key = 'k'")
            .bind(&ns)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!((value.as_str(), revision), ("orig", stamp), "the row is untouched");
    assert_eq!(
        changed_events(&pool, &ns).await,
        vec![("k".into(), "insert".into(), stamp)],
        "DO NOTHING emits no event"
    );

    cleanup(&pool, &ns).await;
}

/// ONE multi-row statement (the splitproof raw-SQL shape) stamps every row with its own
/// revision, increasing in row order, and each row's event carries that row's stamp. A
/// "bump once" scheme would give all three rows the same revision.
#[tokio::test]
async fn multi_row_insert_stamps_distinct_increasing_revisions() {
    let _guard = CONFIG_DB_TEST_GUARD.lock().await;
    let Some(pool) = test_pool().await else { return };
    let ns = unique_ns(&pool).await;

    sqlx::query(
        "INSERT INTO config.settings (namespace, key, value) VALUES \
         ($1, 'a', '1'), ($1, 'b', '2'), ($1, 'c', '3')",
    )
    .bind(&ns)
    .execute(&pool)
    .await
    .unwrap();

    let a = row_revision(&pool, &ns, "a").await;
    let b = row_revision(&pool, &ns, "b").await;
    let c = row_revision(&pool, &ns, "c").await;
    assert!(a < b && b < c, "distinct, increasing stamps in row order: {a} {b} {c}");
    assert_eq!(
        changed_events(&pool, &ns).await,
        vec![
            ("a".into(), "insert".into(), a),
            ("b".into(), "insert".into(), b),
            ("c".into(), "insert".into(), c),
        ],
        "one event per row, each with its row's stamp"
    );

    cleanup(&pool, &ns).await;
}

/// The trigger owns `revision` and `updated_at` (C7): a raw INSERT naming neither gets
/// both, and a raw write that supplies them has both overwritten — on INSERT and on an
/// UPDATE that sets no `updated_at` of its own.
#[tokio::test]
async fn raw_writes_get_revision_and_updated_at_from_the_trigger() {
    let _guard = CONFIG_DB_TEST_GUARD.lock().await;
    let Some(pool) = test_pool().await else { return };
    let ns = unique_ns(&pool).await;

    // Neither column named: the NOT NULL `revision` is filled by the stamp.
    sqlx::query("INSERT INTO config.settings (namespace, key, value) VALUES ($1, 'plain', 'x')")
        .bind(&ns)
        .execute(&pool)
        .await
        .unwrap();
    let plain = row_revision(&pool, &ns, "plain").await;
    assert!(plain >= 1);

    // Both columns supplied: the stamp overwrites them.
    sqlx::query(
        "INSERT INTO config.settings (namespace, key, value, revision, updated_at) \
         VALUES ($1, 'forged', 'y', 1, '2000-01-01T00:00:00Z')",
    )
    .bind(&ns)
    .execute(&pool)
    .await
    .unwrap();
    let (rev, fresh): (i64, bool) = sqlx::query_as(
        "SELECT revision, updated_at > '2001-01-01T00:00:00Z' FROM config.settings \
         WHERE namespace = $1 AND key = 'forged'",
    )
    .bind(&ns)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(rev > plain, "a supplied revision is overwritten by the stamp: {rev}");
    assert!(fresh, "a supplied updated_at is overwritten with now()");

    // A raw UPDATE that tries to set an old updated_at still gets now() and a new stamp.
    sqlx::query(
        "UPDATE config.settings SET value = 'z', updated_at = '2000-01-01T00:00:00Z' \
         WHERE namespace = $1 AND key = 'plain'",
    )
    .bind(&ns)
    .execute(&pool)
    .await
    .unwrap();
    let (rev2, fresh2): (i64, bool) = sqlx::query_as(
        "SELECT revision, updated_at > '2001-01-01T00:00:00Z' FROM config.settings \
         WHERE namespace = $1 AND key = 'plain'",
    )
    .bind(&ns)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(rev2 > rev, "the UPDATE stamps a newer revision: {rev2} !> {rev}");
    assert!(fresh2, "a raw UPDATE's updated_at is set by the trigger");

    cleanup(&pool, &ns).await;
}

/// A DELETE has no BEFORE stamp, so the AFTER trigger bumps the global revision itself:
/// exactly one `delete` event, with a revision greater than the row's last stamp.
#[tokio::test]
async fn delete_emits_once_with_its_own_bump() {
    let _guard = CONFIG_DB_TEST_GUARD.lock().await;
    let Some(pool) = test_pool().await else { return };
    let ns = unique_ns(&pool).await;

    sqlx::query("INSERT INTO config.settings (namespace, key, value) VALUES ($1, 'k', 'v')")
        .bind(&ns)
        .execute(&pool)
        .await
        .unwrap();
    let stamp = row_revision(&pool, &ns, "k").await;
    sqlx::query("DELETE FROM config.settings WHERE namespace = $1 AND key = 'k'")
        .bind(&ns)
        .execute(&pool)
        .await
        .unwrap();

    let events = changed_events(&pool, &ns).await;
    assert_eq!(events.len(), 2, "one insert and one delete event: {events:?}");
    assert_eq!(events[0], ("k".into(), "insert".into(), stamp));
    assert_eq!((events[1].0.as_str(), events[1].1.as_str()), ("k", "delete"));
    assert!(events[1].2 > stamp, "the delete's revision is its own bump: {events:?}");

    cleanup(&pool, &ns).await;
}

/// Lock order: `Service::set_tx`'s upsert of an EXISTING key (`INSERT … ON CONFLICT DO
/// UPDATE`) takes the row lock before the `config.revision` lock, as a plain UPDATE does.
/// Sequenced by locks, never a clock: `holder` takes the row lock (the first half of an
/// UPDATE, which locks the row before its BEFORE trigger bumps), the upsert is observed
/// waiting on a lock, then `holder` runs its UPDATE, whose stamp needs `config.revision`.
/// Were the upsert to bump before locking the row, it would hold `config.revision` while
/// waiting on `holder`, and Postgres would abort one side with 40P01 (deadlock); with
/// the row lock first the upsert holds nothing `holder` needs, so both commit.
#[tokio::test]
async fn upsert_takes_the_row_lock_before_the_revision_lock() {
    let _guard = CONFIG_DB_TEST_GUARD.lock().await;
    let Some(pool) = test_pool().await else { return };
    let ns = unique_ns(&pool).await;

    sqlx::query("INSERT INTO config.settings (namespace, key, value) VALUES ($1, 'k', 'orig')")
        .bind(&ns)
        .execute(&pool)
        .await
        .unwrap();

    let mut holder = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM config.settings WHERE namespace = $1 AND key = 'k' FOR UPDATE")
        .bind(&ns)
        .execute(&mut *holder)
        .await
        .unwrap();

    let mut upserter = pool.acquire().await.unwrap();
    let upserter_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *upserter)
        .await
        .unwrap();
    let svc = Service::new(pool.clone());
    let upsert_ns = ns.clone();
    let upsert = tokio::spawn(async move {
        svc.set_tx(&mut upserter, &upsert_ns, "k", "upserted")
            .await
            .map_err(|e| format!("{e:#}"))
    });

    // Wait until the upsert is blocked on a lock (the row `holder` holds).
    let mut blocked = false;
    for _ in 0..500 {
        blocked = sqlx::query_scalar(
            "SELECT COALESCE(bool_or(wait_event_type = 'Lock'), false) \
             FROM pg_stat_activity WHERE pid = $1",
        )
        .bind(upserter_pid)
        .fetch_one(&pool)
        .await
        .unwrap();
        if blocked || upsert.is_finished() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(blocked, "the upsert waits on the row lock holder holds");

    let update = sqlx::query("UPDATE config.settings SET value = 'held' WHERE namespace = $1 AND key = 'k'")
        .bind(&ns)
        .execute(&mut *holder)
        .await
        .map_err(|e| format!("{e:#}"));
    if update.is_ok() {
        holder.commit().await.unwrap();
    } else {
        drop(holder);
    }
    let upserted = tokio::time::timeout(Duration::from_secs(30), upsert)
        .await
        .expect("the upsert finishes once holder commits")
        .unwrap();
    assert!(update.is_ok(), "holder's UPDATE commits (no deadlock): {update:?}");
    assert!(upserted.is_ok(), "the upsert commits (no deadlock): {upserted:?}");

    let value: String = sqlx::query_scalar("SELECT value FROM config.settings WHERE namespace = $1 AND key = 'k'")
        .bind(&ns)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(value, "upserted", "the upsert ran after holder's UPDATE");
    let ops: Vec<String> = changed_events(&pool, &ns).await.into_iter().map(|e| e.1).collect();
    assert_eq!(ops, ["insert", "update", "update"], "one event per committed write");

    cleanup(&pool, &ns).await;
}
