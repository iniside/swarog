use super::*;
use crate::projection::{REASON, STARTER_AMOUNT, STARTER_CURRENCY};
use bus::{AnyTx, Delivery, TxHandler};
use opsapi::{Error, Status};
use sqlx::PgPool;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;
use walletapi::{Movement, MAX_CURRENCY_CODE_BYTES, MAX_IDEMPOTENCY_KEY_BYTES, MAX_MOVEMENT_AMOUNT, MAX_REASON_BYTES};

/// Fallback DSN for the live tests (which otherwise read `DATABASE_URL`).
const DEFAULT_DSN: &str = "postgres://gamebackend:gamebackend@localhost:5432/gamebackend?sslmode=disable";

// ---- Live Postgres integration (the local DB is the test DB) ----------

use testdb::test_pool;

/// Serializes the tests that plant or sweep `wallet.purged_users`: the whole-table
/// `FOR UPDATE SKIP LOCKED` sweep skips rows a sibling's open sweep has locked.
/// The delivery tests take it too, after `STARTER_SUB_LOCK`: their delivery (hand-driven or
/// plane) runs the real tombstone and sweep subscriptions over the shared log, where any
/// running scheduler appends `user-purge` fires.
pub(crate) static DB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn ensure_schema(pool: &PgPool) {
    let dsn = std::env::var("DATABASE_URL").unwrap_or_else(|_| DEFAULT_DSN.to_string());
    asyncevents::Plane::new(pool.clone(), dsn)
        .unwrap()
        .migrate()
        .await
        .unwrap();
    let ctx = Context::with_db(pool.clone());
    let w = WalletModule::new();
    w.register(&ctx).unwrap();
    w.migrate(&ctx).await.unwrap();
}

/// Builds a real durable plane over the live pool (schema migrated via
/// `ensure_schema`), then registers `WalletModule` against a `Context` carrying that
/// plane's transport — so `apply_on`'s `emit_tx` is a REAL durable append, not a
/// no-op. Returns the ctx (kept alive; owns the bus) and the concrete `Service`
/// fetched through the module's own `register()`, never hand-assembled from private
/// fields.
pub(crate) async fn wired(pool: &PgPool) -> (Context, Arc<Service>) {
    ensure_schema(pool).await;
    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
    let w = WalletModule::new();
    w.register(&ctx).unwrap();
    let svc = w.svc();
    (ctx, svc)
}

/// The accounts `Directory` stand-in: it knows exactly `known` (canonical spellings), and
/// `None` fails every call the way an unreachable accounts peer does.
pub(crate) struct FakeDirectory(pub(crate) Option<Vec<String>>);

#[async_trait]
impl accountsapi::Directory for FakeDirectory {
    async fn users_by_id(&self, ids: Vec<String>) -> Result<Vec<accountsapi::UserSummary>, Error> {
        let known = self.0.as_ref().ok_or_else(|| Error::internal("directory offline"))?;
        Ok(ids
            .into_iter()
            .filter(|id| known.contains(id))
            .map(|user_id| accountsapi::UserSummary {
                user_id,
                ..Default::default()
            })
            .collect())
    }

    async fn find_by_handle(&self, _handle: String) -> Result<Option<accountsapi::UserSummary>, Error> {
        self.0
            .as_ref()
            .map(|_| None)
            .ok_or_else(|| Error::internal("directory offline"))
    }
}

/// Sets `svc`'s directory to a [`FakeDirectory`] (as `init` would from the registry).
pub(crate) fn with_directory(svc: &Service, known: Option<&[&str]>) {
    let fake = FakeDirectory(known.map(|ids| ids.iter().map(|id| id.to_string()).collect()));
    svc.directory
        .set(Arc::new(fake) as Arc<dyn accountsapi::Directory>)
        .unwrap_or_else(|_| panic!("directory OnceLock set once"));
}

/// A fresh random user_id (a valid uuid) so parallel test runs never collide.
pub(crate) async fn unique_user(pool: &PgPool) -> String {
    let (id,): (String,) = sqlx::query_as("SELECT gen_random_uuid()::text")
        .fetch_one(pool)
        .await
        .unwrap();
    id
}

/// A fresh currency row (code well under the 32-byte cap) — most movement tests
/// need one to satisfy `balances_currency_fkey`.
pub(crate) async fn unique_currency(pool: &PgPool) -> String {
    let (suffix,): (String,) = sqlx::query_as("SELECT substr(gen_random_uuid()::text, 1, 12)")
        .fetch_one(pool)
        .await
        .unwrap();
    let code = format!("t{suffix}");
    sqlx::query(
        "INSERT INTO wallet.currencies (code, display_name, kind, decimals) \
         VALUES ($1, $1, 'soft', 0)",
    )
    .bind(&code)
    .execute(pool)
    .await
    .unwrap();
    code
}

/// A process-unique idempotency key — no DB round trip needed, only uniqueness
/// within this test binary (parallel `#[tokio::test]`s run in the same process).
static KEY_COUNTER: AtomicU64 = AtomicU64::new(0);
fn unique_key(prefix: &str) -> String {
    let n = KEY_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{n}-{}", std::process::id())
}

pub(crate) async fn cleanup(pool: &PgPool, users: &[&str], currencies: &[&str]) {
    for pid in users {
        let _ = sqlx::query("DELETE FROM wallet.ledger WHERE user_id = $1::uuid")
            .bind(pid)
            .execute(pool)
            .await;
        let _ = sqlx::query("DELETE FROM wallet.balances WHERE user_id = $1::uuid")
            .bind(pid)
            .execute(pool)
            .await;
        let _ = asyncevents::testing::cleanup_events(pool, "user_id", pid).await;
    }
    for code in currencies {
        let _ = sqlx::query("DELETE FROM wallet.currencies WHERE code = $1")
            .bind(code)
            .execute(pool)
            .await;
    }
}

fn movement(key: &str, user_id: &str, currency: &str, amount: i64, reason: &str) -> Movement {
    Movement {
        idempotency_key: key.into(),
        user_id: user_id.into(),
        currency: currency.into(),
        amount,
        reason: reason.into(),
    }
}

// ---- 1: pool-path movements ---------------------------------------------

/// A credit then a debit each write their own ledger row, and each row's
/// `balance_after` matches the balance at that point — the D3 write shape end to end.
#[tokio::test]
async fn credit_then_debit_moves_balance_and_writes_ledger() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let currency = unique_currency(&pool).await;
    let pid = unique_user(&pool).await;

    let credit_key = unique_key("credit");
    let balance = svc
        .credit(movement(&credit_key, &pid, &currency, 100, "topup"))
        .await
        .unwrap();
    assert_eq!(balance, 100);

    let debit_key = unique_key("debit");
    let balance = svc
        .debit(movement(&debit_key, &pid, &currency, 40, "spend"))
        .await
        .unwrap();
    assert_eq!(balance, 60);

    let rows: Vec<(String, i64)> = sqlx::query_as(
        "SELECT idempotency_key, balance_after FROM wallet.ledger \
          WHERE user_id = $1::uuid ORDER BY seq",
    )
    .bind(&pid)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows, vec![(credit_key, 100), (debit_key, 60)]);

    cleanup(&pool, &[&pid], &[&currency]).await;
}

// ---- 2: duplicate-key replay licenses #[retry_safe] ---------------------

/// A replayed key returns the ORIGINAL call's stored `balance_after`, even when a
/// DIFFERENT movement landed on the same balance in between. A "re-read the current
/// balance" implementation would return the post-second-credit balance here instead
/// — exactly the divergence that would make `#[retry_safe]` unsafe (D4).
#[tokio::test]
async fn duplicate_key_same_movement_returns_the_original_balance_after() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let currency = unique_currency(&pool).await;
    let pid = unique_user(&pool).await;
    let key = unique_key("dup-same");
    let m = movement(&key, &pid, &currency, 100, "promo");

    let first = svc.credit(m.clone()).await.unwrap();
    assert_eq!(first, 100);

    // A DIFFERENT movement moves the balance in between — the replay must not
    // observe it.
    svc.credit(movement(&unique_key("other"), &pid, &currency, 500, "unrelated"))
        .await
        .unwrap();

    let replay = svc.credit(m).await.unwrap();
    assert_eq!(
        replay, first,
        "a replay must return the ORIGINAL balance_after, not a re-read of the live balance"
    );

    // Same key, same movement, but the user id spelled DIFFERENTLY (uppercase) —
    // `service::user_id_eq` is what recognizes these as the SAME user rather than
    // reporting `Conflict`, which would push the caller to mint a fresh key and move
    // the money twice. Reducing `user_id_eq` to `a == b` fails ONLY this assertion.
    let respelled = movement(&key, &pid.to_uppercase(), &currency, 100, "promo");
    let replay_respelled = svc
        .credit(respelled)
        .await
        .expect("a differently-spelled but equal user_id must still be recognized as the SAME replay");
    assert_eq!(
        replay_respelled, first,
        "a respelled replay must return the ORIGINAL balance_after too"
    );

    let (rows,): (i64,) = sqlx::query_as("SELECT count(*) FROM wallet.ledger WHERE idempotency_key = $1")
        .bind(&key)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        rows, 1,
        "neither replay (identical spelling nor respelled) may write a second ledger row for the key"
    );

    cleanup(&pool, &[&pid], &[&currency]).await;
}

// ---- 3: duplicate key, different movement ---------------------------------

/// A resubmit under the same key with a DIFFERENT movement is `Conflict` (409), never
/// a silent success — including the `reason`-only variant, which pins rev 4's
/// widened `(user, currency, delta, reason)` identity: a narrower
/// `(user, currency, delta)` comparison would let this one through as a Duplicate.
#[tokio::test]
async fn duplicate_key_different_movement_is_409() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let currency = unique_currency(&pool).await;
    let pid = unique_user(&pool).await;

    let key_amount = unique_key("dup-diff-amount");
    svc.credit(movement(&key_amount, &pid, &currency, 100, "promo"))
        .await
        .unwrap();
    let err = svc
        .credit(movement(&key_amount, &pid, &currency, 200, "promo"))
        .await
        .unwrap_err();
    assert_eq!(err.status, Status::Conflict);
    assert!(err.msg.contains("different movement"), "msg = {}", err.msg);

    // Same user/currency/delta, DIFFERENT reason — the branch a narrow identity
    // tuple would silently swallow as a Duplicate.
    let key_reason = unique_key("dup-diff-reason");
    svc.credit(movement(&key_reason, &pid, &currency, 100, "promo"))
        .await
        .unwrap();
    let err = svc
        .credit(movement(&key_reason, &pid, &currency, 100, "refund"))
        .await
        .unwrap_err();
    assert_eq!(
        err.status,
        Status::Conflict,
        "same amount/currency but a DIFFERENT reason must still be a 409, not a silent success"
    );

    let (rows,): (i64,) = sqlx::query_as("SELECT count(*) FROM wallet.ledger WHERE idempotency_key = $1")
        .bind(&key_reason)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows, 1, "the rejected resubmit must not overwrite or add a row");

    // Same user/amount/reason, DIFFERENT currency — `same_movement`'s `currency`
    // conjunct. Deleting it would let this resubmit collapse into a `Duplicate`
    // carrying the FIRST currency's stored balance, for a movement naming a second
    // currency the caller never got an answer for.
    let other_currency = unique_currency(&pool).await;
    let key_currency = unique_key("dup-diff-currency");
    svc.credit(movement(&key_currency, &pid, &currency, 100, "promo"))
        .await
        .unwrap();
    let err = svc
        .credit(movement(&key_currency, &pid, &other_currency, 100, "promo"))
        .await
        .unwrap_err();
    assert_eq!(
        err.status,
        Status::Conflict,
        "same user/amount/reason but a DIFFERENT currency must still be a 409"
    );

    // Same currency/amount/reason, DIFFERENT user — `same_movement`'s `user_id`
    // conjunct (via `user_id_eq`). Deleting it would let a key minted for one
    // user collapse a second user's movement into a `Duplicate` carrying the
    // FIRST user's balance.
    let other_pid = unique_user(&pool).await;
    let key_user = unique_key("dup-diff-user");
    svc.credit(movement(&key_user, &pid, &currency, 100, "promo"))
        .await
        .unwrap();
    let err = svc
        .credit(movement(&key_user, &other_pid, &currency, 100, "promo"))
        .await
        .unwrap_err();
    assert_eq!(
        err.status,
        Status::Conflict,
        "same currency/amount/reason but a DIFFERENT user must still be a 409"
    );

    cleanup(&pool, &[&pid, &other_pid], &[&currency, &other_currency]).await;
}

// ---- 4: concurrent replay hits the in-tx re-verify arm ---------------------

/// Two concurrent `credit`s sharing one key: exactly one ledger row and a
/// single-application balance. Unlike the sequential duplicate test, this is the
/// only test that can land BOTH callers racing `INSERT ... ON CONFLICT DO NOTHING`
/// at once, driving the losing caller through the in-tx re-`SELECT` arm (D3 step 2)
/// under real contention rather than a call already known to be second.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_same_key_credits_apply_once() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let currency = unique_currency(&pool).await;
    let pid = unique_user(&pool).await;
    let key = unique_key("concurrent");
    let m = movement(&key, &pid, &currency, 77, "concurrent-credit");

    let a = tokio::spawn({
        let svc = svc.clone();
        let m = m.clone();
        async move { svc.credit(m).await }
    });
    let b = tokio::spawn({
        let svc = svc.clone();
        let m = m.clone();
        async move { svc.credit(m).await }
    });
    let ra = a.await.unwrap().unwrap();
    let rb = b.await.unwrap().unwrap();
    assert_eq!(ra, 77);
    assert_eq!(
        rb, 77,
        "the losing concurrent call must replay the SAME balance_after, not a fresh read"
    );

    let (rows,): (i64,) = sqlx::query_as("SELECT count(*) FROM wallet.ledger WHERE idempotency_key = $1")
        .bind(&key)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        rows, 1,
        "exactly one ledger row despite two concurrent callers sharing a key"
    );

    let (balance,): (i64,) =
        sqlx::query_as("SELECT amount FROM wallet.balances WHERE user_id = $1::uuid AND currency = $2")
            .bind(&pid)
            .bind(&currency)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(balance, 77, "the balance must reflect a SINGLE application, not two");

    cleanup(&pool, &[&pid], &[&currency]).await;
}

