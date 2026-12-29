use super::*;
use bus::HistoryPolicy;
use sqlx::{PgPool, Row};
use std::time::Duration;

/// Fallback DSN when `DATABASE_URL` is unset — the same default `core/app` uses.
const DEFAULT_DSN: &str = "postgres://gamebackend:gamebackend@localhost:5432/gamebackend?sslmode=disable";

/// Pins the exact case [`split_sql_statements`] exists to get right: a `;`
/// inside a bare `$$...$$` PL/pgSQL function body must NOT be treated as a
/// statement boundary, while a `;` outside dollar quotes — including one on
/// the SAME line as the closing `$$;` — must split normally. Uses the same
/// shape as this crate's own `V2_DDL_TEMPLATE` (a `RAISE`/`RETURN` with an
/// embedded `;` inside the function body).
#[test]
fn split_sql_statements_respects_dollar_quoting() {
    let script = r#"
CREATE SCHEMA IF NOT EXISTS asyncevents;
CREATE OR REPLACE FUNCTION asyncevents.f() RETURNS text LANGUAGE plpgsql AS $$
BEGIN
	RETURN 'a;b;c';
END;
$$;
CREATE TABLE IF NOT EXISTS asyncevents.t (id int);
"#;
    let stmts = split_sql_statements(script);
    assert_eq!(
        stmts,
        vec![
            "CREATE SCHEMA IF NOT EXISTS asyncevents".to_string(),
            "CREATE OR REPLACE FUNCTION asyncevents.f() RETURNS text LANGUAGE plpgsql AS $$\nBEGIN\n\tRETURN 'a;b;c';\nEND;\n$$".to_string(),
            "CREATE TABLE IF NOT EXISTS asyncevents.t (id int)".to_string(),
        ],
        "a `;` inside the $$...$$ body must not split the function statement"
    );
}

/// Serializes the tests that choreograph a lock whose GRANT depends on another
/// connection's progress, while a transaction is held open across Rust awaits.
/// If they interleave, Postgres lock fairness deadlocks them: the frontier test
/// holds tx A's SHARED lock while awaiting tx B's append; the bump test's pending
/// EXCLUSIVE makes B queue behind it; A never commits, so the exclusive never
/// grants — a Rust-await ↔ DB-lock cycle Postgres cannot detect.
///
/// The same cycle exists against TABLE locks, not just advisory ones: the
/// retention tests' `CREATE/DROP TRIGGER … ON asyncevents.events` needs ACCESS
/// EXCLUSIVE, which queues behind an open appended tx (RowExclusive) and makes
/// every other append queue behind IT — if the open tx's client is itself
/// awaiting one of those queued appends, the whole suite wedges (observed live:
/// 20 sessions behind one `DROP TRIGGER retention_midsweep_trg…`). So the rule
/// is: any test that either (a) holds an appended-but-uncommitted tx across a
/// lock-taking await on ANOTHER connection, or (b) takes a lock on the shared
/// `asyncevents.events` table that conflicts with concurrent writers (trigger
/// DDL's ACCESS EXCLUSIVE), must take this guard.
pub(crate) static WRITER_LOCK_CHOREOGRAPHY: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Keeps every migrate out of the window in which a test holds an uncommitted
/// change to the `plane_meta` row. Each migrate takes the migrate advisory lock and
/// then waits on that row in its seed, so a migrate that slips in would hold the
/// advisory lock while it waits, and a short-`lock_timeout` migrate under test
/// would fail on the ADVISORY lock instead of the seed. Every crate `test_pool`
/// helper holds `.read()` only around its migrate call; a test that holds a
/// `plane_meta` row lock (open UPDATE) takes `.write()` from before that UPDATE
/// until it ends. Lock order: `WRITER_LOCK_CHOREOGRAPHY` first, then this guard,
/// and call `test_pool()` BEFORE taking `.write()` (the read would self-deadlock).
pub(crate) static PLANE_META_MIGRATE_GUARD: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

/// The plane's V2 schema on top of the shared pool. Guards run only in their dedicated
/// test — a guard failure mid-suite must not silently skip unrelated tests.
async fn test_pool() -> Option<PgPool> {
    let pool = testdb::test_pool().await?;
    let _migrate = PLANE_META_MIGRATE_GUARD.read().await;
    ensure_schema(&pool).await.expect("migrate the asyncevents V2 schema");
    Some(pool)
}

/// A unique, leaked topic so a rerun's rows never collide with a previous run's
/// (contracts require `&'static str`; leaking in a test binary is fine).
fn unique_topic(prefix: &str) -> &'static str {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    Box::leak(format!("{prefix}.{}-{}", std::process::id(), nanos).into_boxed_str())
}

