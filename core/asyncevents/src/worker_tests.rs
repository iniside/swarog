use super::*;
use crate::catalog;
use crate::store;
use crate::transport::{test_contract, SubEntry};
use bus::{Delivery, StartPosition, SubscriptionSpec, TxHandler};
use futures::future::BoxFuture;
use sqlx::PgPool;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

const DEFAULT_DSN: &str = "postgres://gamebackend:gamebackend@localhost:5432/gamebackend?sslmode=disable";

async fn test_pool() -> Option<PgPool> {
    let pool = testdb::test_pool().await?;
    let _migrate = crate::store::store_tests::PLANE_META_MIGRATE_GUARD.read().await;
    crate::Plane::new(pool.clone(), testdb::dsn())
        .unwrap()
        .migrate()
        .await
        .expect("migrate the asyncevents plane");
    Some(pool)
}

fn unique(prefix: &str) -> &'static str {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    Box::leak(format!("{prefix}.{}-{}", std::process::id(), nanos).into_boxed_str())
}

/// A configurable durable handler: counts calls, records payloads, optionally
/// errors for the first `fail_first` calls, optionally sleeps `delay` ON THE
/// DELIVERY CONNECTION (`pg_sleep`, so a timeout leaves a genuinely in-flight
/// statement behind).
struct TestHandler {
    calls: Arc<AtomicU32>,
    seen: Arc<Mutex<Vec<String>>>,
    fail_first: u32,
    pg_sleep_secs: f64,
}

impl TestHandler {
    fn ok(calls: Arc<AtomicU32>, seen: Arc<Mutex<Vec<String>>>) -> TestHandler {
        TestHandler {
            calls,
            seen,
            fail_first: 0,
            pg_sleep_secs: 0.0,
        }
    }
}

impl TxHandler for TestHandler {
    fn call<'a>(&'a self, mut delivery: Delivery<'a>, payload: Vec<u8>) -> BoxFuture<'a, Result<(), bus::Error>> {
        Box::pin(async move {
            let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            self.seen.lock().unwrap().push(String::from_utf8(payload).unwrap());
            if self.pg_sleep_secs > 0.0 {
                let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                sqlx::query("SELECT pg_sleep($1)")
                    .bind(self.pg_sleep_secs)
                    .execute(&mut *conn)
                    .await
                    .map_err(bus::Error::transport)?;
            }
            if n <= self.fail_first {
                return Err(bus::Error::transport(std::io::Error::other("poison")));
            }
            Ok(())
        })
    }
}

fn entry(sub_id: &'static str, topic: &'static str, handler: Arc<dyn TxHandler>) -> SubEntry {
    SubEntry {
        spec: SubscriptionSpec {
            id: sub_id,
            start: StartPosition::Genesis,
        },
        topic: topic.to_string(),
        version: 1,
        history: Some(bus::HistoryPolicy::MinRetention { days: 7 }),
        handler,
    }
}

fn worker_ctx(_pool: &PgPool, entries: Vec<SubEntry>, timeout: Duration) -> WorkerCtx {
    WorkerCtx {
        dsn: std::env::var("DATABASE_URL").unwrap_or_else(|_| DEFAULT_DSN.to_string()),
        subs: entries,
        handler_timeout: timeout,
        wakeup: Arc::new(Notify::new()),
        active: ActiveDeliveries::default(),
        liveness: crate::Liveness::default(),
    }
}

#[test]
fn handler_timeout_parser_is_strict_and_checked() {
    assert_eq!(parse_duration("500ms"), Some(Duration::from_millis(500)));
    assert_eq!(parse_duration("10s"), Some(Duration::from_secs(10)));
    assert_eq!(parse_duration("2m"), Some(Duration::from_secs(120)));
    assert_eq!(parse_duration("7"), Some(Duration::from_secs(7)));
    for invalid in ["", " ", "0", "0ms", "1h", "5seconds", "-1", "1.5s"] {
        assert_eq!(parse_duration(invalid), None, "accepted {invalid:?}");
    }
    assert_eq!(parse_duration("18446744073709551615m"), None);
}

#[tokio::test]
async fn hot_subscription_yields_after_quantum() {
    let Some(pool) = test_pool().await else { return };
    let topic_a = unique("worker.fair.hot");
    let topic_b = unique("worker.fair.later");
    let sub_a = unique("worker-fair-hot");
    let sub_b = unique("worker-fair-later");
    let calls_a = Arc::new(AtomicU32::new(0));
    let calls_b = Arc::new(AtomicU32::new(0));
    let a = entry(
        sub_a,
        topic_a,
        Arc::new(TestHandler::ok(calls_a.clone(), Arc::new(Mutex::new(Vec::new())))),
    );
    let b = entry(
        sub_b,
        topic_b,
        Arc::new(TestHandler::ok(calls_b.clone(), Arc::new(Mutex::new(Vec::new())))),
    );
    catalog::reconcile(&pool, &[a.clone(), b.clone()]).await.unwrap();
    let (xid,): (String,) = sqlx::query_as("SELECT pg_current_xact_id()::text")
        .fetch_one(&pool)
        .await
        .unwrap();
    for tie in 1..=(DELIVERIES_PER_SUB_PASS + 1) {
        insert_synthetic_event(&pool, topic_a, &xid, i64::try_from(tie).unwrap()).await;
    }
    insert_synthetic_event(
        &pool,
        topic_b,
        &xid,
        i64::try_from(DELIVERIES_PER_SUB_PASS + 2).unwrap(),
    )
    .await;
    let ctx = worker_ctx(&pool, vec![a, b], Duration::from_secs(10));
    let delivered = drain_pass(&ctx, None).await;
    assert_eq!(delivered, DELIVERIES_PER_SUB_PASS + 1);
    assert_eq!(calls_a.load(Ordering::SeqCst), DELIVERIES_PER_SUB_PASS as u32);
    assert_eq!(calls_b.load(Ordering::SeqCst), 1, "later subscription made no progress");
    let _ = sqlx::query("DELETE FROM asyncevents.subscriptions WHERE subscription_id = ANY($1)")
        .bind(vec![sub_a, sub_b])
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM asyncevents.events WHERE topic = ANY($1)")
        .bind(vec![topic_a, topic_b])
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM asyncevents.history_contracts WHERE topic = ANY($1)")
        .bind(vec![topic_a, topic_b])
        .execute(&pool)
        .await;
}

struct ReplenishingHandler {
    topic: &'static str,
    next_tie: Arc<AtomicU32>,
}

impl TxHandler for ReplenishingHandler {
    fn call<'a>(&'a self, mut delivery: Delivery<'a>, _payload: Vec<u8>) -> BoxFuture<'a, Result<(), bus::Error>> {
        Box::pin(async move {
            let tie = i64::from(self.next_tie.fetch_add(1, Ordering::SeqCst)) + 10_000;
            let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
            sqlx::query(
                "INSERT INTO asyncevents.events (generation, producer_xid, tie_breaker, topic, contract_version, payload) \
                 OVERRIDING SYSTEM VALUE VALUES (0, pg_current_xact_id(), $1, $2, 1, '{}'::jsonb)",
            ).bind(tie).bind(self.topic).execute(&mut *conn).await.map_err(bus::Error::transport)?;
            Ok(())
        })
    }
}