// ---- 4b: apply_on's OWN validation (not the wrapper's) ---------------------

/// Calls `Service::apply_on` DIRECTLY on a pool connection with `sign = +1` and a
/// negative amount. `credit`/`debit` cannot reach this branch — `Service::apply`
/// validates before ever calling `apply_on` — so this is the only test in the tree
/// that proves the authority validates itself. Pre-fix (validation only in the pool
/// wrapper) this exact call would have inserted a ledger row and DEBITED a balance
/// while publishing whatever `reason` the caller supplied.
#[tokio::test]
async fn apply_on_rejects_a_negative_or_zero_amount() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let currency = unique_currency(&pool).await;
    let pid = unique_user(&pool).await;
    let key = unique_key("neg-direct");
    let m = movement(&key, &pid, &currency, -500, "admin-grant");

    let mut conn = pool.acquire().await.unwrap();
    let err = svc
        .apply_on(&mut conn, &m, 1)
        .await
        .expect_err("apply_on must reject a non-positive amount itself, not rely on a caller");
    assert_eq!(err.status, Status::Invalid);
    drop(conn);

    let (rows,): (i64,) = sqlx::query_as("SELECT count(*) FROM wallet.ledger WHERE idempotency_key = $1")
        .bind(&key)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows, 0, "a rejected movement must write no ledger row");

    let balance: Option<(i64,)> =
        sqlx::query_as("SELECT amount FROM wallet.balances WHERE user_id = $1::uuid AND currency = $2")
            .bind(&pid)
            .bind(&currency)
            .fetch_optional(&pool)
            .await
            .unwrap();
    assert!(
        balance.is_none(),
        "the balance must be untouched (no row at all) by a rejected movement"
    );

    cleanup(&pool, &[&pid], &[&currency]).await;
}

// ---- 4c: ledger seq is stamped under the balance lock, not at insert time --

/// Two `apply_on` calls on one `(user, currency)` from TWO connections, interleaved
/// so the SECOND caller's ledger INSERT-through-commit lands entirely before the
/// FIRST caller finishes: T1 claims its key and stalls before touching the balance;
/// T2 runs a full `apply_on` (claim, balance update, `seq` stamp) and commits; only
/// then does T1 apply its own balance delta and stamp its `seq`. `ORDER BY seq` must
/// then be non-decreasing in `balance_after` for this credit-only pair — T2's row
/// must sort BEFORE T1's despite T1 having inserted first. This fails against an
/// insert-time `bigserial` default, which would freeze T1's `seq` as the lower of
/// the two (its ledger row round-tripped first) and report the running balance going
/// DOWN on a credit.
#[tokio::test]
async fn ledger_seq_order_matches_balance_order() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let currency = unique_currency(&pool).await;
    let pid = unique_user(&pool).await;
    let key1 = unique_key("seq-t1");
    let key2 = unique_key("seq-t2");

    let mut tx1 = pool.begin().await.unwrap();
    let (ledger_id1, canonical_pid) = svc
        .store
        .insert_ledger_tx(&mut tx1, &key1, &pid, &currency, 100, "credit-t1")
        .await
        .unwrap()
        .expect("T1's ledger insert must win its own fresh key");

    // T2 runs a FULL apply_on and commits BEFORE T1 finishes.
    let m2 = movement(&key2, &pid, &currency, 50, "credit-t2");
    let mut tx2 = pool.begin().await.unwrap();
    let outcome2 = svc.apply_on(&mut tx2, &m2, 1).await.unwrap();
    assert_eq!(outcome2, Outcome::Applied(50));
    tx2.commit().await.unwrap();

    // T1 finishes last: its balance UPDATE observes T2's committed +50, and its
    // `seq` is stamped (`nextval`) AFTER T2's.
    let balance1 = svc
        .store
        .apply_balance_tx(&mut tx1, &pid, &currency, 100)
        .await
        .unwrap();
    assert_eq!(balance1, 150);
    svc.store
        .set_balance_after_tx(&mut tx1, &ledger_id1, balance1)
        .await
        .unwrap();
    tx1.commit().await.unwrap();

    let rows: Vec<(i64,)> = sqlx::query_as(
        "SELECT balance_after FROM wallet.ledger \
          WHERE user_id = $1::uuid AND currency = $2 ORDER BY seq",
    )
    .bind(&canonical_pid)
    .bind(&currency)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        rows,
        vec![(50,), (150,)],
        "T2's row (balance_after=50) must sort BEFORE T1's (balance_after=150): T2 \
         committed first despite T1 having inserted its ledger row first, got {rows:?}"
    );

    cleanup(&pool, &[&pid], &[&currency]).await;
}

// ---- 4d: two first-ever credits, the fallback INSERT's DO UPDATE arm -------

/// Two first-ever credits for the SAME `(user, currency)` — no balance row exists
/// before either starts — driven concurrently over TWO open transactions/connections
/// via `tokio::join!` (structured, not a `tokio::spawn` race): both calls to the REAL
/// `Store::apply_balance_tx` miss the UPDATE (neither row is visible to the other
/// yet), so both reach the fallback `INSERT ... ON CONFLICT DO UPDATE`. Whichever
/// commits first creates the row and returns its OWN delta; the other's INSERT blocks
/// on that uncommitted row at the Postgres level and, once the winner commits,
/// resolves through the `DO UPDATE` arm, returning the SUMMED total rather than being
/// lost. This is the arm `Store::apply_balance_tx`'s own doc comment names ("two
/// concurrent ones both miss the UPDATE ... neither is lost") and nothing else in the
/// suite drives it — every other credit test targets either an EXISTING row or a
/// single caller.
#[tokio::test]
async fn concurrent_first_ever_credits_both_land_via_do_update() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let currency = unique_currency(&pool).await;
    let pid = unique_user(&pool).await;

    let mut tx1 = pool.begin().await.unwrap();
    let mut tx2 = pool.begin().await.unwrap();

    let t1 = async {
        let balance = svc.store.apply_balance_tx(&mut tx1, &pid, &currency, 30).await.unwrap();
        tx1.commit().await.unwrap();
        balance
    };
    let t2 = async {
        let balance = svc.store.apply_balance_tx(&mut tx2, &pid, &currency, 70).await.unwrap();
        tx2.commit().await.unwrap();
        balance
    };
    let (b1, b2) = tokio::join!(t1, t2);

    // One caller took the fresh-INSERT path (its OWN delta only); the other took the
    // DO UPDATE arm (the SUMMED total) — whichever order Postgres resolved the lock
    // in. Both other outcomes (either seeing only their own delta, or the row ending
    // up short) are exactly the "lost update" this arm exists to prevent.
    assert!(
        (b1 == 30 && b2 == 100) || (b1 == 100 && b2 == 70),
        "one caller must see its own delta (the fresh INSERT), the other the summed \
         total (the DO UPDATE arm); got b1={b1} b2={b2}"
    );

    let (balance,): (i64,) =
        sqlx::query_as("SELECT amount FROM wallet.balances WHERE user_id = $1::uuid AND currency = $2")
            .bind(&pid)
            .bind(&currency)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        balance, 100,
        "both concurrent first-ever credits must land in the row — neither lost"
    );

    cleanup(&pool, &[&pid], &[&currency]).await;
}

// ---- 5: the balance CHECK, not the aborted-tx trap -------------------------

/// A debit against a MISSING balance row (no prior credit) for a KNOWN currency.
/// Since c712936 this never reaches any CHECK constraint at all — a debit's
/// missing-row UPDATE never falls to the fallback INSERT (`store.rs`'s own doc
/// comment on `apply_balance_tx` says so explicitly). The 409 here is decided
/// ENTIRELY in Rust by `apply_balance_tx`'s `currency_exists_tx` probe (known
/// currency, no row => `BalanceError::OutOfRange`, mapped to `Conflict`) — proving
/// that mapping is this test's job, not proving any CHECK fired. No key is
/// consumed, so the SAME key succeeds once the balance covers it.
#[tokio::test]
async fn debit_beyond_balance_is_409_and_consumes_no_key() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let currency = unique_currency(&pool).await;
    let pid = unique_user(&pool).await;
    let key = unique_key("overdraw");
    let m = movement(&key, &pid, &currency, 50, "overdraw");

    let err = svc.debit(m.clone()).await.unwrap_err();
    assert_eq!(
        err.status,
        Status::Conflict,
        "the balance CHECK must surface as Conflict (409), never Internal"
    );

    let (rows,): (i64,) = sqlx::query_as("SELECT count(*) FROM wallet.ledger WHERE idempotency_key = $1")
        .bind(&key)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows, 0, "a rejected debit must not consume the idempotency key");

    svc.credit(movement(&unique_key("topup"), &pid, &currency, 100, "topup"))
        .await
        .unwrap();

    let balance = svc.debit(m).await.unwrap();
    assert_eq!(balance, 50, "the same key must succeed once the balance covers it");

    cleanup(&pool, &[&pid], &[&currency]).await;
}

// ---- 5b: the balance CHECK on the UPDATE path itself ------------------------

/// A debit against an EXISTING balance row that would go negative — decided by the
/// CHECK on the RESULTING row of `Store::apply_balance_tx`'s own UPDATE statement.
/// This is the ONLY test in the tree that pins `balances_amount_check`'s LOWER bound
/// at all: drop the CHECK (or widen its lower bound) and only THIS test goes red.
/// Test 5 (`debit_beyond_balance_is_409_and_consumes_no_key`) debits a MISSING row,
/// and since c712936 that path's 409 is decided in Rust by `currency_exists_tx`,
/// never by a CHECK — a debit no longer reaches the fallback INSERT at all, so test
/// 5 would stay green under a dropped CHECK and proves nothing about it.
#[tokio::test]
async fn debit_below_zero_against_an_existing_row_is_409() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let currency = unique_currency(&pool).await;
    let pid = unique_user(&pool).await;

    svc.credit(movement(&unique_key("topup"), &pid, &currency, 100, "topup"))
        .await
        .unwrap();

    let key = unique_key("overdraw-existing");
    let m = movement(&key, &pid, &currency, 300, "overdraw-existing");
    let err = svc.debit(m.clone()).await.unwrap_err();
    assert_eq!(
        err.status,
        Status::Conflict,
        "a debit that would take an EXISTING row negative must be Conflict (409)"
    );

    let (balance,): (i64,) =
        sqlx::query_as("SELECT amount FROM wallet.balances WHERE user_id = $1::uuid AND currency = $2")
            .bind(&pid)
            .bind(&currency)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(balance, 100, "the balance must be untouched by the rejected debit");

    let (rows,): (i64,) = sqlx::query_as("SELECT count(*) FROM wallet.ledger WHERE idempotency_key = $1")
        .bind(&key)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows, 0, "the rejected debit must not consume the idempotency key");

    svc.credit(movement(&unique_key("topup2"), &pid, &currency, 300, "topup2"))
        .await
        .unwrap();
    let balance = svc.debit(m).await.unwrap();
    assert_eq!(balance, 100, "the same key must succeed once the balance covers it");

    cleanup(&pool, &[&pid], &[&currency]).await;
}

// ---- 5c: the balance CHECK's upper bound, credit direction -----------------

/// A credit against an EXISTING row already AT the `1e15` ceiling. Seeded by raw SQL
/// (no caller-facing path can reach the ceiling in one movement — `MAX_MOVEMENT_AMOUNT`
/// is 10^12), so this is the only test in the tree that drives `apply_balance_tx`'s
/// UPDATE into the CHECK's UPPER bound rather than its lower one, which is the entire
/// premise of the design's "a bigint overflow (22003) is unreachable" argument for the
/// credit direction.
#[tokio::test]
async fn credit_past_the_ceiling_is_409() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let currency = unique_currency(&pool).await;
    let pid = unique_user(&pool).await;

    sqlx::query("INSERT INTO wallet.balances (user_id, currency, amount) VALUES ($1::uuid, $2, 1000000000000000)")
        .bind(&pid)
        .bind(&currency)
        .execute(&pool)
        .await
        .unwrap();

    let key = unique_key("ceiling");
    let err = svc
        .credit(movement(&key, &pid, &currency, 1, "over-ceiling"))
        .await
        .unwrap_err();
    assert_eq!(
        err.status,
        Status::Conflict,
        "a credit past balances_amount_check's ceiling must be Conflict (409), never Internal"
    );

    let (balance,): (i64,) =
        sqlx::query_as("SELECT amount FROM wallet.balances WHERE user_id = $1::uuid AND currency = $2")
            .bind(&pid)
            .bind(&currency)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        balance, 1_000_000_000_000_000,
        "the balance must be untouched by the rejected credit"
    );

    let (rows,): (i64,) = sqlx::query_as("SELECT count(*) FROM wallet.ledger WHERE idempotency_key = $1")
        .bind(&key)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows, 0, "a rejected credit must not consume the idempotency key");

    cleanup(&pool, &[&pid], &[&currency]).await;
}

// ---- 6: the FK arm (23503) -------------------------------------------------

#[tokio::test]
async fn unknown_currency_is_400() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let pid = unique_user(&pool).await;

    let err = svc
        .credit(movement(
            &unique_key("unknown-cur"),
            &pid,
            "no-such-currency",
            10,
            "test",
        ))
        .await
        .unwrap_err();
    assert_eq!(err.status, Status::Invalid);
    assert_eq!(err.msg, UNKNOWN_CURRENCY);

    cleanup(&pool, &[&pid], &[]).await;
}