fn contract(topic: &'static str) -> EventContract {
    EventContract {
        topic,
        version: 1,
        history: HistoryPolicy::MinRetention { days: 7 },
    }
}

/// The reader's frontier rule under test everywhere below: only rows whose
/// producer xid is strictly below the current snapshot's xmin are eligible.
async fn eligible_count(pool: &PgPool, topic: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM asyncevents.events \
         WHERE topic = $1 AND producer_xid < pg_snapshot_xmin(pg_current_snapshot())",
    )
    .bind(topic)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Frontier advance depends on UNRELATED in-flight transactions (other tests in
/// this binary) finishing, so the post-commit assertion polls instead of reading
/// once.
async fn poll_eligible(pool: &PgPool, topic: &str, want: i64) -> i64 {
    for _ in 0..100 {
        let n = eligible_count(pool, topic).await;
        if n == want {
            return n;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    eligible_count(pool, topic).await
}

async fn count_topic(pool: &PgPool, topic: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM asyncevents.events WHERE topic = $1")
        .bind(topic)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn cleanup_topic(pool: &PgPool, topic: &str) {
    let _ = sqlx::query("DELETE FROM asyncevents.events WHERE topic = $1")
        .bind(topic)
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM asyncevents.history_contracts WHERE topic = $1")
        .bind(topic)
        .execute(pool)
        .await;
}

/// The xid8-as-text codec convention round-trips exactly: a `u64` bound as text
/// with `$1::xid8` comes back out of `::text` as the same `u64`, across the full
/// unsigned range (including values above `i64::MAX`, which is why no signed
/// codec can carry it).
#[tokio::test]
async fn xid8_text_codec_round_trips() {
    let Some(pool) = test_pool().await else { return };
    for v in [1u64, 2, 12_345, i64::MAX as u64 + 7, u64::MAX] {
        let out: String = sqlx::query_scalar("SELECT ($1::xid8)::text")
            .bind(v.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(parse_xid8(&out).unwrap(), v, "xid8 round-trip mangled {v}");
    }
}

#[test]
fn parse_xid8_rejects_non_u64() {
    assert_eq!(parse_xid8("18446744073709551615").unwrap(), u64::MAX);
    assert!(parse_xid8("-1").is_err());
    assert!(parse_xid8("nonsense").is_err());
}

/// `tie_breaker` orders multiple events appended in ONE transaction: same
/// `producer_xid`, strictly increasing ties, log order = append order.
#[tokio::test]
async fn tie_breaker_orders_events_within_one_tx() {
    let Some(pool) = test_pool().await else { return };
    let topic = unique_topic("store.tie");
    let c = contract(topic);

    let mut tx = pool.begin().await.unwrap();
    let mut appended = Vec::new();
    for n in 0..3 {
        let payload = format!(r#"{{"n":{n}}}"#);
        appended.push(append(&mut tx, &c, payload.as_bytes()).await.unwrap());
    }
    tx.commit().await.unwrap();

    let rows = sqlx::query(
        "SELECT event_id, producer_xid::text AS xid, tie_breaker, contract_version, payload->>'n' AS n \
         FROM asyncevents.events WHERE topic = $1 \
         ORDER BY generation, producer_xid, tie_breaker",
    )
    .bind(topic)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 3);
    let xid0 = parse_xid8(&rows[0].get::<String, _>("xid")).unwrap();
    let mut last_tie = i64::MIN;
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(
            row.get::<String, _>("event_id"),
            appended[i],
            "log order != append order"
        );
        assert_eq!(row.get::<String, _>("n"), i.to_string());
        assert_eq!(row.get::<i32, _>("contract_version"), 1);
        assert_eq!(
            parse_xid8(&row.get::<String, _>("xid")).unwrap(),
            xid0,
            "one tx, one xid"
        );
        let tie = row.get::<i64, _>("tie_breaker");
        assert!(tie > last_tie, "tie_breaker not strictly increasing");
        last_tie = tie;
    }

    cleanup_topic(&pool, topic).await;
}

/// XID-inversion safety: tx A takes an EARLIER xid but commits LATER than tx B.
/// While A is in flight, B's already-committed row (later xid) is NOT eligible —
/// the frontier `producer_xid < pg_snapshot_xmin(...)` holds at or below A's xid
/// — so a reader that advanced past B could never have left A's row behind as a
/// gap. Only after A commits do both become eligible.
#[tokio::test]
async fn frontier_never_exposes_gap_behind_inflight_earlier_xid() {
    let _choreo = WRITER_LOCK_CHOREOGRAPHY.lock().await;
    let Some(pool) = test_pool().await else { return };
    let topic = unique_topic("store.inversion");
    let c = contract(topic);
    // Seed the contract up front and commit it: `append` seeds on the producer's tx,
    // so with no row yet B's seed would wait on A's uncommitted one, and A commits last.
    let mut seed = pool.acquire().await.unwrap();
    ensure_history_contract(&mut seed, c.topic, c.version, c.history)
        .await
        .unwrap();
    drop(seed);

    // A appends first — earlier xid — and stays open.
    let mut tx_a = pool.begin().await.unwrap();
    append(&mut tx_a, &c, br#"{"who":"a"}"#).await.unwrap();
    let xid_a: String = sqlx::query_scalar("SELECT pg_current_xact_id()::text")
        .fetch_one(&mut *tx_a)
        .await
        .unwrap();

    // B appends second — later xid — and commits FIRST (the inversion).
    let mut tx_b = pool.begin().await.unwrap();
    append(&mut tx_b, &c, br#"{"who":"b"}"#).await.unwrap();
    let xid_b: String = sqlx::query_scalar("SELECT pg_current_xact_id()::text")
        .fetch_one(&mut *tx_b)
        .await
        .unwrap();
    tx_b.commit().await.unwrap();
    assert!(
        parse_xid8(&xid_a).unwrap() < parse_xid8(&xid_b).unwrap(),
        "test premise broken: A must hold the earlier xid"
    );

    // B is committed and visible to a plain read, but NOT eligible: exposing it
    // would let a cursor advance past the position A will later commit into.
    let visible: i64 = sqlx::query_scalar("SELECT count(*) FROM asyncevents.events WHERE topic = $1")
        .bind(topic)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(visible, 1, "B's committed row should be plainly visible");
    assert_eq!(
        eligible_count(&pool, topic).await,
        0,
        "frontier exposed a later-xid row while an earlier xid was still in flight"
    );

    // A commits; the frontier passes both and they become eligible together.
    tx_a.commit().await.unwrap();
    assert_eq!(
        poll_eligible(&pool, topic, 2).await,
        2,
        "both rows eligible after A commits"
    );

    cleanup_topic(&pool, topic).await;
}

/// The generation fence: [`bump_generation`]'s EXCLUSIVE advisory lock waits out
/// an in-flight SHARED writer, so no old-generation event can commit after the
/// bump does.
#[tokio::test]
async fn exclusive_bump_blocks_while_shared_writer_in_flight() {
    let _choreo = WRITER_LOCK_CHOREOGRAPHY.lock().await;
    let Some(pool) = test_pool().await else { return };
    let topic = unique_topic("store.bump");
    let c = contract(topic);

    let gen_before: i64 = sqlx::query_scalar("SELECT generation FROM asyncevents.plane_meta WHERE singleton")
        .fetch_one(&pool)
        .await
        .unwrap();

    // A writer holds the shared lock until its tx ends.
    let mut tx = pool.begin().await.unwrap();
    append(&mut tx, &c, br#"{"who":"writer"}"#).await.unwrap();

    let bump_pool = pool.clone();
    let bump = tokio::spawn(async move { bump_generation(&bump_pool).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !bump.is_finished(),
        "bump completed while a shared writer was in flight"
    );

    tx.commit().await.unwrap();
    let gen_after = bump.await.unwrap().unwrap();
    assert!(gen_after > gen_before, "bump did not advance the generation");
    let recorded: i64 = sqlx::query_scalar("SELECT generation FROM asyncevents.plane_meta WHERE singleton")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(recorded >= gen_after);

    cleanup_topic(&pool, topic).await;
}

/// A pre-existing `history_contracts` row with a DIFFERENT policy than the code
/// contract FAILS the emit loudly — a topic's history promise is immutable and is
/// never silently adopted. Asserted at both the `ensure_history_contract` seam and
/// through the transport's native-writer `enqueue_tx` path.
#[tokio::test]
async fn history_contract_conflict_fails_emit() {
    use bus::{AnyTx, Transport};

    let Some(pool) = test_pool().await else { return };
    let topic = unique_topic("store.histconflict");

    // Pre-seed keep_forever; the code contract below declares min_retention/7.
    sqlx::query(
        "INSERT INTO asyncevents.history_contracts (topic, contract_version, policy, min_retention_days) \
         VALUES ($1, 1, 'keep_forever', 7)",
    )
    .bind(topic)
    .execute(&pool)
    .await
    .unwrap();

    let c = contract(topic); // min_retention / 7 days — a policy mismatch
    let mut conn = pool.acquire().await.unwrap();
    let err = ensure_history_contract(&mut conn, c.topic, c.version, c.history)
        .await
        .expect_err("a policy conflict must fail loudly");
    assert!(err.to_string().contains("history_contracts"), "unexpected error: {err}");
    assert!(
        err.to_string().contains("immutable"),
        "must name the immutability rule: {err}"
    );

    // The native-writer emit path surfaces the same failure — and does NOT append.
    let t = crate::LogTransport::new();
    let mut tx = pool.begin().await.unwrap();
    let emit_err = t
        .enqueue_tx(AnyTx::new(&mut *tx), &c, br#"{"a":1}"#)
        .await
        .expect_err("emit must fail on a drifted history policy");
    assert!(
        emit_err.to_string().contains("immutable"),
        "unexpected emit error: {emit_err}"
    );
    tx.rollback().await.unwrap();
    assert_eq!(
        count_topic(&pool, topic).await,
        0,
        "a conflict-failed emit must not append an event"
    );

    cleanup_topic(&pool, topic).await;
}

/// Seeding lives in the producer's transaction and nowhere else (4424ec74): a
/// rolled-back emit leaves no `history_contracts` row and no event, and the next
/// emit on the SAME `LogTransport` seeds again. Fails if the seed moves out of the
/// producer's tx or is cached in the process.
#[tokio::test]
async fn rolled_back_emit_leaves_nothing_and_next_emit_seeds() {
    use bus::{AnyTx, Transport};

    let Some(pool) = test_pool().await else { return };
    let topic = unique_topic("store.histrollback");
    let c = contract(topic);
    let t = crate::LogTransport::new();

    async fn contract_rows(pool: &PgPool, topic: &str) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM asyncevents.history_contracts WHERE topic = $1")
            .bind(topic)
            .fetch_one(pool)
            .await
            .unwrap()
    }

    let mut tx = pool.begin().await.unwrap();
    t.enqueue_tx(AnyTx::new(&mut *tx), &c, br#"{"a":1}"#).await.unwrap();
    tx.rollback().await.unwrap();
    assert_eq!(contract_rows(&pool, topic).await, 0, "a rolled-back emit must not seed");
    assert_eq!(count_topic(&pool, topic).await, 0, "a rolled-back emit must not append");

    let mut tx = pool.begin().await.unwrap();
    t.enqueue_tx(AnyTx::new(&mut *tx), &c, br#"{"a":2}"#).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(contract_rows(&pool, topic).await, 1, "the next emit must seed again");
    assert_eq!(count_topic(&pool, topic).await, 1, "the committed emit must append");

    cleanup_topic(&pool, topic).await;
}

/// A matching (or absent) policy lets `ensure_history_contract` succeed and seeds the
/// row idempotently — the healthy native-writer / reconcile path.
#[tokio::test]
async fn history_contract_seeds_and_is_idempotent() {
    let Some(pool) = test_pool().await else { return };
    let topic = unique_topic("store.histseed");
    let c = contract(topic);
    let mut conn = pool.acquire().await.unwrap();

    ensure_history_contract(&mut conn, c.topic, c.version, c.history)
        .await
        .unwrap();
    ensure_history_contract(&mut conn, c.topic, c.version, c.history)
        .await
        .unwrap(); // idempotent

    let (policy, days): (String, i32) = sqlx::query_as(
        "SELECT policy, min_retention_days FROM asyncevents.history_contracts \
         WHERE topic = $1 AND contract_version = 1",
    )
    .bind(topic)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((policy.as_str(), days), ("min_retention", 7));

    cleanup_topic(&pool, topic).await;
}

/// The identity guard: a `system_identifier` differing from `plane_meta` fails
/// the boot with the bump remedial. Staged inside an uncommitted transaction so
/// the mismatch is never visible to concurrently running suites; the healthy
/// path is asserted on the same pool first.
/// Takes WRITER_LOCK_CHOREOGRAPHY: its uncommitted `plane_meta` UPDATE would make
/// the short-`lock_timeout` migrates in the tests below 55P03 on the seed; it
/// also takes PLANE_META_MIGRATE_GUARD for write, which keeps the unguarded ones out.
#[tokio::test]
async fn identity_mismatch_guard_fails_startup() {
    let _choreo = WRITER_LOCK_CHOREOGRAPHY.lock().await;
    let Some(pool) = test_pool().await else { return };
    let _no_migrates = PLANE_META_MIGRATE_GUARD.write().await;

    startup_guards(&pool).await.expect("guards must pass on a healthy DB");

    let mut tx = pool.begin().await.unwrap();
    sqlx::query("UPDATE asyncevents.plane_meta SET system_identifier = system_identifier + 1 WHERE singleton")
        .execute(&mut *tx)
        .await
        .unwrap();
    let err = startup_guards_on(&mut tx)
        .await
        .expect_err("guards must fail on a cluster-identity mismatch");
    assert!(
        err.to_string().contains("system_identifier"),
        "unexpected guard error: {err}"
    );
    assert!(
        err.to_string().contains("bump-generation"),
        "guard error must name the remedial: {err}"
    );
    tx.rollback().await.unwrap();
}

/// Step 9 (missed-sibling `MODULE_MIGRATE_LOCK_TIMEOUT` bound) + the reviewer's
/// aborted-tx amendment: a stuck V2 plane migrate-lock holder must fail FAST
/// under a short `lock_timeout`, name the `55P03`/pg_stat_activity remedial, and
/// must NOT leave the returning pooled connection mid-aborted-transaction.
/// The blocker lives on the SHARED test pool; the DDL under test runs on its
/// own `max_connections(1)` pool, so the post-failure `SELECT 1` provably
/// reuses the EXACT connection the failed DDL ran on — the no-poisoning claim
/// holds by construction, not by which connection the pool happens to hand out.
/// Takes the WRITER_LOCK_CHOREOGRAPHY guard because it holds a lock across an
/// open transaction spanning further awaits, same as the WRITER_LOCK_KEY tests.
#[tokio::test]
async fn migrate_lock_timeout_fails_fast_without_poisoning_pool() {
    let _choreo = WRITER_LOCK_CHOREOGRAPHY.lock().await;
    let Some(pool) = test_pool().await else { return };

    // The pool under test: exactly ONE connection, so every statement below —
    // the failing DDL, the reuse probe, the happy-path retry — shares it.
    let dsn = std::env::var("DATABASE_URL").unwrap_or_else(|_| DEFAULT_DSN.to_string());
    let small_pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&dsn)
        .await
        .expect("test_pool connected, so a second pool must too");

    // Hold the V2 plane migrate advisory lock on a shared-pool connection,
    // across an open (unclosed) transaction, so the
    // `ensure_schema_with_lock_timeout` call below is forced to wait on it.
    let mut blocker = pool.acquire().await.unwrap();
    sqlx::raw_sql("BEGIN;").execute(&mut *blocker).await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(MIGRATE_LOCK_KEY)
        .execute(&mut *blocker)
        .await
        .unwrap();

    // Failing-branch: the DDL must give up quickly (bounded by the 1s test
    // timeout), never hang for the real 60s default.
    let start = std::time::Instant::now();
    let err = ensure_schema_with_lock_timeout(&small_pool, "1s")
        .await
        .expect_err("a held V2 migrate lock must fail the DDL, not hang");
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_secs(10),
        "ensure_schema_with_lock_timeout did not fail fast: took {elapsed:?}"
    );
    assert!(
        err.to_string().contains("V2 plane advisory lock"),
        "unexpected error: {err}"
    );
    assert!(
        err.to_string().contains("pg_stat_activity"),
        "error must name the pg_stat_activity operator hint: {err}"
    );

    // Reuse test (the review's core point): with max_connections(1) this
    // SELECT runs on the EXACT connection the failed multi-statement DDL used.
    // If the recovery ROLLBACK were missing, it would fail with "current
    // transaction is aborted".
    let one: i32 = sqlx::query_scalar("SELECT 1")
        .fetch_one(&small_pool)
        .await
        .expect("the DDL connection must not be left mid-aborted-tx");
    assert_eq!(one, 1);

    // Happy path: release the blocker and prove ensure_schema still succeeds
    // (idempotent DDL) on the same single connection once the lock is free.
    sqlx::raw_sql("ROLLBACK;").execute(&mut *blocker).await.unwrap();
    drop(blocker);
    ensure_schema_with_lock_timeout(&small_pool, "5s")
        .await
        .expect("ensure_schema must succeed once the migrate lock is free");
}

/// The `plane_meta` seed runs inside the migrate transaction under its
/// `lock_timeout`: an open transaction that changed the `plane_meta` row (what
/// `bump_generation` does mid-flight) makes the seed's `ON CONFLICT` wait on it,
/// and that wait must fail fast with the plane_meta label, never hang unbounded,
/// and leave the single pooled connection usable. A hang-guard bounds the call so
/// a regression fails the test instead of wedging it. Takes
/// WRITER_LOCK_CHOREOGRAPHY and PLANE_META_MIGRATE_GUARD (write): it holds a
/// `plane_meta` row lock across awaits.
#[tokio::test]
async fn plane_meta_seed_wait_is_bounded_by_lock_timeout() {
    let _choreo = WRITER_LOCK_CHOREOGRAPHY.lock().await;
    let Some(pool) = test_pool().await else { return };
    let _no_migrates = PLANE_META_MIGRATE_GUARD.write().await;

    let dsn = std::env::var("DATABASE_URL").unwrap_or_else(|_| DEFAULT_DSN.to_string());
    let small_pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&dsn)
        .await
        .expect("test_pool connected, so a second pool must too");

    let gen_before: i64 = sqlx::query_scalar("SELECT generation FROM asyncevents.plane_meta WHERE singleton")
        .fetch_one(&pool)
        .await
        .unwrap();

    let mut blocker = pool.acquire().await.unwrap();
    sqlx::raw_sql("BEGIN;").execute(&mut *blocker).await.unwrap();
    sqlx::query("UPDATE asyncevents.plane_meta SET generation = generation + 1 WHERE singleton")
        .execute(&mut *blocker)
        .await
        .unwrap();

    let result = tokio::time::timeout(
        Duration::from_secs(30),
        ensure_schema_with_lock_timeout(&small_pool, "1s"),
    )
    .await;
    // Release the blocker before asserting so a failure cannot leave the row locked.
    sqlx::raw_sql("ROLLBACK;").execute(&mut *blocker).await.unwrap();
    drop(blocker);
    let err = result
        .expect("the plane_meta seed wait was not bounded by lock_timeout (hang-guard fired)")
        .expect_err("a held plane_meta row must fail the seed, not succeed");
    let msg = format!("{err:#}");
    assert!(
        msg.contains("plane_meta seed waited"),
        "error must carry the seed label: {msg}"
    );
    assert!(
        !msg.contains("plane lock (relation or catalog row)"),
        "the seed must not fall through to the generic relation label: {msg}"
    );
    assert!(msg.contains("pg_blocking_pids"), "error must name the remedial: {msg}");
    assert!(
        !msg.contains("V2 plane advisory lock"),
        "the seed wait must not be mislabelled as the migrate advisory lock: {msg}"
    );

    // Same single connection the failed migrate ran on: must not be poisoned.
    let one: i32 = sqlx::query_scalar("SELECT 1")
        .fetch_one(&small_pool)
        .await
        .expect("the migrate connection must not be left mid-aborted-tx");
    assert_eq!(one, 1);

    ensure_schema_with_lock_timeout(&small_pool, "5s")
        .await
        .expect("the migrate must succeed once the plane_meta row is free");
    let gen_after: i64 = sqlx::query_scalar("SELECT generation FROM asyncevents.plane_meta WHERE singleton")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        gen_after, gen_before,
        "the rolled-back blocker and the seed must not change generation"
    );
}

/// [`V2_DDL_TEMPLATE`] rendered and split exactly as
/// [`ensure_schema_with_lock_timeout`] does it, so tests execute the production
/// statements and not a hand-copied variant.
fn rendered_ddl_statements() -> Vec<String> {
    split_sql_statements(&render_v2_ddl("5s"))
}

/// The one rendered statement that starts with `prefix` and contains `needle`.
fn rendered_statement(prefix: &str, needle: &str) -> String {
    let mut hits: Vec<String> = rendered_ddl_statements()
        .into_iter()
        .filter(|s| s.starts_with(prefix) && s.contains(needle))
        .collect();
    assert_eq!(hits.len(), 1, "expected exactly one `{prefix}…{needle}` statement");
    hits.remove(0)
}

fn index_do_block() -> String {
    rendered_statement("DO $$", "events_scan")
}

fn trigger_do_block() -> String {
    rendered_statement("DO $$", "events_notify")
}

/// A migrate against a fully-migrated plane must not wait on a writer: with an
/// appended-but-uncommitted tx open (holding ROW EXCLUSIVE on `events`), the
/// steady-state run completes within its 2s `lock_timeout`.
/// Takes WRITER_LOCK_CHOREOGRAPHY: it holds an appended tx across an await on
/// another connection.
#[tokio::test]
async fn steady_state_migrate_does_not_wait_on_an_open_append() {
    let _choreo = WRITER_LOCK_CHOREOGRAPHY.lock().await;
    let Some(pool) = test_pool().await else { return };
    let topic = unique_topic("store.steady");
    let c = contract(topic);

    let mut tx = pool.begin().await.unwrap();
    append(&mut tx, &c, br#"{"n":1}"#).await.unwrap();

    let result = ensure_schema_with_lock_timeout(&pool, "2s").await;

    tx.rollback().await.unwrap();
    result.expect("a steady-state migrate must not wait on an open append");
    cleanup_topic(&pool, topic).await;
}

/// The create branch of the `DO` blocks, which a long-lived DB never reaches:
/// drop the index and trigger, run the real rendered blocks, and both come back;
/// a second run changes nothing. All inside one short transaction that is rolled
/// back, so the shared DB is untouched. DROP TRIGGER takes ACCESS EXCLUSIVE on
/// `events`, hence the WRITER_LOCK_CHOREOGRAPHY guard; the short `lock_timeout`
/// bounds the lock waits, not the index build over `events`.
#[tokio::test]
async fn do_blocks_recreate_missing_scan_index_and_notify_trigger() {
    let _choreo = WRITER_LOCK_CHOREOGRAPHY.lock().await;
    let Some(pool) = test_pool().await else { return };
    let index_block = index_do_block();
    let trigger_block = trigger_do_block();

    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SET LOCAL lock_timeout = '5s'")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("DROP TRIGGER events_notify ON asyncevents.events")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("DROP INDEX asyncevents.events_scan")
        .execute(&mut *tx)
        .await
        .unwrap();

    let state = "SELECT (to_regclass('asyncevents.events_scan') IS NOT NULL), \
                 (SELECT count(*) FROM pg_trigger \
                  WHERE tgrelid = 'asyncevents.events'::regclass \
                    AND tgname = 'events_notify' AND NOT tgisinternal), \
                 coalesce(to_regclass('asyncevents.events_scan')::oid::text, '')";
    let (has_index, triggers, _): (bool, i64, String) = sqlx::query_as(state).fetch_one(&mut *tx).await.unwrap();
    assert!(!has_index && triggers == 0, "the drops must have removed both objects");

    sqlx::query(sqlx::AssertSqlSafe(index_block.as_str()))
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(trigger_block.as_str()))
        .execute(&mut *tx)
        .await
        .unwrap();
    let (has_index, triggers, index_oid): (bool, i64, String) =
        sqlx::query_as(state).fetch_one(&mut *tx).await.unwrap();
    assert!(has_index, "the index DO block must create events_scan when missing");
    assert_eq!(
        triggers, 1,
        "the trigger DO block must create events_notify when missing"
    );

    sqlx::query(sqlx::AssertSqlSafe(index_block.as_str()))
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(trigger_block.as_str()))
        .execute(&mut *tx)
        .await
        .unwrap();
    let (has_index, triggers, index_oid_again): (bool, i64, String) =
        sqlx::query_as(state).fetch_one(&mut *tx).await.unwrap();
    assert!(
        has_index && triggers == 1,
        "a second run must leave both objects in place"
    );
    assert_eq!(index_oid, index_oid_again, "a second run must not rebuild the index");

    tx.rollback().await.unwrap();
}

#[test]
fn lock_timeout_message_names_the_advisory_lock_for_the_acquisition() {
    let stmt = rendered_statement("SELECT pg_advisory_xact_lock(", "pg_advisory_xact_lock(");
    let msg = lock_timeout_message(&stmt, "60s");
    assert!(msg.contains("V2 plane advisory lock"), "{msg}");
    assert!(msg.contains("60s"), "{msg}");
}

/// `has_subscriber` answers for the exact contract, and a retired subscription reads nothing.
#[tokio::test(flavor = "multi_thread")]
async fn has_subscriber_sees_live_subscriptions_of_the_contract() {
    let Some(pool) = test_pool().await else { return };
    let topic = unique_topic("has-subscriber");
    let read = |version: i32| {
        sqlx::query_scalar::<_, bool>("SELECT asyncevents.has_subscriber($1, $2)")
            .bind(topic)
            .bind(version)
            .fetch_one(&pool)
    };
    let mut seen = vec![read(1).await.unwrap()];
    sqlx::query(
        "INSERT INTO asyncevents.subscriptions \
           (subscription_id, topic, contract_version, state, cursor_generation, cursor_xid, cursor_tie, \
            spec_hash, start_kind, updated_at) \
         VALUES ($1, $1, 1, 'active', 0, '0'::xid8, 0, 'test', 'genesis', now())",
    )
    .bind(topic)
    .execute(&pool)
    .await
    .unwrap();
    seen.extend([read(1).await.unwrap(), read(2).await.unwrap()]);
    for state in ["paused", "retired"] {
        sqlx::query("UPDATE asyncevents.subscriptions SET state = $2 WHERE subscription_id = $1")
            .bind(topic)
            .bind(state)
            .execute(&pool)
            .await
            .unwrap();
        seen.push(read(1).await.unwrap());
    }
    sqlx::query("DELETE FROM asyncevents.subscriptions WHERE subscription_id = $1")
        .bind(topic)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(seen, [false, true, false, true, false]);
}

/// Only events of its own contract past its cursor keep a subscription from having caught up.
#[tokio::test(flavor = "multi_thread")]
async fn a_subscription_has_caught_up_once_nothing_of_its_contract_is_past_its_cursor() {
    let Some(pool) = test_pool().await else { return };
    let topic = unique_topic("caught-up");
    // Never committed, so that no worker of another test sees it.
    let mut tx = pool.begin().await.unwrap();
    let caught_up = async |conn: &mut PgConnection| -> bool {
        sqlx::query_scalar("SELECT asyncevents.subscription_caught_up($1)")
            .bind(topic)
            .fetch_one(conn)
            .await
            .unwrap()
    };
    let log = async |conn: &mut PgConnection, version: i32| {
        sqlx::query("SELECT asyncevents.append_event($1, $2, '{}'::jsonb)")
            .bind(topic)
            .bind(version)
            .execute(conn)
            .await
            .unwrap();
    };
    assert!(!caught_up(&mut tx).await, "it never started");
    sqlx::query(
        "INSERT INTO asyncevents.subscriptions \
           (subscription_id, topic, contract_version, state, cursor_generation, cursor_xid, cursor_tie, \
            spec_hash, start_kind, updated_at) \
         VALUES ($1, $1, 1, 'active', 0, '0'::xid8, 0, 'test', 'genesis', now())",
    )
    .bind(topic)
    .execute(&mut *tx)
    .await
    .unwrap();
    assert!(caught_up(&mut tx).await);
    log(&mut tx, 2).await;
    assert!(caught_up(&mut tx).await, "another version of the contract");
    log(&mut tx, 1).await;
    assert!(!caught_up(&mut tx).await);
    sqlx::query(
        "UPDATE asyncevents.subscriptions s SET cursor_generation = e.generation, cursor_xid = e.producer_xid, \
                cursor_tie = e.tie_breaker, state = 'paused' \
           FROM asyncevents.events e \
          WHERE s.subscription_id = $1 AND e.topic = $1 AND e.contract_version = 1",
    )
    .bind(topic)
    .execute(&mut *tx)
    .await
    .unwrap();
    assert!(caught_up(&mut tx).await, "paused with nothing left to read");
    log(&mut tx, 1).await;
    assert!(!caught_up(&mut tx).await, "a later event of the same transaction");
    sqlx::query(
        "UPDATE asyncevents.subscriptions SET state = 'retired', cursor_generation = 9 WHERE subscription_id = $1",
    )
    .bind(topic)
    .execute(&mut *tx)
    .await
    .unwrap();
    assert!(!caught_up(&mut tx).await, "a retired one reads nothing");
    tx.rollback().await.unwrap();
}

#[test]
fn lock_timeout_message_names_a_relation_wait_for_append_event_not_the_advisory_lock() {
    // `append_event`'s body mentions `pg_advisory_xact_lock_shared`; it must not
    // be mistaken for the migrate-lock acquisition.
    let stmt = rendered_statement(
        "CREATE OR REPLACE FUNCTION asyncevents.append_event",
        "pg_advisory_xact_lock_shared",
    );
    let msg = lock_timeout_message(&stmt, "60s");
    assert!(!msg.contains("V2 plane advisory lock"), "{msg}");
    assert!(msg.contains("plane lock (relation or catalog row)"), "{msg}");
    assert!(
        msg.contains("CREATE OR REPLACE FUNCTION asyncevents.append_event"),
        "{msg}"
    );
}

#[test]
fn lock_timeout_message_names_plane_meta_for_the_seed_not_the_advisory_lock() {
    let msg = lock_timeout_message(PLANE_META_SEED_SQL, "60s");
    assert!(msg.contains("plane_meta seed waited"), "{msg}");
    assert!(msg.contains("60s"), "{msg}");
    assert!(!msg.contains("V2 plane advisory lock"), "{msg}");
    assert!(!msg.contains("plane lock (relation or catalog row)"), "{msg}");
}

#[test]
fn lock_timeout_message_names_the_object_of_each_do_block() {
    let index_msg = lock_timeout_message(&index_do_block(), "60s");
    assert!(index_msg.contains("events_scan"), "{index_msg}");
    assert!(!index_msg.contains("V2 plane advisory lock"), "{index_msg}");
    let trigger_msg = lock_timeout_message(&trigger_do_block(), "60s");
    assert!(trigger_msg.contains("events_notify"), "{trigger_msg}");
    assert!(!trigger_msg.contains("V2 plane advisory lock"), "{trigger_msg}");
}