#[tokio::test]
async fn two_workers_make_progress_past_two_continuously_hot_subscriptions() {
    let Some(pool) = test_pool().await else { return };
    let hot_a = unique("worker.production-hot-a");
    let hot_b = unique("worker.production-hot-b");
    let later = unique("worker.production-later");
    let sub_a = unique("worker-production-sub-a");
    let sub_b = unique("worker-production-sub-b");
    let sub_later = unique("worker-production-sub-later");
    let later_calls = Arc::new(AtomicU32::new(0));
    let entries = vec![
        entry(
            sub_a,
            hot_a,
            Arc::new(ReplenishingHandler {
                topic: hot_a,
                next_tie: Arc::new(AtomicU32::new(1)),
            }),
        ),
        entry(
            sub_b,
            hot_b,
            Arc::new(ReplenishingHandler {
                topic: hot_b,
                next_tie: Arc::new(AtomicU32::new(1)),
            }),
        ),
        entry(
            sub_later,
            later,
            Arc::new(TestHandler::ok(later_calls.clone(), Arc::new(Mutex::new(Vec::new())))),
        ),
    ];
    catalog::reconcile(&pool, &entries).await.unwrap();
    let (xid,): (String,) = sqlx::query_as("SELECT pg_current_xact_id()::text")
        .fetch_one(&pool)
        .await
        .unwrap();
    insert_synthetic_event(&pool, hot_a, &xid, 1).await;
    insert_synthetic_event(&pool, hot_b, &xid, 2).await;
    insert_synthetic_event(&pool, later, &xid, 3).await;
    let ctx = Arc::new(worker_ctx(&pool, entries, Duration::from_secs(10)));
    let (stop_tx, stop_rx) = watch::channel(false);
    let first = tokio::spawn(run(0, ctx.clone(), stop_rx.clone()));
    let second = tokio::spawn(run(1, ctx, stop_rx));
    // Hang-guard, not a latency bound: under full-crate parallel load the two
    // workers contend with every other test on the shared Postgres, so reaching
    // the later subscription can take well over the idle-machine seconds.
    tokio::time::timeout(Duration::from_secs(30), async {
        while later_calls.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("later subscription starved behind two hot subscriptions");
    stop_tx.send(true).unwrap();
    let _ = tokio::time::timeout(Duration::from_secs(2), first).await;
    let _ = tokio::time::timeout(Duration::from_secs(2), second).await;
    assert_eq!(later_calls.load(Ordering::SeqCst), 1);
    let _ = sqlx::query("DELETE FROM asyncevents.subscriptions WHERE subscription_id = ANY($1)")
        .bind(vec![sub_a, sub_b, sub_later])
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM asyncevents.events WHERE topic = ANY($1)")
        .bind(vec![hot_a, hot_b, later])
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM asyncevents.history_contracts WHERE topic = ANY($1)")
        .bind(vec![hot_a, hot_b, later])
        .execute(&pool)
        .await;
}

/// A per-call unique `tie_breaker` (nanos + pid derived) so concurrent tests seeding
/// synthetic events at the same `(generation, producer_xid)` never collide on the
/// events PK. Positive by construction (sign bit masked off).
fn unique_tie() -> i64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64;
    ((nanos ^ ((std::process::id() as u64) << 40)) as i64) & i64::MAX
}

/// Inserts one synthetic event directly at `(generation=0, producer_xid, tie_breaker)`.
/// `OVERRIDING SYSTEM VALUE` is required because `tie_breaker` is `GENERATED ALWAYS`;
/// pinning `generation = 0` (< the seeded `plane_meta.generation` of 1) makes the row
/// frontier-eligible deterministically, so no `wait_eligible` poll is needed.
async fn insert_synthetic_event(pool: &PgPool, topic: &str, producer_xid: &str, tie_breaker: i64) {
    sqlx::query(
        "INSERT INTO asyncevents.events \
           (generation, producer_xid, tie_breaker, topic, contract_version, payload) \
         OVERRIDING SYSTEM VALUE \
         VALUES (0, $1::xid8, $2, $3, 1, $4::jsonb)",
    )
    .bind(producer_xid)
    .bind(tie_breaker)
    .bind(topic)
    .bind(format!(r#"{{"xid":{producer_xid}}}"#))
    .execute(pool)
    .await
    .unwrap();
}

async fn append_committed(pool: &PgPool, topic: &'static str, payload: &str) {
    let mut tx = pool.begin().await.unwrap();
    store::append(&mut tx, &test_contract(topic), payload.as_bytes())
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

/// Waits until at least `want` events on `topic` are frontier-eligible (unrelated
/// in-flight transactions in this shared-DB binary delay the snapshot xmin).
async fn wait_eligible(pool: &PgPool, topic: &str, want: i64) {
    for _ in 0..200 {
        let n: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM asyncevents.events \
             WHERE topic = $1 AND producer_xid < pg_snapshot_xmin(pg_current_snapshot())",
        )
        .bind(topic)
        .fetch_one(pool)
        .await
        .unwrap();
        if n >= want {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("events on {topic} never became frontier-eligible");
}

/// Polls `deliver_one` until `want` cumulative deliveries (frontier eligibility
/// depends on unrelated in-flight transactions in this shared-DB test binary).
async fn deliver_until(ctx: &WorkerCtx, entry: &SubEntry, want: u32) -> u32 {
    let mut delivered = 0u32;
    for _ in 0..200 {
        match deliver_one(ctx, entry).await.unwrap() {
            Step::Delivered => {
                delivered += 1;
                if delivered >= want {
                    return delivered;
                }
            }
            _ => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    }
    delivered
}

async fn sub_row(pool: &PgPool, sub_id: &str) -> (String, i32, Option<String>, i64) {
    sqlx::query_as(
        "SELECT state, consecutive_failures, last_error, cursor_tie \
         FROM asyncevents.subscriptions WHERE subscription_id = $1",
    )
    .bind(sub_id)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn clear_backoff(pool: &PgPool, sub_id: &str) {
    sqlx::query("UPDATE asyncevents.subscriptions SET next_attempt_at = NULL WHERE subscription_id = $1")
        .bind(sub_id)
        .execute(pool)
        .await
        .unwrap();
}

async fn cleanup(pool: &PgPool, topic: &str, sub_id: &str) {
    let _ = sqlx::query("DELETE FROM asyncevents.events WHERE topic = $1")
        .bind(topic)
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM asyncevents.history_contracts WHERE topic = $1")
        .bind(topic)
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM asyncevents.subscriptions WHERE subscription_id = $1")
        .bind(sub_id)
        .execute(pool)
        .await;
}

/// SKIP LOCKED single ownership: while worker A holds the subscription row
/// (handler in flight), worker B's attempt is `Skipped` — never a second
/// concurrent delivery. After A "crashes" mid-delivery (connection dropped
/// before commit), B resumes FROM THE CHECKPOINT and redelivers the same event.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn skip_locked_single_owner_and_failover_from_checkpoint() {
    let Some(pool) = test_pool().await else { return };
    let topic = unique("worker.owner");
    let sub_id = unique("sub.owner");

    let calls = Arc::new(AtomicU32::new(0));
    let seen = Arc::new(Mutex::new(Vec::new()));
    // A's handler holds the delivery (and the row lock) for 1.5s on the delivery
    // connection, then TIMES OUT at 1s — the crash-before-commit shape: the
    // effect never commits, the cursor never advances.
    let slow: Arc<dyn TxHandler> = Arc::new(TestHandler {
        calls: calls.clone(),
        seen: seen.clone(),
        fail_first: 0,
        pg_sleep_secs: 5.0,
    });
    let entry_a = entry(sub_id, topic, slow);
    catalog::reconcile(&pool, std::slice::from_ref(&entry_a)).await.unwrap();

    append_committed(&pool, topic, r#"{"n":1}"#).await;
    // Wait until the event is frontier-eligible before racing the two workers.
    wait_eligible(&pool, topic, 1).await;

    let fast_probe: Arc<dyn TxHandler> = Arc::new(TestHandler::ok(
        Arc::new(AtomicU32::new(0)),
        Arc::new(Mutex::new(Vec::new())),
    ));
    let entry_b = entry(sub_id, topic, fast_probe);
    let ctx_b = worker_ctx(&pool, vec![entry_b.clone()], Duration::from_secs(10));

    // A starts a delivery that will hold the lock ~1s then poison its connection.
    let a = {
        let pool = pool.clone();
        let entry_a = entry_a.clone();
        tokio::spawn(async move {
            let ctx_a = worker_ctx(&pool, vec![entry_a.clone()], Duration::from_secs(1));
            deliver_one(&ctx_a, &entry_a).await.unwrap()
        })
    };
    // Give A time to take the row lock and enter the handler.
    tokio::time::sleep(Duration::from_millis(400)).await;

    // B cannot double-deliver while A holds the lock.
    let step_b = deliver_one(&ctx_b, &entry_b).await.unwrap();
    assert_eq!(step_b, Step::Skipped, "second worker must skip the locked subscription");

    // A times out (crash-before-commit): backoff recorded, cursor NOT advanced,
    // and the poisoned delivery connection is reported as such.
    let step_a = a.await.unwrap();
    assert_eq!(step_a, Step::Poisoned);
    let (state, failures, _, _) = sub_row(&pool, sub_id).await;
    assert_eq!(state, "active");
    assert_eq!(failures, 1);

    // Failover: B (a healthy replica) clears the backoff window and delivers the
    // SAME event from the checkpoint.
    clear_backoff(&pool, sub_id).await;
    let calls_b = Arc::new(AtomicU32::new(0));
    let seen_b = Arc::new(Mutex::new(Vec::new()));
    let ok: Arc<dyn TxHandler> = Arc::new(TestHandler::ok(calls_b.clone(), seen_b.clone()));
    let entry_ok = entry(sub_id, topic, ok);
    let ctx_ok = worker_ctx(&pool, vec![entry_ok.clone()], Duration::from_secs(10));
    assert_eq!(deliver_until(&ctx_ok, &entry_ok, 1).await, 1);
    let delivered_payloads = seen_b.lock().unwrap().clone();
    assert_eq!(delivered_payloads.len(), 1, "exactly one failover delivery");
    assert!(
        delivered_payloads[0].contains("\"n\""),
        "unexpected payload: {delivered_payloads:?}"
    );

    cleanup(&pool, topic, sub_id).await;
}

/// Crash-before-commit redelivers (at-least-once, handler ran twice for one
/// advance); crash-after-commit never redelivers (the checkpoint is the effect's
/// atomic sibling). Modeled with a fail-once handler: attempt 1 rolls back to
/// the savepoint (effect undone, cursor unchanged), attempt 2 commits, further
/// drains deliver nothing.
#[tokio::test]
async fn idempotence_around_the_commit_point() {
    let Some(pool) = test_pool().await else { return };
    let topic = unique("worker.idem");
    let sub_id = unique("sub.idem");

    let calls = Arc::new(AtomicU32::new(0));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let h: Arc<dyn TxHandler> = Arc::new(TestHandler {
        calls: calls.clone(),
        seen: seen.clone(),
        fail_first: 1,
        pg_sleep_secs: 0.0,
    });
    let e = entry(sub_id, topic, h);
    let ctx = worker_ctx(&pool, vec![e.clone()], Duration::from_secs(10));
    catalog::reconcile(&pool, &ctx.subs).await.unwrap();

    append_committed(&pool, topic, r#"{"n":1}"#).await;

    // First attempt fails (crash-before-commit equivalent): cursor unchanged.
    let mut first = Step::Skipped;
    for _ in 0..200 {
        first = deliver_one(&ctx, &e).await.unwrap();
        if first != Step::Empty && first != Step::Skipped {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(first, Step::Faulted);
    let (_, failures, last_error, cursor_tie) = sub_row(&pool, sub_id).await;
    assert_eq!(failures, 1);
    assert!(last_error.unwrap().contains("poison"));
    assert_eq!(cursor_tie, 0, "cursor must not advance on a failed delivery");

    // Redelivery succeeds: the handler ran twice for ONE cursor advance.
    clear_backoff(&pool, sub_id).await;
    assert_eq!(deliver_until(&ctx, &e, 1).await, 1);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "at-least-once: redelivered after the rollback"
    );

    // Crash-after-commit equivalent: the checkpoint is committed; a fresh worker
    // (same subscription row) delivers nothing.
    let ctx2 = worker_ctx(&pool, vec![e.clone()], Duration::from_secs(10));
    assert_eq!(deliver_one(&ctx2, &e).await.unwrap(), Step::Empty);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "no redelivery past a committed checkpoint"
    );

    cleanup(&pool, topic, sub_id).await;
}

/// Poison event: exponential backoff, pause after the threshold, and NO skip —
/// the cursor never moves past the failing event.
#[tokio::test]
async fn poison_backs_off_then_pauses_never_skips() {
    let Some(pool) = test_pool().await else { return };
    let topic = unique("worker.poison");
    let sub_id = unique("sub.poison");

    let calls = Arc::new(AtomicU32::new(0));
    let h: Arc<dyn TxHandler> = Arc::new(TestHandler {
        calls: calls.clone(),
        seen: Arc::new(Mutex::new(Vec::new())),
        fail_first: u32::MAX,
        pg_sleep_secs: 0.0,
    });
    let e = entry(sub_id, topic, h);
    let ctx = worker_ctx(&pool, vec![e.clone()], Duration::from_secs(10));
    catalog::reconcile(&pool, &ctx.subs).await.unwrap();

    append_committed(&pool, topic, r#"{"n":1}"#).await;

    // First failure: failures=1, a backoff window is set, still active.
    let mut first = Step::Skipped;
    for _ in 0..200 {
        first = deliver_one(&ctx, &e).await.unwrap();
        if first == Step::Faulted {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(first, Step::Faulted);
    let (state, failures, _, cursor_tie) = sub_row(&pool, sub_id).await;
    assert_eq!((state.as_str(), failures, cursor_tie), ("active", 1, 0));

    // Backing off: not due, so the next attempt skips (no busy retry). Pin the
    // persisted deadline an hour out so the assert can't race the 1s backoff window
    // under load (the pause path below sets next_attempt_at explicitly the same way).
    sqlx::query(
        "UPDATE asyncevents.subscriptions \
         SET next_attempt_at = now() + interval '1 hour' WHERE subscription_id = $1",
    )
    .bind(sub_id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(deliver_one(&ctx, &e).await.unwrap(), Step::Skipped);

    // Fast-forward to the pause threshold: one more failure pauses the
    // subscription; the cursor still never moved.
    sqlx::query(
        "UPDATE asyncevents.subscriptions \
         SET consecutive_failures = 19, next_attempt_at = NULL WHERE subscription_id = $1",
    )
    .bind(sub_id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(deliver_one(&ctx, &e).await.unwrap(), Step::Faulted);
    let (state, failures, _, cursor_tie) = sub_row(&pool, sub_id).await;
    assert_eq!(
        (state.as_str(), failures, cursor_tie),
        ("paused", 20, 0),
        "must pause, never skip"
    );

    // The per-subscription paused-state gauge reflects the pause after a refresh pass.
    crate::plane_metrics::refresh(&pool, &[sub_id.to_string()])
        .await
        .unwrap();
    assert_eq!(
        crate::plane_metrics::paused_state_gauge()
            .with_label_values(&[sub_id])
            .get(),
        1,
        "paused_state gauge must read 1 for a paused subscription"
    );

    // Paused: no more attempts.
    assert_eq!(deliver_one(&ctx, &e).await.unwrap(), Step::Skipped);

    cleanup(&pool, topic, sub_id).await;
}

/// Regression: the worker's "next eligible event" pick must order by NUMERIC xid8, not
/// the text alias. Two synthetic events at producer_xid 999 and 1000 (generation 0,
/// both past the Genesis cursor): numerically 999 < 1000, so 999 delivers first. The
/// old `producer_xid::text AS producer_xid` + bare `ORDER BY` sorted `'1000' < '999'`
/// and delivered 1000 first — breaking per-subscription XID-order delivery.
#[tokio::test]
async fn next_pick_uses_numeric_xid_order_not_text() {
    let Some(pool) = test_pool().await else { return };
    let topic = unique("worker.xidorder");
    let sub_id = unique("sub.xidorder");

    let calls = Arc::new(AtomicU32::new(0));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let h: Arc<dyn TxHandler> = Arc::new(TestHandler::ok(calls.clone(), seen.clone()));
    let e = entry(sub_id, topic, h);
    let ctx = worker_ctx(&pool, vec![e.clone()], Duration::from_secs(10));
    catalog::reconcile(&pool, &ctx.subs).await.unwrap();

    // generation 0 ⇒ frontier-eligible vs the seeded plane_meta generation (1),
    // independent of the live XID counter, so no wait_eligible is needed.
    let t999 = unique_tie();
    let t1000 = unique_tie();
    insert_synthetic_event(&pool, topic, "999", t999).await;
    insert_synthetic_event(&pool, topic, "1000", t1000).await;

    let step = deliver_one(&ctx, &e).await.unwrap();
    assert_eq!(step, Step::Delivered, "one event must deliver");
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1, "exactly one delivery per step");
    // jsonb re-renders with a space after the colon (`{"xid": 999}`).
    assert!(
        seen[0].replace(' ', "").contains("\"xid\":999"),
        "numeric order must deliver producer_xid 999 first, got: {seen:?}"
    );

    cleanup(&pool, topic, sub_id).await;
}

/// Backoff curve: 1s doubling to the 5m cap.
#[test]
fn backoff_is_exponential_and_capped() {
    assert_eq!(backoff_secs(1), 1.0);
    assert_eq!(backoff_secs(2), 2.0);
    assert_eq!(backoff_secs(5), 16.0);
    assert_eq!(backoff_secs(10), 300.0);
    assert_eq!(backoff_secs(30), 300.0);
}

/// A handler timeout poisons ONLY its delivery connection: the pool stays
/// usable, the backoff lands via a fresh connection, the row lock is released
/// (the wedged backend is terminated), and a later healthy delivery succeeds.
#[tokio::test]
async fn timeout_poisons_only_the_delivery_connection() {
    let Some(pool) = test_pool().await else { return };
    let topic = unique("worker.timeout");
    let sub_id = unique("sub.timeout");

    let calls = Arc::new(AtomicU32::new(0));
    let wedged: Arc<dyn TxHandler> = Arc::new(TestHandler {
        calls: calls.clone(),
        seen: Arc::new(Mutex::new(Vec::new())),
        fail_first: 0,
        pg_sleep_secs: 30.0,
    });
    let e = entry(sub_id, topic, wedged);
    let ctx = worker_ctx(&pool, vec![e.clone()], Duration::from_millis(500));
    catalog::reconcile(&pool, &ctx.subs).await.unwrap();

    append_committed(&pool, topic, r#"{"n":1}"#).await;

    let mut step = Step::Skipped;
    for _ in 0..200 {
        step = deliver_one(&ctx, &e).await.unwrap();
        if step == Step::Poisoned {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(step, Step::Poisoned, "a timeout must report its connection poisoned");

    // The pool is not poisoned; the failure was recorded on a fresh connection.
    let one: i32 = sqlx::query_scalar("SELECT 1").fetch_one(&pool).await.unwrap();
    assert_eq!(one, 1);
    let (state, failures, last_error, cursor_tie) = sub_row(&pool, sub_id).await;
    assert_eq!(state, "active");
    assert_eq!(failures, 1);
    assert!(last_error.unwrap().contains("timeout"));
    assert_eq!(cursor_tie, 0, "cursor must not advance on a timed-out delivery");

    // The row lock was released (terminated backend): a healthy handler on the
    // SAME subscription delivers the event.
    clear_backoff(&pool, sub_id).await;
    let ok_calls = Arc::new(AtomicU32::new(0));
    let ok: Arc<dyn TxHandler> = Arc::new(TestHandler::ok(ok_calls.clone(), Arc::new(Mutex::new(Vec::new()))));
    let e_ok = entry(sub_id, topic, ok);
    let ctx_ok = worker_ctx(&pool, vec![e_ok.clone()], Duration::from_secs(10));
    assert_eq!(
        deliver_until(&ctx_ok, &e_ok, 1).await,
        1,
        "row lock never released after the timeout"
    );

    cleanup(&pool, topic, sub_id).await;
}

/// Timeout-arm race (F9): `record_failure` is CAS-guarded on the claim-time
/// cursor AND `consecutive_failures`. On the timeout arm the row lock is released
/// (terminated backend) before the failure is recorded, so a healthy replica that
/// delivered — advancing the cursor and zeroing failures — in the
/// terminate-to-record window must make the stale failure write match zero rows.
/// The subscription stays active with `consecutive_failures = 0`; no stale
/// backoff, no spurious pause.
#[tokio::test]
async fn stale_timeout_failure_does_not_pause_a_healthy_subscription() {
    let Some(pool) = test_pool().await else { return };
    let topic = unique("worker.stalefail");
    let sub_id = unique("sub.stalefail");

    let calls = Arc::new(AtomicU32::new(0));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let h: Arc<dyn TxHandler> = Arc::new(TestHandler::ok(calls.clone(), seen.clone()));
    let e = entry(sub_id, topic, h);
    let ctx = worker_ctx(&pool, vec![e.clone()], Duration::from_secs(10));
    catalog::reconcile(&pool, &ctx.subs).await.unwrap();

    // The claim-time state the timeout arm captured: the freshly-reconciled row
    // sits at the Genesis cursor with 0 failures.
    let (claim_gen, claim_xid, claim_tie): (i64, String, i64) = sqlx::query_as(
        "SELECT cursor_generation, cursor_xid::text, cursor_tie \
         FROM asyncevents.subscriptions WHERE subscription_id = $1",
    )
    .bind(sub_id)
    .fetch_one(&pool)
    .await
    .unwrap();

    // Replica B delivers in the terminate-to-record window: the cursor advances
    // and failures stay reset. (A direct out-of-band UPDATE stands in for B.)
    sqlx::query(
        "UPDATE asyncevents.subscriptions \
         SET cursor_generation = cursor_generation + 1, consecutive_failures = 0 \
         WHERE subscription_id = $1",
    )
    .bind(sub_id)
    .execute(&pool)
    .await
    .unwrap();

    // The stale timeout arm now records failure against the CLAIM-time cursor —
    // which no longer matches, so the CAS guard matches zero rows.
    let mut conn = pool.acquire().await.unwrap();
    record_failure(
        &mut conn,
        sub_id,
        1,
        "handler timeout (stale)",
        claim_gen,
        &claim_xid,
        claim_tie,
        0,
    )
    .await
    .unwrap();
    drop(conn);

    // Healthy subscription untouched: still active, failures 0, no error recorded.
    let (state, failures, last_error, _) = sub_row(&pool, sub_id).await;
    assert_eq!(state, "active");
    assert_eq!(failures, 0, "stale failure must not have been recorded");
    assert!(last_error.is_none(), "no error recorded on a stale CAS miss");

    cleanup(&pool, topic, sub_id).await;
}

/// Step 2.3 regression: a handler timeout on the PERSISTENT worker connection
/// (the `drain_pass_on` path `worker::run` uses) reports the pass unhealthy —
/// the worker reconnects immediately instead of issuing the next op on a
/// terminated backend (which failed and logged a spurious ERROR first).
#[tokio::test]
async fn timeout_marks_persistent_connection_unhealthy_for_immediate_reconnect() {
    let Some(pool) = test_pool().await else { return };
    let topic = unique("worker.poisonconn");
    let sub_id = unique("sub.poisonconn");

    let wedged: Arc<dyn TxHandler> = Arc::new(TestHandler {
        calls: Arc::new(AtomicU32::new(0)),
        seen: Arc::new(Mutex::new(Vec::new())),
        fail_first: 0,
        pg_sleep_secs: 30.0,
    });
    let e = entry(sub_id, topic, wedged);
    let ctx = worker_ctx(&pool, vec![e.clone()], Duration::from_millis(500));
    catalog::reconcile(&pool, &ctx.subs).await.unwrap();

    append_committed(&pool, topic, r#"{"n":1}"#).await;
    wait_eligible(&pool, topic, 1).await;

    let mut conn = connect(&ctx.dsn, ctx.handler_timeout).await.unwrap();
    let (delivered, _, healthy) = drain_pass_on(&ctx, &ProbeArgs::new(&ctx.subs), None, &mut conn).await;
    assert_eq!(delivered, 0);
    assert!(
        !healthy,
        "a poisoned delivery connection must trigger an immediate reconnect"
    );

    // The backoff still landed (on a fresh session inside the timeout arm).
    let (state, failures, last_error, cursor_tie) = sub_row(&pool, sub_id).await;
    assert_eq!(state, "active");
    assert_eq!(failures, 1);
    assert!(last_error.unwrap().contains("timeout"));
    assert_eq!(cursor_tie, 0, "cursor must not advance on a timed-out delivery");

    // In contrast, a plain handler ERROR keeps the connection healthy (savepoint
    // rollback + commit on the same conn) — Faulted must NOT force a reconnect.
    clear_backoff(&pool, sub_id).await;
    let failing: Arc<dyn TxHandler> = Arc::new(TestHandler {
        calls: Arc::new(AtomicU32::new(0)),
        seen: Arc::new(Mutex::new(Vec::new())),
        fail_first: u32::MAX,
        pg_sleep_secs: 0.0,
    });
    let e_err = entry(sub_id, topic, failing);
    let ctx_err = worker_ctx(&pool, vec![e_err.clone()], Duration::from_secs(10));
    let mut conn2 = connect(&ctx_err.dsn, ctx_err.handler_timeout).await.unwrap();
    let (_, _, healthy) = drain_pass_on(&ctx_err, &ProbeArgs::new(&ctx_err.subs), None, &mut conn2).await;
    assert!(healthy, "a handler error must not be treated as a poisoned connection");

    cleanup(&pool, topic, sub_id).await;
}

/// Step 2.5: every delivery session (fresh-conn and persistent alike goes
/// through `worker::connect`) carries `idle_in_transaction_session_timeout`
/// derived from the handler budget (2x) — the belt against this worker leaking
/// its OWN open transaction.
#[tokio::test]
async fn delivery_sessions_set_idle_in_transaction_timeout() {
    let Some(_pool) = test_pool().await else { return };
    let dsn = std::env::var("DATABASE_URL").unwrap_or_else(|_| DEFAULT_DSN.to_string());
    let mut conn = connect(&dsn, Duration::from_secs(5)).await.unwrap();
    let setting: String = sqlx::query_scalar("SELECT current_setting('idle_in_transaction_session_timeout')")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(setting, "10s", "expected 2x the 5s handler budget");
}

/// Lost NOTIFYs only delay delivery to the next poll tick: a worker whose
/// wake-up Notify NEVER fires still delivers via the global 1s poll fallback.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn notify_loss_is_covered_by_the_poll_fallback() {
    let Some(pool) = test_pool().await else { return };
    let topic = unique("worker.poll");
    let sub_id = unique("sub.poll");

    let calls = Arc::new(AtomicU32::new(0));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let h: Arc<dyn TxHandler> = Arc::new(TestHandler::ok(calls.clone(), seen.clone()));
    let e = entry(sub_id, topic, h);
    let ctx = Arc::new(worker_ctx(&pool, vec![e], Duration::from_secs(10)));
    catalog::reconcile(&pool, &ctx.subs).await.unwrap();

    // No wakeup::listen task: the Notify never fires — poll only.
    let (stop_tx, stop_rx) = watch::channel(false);
    let task = tokio::spawn(run(0, ctx.clone(), stop_rx));

    append_committed(&pool, topic, r#"{"n":1}"#).await;

    let mut delivered = false;
    for _ in 0..150 {
        if calls.load(Ordering::SeqCst) >= 1 {
            delivered = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let _ = stop_tx.send(true);
    let _ = task.await;
    assert!(delivered, "poll fallback never delivered without a NOTIFY");

    cleanup(&pool, topic, sub_id).await;
}

/// THE FREEZING-GAUGE PROOF (Step 8's operator-visibility errata #3): every plane gauge
/// is PUSHED by `plane_metrics::refresh_loop`, so a persistently-failing refresh freezes
/// every OTHER gauge at its last value with no direct signal — `asyncevents_metrics_refresh_total`
/// / `..._refresh_errors_total` are the only series whose own staleness is self-evident. A dead
/// pool (closed immediately, never a real network attempt) forces every tick's `refresh()` to
/// error; the paused clock advances virtually past one 10s tick with no wall-clock wait, so this
/// pins the error branch rather than merely asserting the absence of a panic.
#[tokio::test(start_paused = true)]
async fn refresh_loop_over_a_dead_pool_increments_the_error_counter_not_the_success_one() {
    let pool = PgPool::connect_lazy(DEFAULT_DSN).unwrap();
    pool.close().await;

    let (before_ok, before_err) = crate::plane_metrics::refresh_counters();

    let (stop_tx, stop_rx) = watch::channel(false);
    let task = tokio::spawn(crate::plane_metrics::refresh_loop(
        pool,
        vec!["dead-pool-probe".to_string()],
        stop_rx,
    ));

    tokio::time::advance(Duration::from_secs(11)).await;
    tokio::task::yield_now().await;

    let _ = stop_tx.send(true);
    let _ = task.await;

    let (after_ok, after_err) = crate::plane_metrics::refresh_counters();
    assert!(
        after_err > before_err,
        "a dead-pool tick must increment asyncevents_metrics_refresh_errors_total \
         (before={before_err}, after={after_err})"
    );
    assert_eq!(
        after_ok, before_ok,
        "a dead pool must never increment the SUCCESS counter — that would report the frozen \
         gauges as fresh"
    );
}

/// The next-event text before the fix: `topic` outside the row comparison.
const PRE_FIX_NEXT_EVENT_SQL: &str =
    "SELECT event_id, generation, producer_xid::text AS producer_xid_text, tie_breaker, \
            payload::text AS payload_text \
     FROM asyncevents.events \
     WHERE topic = $1 AND contract_version = $2 \
       AND (generation, producer_xid, tie_breaker) > ($3, $4::xid8, $5) \
       AND (generation < (SELECT generation FROM asyncevents.plane_meta WHERE singleton) \
            OR producer_xid < pg_snapshot_xmin(pg_current_snapshot())) \
     ORDER BY generation, producer_xid, tie_breaker \
     LIMIT 1";

/// The `gc_topic` batch text before the fix: no floor row comparison.
const PRE_FIX_GC_BATCH_SQL: &str = "DELETE FROM asyncevents.events WHERE ctid IN ( \
       SELECT e.ctid FROM asyncevents.events e \
       WHERE e.topic = $1 AND e.contract_version = $2 \
         AND e.created_at < now() - make_interval(days => $3) \
         AND NOT EXISTS ( \
           SELECT 1 FROM asyncevents.subscriptions s \
           WHERE s.topic = $1 AND s.contract_version = $2 \
             AND s.state IN ('active','paused') \
             AND (s.cursor_generation, s.cursor_xid, s.cursor_tie) \
                 <= (e.generation, e.producer_xid, e.tie_breaker)) \
       ORDER BY e.generation, e.producer_xid, e.tie_breaker \
       LIMIT $4)";

/// The probe as `WHERE EXISTS` over the predicate of [`EQ_TOPIC_DUE_SUBS_SQL`].
const PRE_FIX_DUE_SUBS_SQL: &str = "SELECT s.subscription_id \
     FROM unnest($1::text[], $2::text[], $3::int[]) AS l(id, topic, version) \
     JOIN asyncevents.subscriptions s ON s.subscription_id = l.id AND s.state = 'active' \
       AND (s.next_attempt_at IS NULL OR s.next_attempt_at <= now()) \
     WHERE EXISTS (SELECT 1 FROM asyncevents.events e \
       WHERE e.topic = l.topic AND e.contract_version = l.version \
         AND (e.topic, e.generation, e.producer_xid, e.tie_breaker) \
             > (l.topic, s.cursor_generation, s.cursor_xid, s.cursor_tie) \
         AND (e.generation < (SELECT generation FROM asyncevents.plane_meta WHERE singleton) \
              OR e.producer_xid < pg_snapshot_xmin(pg_current_snapshot())) \
       ORDER BY e.topic, e.generation, e.producer_xid, e.tie_breaker LIMIT 1)";

/// The next-event text with topic and version as equalities, as run in
/// `run/loadgen/20261206-110847`.
const EQ_TOPIC_NEXT_EVENT_SQL: &str =
    "SELECT event_id, generation, producer_xid::text AS producer_xid_text, tie_breaker, \
            payload::text AS payload_text \
     FROM asyncevents.events \
     WHERE topic = $1 AND contract_version = $2 \
       AND (topic, generation, producer_xid, tie_breaker) > ($1, $3, $4::xid8, $5) \
       AND (generation < (SELECT generation FROM asyncevents.plane_meta WHERE singleton) \
            OR producer_xid < pg_snapshot_xmin(pg_current_snapshot())) \
     ORDER BY topic, generation, producer_xid, tie_breaker \
     LIMIT 1";

/// The pass probe with topic and version as equalities, as run in
/// `run/loadgen/20261206-110847`.
const EQ_TOPIC_DUE_SUBS_SQL: &str = "SELECT s.subscription_id \
     FROM unnest($1::text[], $2::text[], $3::int[]) AS l(id, topic, version) \
     JOIN asyncevents.subscriptions s ON s.subscription_id = l.id AND s.state = 'active' \
       AND (s.next_attempt_at IS NULL OR s.next_attempt_at <= now()) \
     CROSS JOIN LATERAL (SELECT 1 FROM asyncevents.events e \
       WHERE e.topic = l.topic AND e.contract_version = l.version \
         AND (e.topic, e.generation, e.producer_xid, e.tie_breaker) \
             > (l.topic, s.cursor_generation, s.cursor_xid, s.cursor_tie) \
         AND (e.generation < (SELECT generation FROM asyncevents.plane_meta WHERE singleton) \
              OR e.producer_xid < pg_snapshot_xmin(pg_current_snapshot())) \
       ORDER BY e.topic, e.generation, e.producer_xid, e.tie_breaker LIMIT 1) AS hit";

/// `sql` with every `asyncevents.events` read from the session's private copy instead.
fn on_private_copy(sql: &str, occurrences: usize) -> String {
    on_private_tables(sql, &[("events", occurrences)])
}

/// `sql` with every `asyncevents.events` and `asyncevents.subscriptions` read from the
/// session's private copies instead.
fn on_private_events_and_subscriptions(sql: &str, events: usize, subscriptions: usize) -> String {
    on_private_tables(sql, &[("events", events), ("subscriptions", subscriptions)])
}

/// `sql` with each `asyncevents.<table>` of `tables`, named the given number of times,
/// read from `pg_temp.<table>` instead.
fn on_private_tables(sql: &str, tables: &[(&str, usize)]) -> String {
    let mut private = sql.to_owned();
    for &(table, occurrences) in tables {
        let shared = format!("asyncevents.{table}");
        assert_eq!(
            private.matches(&shared).count(),
            occurrences,
            "the statement no longer names {shared} as expected: {sql}"
        );
        private = private.replace(&shared, &format!("pg_temp.{table}"));
        assert!(
            !private.contains(&shared),
            "substitution left the shared table: {private}"
        );
    }
    private
}

/// Replaces `pg_temp.subscriptions` with a copy of the subscriptions table holding 100
/// active, due subscriptions over topics seed.0-2, the topics of [`seed_private_events`]
/// with three topics (the skewed seed's events are on seed.a-e, which no subscription
/// shares), analyzed. The probe's join estimate,
/// and so its generic plan, follows the subscriptions statistics: on one shared row the
/// EXISTS form probes events per row instead of scanning it.
async fn seed_private_subscriptions(conn: &mut sqlx::PgConnection) {
    sqlx::raw_sql(
        "DROP TABLE IF EXISTS pg_temp.subscriptions; \
         CREATE TEMP TABLE subscriptions (LIKE asyncevents.subscriptions INCLUDING ALL); \
         INSERT INTO pg_temp.subscriptions (subscription_id, topic, contract_version, state, \
             cursor_generation, cursor_xid, cursor_tie, spec_hash, start_kind, updated_at) \
         SELECT 'seed-sub.' || g, 'seed.' || (g % 3), 1, 'active', 0, '0'::xid8, 0, 'seed', \
                'genesis', now() \
         FROM generate_series(1, 100) g; \
         ANALYZE pg_temp.subscriptions",
    )
    .execute(&mut *conn)
    .await
    .unwrap();
}

/// Replaces `pg_temp.events` with an empty copy of the events table under the production
/// index names. A private copy fixes the statistics; the shared table's plan depends on
/// whatever rows other runs left there.
async fn private_events_copy(conn: &mut sqlx::PgConnection) {
    sqlx::raw_sql(
        "DROP TABLE IF EXISTS pg_temp.events; \
         CREATE TEMP TABLE events (LIKE asyncevents.events INCLUDING ALL); \
         DO $$ DECLARE n text; BEGIN \
           SELECT c.relname INTO STRICT n FROM pg_index i JOIN pg_class c ON c.oid = i.indexrelid \
           WHERE i.indrelid = 'pg_temp.events'::regclass AND NOT i.indisunique; \
           EXECUTE format('ALTER INDEX pg_temp.%I RENAME TO events_scan', n); \
         END $$",
    )
    .execute(&mut *conn)
    .await
    .unwrap();
    let names: Vec<String> = sqlx::query_scalar(
        "SELECT c.relname::text FROM pg_index i JOIN pg_class c ON c.oid = i.indexrelid \
         WHERE i.indrelid = 'pg_temp.events'::regclass AND c.relname IN ('events_pkey', 'events_scan') \
         ORDER BY 1",
    )
    .fetch_all(&mut *conn)
    .await
    .unwrap();
    assert_eq!(
        names,
        ["events_pkey", "events_scan"],
        "private copy lacks the production index names"
    );
}

/// A private copy (see [`private_events_copy`]) holding `rows` events spread round-robin
/// over `topics` topics, analyzed.
// A fixed old producer_xid keeps `producer_xid < pg_snapshot_xmin(pg_current_snapshot())`,
// which the planner estimates from the live snapshot, true for every row; a fresh xid falls
// above the xmin while another session holds an older one, flipping the generic plans.
async fn seed_private_events(conn: &mut sqlx::PgConnection, rows: i64, topics: i64) {
    assert_seed_xids_are_old(conn).await;
    private_events_copy(conn).await;
    sqlx::query(
        "INSERT INTO pg_temp.events (generation, producer_xid, topic, contract_version, payload) \
         SELECT 1, '1000'::xid8, 'seed.' || (g % $2), 1, '{}'::jsonb \
         FROM generate_series(1, $1) g",
    )
    .bind(rows)
    .bind(topics)
    .execute(&mut *conn)
    .await
    .unwrap();
    sqlx::query("ANALYZE pg_temp.events").execute(&mut *conn).await.unwrap();
}

/// A private copy (see [`private_events_copy`]), with `events_scan` rebuilt on `scan_columns`
/// when given and as copied from `asyncevents.events` otherwise,
/// holding the topic spread of `run/loadgen/20261206-110847`: 30 000 events, one xid
/// each, a 200-byte payload, over five topics at 33.4/33.2/16.7/16.67/0.03 %,
/// interleaved by a fixed permutation, analyzed.
// 30 000 rows is ANALYZE's whole sample at the default statistics target, so the
// statistics, and the generic plans the tests assert, repeat run to run.
async fn seed_skewed_private_events(conn: &mut sqlx::PgConnection, scan_columns: Option<&str>) {
    assert_seed_xids_are_old(conn).await;
    private_events_copy(conn).await;
    if let Some(columns) = scan_columns {
        rebuild_events_scan(conn, columns).await;
    }
    sqlx::raw_sql(
        "INSERT INTO pg_temp.events (generation, producer_xid, topic, contract_version, payload) \
         SELECT 1, (g + 1000)::text::xid8, \
                CASE WHEN r < 3340 THEN 'seed.a' WHEN r < 6660 THEN 'seed.b' \
                     WHEN r < 8330 THEN 'seed.c' WHEN r < 9997 THEN 'seed.d' ELSE 'seed.e' END, \
                1, jsonb_build_object('pad', repeat('x', 200)) \
         FROM (SELECT g, (g * 7919) % 10000 AS r FROM generate_series(1, 30000) g) s; \
         ANALYZE pg_temp.events",
    )
    .execute(&mut *conn)
    .await
    .unwrap();
}

/// The highest `producer_xid` the private seeds write: 1000 in [`seed_private_events`],
/// 1001..=31 000 in [`seed_skewed_private_events`].
const SEEDED_MAX_XID: i64 = 31_000;

/// The cluster's xmin is above every seeded `producer_xid`, so the planner counts each
/// seeded row as old (`producer_xid < pg_snapshot_xmin(pg_current_snapshot())`, estimated
/// from the live snapshot). A fixed xid below every reachable xmin cannot hold the skewed
/// seed's 30 000 distinct xids, so the seeds need a cluster that has used more xids than
/// that; a freshly initdb'd one has not.
async fn assert_seed_xids_are_old(conn: &mut sqlx::PgConnection) {
    let xmin: i64 = sqlx::query_scalar("SELECT pg_snapshot_xmin(pg_current_snapshot())::text::bigint")
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    assert!(
        xmin > SEEDED_MAX_XID,
        "the private event seeds need a cluster xmin above {SEEDED_MAX_XID} (got {xmin}); advance it \
         by burning xids, e.g. DO $$ BEGIN FOR i IN 1..{SEEDED_MAX_XID} LOOP PERFORM \
         pg_current_xact_id(); COMMIT; END LOOP; END $$"
    );
}

/// Recreates the private copy's `events_scan` on `scan_columns` and re-analyzes.
async fn rebuild_events_scan(conn: &mut sqlx::PgConnection, scan_columns: &str) {
    let reindex = format!(
        "DROP INDEX pg_temp.events_scan; CREATE INDEX events_scan ON pg_temp.events ({scan_columns}); \
         ANALYZE pg_temp.events"
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(reindex))
        .execute(&mut *conn)
        .await
        .unwrap();
}

/// `events_scan`'s columns before the step that put `contract_version` second.
const NARROW_EVENTS_SCAN: &str = "topic, generation, producer_xid, tie_breaker";

/// The private copy's `events_scan`, copied from `asyncevents.events`, is on the columns the
/// fixed statements bound. A shared database not wiped since the index changed fails here.
async fn assert_private_events_scan_is_current(conn: &mut sqlx::PgConnection) {
    let def: String = sqlx::query_scalar("SELECT pg_get_indexdef('pg_temp.events_scan'::regclass)")
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    assert!(
        def.ends_with("(topic, contract_version, generation, producer_xid, tie_breaker)"),
        "asyncevents.events_scan is not on (topic, contract_version, generation, producer_xid, \
         tie_breaker); wipe the asyncevents schema: {def}"
    );
}

/// The generic plan's node scanning `events` under `alias`.
async fn events_node_of(conn: &mut sqlx::PgConnection, sql: &str, alias: &str) -> serde_json::Value {
    // Without arguments sqlx sends a simple Query (sqlx-postgres 0.8.6
    // connection/executor.rs:212,282), so the unbound $n reach EXPLAIN as written.
    let explain = format!("EXPLAIN (GENERIC_PLAN, FORMAT JSON) {sql}");
    let row = sqlx::raw_sql(sqlx::AssertSqlSafe(explain))
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    let plan: serde_json::Value = sqlx::Row::get(&row, 0);
    fn collect<'a>(node: &'a serde_json::Value, alias: &str, out: &mut Vec<&'a serde_json::Value>) {
        if node["Relation Name"] == "events" && node["Alias"] == alias {
            out.push(node);
        }
        for child in node["Plans"].as_array().into_iter().flatten() {
            collect(child, alias, out);
        }
    }
    let mut nodes = Vec::new();
    collect(&plan[0]["Plan"], alias, &mut nodes);
    assert_eq!(nodes.len(), 1, "expected one events scan aliased {alias}: {plan:#}");
    nodes[0].clone()
}

/// The generic plan's scan of `events` under `alias`: (index name, index cond, filter),
/// each empty when the node has none.
async fn events_scan_of(conn: &mut sqlx::PgConnection, sql: &str, alias: &str) -> (String, String, String) {
    let node = events_node_of(conn, sql, alias).await;
    let field = |k: &str| node[k].as_str().unwrap_or_default().to_string();
    (field("Index Name"), field("Index Cond"), field("Filter"))
}

fn assert_plans_events_scan_by_topic(text: &str, (index, cond, filter): (String, String, String)) {
    assert_eq!(
        index, "events_scan",
        "{text}: generic plan left events_scan (cond {cond:?}, filter {filter:?})"
    );
    assert!(
        cond.contains("topic = $1"),
        "{text}: topic not in the index condition: {cond}"
    );
    assert!(!filter.contains("topic"), "{text}: topic filtered row by row: {filter}");
}

/// The plan bounds `events_scan` from both ends on (topic, version), filtering neither
/// row by row.
fn assert_plans_events_scan_by_bounds(text: &str, topic: &str, version: &str, node: &serde_json::Value) {
    let field = |k: &str| node[k].as_str().unwrap_or_default().to_string();
    let (index, cond, filter) = (field("Index Name"), field("Index Cond"), field("Filter"));
    assert_eq!(
        index, "events_scan",
        "{text}: generic plan left events_scan (cond {cond:?}, filter {filter:?})"
    );
    let upper = format!("ROW(topic, contract_version) <= ROW({topic}, {version})");
    assert!(
        cond.contains(&upper),
        "{text}: (topic, version) upper bound not in the index condition: {cond}"
    );
    assert!(
        cond.contains(&format!(
            "ROW(topic, contract_version, generation, producer_xid, tie_breaker) > ROW({topic}, {version}, "
        )),
        "{text}: cursor lower bound not in the index condition: {cond}"
    );
    assert!(
        !filter.contains("topic") && !filter.contains("contract_version"),
        "{text}: topic or version filtered row by row: {filter}"
    );
}

/// A generic plan of the next-event select must bound `events_scan` by topic, not walk
/// `events_pkey` filtering topic row by row (a full scan per poll of an empty topic).
#[tokio::test]
async fn next_event_generic_plan_bounds_events_scan_by_topic() {
    let Some(_pool) = test_pool().await else { return };
    let mut conn = <sqlx::PgConnection as sqlx::Connection>::connect(&testdb::dsn())
        .await
        .unwrap();
    seed_private_events(&mut conn, 20_000, 3).await;

    let pre_fix = on_private_copy(PRE_FIX_NEXT_EVENT_SQL, 1);
    let (index, _, filter) = events_scan_of(&mut conn, &pre_fix, "events").await;
    assert!(
        index == "events_pkey" && filter.contains("topic = $1"),
        "precondition: the seeded spread must steer the pre-fix text onto events_pkey with a topic \
         filter (got index {index:?}, filter {filter:?})"
    );

    assert_private_events_scan_is_current(&mut conn).await;
    let fixed = on_private_copy(crate::worker::NEXT_EVENT_SQL, 1);
    let node = events_node_of(&mut conn, &fixed, "events").await;
    assert_plans_events_scan_by_bounds("NEXT_EVENT_SQL", "$1", "$2", &node);
    sqlx::Connection::close(conn).await.unwrap();
}

/// A generic plan of the `gc_topic` batch must bound `events_scan` by topic.
#[tokio::test]
async fn gc_batch_generic_plan_bounds_events_scan_by_topic() {
    let Some(_pool) = test_pool().await else { return };
    let mut conn = <sqlx::PgConnection as sqlx::Connection>::connect(&testdb::dsn())
        .await
        .unwrap();
    seed_private_events(&mut conn, 5_000, 1).await;

    let pre_fix = on_private_copy(PRE_FIX_GC_BATCH_SQL, 2);
    let (index, _, filter) = events_scan_of(&mut conn, &pre_fix, "e").await;
    assert!(
        index == "events_pkey" && filter.contains("topic = $1"),
        "precondition: the seeded spread must steer the pre-fix text onto events_pkey with a topic \
         filter (got index {index:?}, filter {filter:?})"
    );

    assert_private_events_scan_is_current(&mut conn).await;
    let fixed = on_private_copy(crate::retention::GC_BATCH_SQL, 2);
    let plan = events_scan_of(&mut conn, &fixed, "e").await;
    assert_plans_events_scan_by_topic("GC_BATCH_SQL", plan);
    sqlx::Connection::close(conn).await.unwrap();
}

/// A generic plan of the pass probe must reach `events` through `events_scan` bounded by
/// each subscription's topic, not a walk of the table per probe.
#[tokio::test]
async fn due_subs_generic_plan_bounds_events_scan_by_topic() {
    let Some(_pool) = test_pool().await else { return };
    let mut conn = <sqlx::PgConnection as sqlx::Connection>::connect(&testdb::dsn())
        .await
        .unwrap();
    seed_private_subscriptions(&mut conn).await;
    seed_private_events(&mut conn, 20_000, 3).await;
    rebuild_events_scan(&mut conn, NARROW_EVENTS_SCAN).await;

    let exists = on_private_events_and_subscriptions(PRE_FIX_DUE_SUBS_SQL, 1, 1);
    let node = events_node_of(&mut conn, &exists, "e").await;
    assert_eq!(
        node["Node Type"], "Seq Scan",
        "precondition: the seeded spread must steer the EXISTS form onto a sequential scan of events \
         (got {node:#})"
    );

    seed_private_events(&mut conn, 20_000, 3).await;
    assert_private_events_scan_is_current(&mut conn).await;
    let probe = on_private_events_and_subscriptions(crate::worker::DUE_SUBS_SQL, 1, 1);
    let node = events_node_of(&mut conn, &probe, "e").await;
    assert_plans_events_scan_by_bounds("DUE_SUBS_SQL", "l.topic", "l.version", &node);
    sqlx::Connection::close(conn).await.unwrap();
}

/// On the skewed topic spread of `run/loadgen/20261206-110847` the generic plans of the
/// pass probe and the next-event select must stay on `events_scan`; the probe reads the
/// index alone. With topic and version as equalities both walked `events_pkey` there.
#[tokio::test]
async fn skewed_generic_plans_stay_on_events_scan() {
    let Some(_pool) = test_pool().await else { return };
    let mut conn = <sqlx::PgConnection as sqlx::Connection>::connect(&testdb::dsn())
        .await
        .unwrap();

    seed_private_subscriptions(&mut conn).await;
    seed_skewed_private_events(&mut conn, Some(NARROW_EVENTS_SCAN)).await;
    for (text, sql, alias, subscriptions) in [
        ("EQ_TOPIC_NEXT_EVENT_SQL", EQ_TOPIC_NEXT_EVENT_SQL, "events", 0),
        ("EQ_TOPIC_DUE_SUBS_SQL", EQ_TOPIC_DUE_SUBS_SQL, "e", 1),
    ] {
        let private = on_private_events_and_subscriptions(sql, 1, subscriptions);
        let (index, _, filter) = events_scan_of(&mut conn, &private, alias).await;
        assert!(
            index == "events_pkey" && filter.contains("topic = "),
            "precondition: the skewed spread must steer {text} onto events_pkey with a topic filter \
             (got index {index:?}, filter {filter:?})"
        );
    }

    seed_skewed_private_events(&mut conn, None).await;
    assert_private_events_scan_is_current(&mut conn).await;
    let next = events_node_of(&mut conn, &on_private_copy(crate::worker::NEXT_EVENT_SQL, 1), "events").await;
    assert_plans_events_scan_by_bounds("NEXT_EVENT_SQL", "$1", "$2", &next);
    let probe = events_node_of(
        &mut conn,
        &on_private_events_and_subscriptions(crate::worker::DUE_SUBS_SQL, 1, 1),
        "e",
    )
    .await;
    assert_plans_events_scan_by_bounds("DUE_SUBS_SQL", "l.topic", "l.version", &probe);
    assert_eq!(
        probe["Node Type"], "Index Only Scan",
        "DUE_SUBS_SQL: the probe reads the heap: {probe:#}"
    );
    sqlx::Connection::close(conn).await.unwrap();
}

/// A pass visits only the subscriptions the probe finds due: of three, only the one
/// whose topic holds an event.
#[tokio::test]
async fn pass_visits_only_subscriptions_with_an_eligible_event() {
    let Some(pool) = test_pool().await else { return };
    let topics = [
        unique("worker.probe.a"),
        unique("worker.probe.b"),
        unique("worker.probe.c"),
    ];
    let subs = [
        unique("worker-probe-a"),
        unique("worker-probe-b"),
        unique("worker-probe-c"),
    ];
    let calls: Vec<Arc<AtomicU32>> = (0..3).map(|_| Arc::new(AtomicU32::new(0))).collect();
    let entries: Vec<SubEntry> = (0..3)
        .map(|i| {
            entry(
                subs[i],
                topics[i],
                Arc::new(TestHandler::ok(calls[i].clone(), Arc::new(Mutex::new(Vec::new())))),
            )
        })
        .collect();
    catalog::reconcile(&pool, &entries).await.unwrap();
    let (xid,): (String,) = sqlx::query_as("SELECT pg_current_xact_id()::text")
        .fetch_one(&pool)
        .await
        .unwrap();
    insert_synthetic_event(&pool, topics[1], &xid, unique_tie()).await;

    let ctx = worker_ctx(&pool, entries, Duration::from_secs(10));
    let probe = ProbeArgs::new(&ctx.subs);
    let mut conn = connect(&ctx.dsn, ctx.handler_timeout).await.unwrap();
    let due: Vec<&str> = due_subs(&ctx, &probe, &mut conn)
        .await
        .unwrap()
        .iter()
        .map(|e| e.spec.id)
        .collect();
    assert_eq!(
        due,
        [subs[1]],
        "the probe must name only the subscription with an event"
    );

    assert_eq!(
        drain_pass_on(&ctx, &probe, None, &mut conn).await,
        (1, 1, true),
        "the pass visits only the due subscription"
    );
    let counts: Vec<u32> = calls.iter().map(|c| c.load(Ordering::SeqCst)).collect();
    assert_eq!(counts, [0, 1, 0]);
    assert!(
        due_subs(&ctx, &probe, &mut conn).await.unwrap().is_empty(),
        "a drained subscription is no longer due"
    );
    assert_eq!(
        drain_pass_on(&ctx, &probe, None, &mut conn).await,
        (0, 0, true),
        "an idle pass visits nothing"
    );

    for (topic, sub) in topics.iter().zip(subs) {
        cleanup(&pool, topic, sub).await;
    }
}

/// The probe applies the frontier: a current-generation event committed behind an older
/// open transaction is not due, and a later pass delivers it once that transaction ends.
#[tokio::test]
async fn probe_hides_an_event_behind_an_open_older_transaction_until_it_ends() {
    let Some(pool) = test_pool().await else { return };
    let topic = unique("worker.probe.frontier");
    let sub_id = unique("worker-probe-frontier");
    let calls = Arc::new(AtomicU32::new(0));
    let e = entry(
        sub_id,
        topic,
        Arc::new(TestHandler::ok(calls.clone(), Arc::new(Mutex::new(Vec::new())))),
    );
    let ctx = worker_ctx(&pool, vec![e], Duration::from_secs(10));
    catalog::reconcile(&pool, &ctx.subs).await.unwrap();
    let probe = ProbeArgs::new(&ctx.subs);
    let mut conn = connect(&ctx.dsn, ctx.handler_timeout).await.unwrap();

    let mut older = pool.begin().await.unwrap();
    sqlx::query("SELECT pg_current_xact_id()")
        .execute(&mut *older)
        .await
        .unwrap();
    append_committed(&pool, topic, r#"{"n":1}"#).await;

    assert!(
        due_subs(&ctx, &probe, &mut conn).await.unwrap().is_empty(),
        "probe exposed an event past the frontier"
    );
    assert_eq!(drain_pass_on(&ctx, &probe, None, &mut conn).await, (0, 0, true));
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    older.commit().await.unwrap();
    let mut delivered = 0;
    for _ in 0..200 {
        let (n, _, healthy) = drain_pass_on(&ctx, &probe, None, &mut conn).await;
        assert!(healthy);
        delivered += n;
        if delivered > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(
        delivered, 1,
        "a later pass must deliver the event once the older transaction ends"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    cleanup(&pool, topic, sub_id).await;
}