// ---- 6b: the debit direction of the unknown-currency verdict ----------------

/// Before c712936, a debit's missing-row UPDATE fell to the fallback INSERT, whose
/// tentative negative row tripped `balances_amount_check` ahead of the FK trigger, so this
/// exact input answered Conflict (409) where the contract (and the credit direction) promise
/// Invalid (400). The KNOWN-currency debit below pins the OTHER half of the same branch —
/// same "no balance row" starting point, differing ONLY in catalog membership — so the test
/// distinguishes the two verdicts `Store::apply_balance_tx`'s catalog probe decides, rather
/// than merely proving "an error happened".
#[tokio::test]
async fn debit_with_an_unknown_currency_is_400() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let pid = unique_user(&pool).await;

    let err = svc
        .debit(movement(
            &unique_key("debit-unknown-cur"),
            &pid,
            "no-such-currency",
            10,
            "test",
        ))
        .await
        .unwrap_err();
    assert_eq!(
        err.status,
        Status::Invalid,
        "an unknown currency must be Invalid (400) in the debit direction too"
    );
    assert_eq!(err.msg, UNKNOWN_CURRENCY);

    let currency = unique_currency(&pool).await;
    let err = svc
        .debit(movement(&unique_key("debit-known-no-row"), &pid, &currency, 10, "test"))
        .await
        .unwrap_err();
    assert_eq!(
        err.status,
        Status::Conflict,
        "a KNOWN currency with no balance row is Conflict (409) — same input, differing only in catalog membership"
    );
    assert_eq!(err.msg, OUT_OF_RANGE);

    cleanup(&pool, &[&pid], &[&currency]).await;
}

// ---- 7: the malformed-uuid arm (22P02) -------------------------------------

#[tokio::test]
async fn malformed_user_id_is_400() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let currency = unique_currency(&pool).await;

    let err = svc
        .credit(movement(&unique_key("bad-uuid"), "not-a-uuid", &currency, 10, "test"))
        .await
        .unwrap_err();
    assert_eq!(
        err.status,
        Status::Invalid,
        "a malformed user_id must be a 400 (the $n::uuid cast + 22P02 arm), not a 500"
    );

    cleanup(&pool, &[], &[&currency]).await;
}

// ---- 8: durable emit, applied vs replayed ----------------------------------

#[tokio::test]
async fn credit_emits_wallet_changed_once() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let currency = unique_currency(&pool).await;
    let pid = unique_user(&pool).await;

    svc.credit(movement(&unique_key("emit-once"), &pid, &currency, 10, "emit-test"))
        .await
        .unwrap();

    let n = asyncevents::testing::events_count(&pool, "wallet.changed", "user_id", &pid)
        .await
        .unwrap();
    assert_eq!(n, 1, "a single credit must append exactly one wallet.changed event");

    cleanup(&pool, &[&pid], &[&currency]).await;
}

#[tokio::test]
async fn duplicate_credit_emits_no_second_event() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let currency = unique_currency(&pool).await;
    let pid = unique_user(&pool).await;
    let m = movement(&unique_key("emit-dup"), &pid, &currency, 10, "emit-test");

    svc.credit(m.clone()).await.unwrap();
    svc.credit(m).await.unwrap();

    let n = asyncevents::testing::events_count(&pool, "wallet.changed", "user_id", &pid)
        .await
        .unwrap();
    assert_eq!(n, 1, "a replayed key must NOT append a second wallet.changed event");

    cleanup(&pool, &[&pid], &[&currency]).await;
}

// ---- 9: the durable-append-fails direction of the atomic emit -------------

/// THE ATOMIC EMIT PROOF, failure direction: the durable append inside `apply_on`
/// FAILS (injected at the transport seam via `asyncevents::testing::failing_transport`,
/// landing exactly where `apply_on` calls `bus.emit_tx` AFTER the ledger insert and
/// balance update), so the whole pool transaction must roll back — no ledger row and
/// no balance row survive. This is the branch the success tests (1/8) can't reach: it
/// would go green even if the ledger/balance writes committed independently of the
/// event, since those tests never see a failing transport.
#[tokio::test]
async fn event_append_failure_rolls_back_the_balance() {
    let Some(pool) = test_pool().await else { return };
    ensure_schema(&pool).await;
    let currency = unique_currency(&pool).await;
    let pid = unique_user(&pool).await;

    let ctx = Context::with_db_and_transport(pool.clone(), asyncevents::testing::failing_transport());
    let module = WalletModule::new();
    module.register(&ctx).unwrap();
    let svc = module.svc();

    let key = unique_key("emit-fail");
    let err = svc
        .credit(movement(&key, &pid, &currency, 10, "emit-fail-test"))
        .await
        .expect_err("emit_tx append failed, so credit must return Err");
    assert_eq!(
        err.status,
        Status::Internal,
        "a durable-append failure surfaces as Internal"
    );

    let (ledger_rows,): (i64,) = sqlx::query_as("SELECT count(*) FROM wallet.ledger WHERE idempotency_key = $1")
        .bind(&key)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        ledger_rows, 0,
        "the failed durable append must roll back the ledger insert too"
    );

    let balance: Option<(i64,)> =
        sqlx::query_as("SELECT amount FROM wallet.balances WHERE user_id = $1::uuid AND currency = $2")
            .bind(&pid)
            .bind(&currency)
            .fetch_optional(&pool)
            .await
            .unwrap();
    assert!(balance.is_none(), "no balance row must survive a rolled-back movement");

    cleanup(&pool, &[&pid], &[&currency]).await;
}

// ---- 10: validate_movement, no DB ------------------------------------------

/// The three byte caps and the amount bounds (`0`, negative, `i64::MIN`, `i64::MAX`,
/// `MAX_MOVEMENT_AMOUNT + 1`) each reject `Invalid` — no DB required, `validate_movement`
/// returns before any I/O. `i64::MIN` is included as an ordinary bounds case (it does
/// NOT panic here: the sign multiplication that could overflow on `i64::MIN` lives in
/// `apply_on`, downstream of this same guard, and is unreachable with a rejected
/// amount).
#[test]
fn validate_movement_rejects_oversized_fields() {
    let base = movement("k", "11111111-1111-1111-1111-111111111111", "gold", 10, "r");

    let over_key = Movement {
        idempotency_key: "k".repeat(MAX_IDEMPOTENCY_KEY_BYTES + 1),
        ..base.clone()
    };
    assert_eq!(validate_movement(&over_key).unwrap_err().status, Status::Invalid);

    let over_currency = Movement {
        currency: "c".repeat(MAX_CURRENCY_CODE_BYTES + 1),
        ..base.clone()
    };
    assert_eq!(validate_movement(&over_currency).unwrap_err().status, Status::Invalid);

    let over_reason = Movement {
        reason: "r".repeat(MAX_REASON_BYTES + 1),
        ..base.clone()
    };
    assert_eq!(validate_movement(&over_reason).unwrap_err().status, Status::Invalid);

    // The three empty-field branches. `idempotency_key == ""` is the load-bearing one:
    // remove that branch and two DIFFERENT movements sent with an empty key collide on
    // the ledger's `UNIQUE (idempotency_key)`, so the second becomes a false
    // `Duplicate`/409 instead of the `Invalid`/400 this pins.
    let empty_key = Movement {
        idempotency_key: "".into(),
        ..base.clone()
    };
    assert_eq!(validate_movement(&empty_key).unwrap_err().status, Status::Invalid);

    let empty_user = Movement {
        user_id: "".into(),
        ..base.clone()
    };
    assert_eq!(validate_movement(&empty_user).unwrap_err().status, Status::Invalid);

    let whitespace_user = Movement {
        user_id: "   ".into(),
        ..base.clone()
    };
    assert_eq!(
        validate_movement(&whitespace_user).unwrap_err().status,
        Status::Invalid,
        "a whitespace-only user_id must be rejected too (the check is on the trimmed value)"
    );

    let empty_currency = Movement {
        currency: "".into(),
        ..base.clone()
    };
    assert_eq!(validate_movement(&empty_currency).unwrap_err().status, Status::Invalid);

    for amount in [0, -1, i64::MIN, i64::MAX, MAX_MOVEMENT_AMOUNT + 1] {
        let m = Movement { amount, ..base.clone() };
        assert_eq!(
            validate_movement(&m).unwrap_err().status,
            Status::Invalid,
            "amount {amount} must be rejected"
        );
    }

    // The boundary itself must pass.
    let at_cap = Movement {
        amount: MAX_MOVEMENT_AMOUNT,
        ..base.clone()
    };
    assert!(validate_movement(&at_cap).is_ok());
}

// ---- 11: the optional starter grant on `user.registered` (Step 6) ---------
//
// POSTURE A is the property under test: `grant_starter` must never return `Err` for a
// data-quality problem, because an `Err` backs the ONE subscription off and, after 20 of
// them, pauses `wallet.user-registered.v1` for every subsequent user. So each skip
// test carries a non-poisoning proof as well as a "nothing was granted" assertion — the
// two together are what a poisoned handler cannot satisfy.

/// The subscription id `WalletModule::init` registers — an immutable contract, so the
/// tests name it by the same literal the module does rather than deriving it.
const STARTER_SUB: &str = "wallet.user-registered.v1";

/// A TEST-ONLY subscription id (never registered by shipping code — `topiccheck` scans
/// module sources, and this one lives under `#[cfg(test)]`). Its handler always fails; it
/// is the positive control for the non-poisoning assertions.
const DECOY_SUB: &str = "wallet.tests.poison-decoy.v1";

/// The subscription id `WalletModule::init` registers on `user.promoted` (Step 11) —
/// same immutable-contract convention as `STARTER_SUB`.
const PROMOTED_SUB: &str = "wallet.user-promoted.v1";

/// The starter tests share ONE durable subscription row (and reset its checkpoint), so
/// they must not interleave — they serialize on this lock rather than relying on the
/// caller having passed `--test-threads=1`.
static STARTER_SUB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The two starter knobs behind interior mutability, so a test can change them BETWEEN
/// two deliveries with no wallet-side refresh step — which is the whole claim of
/// "no wallet-owned second cache" (D9).
struct FakeConfig {
    currency: Mutex<String>,
    amount: Mutex<i64>,
}

impl FakeConfig {
    fn new(currency: &str, amount: i64) -> Arc<FakeConfig> {
        Arc::new(FakeConfig {
            currency: Mutex::new(currency.into()),
            amount: Mutex::new(amount),
        })
    }
}

impl Config for FakeConfig {
    fn get_string(&self, ns: &str, key: &str, def: &str) -> String {
        if ns == "wallet" && key == "starter_currency" {
            self.currency.lock().unwrap().clone()
        } else {
            def.into()
        }
    }
    fn get_bool(&self, _ns: &str, _key: &str, def: bool) -> bool {
        def
    }
    fn get_int(&self, ns: &str, key: &str, def: i64) -> i64 {
        if ns == "wallet" && key == "starter_amount" {
            *self.amount.lock().unwrap()
        } else {
            def
        }
    }
    fn get(&self, _ns: &str, _key: &str) -> Option<String> {
        None
    }
}

/// A config with NOTHING written: every getter answers the CALLER's compiled default,
/// which is exactly what an operator who never wrote a `wallet/starter_*` row has. It
/// exercises the defaults through the real read path instead of restating them.
struct UnsetConfig;

impl Config for UnsetConfig {
    fn get_string(&self, _ns: &str, _key: &str, def: &str) -> String {
        def.into()
    }
    fn get_bool(&self, _ns: &str, _key: &str, def: bool) -> bool {
        def
    }
    fn get_int(&self, _ns: &str, _key: &str, def: i64) -> i64 {
        def
    }
    fn get(&self, _ns: &str, _key: &str) -> Option<String> {
        None
    }
}

/// Drops the subscription's checkpoint row so the next `reconcile` re-materializes it at
/// `AfterRegistration` = now. Without this a test inherits whatever cursor an earlier run
/// left behind and replays every `user.registered` still in the shared log — foreign
/// payloads this suite makes no claim about.
async fn reset_starter_subscription(pool: &PgPool) {
    sqlx::query("DELETE FROM asyncevents.subscriptions WHERE subscription_id = $1")
        .bind(STARTER_SUB)
        .execute(pool)
        .await
        .unwrap();
}

/// Same purpose as [`reset_starter_subscription`], for the `user.promoted` subscription.
async fn reset_promoted_subscription(pool: &PgPool) {
    sqlx::query("DELETE FROM asyncevents.subscriptions WHERE subscription_id = $1")
        .bind(PROMOTED_SUB)
        .execute(pool)
        .await
        .unwrap();
}

/// Wires the module the way `app::run` does — `register` THEN `init` — over a
/// hand-driven durable transport. `init` is the piece the pool-path fixture (`wired`)
/// deliberately skips, and it is what records the starter subscription.
///
/// The trailing `deliver_all` is ORDERING-CRITICAL, not a warm-up: `AfterRegistration`
/// stamps the cursor with the RECONCILING transaction's xid, and reconcile happens inside
/// `deliver_all`. Reconciling only after the test's `emit_tx` would place the checkpoint
/// PAST the very event under test — which [`deliver_until_consumed`] then reports as a
/// never-consumed event rather than passing vacuously.
async fn wired_for_delivery(
    pool: &PgPool,
    cfg: Arc<dyn Config>,
) -> (Context, Arc<Service>, asyncevents::testing::TestTransport) {
    ensure_schema(pool).await;
    reset_starter_subscription(pool).await;
    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
    ctx.registry().provide::<dyn Config>(key("config", "reader"), cfg);
    let w = WalletModule::new();
    w.register(&ctx).unwrap();
    ctx.registry().provide::<dyn accountsapi::Directory>(
        accountsapi::directory_rpc::REGISTRY_KEY,
        Arc::new(FakeDirectory(Some(Vec::new()))),
    );
    w.init(&ctx).unwrap();
    transport.deliver_all().await.unwrap();
    (ctx, w.svc(), transport)
}

/// Like [`wired_for_delivery`], but for the Step 11 tests that exercise BOTH
/// subscriptions `WalletModule::init` registers: resets `STARTER_SUB` AND
/// `PROMOTED_SUB` so neither inherits a checkpoint an earlier test in this binary
/// left behind.
async fn wired_for_dual_delivery(
    pool: &PgPool,
    cfg: Arc<dyn Config>,
) -> (Context, Arc<Service>, asyncevents::testing::TestTransport) {
    ensure_schema(pool).await;
    reset_starter_subscription(pool).await;
    reset_promoted_subscription(pool).await;
    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
    ctx.registry().provide::<dyn Config>(key("config", "reader"), cfg);
    let w = WalletModule::new();
    w.register(&ctx).unwrap();
    ctx.registry().provide::<dyn accountsapi::Directory>(
        accountsapi::directory_rpc::REGISTRY_KEY,
        Arc::new(FakeDirectory(Some(Vec::new()))),
    );
    w.init(&ctx).unwrap();
    transport.deliver_all().await.unwrap();
    (ctx, w.svc(), transport)
}

/// Appends a durable `user.registered` in its own committed transaction — the shape
/// accounts uses inside its registration store tx.
async fn emit_registered(ctx: &Context, pool: &PgPool, user_id: &str) {
    emit_registered_as(ctx, pool, user_id, accountsevents::providers::PASSWORD).await;
}

/// [`emit_registered`] with an explicit `provider`, for the Step 11 guest-skip /
/// real-provider-still-granted tests.
async fn emit_registered_as(ctx: &Context, pool: &PgPool, user_id: &str, provider: &str) {
    let mut tx = pool.begin().await.unwrap();
    let registered = accountsevents::UserRegistered {
        user_id: user_id.into(),
        display_name: "Test User".into(),
        provider: provider.into(),
    };
    ctx.bus()
        .emit_tx(AnyTx::new(&mut *tx), &accountsevents::USER_REGISTERED, &registered)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

/// Appends a durable `user.promoted` in its own committed transaction — the Step 11
/// counterpart of [`emit_registered_as`].
async fn emit_promoted(ctx: &Context, pool: &PgPool, user_id: &str, from_provider: &str, to_provider: &str) {
    let mut tx = pool.begin().await.unwrap();
    let promoted = accountsevents::UserPromoted {
        user_id: user_id.into(),
        from_provider: from_provider.into(),
        to_provider: to_provider.into(),
    };
    ctx.bus()
        .emit_tx(AnyTx::new(&mut *tx), &accountsevents::USER_PROMOTED, &promoted)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

async fn balance_of(pool: &PgPool, user_id: &str, currency: &str) -> Option<i64> {
    let row: Option<(i64,)> =
        sqlx::query_as("SELECT amount FROM wallet.balances WHERE user_id = $1::uuid AND currency = $2")
            .bind(user_id)
            .bind(currency)
            .fetch_all(pool)
            .await
            .unwrap()
            .into_iter()
            .next();
    row.map(|(amount,)| amount)
}

/// The ledger rows carrying the grant's DETERMINISTIC key — `starter:{user_id}` is what
/// makes a redelivery collapse to `Outcome::Duplicate`, so the key is asserted by being
/// the thing looked up, not by a separate equality.
async fn starter_ledger_rows(pool: &PgPool, user_id: &str) -> Vec<(String, i64, i64, String)> {
    sqlx::query_as(
        "SELECT currency, delta, balance_after, reason FROM wallet.ledger \
          WHERE idempotency_key = $1 ORDER BY seq",
    )
    .bind(format!("starter:{user_id}"))
    .fetch_all(pool)
    .await
    .unwrap()
}

/// THE non-poisoning proof, direct form: a handler that returned `Err` leaves
/// `consecutive_failures = 1` plus a `next_attempt_at` backoff here (`worker::record_failure`),
/// and at 20 it flips `state` to `paused` — withholding the grant from every LATER user.
/// "No grant happened" alone is satisfied by a poisoned handler; this is not.
async fn assert_subscription_unpoisoned(pool: &PgPool) {
    assert_named_subscription_unpoisoned(pool, STARTER_SUB).await;
}

/// Same proof as [`assert_subscription_unpoisoned`], for the `user.promoted`
/// subscription (Step 11).
async fn assert_promoted_subscription_unpoisoned(pool: &PgPool) {
    assert_named_subscription_unpoisoned(pool, PROMOTED_SUB).await;
}

async fn assert_named_subscription_unpoisoned(pool: &PgPool, subscription_id: &str) {
    let (state, failures, last_error): (String, i32, Option<String>) = sqlx::query_as(
        "SELECT state, consecutive_failures, last_error FROM asyncevents.subscriptions \
          WHERE subscription_id = $1",
    )
    .bind(subscription_id)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(state, "active", "{subscription_id} must still be active");
    assert_eq!(
        failures, 0,
        "a data-quality verdict must return Ok(()), never Err; last_error = {last_error:?}"
    );
}

/// How far `subscription_id`'s checkpoint has advanced over THIS test's own events:
/// `(matching events, of those already behind the cursor)` for the `topic` rows whose
/// payload carries `user_id`. The user id is minted per test, so neither number can
/// be moved by what another crate's tests append to the shared log.
async fn checkpoint_progress(pool: &PgPool, subscription_id: &str, topic: &str, user_id: &str) -> (i64, i64) {
    sqlx::query_as(
        "SELECT count(*), \
                count(*) FILTER (WHERE (s.cursor_generation, s.cursor_xid, s.cursor_tie) \
                                       >= (e.generation, e.producer_xid, e.tie_breaker)) \
         FROM asyncevents.events e, asyncevents.subscriptions s \
         WHERE s.subscription_id = $1 AND e.topic = $2 AND e.payload->>'user_id' = $3",
    )
    .bind(subscription_id)
    .bind(topic)
    .bind(user_id)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Drives the hand-driven transport until `subscription_id`'s checkpoint has passed all
/// `copies` of this test's own `topic` event for `user_id`, and proves the delivery
/// was `Ok`: a handler that returns `Err` rolls back to the savepoint and leaves the
/// cursor exactly where it stood.
///
/// A one-shot `deliver_all() == n` cannot serve as that proof — the log and the
/// checkpoint table are shared with every other crate's tests, so the tally
/// OVER-counts (a foreign `user.registered` drained in the same pass) and
/// UNDER-counts (a foreign open transaction pins `pg_snapshot_xmin`, deferring a
/// just-committed event past this pass; see the frontier clause in
/// `worker::deliver_one_on`). The deadline is a hang guard, not a timing assertion:
/// the verdict is checkpoint state, and only a checkpoint that never advances fails.
async fn deliver_until_consumed(
    transport: &asyncevents::testing::TestTransport,
    pool: &PgPool,
    subscription_id: &str,
    topic: &str,
    user_id: &str,
    copies: i64,
) {
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        transport.deliver_all().await.unwrap();
        let (appended, consumed) = checkpoint_progress(pool, subscription_id, topic, user_id).await;
        assert_eq!(
            appended, copies,
            "{user_id} must have exactly {copies} {topic} event(s) in the log"
        );
        if consumed == copies {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{subscription_id} consumed {consumed}/{copies} of {user_id}'s {topic} \
             events — delivery never advanced the checkpoint past them"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// [`deliver_until_consumed`] for `STARTER_SUB`'s topic.
async fn deliver_registrations(
    transport: &asyncevents::testing::TestTransport,
    pool: &PgPool,
    user_id: &str,
    copies: i64,
) {
    deliver_until_consumed(
        transport,
        pool,
        STARTER_SUB,
        accountsevents::USER_REGISTERED.topic(),
        user_id,
        copies,
    )
    .await;
}

/// [`deliver_until_consumed`] for `PROMOTED_SUB`'s topic.
async fn deliver_promotion(transport: &asyncevents::testing::TestTransport, pool: &PgPool, user_id: &str) {
    deliver_until_consumed(
        transport,
        pool,
        PROMOTED_SUB,
        accountsevents::USER_PROMOTED.topic(),
        user_id,
        1,
    )
    .await;
}

/// A currency code that is NOT in the catalog (never inserted).
async fn absent_currency(pool: &PgPool) -> String {
    let (suffix,): (String,) = sqlx::query_as("SELECT substr(gen_random_uuid()::text, 1, 12)")
        .fetch_one(pool)
        .await
        .unwrap();
    format!("x{suffix}")
}

// ---- 11.1: the happy path, over the REAL plane -----------------------------

/// The one starter test driven by a real `asyncevents::Plane` — background pull workers,
/// NOTIFY wake-up, the plane's own delivery sessions — rather than the hand-driven
/// transport the skip tests use. It is the assertion that the subscription `init`
/// registers is actually reachable by the shipped plane, not merely by a test driver;
/// asserting only PRESENCE, it needs no barrier and cannot race.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn starter_grant_credits_a_new_user() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = STARTER_SUB_LOCK.lock().await;
    let _purge_tables = DB_LOCK.lock().await;
    ensure_schema(&pool).await;
    reset_starter_subscription(&pool).await;
    let currency = unique_currency(&pool).await;
    let pid = unique_user(&pool).await;

    let dsn = std::env::var("DATABASE_URL").unwrap_or_else(|_| DEFAULT_DSN.to_string());
    let mut plane = asyncevents::Plane::new(pool.clone(), dsn).unwrap();
    let ctx = Context::with_db_and_transport(pool.clone(), plane.transport());
    ctx.registry().provide::<dyn Config>(
        key("config", "reader"),
        FakeConfig::new(&currency, 250) as Arc<dyn Config>,
    );
    let w = WalletModule::new();
    w.register(&ctx).unwrap();
    ctx.registry().provide::<dyn accountsapi::Directory>(
        accountsapi::directory_rpc::REGISTRY_KEY,
        Arc::new(FakeDirectory(Some(Vec::new()))),
    );
    w.init(&ctx).unwrap();

    // start() reconciles the AfterRegistration checkpoint; the emit must follow it.
    plane.start().await.unwrap();
    emit_registered(&ctx, &pool, &pid).await;

    let mut granted = None;
    for _ in 0..50 {
        if let Some(balance) = balance_of(&pool, &pid, &currency).await {
            granted = Some(balance);
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    plane.stop().await;

    assert_eq!(
        granted,
        Some(250),
        "the plane's own pull workers must land the configured starter grant"
    );
    assert_eq!(
        starter_ledger_rows(&pool, &pid).await,
        vec![(currency.clone(), 250, 250, REASON.to_string())],
        "exactly one ledger row, keyed starter:{pid}, at the configured amount"
    );
    assert_subscription_unpoisoned(&pool).await;

    cleanup(&pool, &[&pid], &[&currency]).await;
}

// ---- 11.2: the feature is OFF unless configured ----------------------------

/// The "optional" half. A config with nothing written makes `starter_spec` answer the
/// compiled defaults, and the empty-currency/zero-amount arm must skip. Change either
/// default to something non-empty and this is the test that goes red — the event IS
/// delivered (the checkpoint passes it), so a green run cannot be explained by
/// "nothing ran".
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn starter_grant_is_off_by_default() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = STARTER_SUB_LOCK.lock().await;
    let _purge_tables = DB_LOCK.lock().await;
    let (ctx, _svc, transport) = wired_for_delivery(&pool, Arc::new(UnsetConfig)).await;
    let pid = unique_user(&pool).await;

    emit_registered(&ctx, &pool, &pid).await;
    deliver_registrations(&transport, &pool, &pid, 1).await;

    let balances: Vec<(String, i64)> =
        sqlx::query_as("SELECT currency, amount FROM wallet.balances WHERE user_id = $1::uuid")
            .bind(&pid)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert!(
        balances.is_empty(),
        "the compiled defaults ({STARTER_CURRENCY:?}, {STARTER_AMOUNT}) must grant nothing, got {balances:?}"
    );
    assert!(
        starter_ledger_rows(&pool, &pid).await.is_empty(),
        "an unconfigured starter grant must not consume its idempotency key either"
    );
    assert_subscription_unpoisoned(&pool).await;

    cleanup(&pool, &[&pid], &[]).await;
}

// ---- 11.3a: the STRUCTURAL half of the by-construction argument ------------

/// The catalog's own CHECK, asserted directly. D9's claim that the handler needs no
/// repeated `validate_movement` rests on a currency row longer than the contract's
/// 32-byte cap being IMPOSSIBLE: such a row would pass `currency_exists_tx` and then be
/// rejected by `validate_movement` inside `apply_on` — an `Err` on the delivery path,
/// which is the one thing posture A forbids. Drop `currencies_code_len_check` and only
/// this test notices.
#[tokio::test]
async fn catalog_rejects_an_oversized_currency_code() {
    let Some(pool) = test_pool().await else { return };
    ensure_schema(&pool).await;
    let code = "c".repeat(MAX_CURRENCY_CODE_BYTES + 1);

    let err = sqlx::query(
        "INSERT INTO wallet.currencies (code, display_name, kind, decimals) \
         VALUES ($1, $1, 'soft', 0)",
    )
    .bind(&code)
    .execute(&pool)
    .await
    .expect_err("a currency code past the contract's byte cap must not be storable");
    let db = err
        .as_database_error()
        .expect("a CHECK violation, not a client-side error");
    assert_eq!(db.code().as_deref(), Some("23514"));
    assert_eq!(
        db.constraint(),
        Some("currencies_code_len_check"),
        "the rejection must come from the length CHECK, not some other constraint"
    );

    let (rows,): (i64,) = sqlx::query_as("SELECT count(*) FROM wallet.currencies WHERE code = $1")
        .bind(&code)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows, 0, "no oversized catalog row may survive");
}

// ---- 11.3b: an absurd configured amount -----------------------------------

/// `starter_amount = i64::MAX`. Without the `amount > MAX_MOVEMENT_AMOUNT` clamp this
/// reaches `apply_on`, whose `validate_movement` answers `Invalid` — which the handler
/// would surface as `Err`, faulting the subscription (D2's overflow arm is the reason the
/// clamp exists at all). The proof is BOTH forms: `consecutive_failures = 0` after the
/// skip, and a second, well-formed registration that still gets delivered and granted —
/// which a backed-off subscription (`next_attempt_at` in the future) could not do.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn starter_grant_skips_an_absurd_configured_amount_without_poisoning() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = STARTER_SUB_LOCK.lock().await;
    let _purge_tables = DB_LOCK.lock().await;
    let currency = unique_currency(&pool).await;
    let cfg = FakeConfig::new(&currency, i64::MAX);
    let (ctx, _svc, transport) = wired_for_delivery(&pool, cfg.clone() as Arc<dyn Config>).await;
    let absurd = unique_user(&pool).await;
    let sane = unique_user(&pool).await;

    emit_registered(&ctx, &pool, &absurd).await;
    deliver_registrations(&transport, &pool, &absurd, 1).await;
    assert!(
        balance_of(&pool, &absurd, &currency).await.is_none(),
        "an out-of-range starter_amount must grant nothing"
    );
    assert!(starter_ledger_rows(&pool, &absurd).await.is_empty());
    assert_subscription_unpoisoned(&pool).await;

    *cfg.amount.lock().unwrap() = 40;
    emit_registered(&ctx, &pool, &sane).await;
    deliver_registrations(&transport, &pool, &sane, 1).await;
    assert_eq!(
        balance_of(&pool, &sane, &currency).await,
        Some(40),
        "one user's bad config must not cost every later user their grant"
    );

    cleanup(&pool, &[&absurd, &sane], &[&currency]).await;
}

// ---- 11.3: a configured currency the catalog does not hold -----------------

/// The `currency_exists_tx` pre-check. Letting the FK fire instead would abort the
/// DELIVERY transaction, after which the plane's checkpoint `UPDATE` fails with 25P02 —
/// so the subscription poisons on the very error posture A means to tolerate. Removing
/// the pre-check leaves the "no grant" assertion below green and turns the two
/// non-poisoning assertions red, which is the point of pairing them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn starter_grant_skips_unknown_currency_without_poisoning() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = STARTER_SUB_LOCK.lock().await;
    let _purge_tables = DB_LOCK.lock().await;
    let absent = absent_currency(&pool).await;
    let cfg = FakeConfig::new(&absent, 75);
    let (ctx, _svc, transport) = wired_for_delivery(&pool, cfg.clone() as Arc<dyn Config>).await;
    let early = unique_user(&pool).await;
    let later = unique_user(&pool).await;

    emit_registered(&ctx, &pool, &early).await;
    deliver_registrations(&transport, &pool, &early, 1).await;
    assert!(
        balance_of(&pool, &early, &absent).await.is_none(),
        "an uncatalogued starter_currency must grant nothing"
    );
    assert!(starter_ledger_rows(&pool, &early).await.is_empty());
    assert_subscription_unpoisoned(&pool).await;

    let currency = unique_currency(&pool).await;
    *cfg.currency.lock().unwrap() = currency.clone();
    emit_registered(&ctx, &pool, &later).await;
    deliver_registrations(&transport, &pool, &later, 1).await;
    assert_eq!(
        balance_of(&pool, &later, &currency).await,
        Some(75),
        "correcting the config must grant the next user, proving the skip cost no backoff"
    );

    cleanup(&pool, &[&early, &later], &[&currency]).await;
}

// ---- 11.3c: a user_id that is not uuid-shaped ----------------------------

/// `is_uuid_text`'s pre-check (`e5df4f7`). Before it existed, this payload reached
/// `apply_on`, whose `$1::uuid` cast on the ledger insert raised 22P02 — an `Err` on the
/// delivery path, poisoning the subscription for every later user. `balance_of`'s own
/// `$1::uuid` cast can't be reused here (it would panic on this input the same way the
/// old handler code faulted), so the "no balance" check below casts the COLUMN to text
/// instead of casting the parameter to uuid.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn starter_grant_skips_a_malformed_user_id_without_poisoning() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = STARTER_SUB_LOCK.lock().await;
    let _purge_tables = DB_LOCK.lock().await;
    let currency = unique_currency(&pool).await;
    let (ctx, _svc, transport) = wired_for_delivery(&pool, FakeConfig::new(&currency, 90) as Arc<dyn Config>).await;
    // Unique per run, and still not uuid-shaped: a fixed literal would leave this test
    // reading log rows its own earlier runs appended.
    let malformed = format!("not-a-uuid-{}", unique_user(&pool).await);
    let malformed = malformed.as_str();
    let sane = unique_user(&pool).await;

    emit_registered(&ctx, &pool, malformed).await;
    deliver_registrations(&transport, &pool, malformed, 1).await;
    let (balances,): (i64,) = sqlx::query_as("SELECT count(*) FROM wallet.balances WHERE user_id::text = $1")
        .bind(malformed)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(balances, 0, "a non-uuid user_id must grant nothing");
    assert!(starter_ledger_rows(&pool, malformed).await.is_empty());
    assert_subscription_unpoisoned(&pool).await;

    emit_registered(&ctx, &pool, &sane).await;
    deliver_registrations(&transport, &pool, &sane, 1).await;
    assert_eq!(
        balance_of(&pool, &sane, &currency).await,
        Some(90),
        "one malformed payload must not cost every later user their grant"
    );

    cleanup(&pool, &[malformed, &sane], &[&currency]).await;
}

// ---- 11.4: at-least-once redelivery ---------------------------------------

/// Two `user.registered` events for the SAME user — the at-least-once shape, driven
/// end to end rather than by calling `grant_starter` twice by hand. The deterministic
/// `starter:{user_id}` key must collapse the second into `Outcome::Duplicate`: one
/// ledger row, a single-application balance, and NO second `wallet.changed` (a consumer
/// of that topic would otherwise see a credit that never happened). The checkpoint is
/// required to pass BOTH copies, so the duplicate is proven to have run and returned
/// `Ok` rather than to have been skipped.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn starter_grant_is_idempotent_across_redelivery() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = STARTER_SUB_LOCK.lock().await;
    let _purge_tables = DB_LOCK.lock().await;
    let currency = unique_currency(&pool).await;
    let (ctx, _svc, transport) = wired_for_delivery(&pool, FakeConfig::new(&currency, 120) as Arc<dyn Config>).await;
    let pid = unique_user(&pool).await;

    emit_registered(&ctx, &pool, &pid).await;
    emit_registered(&ctx, &pool, &pid).await;
    deliver_registrations(&transport, &pool, &pid, 2).await;

    assert_eq!(
        balance_of(&pool, &pid, &currency).await,
        Some(120),
        "the balance must reflect a SINGLE application of the starter grant"
    );
    assert_eq!(
        starter_ledger_rows(&pool, &pid).await.len(),
        1,
        "the deterministic starter key must yield exactly one ledger row"
    );
    let changed = asyncevents::testing::events_count(&pool, "wallet.changed", "user_id", &pid)
        .await
        .unwrap();
    assert_eq!(changed, 1, "the redelivery must not append a second wallet.changed");
    assert_subscription_unpoisoned(&pool).await;

    cleanup(&pool, &[&pid], &[&currency]).await;
}

// ---- 11.4b: the POSITIVE CONTROL for every non-poisoning assertion above ----

/// A second, TEST-ONLY subscription on the same topic whose handler always returns `Err`,
/// delivered in the same pass as wallet's. It is the decoy that proves the instrument:
/// without it, "the checkpoint passed my event" and `consecutive_failures == 0` are
/// assertions nobody has shown can fail, and every skip test above would be "green by
/// absence of errors".
///
/// It pins all three mechanics the skip tests rest on: a faulting handler does NOT move
/// its checkpoint past the event it failed, it DOES leave a `consecutive_failures` +
/// `last_error` trail, and it stops receiving while backed off (the backoff that would
/// withhold the grant from every later user). Wallet's own subscription consumes the
/// same event alongside it — the two checkpoints are independent, which is why one
/// module's poison is one module's problem.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_faulting_handler_does_not_advance_its_checkpoint_and_backs_off() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = STARTER_SUB_LOCK.lock().await;
    let _purge_tables = DB_LOCK.lock().await;
    ensure_schema(&pool).await;
    reset_starter_subscription(&pool).await;
    let _ = sqlx::query("DELETE FROM asyncevents.subscriptions WHERE subscription_id = $1")
        .bind(DECOY_SUB)
        .execute(&pool)
        .await;

    let currency = unique_currency(&pool).await;
    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
    ctx.registry().provide::<dyn Config>(
        key("config", "reader"),
        FakeConfig::new(&currency, 60) as Arc<dyn Config>,
    );
    let w = WalletModule::new();
    w.register(&ctx).unwrap();
    ctx.registry().provide::<dyn accountsapi::Directory>(
        accountsapi::directory_rpc::REGISTRY_KEY,
        Arc::new(FakeDirectory(Some(Vec::new()))),
    );
    w.init(&ctx).unwrap();
    ctx.bus().on_tx(
        bus::SubscriptionSpec {
            id: DECOY_SUB,
            start: bus::StartPosition::AfterRegistration,
        },
        &accountsevents::USER_REGISTERED,
        |_delivery, _e: accountsevents::UserRegistered| {
            Box::pin(async move {
                Err(bus::Error::transport(std::io::Error::other(
                    "decoy handler: always fails",
                )))
            })
        },
    );
    // Reconciles BOTH checkpoints before anything is emitted.
    transport.deliver_all().await.unwrap();

    let first = unique_user(&pool).await;
    emit_registered(&ctx, &pool, &first).await;
    deliver_registrations(&transport, &pool, &first, 1).await;
    let (_, decoyed) = checkpoint_progress(&pool, DECOY_SUB, accountsevents::USER_REGISTERED.topic(), &first).await;
    assert_eq!(
        decoyed, 0,
        "one event, two subscriptions: wallet's Ok delivery moved its checkpoint past it \
         and the decoy's Err did not — which is exactly what the skip tests read as \
         `delivered`"
    );
    assert_eq!(balance_of(&pool, &first, &currency).await, Some(60));
    assert_subscription_unpoisoned(&pool).await;

    let (state, failures, last_error): (String, i32, Option<String>) = sqlx::query_as(
        "SELECT state, consecutive_failures, last_error FROM asyncevents.subscriptions \
          WHERE subscription_id = $1",
    )
    .bind(DECOY_SUB)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(state, "active", "one failure backs off, it does not pause yet");
    assert!(
        failures >= 1,
        "a handler that returns Err DOES move consecutive_failures — so the `== 0` \
         assertions above are not vacuous"
    );
    assert!(last_error.is_some(), "the failure is recorded, not swallowed");

    let second = unique_user(&pool).await;
    emit_registered(&ctx, &pool, &second).await;
    deliver_registrations(&transport, &pool, &second, 1).await;
    let (_, decoyed) = checkpoint_progress(&pool, DECOY_SUB, accountsevents::USER_REGISTERED.topic(), &second).await;
    assert_eq!(
        decoyed, 0,
        "the SECOND user reaches wallet but NOT the decoy, still stuck on the event it \
         failed — the mechanism that would have cost every later user their grant had \
         the handler Err'd"
    );
    assert_eq!(balance_of(&pool, &second, &currency).await, Some(60));

    let _ = sqlx::query("DELETE FROM asyncevents.subscriptions WHERE subscription_id = $1")
        .bind(DECOY_SUB)
        .execute(&pool)
        .await;
    cleanup(&pool, &[&first, &second], &[&currency]).await;
}

// ---- 11.5: the knobs are read live, per delivery ---------------------------

/// The config is re-read on EVERY delivery — D9's "no wallet-owned second cache". A
/// wallet-side snapshot taken at `init` (or memoized on first use) would grant the second
/// user the FIRST user's amount, and only this test would notice.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn starter_grant_reflects_a_live_config_change() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = STARTER_SUB_LOCK.lock().await;
    let _purge_tables = DB_LOCK.lock().await;
    let currency = unique_currency(&pool).await;
    let cfg = FakeConfig::new(&currency, 100);
    let (ctx, _svc, transport) = wired_for_delivery(&pool, cfg.clone() as Arc<dyn Config>).await;
    let first = unique_user(&pool).await;
    let second = unique_user(&pool).await;

    emit_registered(&ctx, &pool, &first).await;
    deliver_registrations(&transport, &pool, &first, 1).await;
    assert_eq!(balance_of(&pool, &first, &currency).await, Some(100));

    *cfg.amount.lock().unwrap() = 300;
    emit_registered(&ctx, &pool, &second).await;
    deliver_registrations(&transport, &pool, &second, 1).await;
    assert_eq!(
        balance_of(&pool, &second, &currency).await,
        Some(300),
        "the second grant must use the CURRENT config value, with no refresh step"
    );
    assert_eq!(
        balance_of(&pool, &first, &currency).await,
        Some(100),
        "the config change must not retroactively touch the already-granted user"
    );
    assert_subscription_unpoisoned(&pool).await;

    cleanup(&pool, &[&first, &second], &[&currency]).await;
}

// ---- 11.6: the grant's moved trigger (Step 11 — guest skip / promotion) ----
//
// `wallet.user-registered.v1` now skips a `guest` provider; a new
// `wallet.user-promoted.v1` calls the same `grant_starter` on `user.promoted`.
// Both use the deterministic `starter:{user_id}` key.

/// The branch decision 3 exists for: a GUEST registration must grant nothing, proven
/// AFTER the subscription's checkpoint has demonstrably passed this user's own
/// registration event — not by an assertion that merely hasn't seen anything happen yet. Deleting the `e.provider == accountsevents::providers::GUEST`
/// skip in `WalletModule::init` is exactly what turns this red: the guest user would
/// then carry a `starter:{guest}` ledger row.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn guest_registration_grants_nothing_even_after_delivery_settles() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = STARTER_SUB_LOCK.lock().await;
    let _purge_tables = DB_LOCK.lock().await;
    let currency = unique_currency(&pool).await;
    let (ctx, _svc, transport) =
        wired_for_dual_delivery(&pool, FakeConfig::new(&currency, 200) as Arc<dyn Config>).await;
    let guest = unique_user(&pool).await;

    emit_registered_as(&ctx, &pool, &guest, accountsevents::providers::GUEST).await;
    deliver_registrations(&transport, &pool, &guest, 1).await;

    assert!(
        balance_of(&pool, &guest, &currency).await.is_none(),
        "a guest registration must grant nothing"
    );
    assert!(
        starter_ledger_rows(&pool, &guest).await.is_empty(),
        "a guest registration must not consume the starter:{guest} idempotency key either"
    );
    assert_subscription_unpoisoned(&pool).await;

    cleanup(&pool, &[&guest], &[&currency]).await;
}

/// `user.promoted` grants exactly one ledger row at the configured amount — the new
/// subscription this step adds. Deleting the `wallet.user-promoted.v1` handler (or its
/// `grant_starter` call) is what turns this red.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn promotion_grants_the_starter_amount() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = STARTER_SUB_LOCK.lock().await;
    let _purge_tables = DB_LOCK.lock().await;
    let currency = unique_currency(&pool).await;
    let (ctx, _svc, transport) =
        wired_for_dual_delivery(&pool, FakeConfig::new(&currency, 300) as Arc<dyn Config>).await;
    let pid = unique_user(&pool).await;

    emit_promoted(
        &ctx,
        &pool,
        &pid,
        accountsevents::providers::GUEST,
        accountsevents::providers::EPIC,
    )
    .await;
    deliver_promotion(&transport, &pool, &pid).await;

    assert_eq!(balance_of(&pool, &pid, &currency).await, Some(300));
    assert_eq!(
        starter_ledger_rows(&pool, &pid).await,
        vec![(currency.clone(), 300, 300, REASON.to_string())],
        "exactly one ledger row, keyed starter:{pid}"
    );
    assert_promoted_subscription_unpoisoned(&pool).await;

    cleanup(&pool, &[&pid], &[&currency]).await;
}

/// The regression this step most risks: a DIRECT registration with a real (non-guest)
/// provider must still be granted at registration — moving the grant wholly onto
/// promotion would silently stop granting every normal registration. Making the
/// registration handler skip every provider (not just `guest`) is what turns this red.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn direct_registration_with_a_real_provider_is_still_granted() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = STARTER_SUB_LOCK.lock().await;
    let _purge_tables = DB_LOCK.lock().await;
    let currency = unique_currency(&pool).await;
    let (ctx, _svc, transport) =
        wired_for_dual_delivery(&pool, FakeConfig::new(&currency, 150) as Arc<dyn Config>).await;
    let pid = unique_user(&pool).await;

    emit_registered_as(&ctx, &pool, &pid, accountsevents::providers::EPIC).await;
    deliver_registrations(&transport, &pool, &pid, 1).await;

    assert_eq!(balance_of(&pool, &pid, &currency).await, Some(150));
    assert_eq!(
        starter_ledger_rows(&pool, &pid).await,
        vec![(currency.clone(), 150, 150, REASON.to_string())],
        "exactly one ledger row, keyed starter:{pid}"
    );
    assert_subscription_unpoisoned(&pool).await;

    cleanup(&pool, &[&pid], &[&currency]).await;
}

/// A user who registers as a guest (skipped, no grant) and is later promoted (granted)
/// ends the full lifecycle with exactly one ledger row. NOTE on what this pins and what
/// it does not: because the guest leg never calls `grant_starter` at all, this alone does
/// NOT prove the shared key collapses two live grant attempts — that is
/// [`the_starter_key_is_shared_across_both_subscriptions`] below. This test pins the
/// ordinary end-to-end lifecycle: it goes red if either subscription stops firing for
/// this user (e.g. a checkpoint left past the promotion event).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_user_who_registers_as_guest_then_gets_promoted_is_granted_once() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = STARTER_SUB_LOCK.lock().await;
    let _purge_tables = DB_LOCK.lock().await;
    let currency = unique_currency(&pool).await;
    let (ctx, _svc, transport) =
        wired_for_dual_delivery(&pool, FakeConfig::new(&currency, 80) as Arc<dyn Config>).await;
    let pid = unique_user(&pool).await;

    emit_registered_as(&ctx, &pool, &pid, accountsevents::providers::GUEST).await;
    emit_promoted(
        &ctx,
        &pool,
        &pid,
        accountsevents::providers::GUEST,
        accountsevents::providers::GOOGLE,
    )
    .await;
    deliver_registrations(&transport, &pool, &pid, 1).await;
    deliver_promotion(&transport, &pool, &pid).await;

    assert_eq!(balance_of(&pool, &pid, &currency).await, Some(80));
    assert_eq!(
        starter_ledger_rows(&pool, &pid).await.len(),
        1,
        "the full guest-then-promoted lifecycle must leave exactly one ledger row"
    );
    assert_subscription_unpoisoned(&pool).await;
    assert_promoted_subscription_unpoisoned(&pool).await;

    cleanup(&pool, &[&pid], &[&currency]).await;
}

/// The genuine by-construction proof of the shared `starter:{user_id}` key: a
/// real-provider registration (grants via `wallet.user-registered.v1`) followed by a
/// promotion for the SAME user (grants again via `wallet.user-promoted.v1`) must
/// collapse to one ledger row and one `wallet.changed` — the second `grant_starter` call
/// hits `Outcome::Duplicate`. Changing the promoted handler's key derivation (e.g. to
/// `format!("promo:{user_id}")` instead of reusing `starter:{user_id}`) is what turns
/// this red: it would double-credit the user instead of collapsing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_starter_key_is_shared_across_both_subscriptions() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = STARTER_SUB_LOCK.lock().await;
    let _purge_tables = DB_LOCK.lock().await;
    let currency = unique_currency(&pool).await;
    let (ctx, _svc, transport) =
        wired_for_dual_delivery(&pool, FakeConfig::new(&currency, 55) as Arc<dyn Config>).await;
    let pid = unique_user(&pool).await;

    emit_registered_as(&ctx, &pool, &pid, accountsevents::providers::EPIC).await;
    emit_promoted(
        &ctx,
        &pool,
        &pid,
        accountsevents::providers::GUEST,
        accountsevents::providers::EPIC,
    )
    .await;
    deliver_registrations(&transport, &pool, &pid, 1).await;
    deliver_promotion(&transport, &pool, &pid).await;

    assert_eq!(
        balance_of(&pool, &pid, &currency).await,
        Some(55),
        "the SECOND grant_starter call must collapse via the shared starter:{pid} key, not \
         double-credit"
    );
    assert_eq!(
        starter_ledger_rows(&pool, &pid).await.len(),
        1,
        "one ledger row despite two grant_starter invocations from two different subscriptions"
    );
    let changed = asyncevents::testing::events_count(&pool, "wallet.changed", "user_id", &pid)
        .await
        .unwrap();
    assert_eq!(
        changed, 1,
        "the redundant promotion delivery must not append a second wallet.changed"
    );
    assert_subscription_unpoisoned(&pool).await;
    assert_promoted_subscription_unpoisoned(&pool).await;

    cleanup(&pool, &[&pid], &[&currency]).await;
}

// ---- 12: the ledger pages and the catalog seed -----------------

/// Seeds `n` ledger rows for one user in ONE statement — the code under test is
/// [`Store::ledger`]'s window, never the writer, and a single INSERT ... SELECT
/// draws the `bigserial` default in `generate_series` order, so row `g = 1` is
/// unambiguously the OLDEST.
async fn seed_ledger(pool: &PgPool, pid: &str, prefix: &str, n: i64) {
    sqlx::query(
        "INSERT INTO wallet.ledger \
             (idempotency_key, user_id, currency, delta, balance_after, reason) \
         SELECT $1::text || '-' || g::text, $2::uuid, 'seed', 1, g, 'seed' \
           FROM generate_series(1, $3) AS g",
    )
    .bind(prefix)
    .bind(pid)
    .bind(n)
    .execute(pool)
    .await
    .unwrap();
}

fn one_user(pid: &str) -> crate::store::LedgerFilter<'_> {
    crate::store::LedgerFilter {
        user: Some(pid),
        ..Default::default()
    }
}

/// Exactly one page of rows: the arm that must NOT offer a next page. `ledger` asks
/// for one row more and gets none, so the page is whole — binding the page size instead of
/// one more, or comparing `>=` instead of `>`, reports a complete history as partial and
/// only this assertion notices.
#[tokio::test]
async fn ledger_page_of_exactly_the_page_size_has_no_next_page() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let pid = unique_user(&pool).await;
    seed_ledger(&pool, &pid, &unique_key("page-exact"), LEDGER_PAGE_SIZE).await;

    let page = svc.store.ledger(&one_user(&pid), None).await.unwrap();
    assert_eq!(page.rows.len(), LEDGER_PAGE_SIZE as usize);
    assert_eq!(
        page.next_after, None,
        "a page holding the WHOLE history must not offer older rows"
    );

    cleanup(&pool, &[&pid], &[]).await;
}

/// One row past a page: the first page is the NEWEST rows (`seq` descending) and offers a
/// next page cut at its last row; that page holds exactly the one row left, the OLDEST, and
/// offers none. A keyset that skipped or repeated the boundary row, or a `LIMIT` that kept
/// the wrong end of the history, fails here.
#[tokio::test]
async fn ledger_keyset_pages_cover_the_history_once_newest_first() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let pid = unique_user(&pool).await;
    seed_ledger(&pool, &pid, &unique_key("page-over"), LEDGER_PAGE_SIZE + 1).await;

    let (oldest,): (i64,) = sqlx::query_as("SELECT min(seq) FROM wallet.ledger WHERE user_id = $1::uuid")
        .bind(&pid)
        .fetch_one(&pool)
        .await
        .unwrap();

    let first = svc.store.ledger(&one_user(&pid), None).await.unwrap();
    assert_eq!(
        first.rows.len(),
        LEDGER_PAGE_SIZE as usize,
        "the surplus row must be dropped"
    );
    let last_seq = first.rows[LEDGER_PAGE_SIZE as usize - 1].seq;
    assert!(first.rows[0].seq > last_seq, "newest first");
    assert_eq!(first.next_after, Some(last_seq), "the cursor is the last drawn row");
    assert!(
        !first.rows.iter().any(|r| r.seq == oldest),
        "the first page drops the OLDEST row"
    );

    let second = svc.store.ledger(&one_user(&pid), first.next_after).await.unwrap();
    let seqs: Vec<i64> = second.rows.iter().map(|r| r.seq).collect();
    assert_eq!(seqs, [oldest], "the next page is exactly the one row left");
    assert_eq!(second.next_after, None);
    let row = &second.rows[0];
    assert_eq!((row.delta, row.balance_after, row.reason.as_str()), (1, 1, "seed"));
    assert_eq!(row.at.len(), "2026-11-21 16:45".len(), "UTC to the minute: {}", row.at);

    cleanup(&pool, &[&pid], &[]).await;
}

/// A malformed user id is a miss, never a 500.
#[tokio::test]
async fn ledger_page_of_a_malformed_user_id_is_empty() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let page = svc.store.ledger(&one_user("not-a-uuid"), None).await.unwrap();
    assert!(page.rows.is_empty() && page.next_after.is_none());
}

/// The dev seed is insert-if-absent, and this drives the REAL `migrate` seed loop (a
/// `Service` built with `dev_seed = true`, the module's own `svc` slot), not a hand-picked
/// store call — so it pins the `OnConflict::Skip` argument at the shipping call site.
/// An operator's edit to a seeded currency must SURVIVE the next boot with the flag on;
/// before `b912fa1` the seed wrote `DO UPDATE` and silently reverted it.
///
/// The edit is read back BEFORE it is restored, so a failure cannot leave the shared dev
/// catalog holding the sentinel.
#[tokio::test]
async fn dev_seed_migrate_preserves_an_operator_edit() {
    let Some(pool) = test_pool().await else { return };
    let (ctx, _svc) = wired(&pool).await;
    let seeded = DEV_SEED_CURRENCIES[0].0;

    let module = WalletModule::new();
    module
        .svc
        .set(Arc::new(Service::new(pool.clone(), ctx.bus().clone(), true)))
        .map_err(|_| ())
        .unwrap();
    module.migrate(&ctx).await.unwrap();

    let (original,): (String,) = sqlx::query_as("SELECT display_name FROM wallet.currencies WHERE code = $1")
        .bind(seeded)
        .fetch_one(&pool)
        .await
        .expect("the dev seed must have created the row");

    let edited = format!("Edited by an operator {}", std::process::id());
    sqlx::query("UPDATE wallet.currencies SET display_name = $2 WHERE code = $1")
        .bind(seeded)
        .bind(&edited)
        .execute(&pool)
        .await
        .unwrap();
    module.migrate(&ctx).await.unwrap();

    let (after,): (String,) = sqlx::query_as("SELECT display_name FROM wallet.currencies WHERE code = $1")
        .bind(seeded)
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE wallet.currencies SET display_name = $2 WHERE code = $1")
        .bind(seeded)
        .bind(&original)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        after, edited,
        "a boot with WALLET_DEV_SEED on must not revert an operator's catalog edit"
    );
}

/// The other half of the seed's contract: it still GUARANTEES the code exists. A row an
/// operator deleted is recreated by the next seed write — a seed reduced to a plain
/// `INSERT` (or one that gave up on conflicts entirely) fails here.
#[tokio::test]
async fn seed_write_recreates_a_deleted_currency() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let code = unique_currency(&pool).await;
    let mut conn = svc.store.pool.acquire().await.unwrap();

    sqlx::query("DELETE FROM wallet.currencies WHERE code = $1")
        .bind(&code)
        .execute(&pool)
        .await
        .unwrap();
    svc.store
        .write_currency_tx(&mut conn, &code, "Reseeded", "soft", 0, OnConflict::Skip)
        .await
        .unwrap();

    let (rows,): (i64,) = sqlx::query_as("SELECT count(*) FROM wallet.currencies WHERE code = $1")
        .bind(&code)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows, 1, "the seed must recreate a code an operator deleted");

    drop(conn);
    cleanup(&pool, &[], &[&code]).await;
}

// ---- 13: the catalog's column CHECKs ----------------------------------------

async fn catalog_rows(pool: &PgPool, code: &str) -> i64 {
    let (rows,): (i64,) = sqlx::query_as("SELECT count(*) FROM wallet.currencies WHERE code = $1")
        .bind(code)
        .fetch_one(pool)
        .await
        .unwrap();
    rows
}

/// Each catalog CHECK rejects a direct INSERT past its bound under its own constraint name.
#[tokio::test]
async fn catalog_columns_reject_oversized_values() {
    let Some(pool) = test_pool().await else { return };
    ensure_schema(&pool).await;
    let code = format!("t{}", std::process::id());

    let cases: [(&str, String, i32, &str); 3] = [
        (
            "display_name",
            "n".repeat(MAX_CURRENCY_DISPLAY_NAME_BYTES + 1),
            0,
            "currencies_display_name_len_check",
        ),
        (
            "kind",
            "k".repeat(MAX_CURRENCY_KIND_BYTES + 1),
            0,
            "currencies_kind_len_check",
        ),
        (
            "decimals",
            "ok".to_string(),
            MAX_CURRENCY_DECIMALS + 1,
            "currencies_decimals_range_check",
        ),
    ];
    for (field, value, decimals, constraint) in cases {
        let (display_name, kind) = match field {
            "display_name" => (value.clone(), "soft".to_string()),
            "kind" => ("Name".to_string(), value.clone()),
            _ => ("Name".to_string(), "soft".to_string()),
        };
        let err = sqlx::query(
            "INSERT INTO wallet.currencies (code, display_name, kind, decimals) \
             VALUES ($1, $2, $3, $4)",
        )
        .bind(&code)
        .bind(&display_name)
        .bind(&kind)
        .bind(decimals)
        .execute(&pool)
        .await
        .unwrap_err();
        let db = err
            .as_database_error()
            .unwrap_or_else(|| panic!("{field}: a CHECK violation, not a client-side error"));
        assert_eq!(db.code().as_deref(), Some("23514"), "{field}");
        assert_eq!(db.constraint(), Some(constraint), "{field}");
    }
    assert_eq!(catalog_rows(&pool, &code).await, 0, "no over-cap row may survive");
}

// ============================================================================
// Account-deletion purge (Steps 5-7): the tombstone, the sweep (balances cleared,
// ledger reassigned to the sentinel with its idempotency_key still claimed), and
// the `apply_on` Outcome::Purged write guard.
// ============================================================================

async fn purge_swept_at(pool: &PgPool, user_id: &str) -> Option<Option<String>> {
    sqlx::query_as::<_, (Option<String>,)>("SELECT swept_at::text FROM wallet.purged_users WHERE user_id = $1::uuid")
        .bind(user_id)
        .fetch_optional(pool)
        .await
        .unwrap()
        .map(|(s,)| s)
}

async fn stamp_purge_swept(pool: &PgPool, user_id: &str) {
    sqlx::query("UPDATE wallet.purged_users SET swept_at = now() WHERE user_id = $1::uuid")
        .bind(user_id)
        .execute(pool)
        .await
        .unwrap();
}

async fn cleanup_purge_row(pool: &PgPool, user_id: &str) {
    let _ = sqlx::query("DELETE FROM wallet.purged_users WHERE user_id = $1::uuid")
        .bind(user_id)
        .execute(pool)
        .await;
}

async fn balance_count(pool: &PgPool, user_id: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM wallet.balances WHERE user_id = $1::uuid")
        .bind(user_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn ledger_owner(pool: &PgPool, key: &str) -> Option<String> {
    sqlx::query_scalar("SELECT user_id::text FROM wallet.ledger WHERE idempotency_key = $1")
        .bind(key)
        .fetch_optional(pool)
        .await
        .unwrap()
}

async fn ledger_row_count(pool: &PgPool, key: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM wallet.ledger WHERE idempotency_key = $1")
        .bind(key)
        .fetch_one(pool)
        .await
        .unwrap()
}

fn purge_payload(name: &str) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({ "name": name })).unwrap()
}

/// A fixed user id that sorts below every random tombstone: one fire claims only the
/// `WALLET_USERS_PER_FIRE` lowest unswept ids, so a sweep test's own user must be among
/// them. Each sweep test owns a distinct `n` range.
fn fixed_user(n: u64) -> String {
    format!("00000000-0000-0000-0000-{n:012x}")
}

/// Drops whatever a crashed earlier run left under a fixed id, so the test starts from a
/// first-ever balance and an absent tombstone.
async fn clear_fixed_user(pool: &PgPool, user_id: &str) {
    cleanup(pool, &[user_id], &[]).await;
    cleanup_purge_row(pool, user_id).await;
}

// Concurrency is staged, never slept: a racer runs on its OWN pool whose connections carry a
// unique `application_name`, so a test waits on `pg_stat_activity` until the racer is parked
// on the lock the test holds, then releases it (the `modules/party` pattern, copied).

fn racer_pool(app: &str) -> PgPool {
    let options = testdb::dsn()
        .parse::<sqlx::postgres::PgConnectOptions>()
        .expect("DATABASE_URL parses")
        .application_name(app);
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(60))
        .connect_lazy_with(options)
}

/// Awaits a spawned racer with a hang guard, so a deadlocked race fails with a name instead
/// of stalling the run.
async fn finish<T>(what: &str, handle: tokio::task::JoinHandle<T>) -> T {
    match tokio::time::timeout(Duration::from_secs(30), handle).await {
        Ok(Ok(value)) => value,
        Ok(Err(e)) => panic!("{what} task did not complete: {e}"),
        Err(_) => panic!("{what} did not finish within 30s"),
    }
}

/// Polls observed database state until a backend of `app` waits on the advisory lock `key`
/// (`true`), or `racer` finished without ever parking (`false`). The second answer is how an
/// unserialized racer shows itself; a racer parked on any OTHER lock reaches the deadline,
/// which is a hang guard, not a timing bound.
async fn wait_advisory_parked<T>(pool: &PgPool, app: &str, key: i64, racer: &tokio::task::JoinHandle<T>) -> bool {
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        let parked: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid \
              WHERE a.application_name = $1 AND NOT l.granted AND l.locktype = 'advisory' \
                AND l.objsubid = 1 AND ((l.classid::bigint << 32) | l.objid::bigint) = $2",
        )
        .bind(app)
        .bind(key)
        .fetch_one(pool)
        .await
        .unwrap();
        if parked > 0 {
            return true;
        }
        if racer.is_finished() {
            return false;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "racer {app} neither parked on the user's advisory lock {key} nor finished"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Precondition of a sweep test: one fire claims only the `WALLET_USERS_PER_FIRE` lowest
/// unswept tombstones, so leftovers sorting below `user_id` would starve it and the test
/// would fail as a purge that never happened.
async fn assert_claimed_by_the_next_fire(pool: &PgPool, user_id: &str) {
    let below: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM wallet.purged_users \
          WHERE swept_at IS NULL AND user_id < $1::uuid",
    )
    .bind(user_id)
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(
        below < crate::projection::WALLET_USERS_PER_FIRE,
        "precondition: {below} unswept tombstones sort below {user_id}, so the next fire \
         cannot claim it"
    );
}

/// The tombstone insert is idempotent, and a redelivery after the sweep stamped
/// `swept_at` must NOT reset it.
#[tokio::test]
async fn plant_purged_user_is_idempotent_and_never_resets_swept_at() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool).await;
    let pid = unique_user(&pool).await;

    let mut conn = pool.acquire().await.unwrap();
    svc.store
        .plant_purged_user_tx(&mut conn, &pid, "Handle#0001")
        .await
        .unwrap();
    svc.store
        .plant_purged_user_tx(&mut conn, &pid, "Handle#0001")
        .await
        .unwrap();

    let (n,): (i64,) = sqlx::query_as("SELECT count(*) FROM wallet.purged_users WHERE user_id = $1::uuid")
        .bind(&pid)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, 1, "a redelivered tombstone must not insert a second row");

    stamp_purge_swept(&pool, &pid).await;
    svc.store
        .plant_purged_user_tx(&mut conn, &pid, "Handle#0001")
        .await
        .unwrap();
    assert!(
        purge_swept_at(&pool, &pid).await.flatten().is_some(),
        "a redelivery after the sweep stamped swept_at must NOT reset it"
    );

    cleanup_purge_row(&pool, &pid).await;
}

/// D6: the sweep deletes the purged user's BALANCES but never the ledger row —
/// it is re-owned to `Store::PURGE_SENTINEL`, keeping its `idempotency_key` claimed
/// forever (a later attempt to reuse the SAME key for a DIFFERENT user must not
/// silently apply as a fresh movement). A foreign scheduler.fired name sweeps
/// nothing; the real name (positive control on the same row) drains it.
#[tokio::test]
async fn sweep_clears_balances_reassigns_ledger_to_sentinel_key_stays_claimed() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool).await;
    let pid = fixed_user(0x100);
    clear_fixed_user(&pool, &pid).await;
    let currency = unique_currency(&pool).await;
    let key = unique_key("sentinel");

    svc.credit(movement(&key, &pid, &currency, 100, "test")).await.unwrap();
    assert_eq!(balance_count(&pool, &pid).await, 1);
    assert_eq!(ledger_owner(&pool, &key).await.as_deref(), Some(pid.as_str()));

    let mut conn = pool.acquire().await.unwrap();
    svc.store
        .plant_purged_user_tx(&mut conn, &pid, "Sentinel#0001")
        .await
        .unwrap();
    drop(conn);
    assert_claimed_by_the_next_fire(&pool, &pid).await;

    let handler = crate::projection::PurgeSweepHandler { svc: svc.clone() };

    // Negative: a foreign schedule name sweeps nothing.
    let mut tx = pool.begin().await.unwrap();
    let delivery = Delivery {
        event_id: "wallet:test",
        tx: AnyTx::new(&mut *tx),
    };
    handler.call(delivery, purge_payload("some-other-job")).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        balance_count(&pool, &pid).await,
        1,
        "a foreign schedule name must not sweep"
    );

    // Positive control, same row: the real name drains it.
    let mut tx2 = pool.begin().await.unwrap();
    let delivery2 = Delivery {
        event_id: "wallet:test",
        tx: AnyTx::new(&mut *tx2),
    };
    handler
        .call(delivery2, purge_payload(crate::projection::PURGE_SCHEDULE_NAME))
        .await
        .unwrap();
    tx2.commit().await.unwrap();

    assert_eq!(balance_count(&pool, &pid).await, 0, "balances must be cleared");
    assert_eq!(
        ledger_row_count(&pool, &key).await,
        1,
        "the ledger row must SURVIVE, never deleted"
    );
    assert_eq!(
        ledger_owner(&pool, &key).await.as_deref(),
        Some(crate::store::Store::PURGE_SENTINEL),
        "the ledger row must be re-owned to the sentinel, keeping its idempotency_key claimed"
    );
    assert!(purge_swept_at(&pool, &pid).await.flatten().is_some());

    cleanup(&pool, &[&pid], &[&currency]).await;
    let _ = sqlx::query("DELETE FROM wallet.ledger WHERE idempotency_key = $1")
        .bind(&key)
        .execute(&pool)
        .await;
    cleanup_purge_row(&pool, &pid).await;
}

/// `apply_on` answers `Outcome::Purged` for a tombstoned user WITHOUT claiming the
/// movement's `idempotency_key` — proven by re-running the identical key for a
/// DIFFERENT, live user afterwards and asserting it actually applies (a claimed
/// key would instead answer a duplicate/conflict).
#[tokio::test]
async fn apply_on_purged_user_claims_no_key_so_a_live_user_can_reuse_it() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool).await;
    let purged = unique_user(&pool).await;
    let live = unique_user(&pool).await;
    let currency = unique_currency(&pool).await;
    let key = unique_key("purged-guard");

    let mut conn = pool.acquire().await.unwrap();
    svc.store
        .plant_purged_user_tx(&mut conn, &purged, "Purged#0001")
        .await
        .unwrap();
    drop(conn);

    let e = svc
        .credit(movement(&key, &purged, &currency, 50, "test"))
        .await
        .unwrap_err();
    assert_eq!(e.status, Status::Conflict);
    assert_eq!(
        ledger_row_count(&pool, &key).await,
        0,
        "a purged user's movement must claim NO ledger row"
    );

    let balance = svc
        .credit(movement(&key, &live, &currency, 50, "test"))
        .await
        .expect("the same key must still be free for a live user");
    assert_eq!(balance, 50);
    assert_eq!(ledger_owner(&pool, &key).await.as_deref(), Some(live.as_str()));

    cleanup(&pool, &[&purged, &live], &[&currency]).await;
    let _ = sqlx::query("DELETE FROM wallet.ledger WHERE idempotency_key = $1")
        .bind(&key)
        .execute(&pool)
        .await;
    cleanup_purge_row(&pool, &purged).await;
}

/// `grant_starter` (the `user.registered` starter-grant reaction) skips a purged
/// user on BOTH the first call and a REDELIVERED one — the "granting nothing" must
/// hold across a redelivery, not just once.
#[tokio::test]
async fn grant_starter_skips_a_purged_user_on_first_and_redelivered_calls() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool).await;
    let pid = unique_user(&pool).await;
    let currency = unique_currency(&pool).await;
    let _ = svc.config.set(FakeConfig::new(&currency, 100));

    let mut conn = pool.acquire().await.unwrap();
    svc.store
        .plant_purged_user_tx(&mut conn, &pid, "Purged#0001")
        .await
        .unwrap();

    svc.grant_starter(&mut conn, &pid).await.unwrap();
    let starter_key = format!("starter:{pid}");
    assert_eq!(
        ledger_row_count(&pool, &starter_key).await,
        0,
        "the first call must grant nothing"
    );

    // Redelivery: same user, same handler — still nothing.
    svc.grant_starter(&mut conn, &pid).await.unwrap();
    assert_eq!(
        ledger_row_count(&pool, &starter_key).await,
        0,
        "a redelivered user.registered must also grant nothing"
    );

    cleanup(&pool, &[&pid], &[&currency]).await;
    cleanup_purge_row(&pool, &pid).await;
}

// ============================================================================
// WALLET-01: movements and the purge sweep serialize on one per-user advisory lock.
// ============================================================================

/// FNV-1a over `prefix` + `body`, the hash shape `wallet_user_lock_key` and storage's
/// `owner_lock_key` share; recomputed here so the test pins the formula.
fn fnv1a_key(prefix: &[u8], body: &[u8]) -> i64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in prefix.iter().chain(body.iter()) {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h as i64
}

/// The advisory key `Store::lock_user_tx` actually takes for `spelling`, read back from
/// `pg_locks` on the locking connection (a bigint key is split into `classid` high and `objid`
/// low halves, `objsubid = 1`).
async fn taken_user_key(pool: &PgPool, svc: &Service, spelling: &str) -> i64 {
    let mut tx = pool.begin().await.unwrap();
    svc.store.lock_user_tx(&mut tx, spelling).await.unwrap();
    let keys: Vec<i64> = sqlx::query_scalar(
        "SELECT (classid::bigint << 32) | objid::bigint FROM pg_locks \
          WHERE locktype = 'advisory' AND objsubid = 1 AND pid = pg_backend_pid()",
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    tx.rollback().await.unwrap();
    assert_eq!(
        keys.len(),
        1,
        "lock_user_tx must hold exactly one advisory lock, got {keys:?}"
    );
    keys[0]
}

/// Invariant 2. The key is read back from the lock `lock_user_tx` really takes, not from the
/// private key function. It is stable (the pinned `wallet.user/` FNV-1a of the 32 lowercase
/// hex digits), namespaced (differs from storage's `storage.owner/` hash of the same id, so
/// the two modules never contend), and spelling-invariant across the forms `$1::uuid` treats
/// as one user (upper case, braces, no hyphens). A different uuid takes a different key.
#[tokio::test]
async fn user_lock_key_is_stable_namespaced_and_spelling_invariant() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let canon = "a2b7e8c1-0000-4000-8000-0000000000f1";
    let hex = canon.replace('-', "");

    let key = taken_user_key(&pool, &svc, canon).await;
    assert_eq!(key, taken_user_key(&pool, &svc, canon).await, "the key must be stable");
    assert_eq!(
        key,
        fnv1a_key(b"wallet.user/", hex.as_bytes()),
        "the key must be the wallet.user/ FNV-1a of the normalized uuid"
    );
    assert_ne!(
        key,
        fnv1a_key(b"storage.owner/", hex.as_bytes()),
        "wallet keys must not collide with storage's for the same id"
    );
    assert_eq!(
        key,
        taken_user_key(&pool, &svc, &canon.to_uppercase()).await,
        "case must not change the key"
    );
    assert_eq!(
        key,
        taken_user_key(&pool, &svc, &format!("{{{canon}}}")).await,
        "braces must not change the key"
    );
    assert_eq!(
        key,
        taken_user_key(&pool, &svc, &hex).await,
        "hyphenation must not change the key"
    );
    assert_ne!(
        key,
        taken_user_key(&pool, &svc, "a2b7e8c1-0000-4000-8000-0000000000f2").await,
        "a genuinely different uuid must take a different key"
    );
}

/// Race 1, movement first — the once-wrong branch. A FIRST-EVER credit has passed
/// `apply_on`'s purged guard and written its balance INSERT and ledger row, uncommitted, when
/// the tombstone commits and a sweep fires. The sweep's DELETE and ledger re-own cannot see
/// those uncommitted rows, so before the per-user lock the sweep stamped `swept_at`
/// around them and the movement then committed money under the erased id. Now the sweep
/// parks on the user's advisory lock until the movement commits, and purges its rows.
#[tokio::test]
async fn sweep_waits_for_an_in_flight_first_credit_and_purges_it() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool).await;
    let pid = fixed_user(0x200);
    clear_fixed_user(&pool, &pid).await;
    let currency = unique_currency(&pool).await;
    let key = unique_key("race1");
    let lock_key = taken_user_key(&pool, &svc, &pid).await;

    let mut movement_tx = pool.begin().await.unwrap();
    let outcome = svc
        .apply_on(&mut movement_tx, &movement(&key, &pid, &currency, 100, "test"), 1)
        .await
        .unwrap();
    assert_eq!(
        outcome,
        Outcome::Applied(100),
        "the credit must pass the guard before the tombstone"
    );

    let mut conn = pool.acquire().await.unwrap();
    svc.store
        .plant_purged_user_tx(&mut conn, &pid, "Race#0001")
        .await
        .unwrap();
    drop(conn);
    assert_eq!(
        purge_swept_at(&pool, &pid).await,
        Some(None),
        "the tombstone must be committed, unswept"
    );
    assert_claimed_by_the_next_fire(&pool, &pid).await;

    let app = format!("wallet-{}", unique_key("race1-sweep"));
    let sweep = tokio::spawn({
        let handler = crate::projection::PurgeSweepHandler { svc: svc.clone() };
        let racer = racer_pool(&app);
        async move {
            let mut tx = racer.begin().await.unwrap();
            let delivery = Delivery {
                event_id: "wallet:race1",
                tx: AnyTx::new(&mut *tx),
            };
            handler
                .call(delivery, purge_payload(crate::projection::PURGE_SCHEDULE_NAME))
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }
    });
    let parked = wait_advisory_parked(&pool, &app, lock_key, &sweep).await;

    movement_tx.commit().await.unwrap();
    finish("race-1 sweep", sweep).await;

    assert_eq!(
        balance_count(&pool, &pid).await,
        0,
        "the in-flight credit's balance survived the erasure"
    );
    assert_eq!(
        ledger_owner(&pool, &key).await.as_deref(),
        Some(crate::store::Store::PURGE_SENTINEL),
        "the in-flight credit's ledger row must be re-owned to the sentinel"
    );
    assert!(
        purge_swept_at(&pool, &pid).await.flatten().is_some(),
        "the fire must stamp swept_at"
    );
    assert!(parked, "the sweep must have parked on the user's advisory lock");

    let _ = sqlx::query("DELETE FROM wallet.ledger WHERE idempotency_key = $1")
        .bind(&key)
        .execute(&pool)
        .await;
    cleanup(&pool, &[&pid], &[&currency]).await;
    cleanup_purge_row(&pool, &pid).await;
}

/// Race 2, sweep first — a LOCK-ORDER check, not a once-wrong branch: the tombstone is
/// already committed, so even an unlocked credit would answer `USER_DELETED`; without the
/// per-user lock only the "credit parks" assertion fails. A sweep transaction has locked
/// and swept the user and not committed; a racer credit must park on that lock, then,
/// once the sweep commits, return 409 `USER_DELETED` having claimed no key and written no
/// balance.
#[tokio::test]
async fn credit_parks_behind_an_open_sweep_then_answers_user_deleted() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool).await;
    let pid = fixed_user(0x300);
    clear_fixed_user(&pool, &pid).await;
    let currency = unique_currency(&pool).await;
    let key = unique_key("race2");
    let lock_key = taken_user_key(&pool, &svc, &pid).await;

    let mut conn = pool.acquire().await.unwrap();
    svc.store
        .plant_purged_user_tx(&mut conn, &pid, "Race#0002")
        .await
        .unwrap();
    drop(conn);

    let mut sweep_tx = pool.begin().await.unwrap();
    svc.sweep_purged_users(&mut sweep_tx).await.unwrap();
    let stamped: bool =
        sqlx::query_scalar("SELECT swept_at IS NOT NULL FROM wallet.purged_users WHERE user_id = $1::uuid")
            .bind(&pid)
            .fetch_one(&mut *sweep_tx)
            .await
            .unwrap();
    assert!(stamped, "the open sweep must have locked and swept this user");

    let app = format!("wallet-{}", unique_key("race2-credit"));
    let racer = Arc::new(Service::new(racer_pool(&app), svc.bus.clone(), false));
    let credit = tokio::spawn({
        let m = movement(&key, &pid, &currency, 50, "test");
        async move { racer.credit(m).await }
    });
    let parked = wait_advisory_parked(&pool, &app, lock_key, &credit).await;
    assert!(
        parked,
        "the credit must park on the user's lock while the sweep is open"
    );

    sweep_tx.commit().await.unwrap();
    let e = finish("race-2 credit", credit).await.unwrap_err();
    assert_eq!(e.status, Status::Conflict);
    assert_eq!(e.msg, crate::service::USER_DELETED);
    assert_eq!(
        ledger_row_count(&pool, &key).await,
        0,
        "the refused credit must claim no key"
    );
    assert_eq!(
        balance_count(&pool, &pid).await,
        0,
        "the refused credit must write no balance"
    );

    cleanup(&pool, &[&pid], &[&currency]).await;
    cleanup_purge_row(&pool, &pid).await;
}

/// Invariant 3: one fire claims and locks at most 64 users. With 65 of this test's own
/// lowest-sorting tombstones, one fire stamps exactly the 64 lowest and leaves the 65th for
/// the next fire. The counts are literal, not derived from `WALLET_USERS_PER_FIRE`, so
/// raising the claim limit or restoring a batch loop turns this red. The sweep's 5s budget
/// is far above 64 users' few statements each, so it does not stop this fire early.
#[tokio::test]
async fn one_sweep_fire_stamps_at_most_64_users() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool).await;
    // The LOWEST fixed range, below the race tests' ids: a sibling that failed mid-race and
    // left its tombstone unswept must not sort among these.
    let ids: Vec<String> = (0x01..0x01 + 65).map(fixed_user).collect();
    clear_tombstones(&pool, &ids).await;
    let foreign_below: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM wallet.purged_users \
          WHERE swept_at IS NULL AND user_id <= $1::uuid",
    )
    .bind(ids.last().unwrap())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        foreign_below, 0,
        "precondition: a foreign unswept tombstone sorts among this test's ids"
    );

    // The planted body runs as its own task so a panic in it comes back here as a
    // `JoinError` and the 65 low tombstones are cleared before it resumes: a `Drop` guard
    // cannot await the DELETE, and a leftover would starve every later sweep test. Its
    // backend is terminated first, since an aborted future leaves a blocked sweep holding
    // its row locks server-side and the DELETE would wait on them.
    let app = format!("wallet-{}", unique_key("fire-bound"));
    let mut body = tokio::spawn({
        let (pool, svc, ids) = (racer_pool(&app), svc.clone(), ids.clone());
        async move {
            let mut conn = pool.acquire().await.unwrap();
            for (i, id) in ids.iter().enumerate() {
                svc.store
                    .plant_purged_user_tx(&mut conn, id, &format!("Cap#{i:04}"))
                    .await
                    .unwrap();
            }
            drop(conn);

            let mut tx = pool.begin().await.unwrap();
            svc.sweep_purged_users(&mut tx).await.unwrap();
            tx.commit().await.unwrap();
            assert_eq!(
                unstamped_tombstones(&pool, &ids).await,
                vec![ids[64].clone()],
                "one fire must stamp exactly the 64 lowest of 65 tombstones"
            );

            let mut tx2 = pool.begin().await.unwrap();
            svc.sweep_purged_users(&mut tx2).await.unwrap();
            tx2.commit().await.unwrap();
            assert!(
                unstamped_tombstones(&pool, &ids).await.is_empty(),
                "the next fire must resume and stamp the last one"
            );
        }
    });
    let outcome = tokio::time::timeout(Duration::from_secs(60), &mut body).await;
    if outcome.is_err() {
        body.abort();
        let _ = (&mut body).await;
    }
    if !matches!(outcome, Ok(Ok(()))) {
        sqlx::query("SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE application_name = $1")
            .bind(&app)
            .execute(&pool)
            .await
            .unwrap();
    }
    clear_tombstones(&pool, &ids).await;
    match outcome {
        Ok(Ok(())) => {}
        Ok(Err(e)) => std::panic::resume_unwind(e.into_panic()),
        Err(_) => panic!("the fire-bound body did not finish within 60s"),
    }
}

async fn clear_tombstones(pool: &PgPool, ids: &[String]) {
    sqlx::query("DELETE FROM wallet.purged_users WHERE user_id = ANY($1::uuid[])")
        .bind(ids)
        .execute(pool)
        .await
        .unwrap();
}

async fn unstamped_tombstones(pool: &PgPool, ids: &[String]) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT user_id::text FROM wallet.purged_users \
          WHERE user_id = ANY($1::uuid[]) AND swept_at IS NULL ORDER BY user_id",
    )
    .bind(ids)
    .fetch_all(pool)
    .await
    .unwrap()
}
