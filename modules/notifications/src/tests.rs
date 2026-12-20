use super::*;

use base64::Engine as _;
use bus::{AnyTx, TxHandler};
use opsapi::{Identity, Status};
use sqlx::PgPool;

use crate::projection::{
    retention_days_from_env, PruneHandler, DEFAULT_RETENTION_DAYS, KIND_WALLET_CREDIT, MAX_RETENTION_DAYS, PRUNE_BATCH,
    PRUNE_SCHEDULE_NAME, PRUNE_SUB, RETENTION_ENV, USER_PROMOTED_SUB, WALLET_CHANGED_SUB,
};
use crate::service::{
    decode_cursor, encode_cursor, is_operator_dedup_key, resolve_limit, validate_new, NewNotification, Sent,
    EMPTY_UP_TO, MALFORMED_CURSOR, MAX_DEDUP_KEY_BYTES, OPERATOR_DEDUP_PREFIX,
};
use notificationsapi::{
    Page, DEFAULT_PAGE_LIMIT, MAX_ACTOR_HANDLE_BYTES, MAX_BODY_BYTES, MAX_CURSOR_BYTES, MAX_FILE_BYTES, MAX_KIND_BYTES,
    MAX_PAGE_LIMIT, MAX_REPOSITORY_BYTES, MAX_SUBJECT_BYTES, MAX_TITLE_BYTES,
};

/// Fallback DSN for the live tests (which otherwise read `DATABASE_URL`).
const DEFAULT_DSN: &str = "postgres://gamebackend:gamebackend@localhost:5432/gamebackend?sslmode=disable";

/// ONE lock for every test that touches the live DB or the process environment. The delivery
/// tests share the module's three durable subscriptions (and reset two of them), the prune
/// probe takes a table-level lock on `notifications.messages`, and
/// `retention_days_from_env`'s cases mutate a process-global variable that
/// `NotificationsModule::init` reads — so these serialize here rather than depending on the
/// caller having passed `--test-threads=1`.
pub(crate) static DB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

use testdb::test_pool;

async fn ensure_schema(pool: &PgPool) {
    let dsn = std::env::var("DATABASE_URL").unwrap_or_else(|_| DEFAULT_DSN.to_string());
    asyncevents::Plane::new(pool.clone(), dsn)
        .unwrap()
        .migrate()
        .await
        .unwrap();
    let ctx = Context::with_db(pool.clone());
    let m = NotificationsModule::new();
    m.register(&ctx).unwrap();
    m.migrate(&ctx).await.unwrap();
}

/// `register` only — the pool-path fixture for the ops, the store and operator mail. No
/// subscription is recorded, so these tests never touch the shared checkpoints.
pub(crate) async fn wired(pool: &PgPool) -> (Context, Arc<Service>) {
    ensure_schema(pool).await;
    let ctx = Context::with_db(pool.clone());
    let m = NotificationsModule::new();
    m.register(&ctx).unwrap();
    (ctx, m.svc())
}

pub(crate) async fn reset_subscription(pool: &PgPool, id: &str) {
    sqlx::query("DELETE FROM asyncevents.subscriptions WHERE subscription_id = $1")
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
}

/// Wires the module the way `app::run` does — `register` THEN `init` — over a hand-driven
/// durable transport, and drains once BEFORE the test emits anything.
///
/// The trailing `deliver_all` is ORDERING-CRITICAL, not a warm-up: `AfterRegistration` stamps
/// the two content cursors with the RECONCILING transaction's xid, and reconcile happens
/// inside `deliver_all`. Reconciling only after the test's `emit_tx` would place the
/// checkpoint PAST the event under test and every delivery assertion would pass vacuously.
/// Its return value is NOT asserted: `PRUNE_SUB` starts at `Genesis`, so this pass also
/// drains whatever `scheduler.fired` backlog the shared log holds.
pub(crate) async fn wired_for_delivery(pool: &PgPool) -> (Context, Arc<Service>, asyncevents::testing::TestTransport) {
    ensure_schema(pool).await;
    reset_subscription(pool, WALLET_CHANGED_SUB.id).await;
    reset_subscription(pool, USER_PROMOTED_SUB.id).await;
    reset_subscription(pool, crate::projection::SHIPPING_STATUS_SUB.id).await;
    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
    let m = NotificationsModule::new();
    m.register(&ctx).unwrap();
    m.init(&ctx).unwrap();
    transport.deliver_all().await.unwrap();
    (ctx, m.svc(), transport)
}

pub(crate) async fn unique_user(pool: &PgPool) -> String {
    let (id,): (String,) = sqlx::query_as("SELECT gen_random_uuid()::text")
        .fetch_one(pool)
        .await
        .unwrap();
    id
}

/// A dedup key in the exact [`OPERATOR_DEDUP_PREFIX`] shape, hand-built so the tests prove
/// the SHAPE check.
pub(crate) async fn operator_key(pool: &PgPool) -> String {
    let (hex,): (String,) = sqlx::query_as("SELECT replace(gen_random_uuid()::text, '-', '')")
        .fetch_one(pool)
        .await
        .unwrap();
    format!("{OPERATOR_DEDUP_PREFIX}{hex}")
}

/// Writes one row through the module's OWN insert authority (`Service::deliver_on` on a pool
/// connection) — never a hand-rolled INSERT, so the ops tests read what production writes.
async fn seed_row(svc: &Service, pool: &PgPool, user_id: &str, title: &str) -> String {
    let key = operator_key(pool).await;
    let mut conn = pool.acquire().await.unwrap();
    let appended = svc
        .deliver_on(
            &mut conn,
            &NewNotification {
                user_id,
                kind: "operator.mail",
                title,
                body: "seeded",
                source_event_id: &key,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(appended, "the seed row must be appended, not deduped");
    let (id,): (String,) = sqlx::query_as("SELECT id::text FROM notifications.messages WHERE source_event_id = $1")
        .bind(&key)
        .fetch_one(pool)
        .await
        .unwrap();
    id
}

async fn rows_of(pool: &PgPool, user_id: &str) -> Vec<(String, String, String)> {
    sqlx::query_as(
        "SELECT id::text, kind, COALESCE(read_at::text, '') FROM notifications.messages \
          WHERE user_id = $1::uuid ORDER BY created_at DESC, id DESC",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await
    .unwrap()
}

pub(crate) async fn cleanup(pool: &PgPool, users: &[&str]) {
    for pid in users {
        let _ = sqlx::query("DELETE FROM notifications.messages WHERE user_id = $1::uuid")
            .bind(pid)
            .execute(pool)
            .await;
        let _ = asyncevents::testing::cleanup_events(pool, "user_id", pid).await;
    }
}

/// THE non-poisoning proof: a handler that returned `Err` leaves `consecutive_failures = 1`
/// plus a backoff here (`worker::record_failure`), and at 20 it flips `state` to `paused` —
/// taking EVERY user's inbox offline. "No row was written" alone is satisfied by a
/// poisoned handler; this is not.
async fn subscription_health(pool: &PgPool, id: &str) -> (String, i32, Option<String>) {
    sqlx::query_as(
        "SELECT state, consecutive_failures, last_error FROM asyncevents.subscriptions \
          WHERE subscription_id = $1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn assert_subscription_unpoisoned(pool: &PgPool, id: &str) {
    let (state, failures, last_error) = subscription_health(pool, id).await;
    assert_eq!(state, "active", "{id} must still be active");
    assert_eq!(
        failures, 0,
        "a data-quality verdict must return Ok(()), never Err; last_error = {last_error:?}"
    );
}

/// Clears a subscription's recorded failure AND its backoff, so a follow-up `deliver_all`
/// retries immediately. Explicit persisted state, never a wait on `next_attempt_at`'s real
/// clock.
async fn clear_backoff(pool: &PgPool, id: &str) {
    sqlx::query(
        "UPDATE asyncevents.subscriptions \
            SET consecutive_failures = 0, last_error = NULL, next_attempt_at = NULL \
          WHERE subscription_id = $1",
    )
    .bind(id)
    .execute(pool)
    .await
    .unwrap();
}

/// A `CHECK (false) NOT VALID` that makes EVERY new row fail with 23514 — an
/// infrastructure-class failure (not the 22P02 the insert authority maps to
/// `Status::Invalid`), raised INSIDE the plane's delivery transaction where the handler's
/// error class decides between a retry and a lost event.
const INSERT_BARRIER_ADD: &str = "ALTER TABLE notifications.messages \
     ADD CONSTRAINT notifications_test_insert_barrier CHECK (false) NOT VALID";
const INSERT_BARRIER_DROP: &str = "ALTER TABLE notifications.messages \
     DROP CONSTRAINT IF EXISTS notifications_test_insert_barrier";

/// Adds/removes the barrier under a bounded lock wait: `ALTER TABLE` takes ACCESS EXCLUSIVE,
/// so without `lock_timeout` a concurrent long transaction would turn this into a HANG
/// instead of a failure (`core/asyncevents/src/worker.rs` bounds the same class).
async fn set_insert_barrier(pool: &PgPool, on: bool) {
    let mut tx = pool.begin().await.unwrap();
    sqlx::raw_sql("SET LOCAL lock_timeout = '5s'; SET LOCAL statement_timeout = '30s';")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(if on { INSERT_BARRIER_ADD } else { INSERT_BARRIER_DROP })
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

async fn emit_changed(ctx: &Context, pool: &PgPool, user_id: &str, delta: i64) {
    let mut tx = pool.begin().await.unwrap();
    let changed = walletevents::Changed {
        user_id: user_id.into(),
        currency: "gold".into(),
        delta,
        balance_after: 100,
        reason: "test".into(),
        ledger_id: "ledger-1".into(),
    };
    ctx.bus()
        .emit_tx(AnyTx::new(&mut *tx), &walletevents::CHANGED, &changed)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

async fn emit_fired(ctx: &Context, pool: &PgPool, name: &str) {
    let mut tx = pool.begin().await.unwrap();
    let fired = schedulerevents::Fired { name: name.into() };
    ctx.bus()
        .emit_tx(AnyTx::new(&mut *tx), &schedulerevents::FIRED, &fired)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

// ============================================================================
// 1. The cursor codec — pure, no I/O. Every reject arm answers `Status::Invalid`
//    and NEVER `Ok(None)`, which would be a silent reset to page 1.
// ============================================================================

fn rejects_cursor(cursor: &str, why: &str) {
    match decode_cursor(cursor) {
        Ok(None) => panic!(
            "{why}: the codec answered `first page` — a silent reset makes a paging bug look \
             like an inbox that repeats its newest page forever"
        ),
        Ok(Some(parts)) => panic!("{why}: the codec ACCEPTED the cursor as {parts:?}"),
        Err(e) => assert_eq!(
            e.status,
            Status::Invalid,
            "{why}: a malformed cursor is a 400, got {:?} ({})",
            e.status,
            e.msg
        ),
    }
}

#[test]
fn a_minted_cursor_round_trips_through_the_codec() {
    let at = "2026-08-31T04:05:06.123456Z";
    let id = "3f2504e0-4f89-11d3-9a0c-0305e82c3301";
    let decoded = decode_cursor(&encode_cursor(at, id)).unwrap();
    assert_eq!(decoded, Some((at.to_string(), id.to_string())));
}

#[test]
fn the_empty_cursor_is_the_first_page() {
    assert_eq!(decode_cursor("").unwrap(), None);
}

#[test]
fn a_malformed_base64_cursor_is_rejected_not_reset() {
    rejects_cursor("!!!not base64!!!", "non-base64");
    // Valid base64 whose bytes are not UTF-8.
    rejects_cursor(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([0xff, 0xfe, 0xfd]),
        "base64 over non-utf8 bytes",
    );
}

#[test]
fn a_cursor_over_the_byte_cap_is_rejected() {
    let at = "2026-08-31T04:05:06.123456Z";
    let id = "3f2504e0-4f89-11d3-9a0c-0305e82c3301";
    let padded = format!("{}{}", encode_cursor(at, id), "A".repeat(MAX_CURSOR_BYTES));
    assert!(padded.len() > MAX_CURSOR_BYTES);
    rejects_cursor(&padded, "over MAX_CURSOR_BYTES");
    let e = decode_cursor(&padded).unwrap_err();
    assert!(
        e.msg.contains(&MAX_CURSOR_BYTES.to_string()),
        "the cap rejection must name the cap, got {:?}",
        e.msg
    );
}

#[test]
fn a_cursor_without_the_separator_is_rejected() {
    let joined = "2026-08-31T04:05:06.123456Z3f2504e0-4f89-11d3-9a0c-0305e82c3301";
    rejects_cursor(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(joined),
        "no '|' separator",
    );
}

/// The arm that keeps `$2::timestamptz` from ever raising 22008 (a 500) on a digit-SHAPED
/// but impossible instant. Deleting the calendar half of `is_cursor_time` turns every one of
/// these into an accepted cursor.
#[test]
fn digit_shaped_but_impossible_cursor_times_are_rejected() {
    let id = "3f2504e0-4f89-11d3-9a0c-0305e82c3301";
    for (at, why) in [
        ("2026-13-01T00:00:00.000000Z", "month 13"),
        ("2026-00-01T00:00:00.000000Z", "month 0"),
        ("2026-01-45T00:00:00.000000Z", "day 45"),
        ("2026-01-00T00:00:00.000000Z", "day 0"),
        ("2026-02-30T00:00:00.000000Z", "february 30"),
        ("2026-02-29T00:00:00.000000Z", "february 29 of a common year"),
        ("2026-08-31T25:00:00.000000Z", "hour 25"),
        ("2026-08-31T00:60:00.000000Z", "minute 60"),
        ("2026-08-31T00:00:60.000000Z", "second 60"),
        ("0000-01-01T00:00:00.000000Z", "year 0000"),
        ("2026-08-31T00:00:00Z", "wrong shape (no microseconds)"),
    ] {
        rejects_cursor(&encode_cursor(at, id), why);
    }
    // The positive control for the same predicate: a real leap day IS accepted, so the
    // rejections above are not "everything is refused".
    assert!(decode_cursor(&encode_cursor("2024-02-29T23:59:59.999999Z", id))
        .unwrap()
        .is_some());
}

#[test]
fn a_cursor_whose_id_half_is_not_a_uuid_is_rejected() {
    let at = "2026-08-31T04:05:06.123456Z";
    rejects_cursor(&encode_cursor(at, "not-a-uuid"), "non-uuid id half");
    rejects_cursor(
        &encode_cursor(at, "3f2504e04f8911d39a0c0305e82c3301"),
        "unhyphenated uuid",
    );
}

#[test]
fn the_limit_defaults_clamps_and_refuses_a_negative() {
    assert_eq!(resolve_limit(0).unwrap(), DEFAULT_PAGE_LIMIT);
    assert_eq!(resolve_limit(5).unwrap(), 5);
    assert_eq!(resolve_limit(MAX_PAGE_LIMIT + 1).unwrap(), MAX_PAGE_LIMIT);
    assert_eq!(resolve_limit(-1).unwrap_err().status, Status::Invalid);
}

// ============================================================================
// 2. The operator dedup key and the shared input policy.
// ============================================================================

/// The shape check is what keeps the two halves of the ONE dedup column disjoint: anything
/// looser lets an operator send claim a durable `event_id`'s row and silently suppress that
/// event's notification.
#[test]
fn only_the_exact_minted_shape_is_an_operator_dedup_key() {
    let hex = "0123456789abcdef0123456789abcdef";
    assert!(is_operator_dedup_key(&format!("{OPERATOR_DEDUP_PREFIX}{hex}")));
    assert!(
        !is_operator_dedup_key(OPERATOR_DEDUP_PREFIX),
        "prefix only — no random half at all"
    );
    assert!(
        !is_operator_dedup_key(&format!("{OPERATOR_DEDUP_PREFIX}0123456789abcdef")),
        "short random half"
    );
    assert!(
        !is_operator_dedup_key(&format!("{OPERATOR_DEDUP_PREFIX}{hex}00")),
        "over-long random half"
    );
    assert!(
        !is_operator_dedup_key(&format!("{OPERATOR_DEDUP_PREFIX}0123456789abcdef0123456789abcdeg")),
        "non-hex random half"
    );
    assert!(
        !is_operator_dedup_key("3f2504e0-4f89-11d3-9a0c-0305e82c3301"),
        "a durable event_id must never pass as an operator key"
    );
    assert!(!is_operator_dedup_key(""), "empty");
}

/// `source_event_id` is a btree INDEX key with no column CHECK under it: an over-long value
/// is 54000 — an unmappable 500 — and an empty one is stored NULL, which the PARTIAL unique
/// index skips, so the row would dedup nothing at all.
#[test]
fn the_input_policy_requires_a_bounded_dedup_key() {
    let base = NewNotification {
        user_id: "3f2504e0-4f89-11d3-9a0c-0305e82c3301",
        kind: "operator.mail",
        title: "t",
        body: "b",
        source_event_id: "admin-send-mail-0123456789abcdef0123456789abcdef",
        ..Default::default()
    };
    validate_new(&base).expect("the canonical shape must validate");

    let long = "x".repeat(5000);
    let e = validate_new(&NewNotification {
        source_event_id: &long,
        ..base
    })
    .unwrap_err();
    assert_eq!(e.status, Status::Invalid);
    assert!(
        e.msg.contains(&MAX_DEDUP_KEY_BYTES.to_string()),
        "the rejection must name the cap, got {:?}",
        e.msg
    );

    assert_eq!(
        validate_new(&NewNotification {
            source_event_id: "",
            ..base
        })
        .unwrap_err()
        .status,
        Status::Invalid,
        "a keyless row deduplicates nothing — it must be refused, not written NULL"
    );
    assert_eq!(
        validate_new(&NewNotification {
            source_event_id: "   ",
            ..base
        })
        .unwrap_err()
        .status,
        Status::Invalid,
        "whitespace is empty"
    );
}

#[test]
fn the_input_policy_caps_every_column_the_ddl_checks() {
    let key = "admin-send-mail-0123456789abcdef0123456789abcdef";
    let base = NewNotification {
        user_id: "3f2504e0-4f89-11d3-9a0c-0305e82c3301",
        kind: "operator.mail",
        title: "t",
        body: "b",
        source_event_id: key,
        ..Default::default()
    };
    // DRIVEN BY `DDL_CAPS`, not by a hand-written trio: a cap added to that list (and to the
    // DDL) with no matching `*_within_cap` line in `validate_new` fails HERE, where a
    // list-to-list anti-drift test alone would stay green while the column CHECK became the
    // only enforcement — i.e. a 500 instead of a 400.
    for (constraint, column, max_bytes) in DDL_CAPS {
        let over = "x".repeat(max_bytes + 1);
        let n = over_cap_notification(column, &over, &base);
        assert_eq!(
            validate_new(&n).unwrap_err().status,
            Status::Invalid,
            "{constraint}: `validate_new` must refuse a {column} of {} bytes itself — left to \
             the column CHECK it is a 23514 nothing maps (a 500)",
            max_bytes + 1
        );
        let at_cap = "x".repeat(*max_bytes);
        validate_new(&over_cap_notification(column, &at_cap, &base))
            .unwrap_or_else(|e| panic!("{constraint}: exactly {max_bytes} bytes must be ACCEPTED, got {e:?}"));
    }
    for (n, why) in [
        (NewNotification { user_id: "  ", ..base }, "user_id"),
        (NewNotification { kind: "", ..base }, "empty kind"),
    ] {
        assert_eq!(
            validate_new(&n).unwrap_err().status,
            Status::Invalid,
            "{why} must be a 400 from the Rust policy, not a column CHECK's 23514 (a 500)"
        );
    }
}

// ============================================================================
// 3. Cap ↔ DDL anti-drift, BOTH directions.
// ============================================================================

/// The contract cap and the column CHECK that backstops it, stated in the two languages that
/// must agree. Bump one without the other and the Rust validator accepts a value the CHECK
/// rejects as an unmapped 23514 — the operator gets a 500 where a 400 belongs.
const DDL_CAPS: &[(&str, &str, usize)] = &[
    ("notifications_title_len_check", "title", MAX_TITLE_BYTES),
    ("notifications_body_len_check", "body", MAX_BODY_BYTES),
    ("notifications_kind_len_check", "kind", MAX_KIND_BYTES),
    (
        "notifications_actor_handle_len_check",
        "actor_handle",
        MAX_ACTOR_HANDLE_BYTES,
    ),
    ("notifications_repository_len_check", "repository", MAX_REPOSITORY_BYTES),
    ("notifications_subject_len_check", "subject", MAX_SUBJECT_BYTES),
    ("notifications_file_len_check", "file", MAX_FILE_BYTES),
];

/// Every `octet_length(<column>) <= <bytes>` the DDL declares, as `(column, bytes)`. The
/// inventory is derived from the CHECK EXPRESSION, not from a constraint-name suffix: a
/// column capped by a constraint someone named `notifications_subject_bound` would be
/// invisible to a `_len_check` filter, ship with no Rust twin, and answer 23514 (a 500)
/// where a 400 belongs.
fn ddl_octet_caps() -> Vec<(String, usize)> {
    let flat = SCHEMA_DDL.split_whitespace().collect::<Vec<_>>().join(" ");
    let marker = "octet_length(";
    flat.match_indices(marker)
        .map(|(index, _)| {
            let rest = &flat[index + marker.len()..];
            let (column, tail) = rest.split_once(')').expect("octet_length( with no close");
            let bytes = tail
                .trim_start()
                .strip_prefix("<= ")
                .and_then(|t| t.split(')').next())
                .and_then(|n| n.trim().parse::<usize>().ok())
                .unwrap_or_else(|| panic!("SCHEMA_DDL caps {column} with an expression this test cannot read: {tail}"));
            (column.to_string(), bytes)
        })
        .collect()
}

/// The over-cap value for one capped column, as a whole [`NewNotification`]. The `match` is
/// TOTAL by panic: a column added to [`DDL_CAPS`] with no arm here — and therefore possibly
/// no `*_within_cap` line in `validate_new` — fails instead of silently testing nothing.
fn over_cap_notification<'a>(column: &str, over: &'a str, base: &NewNotification<'a>) -> NewNotification<'a> {
    match column {
        "title" => NewNotification { title: over, ..*base },
        "body" => NewNotification { body: over, ..*base },
        "kind" => NewNotification { kind: over, ..*base },
        "actor_handle" => NewNotification {
            actor_handle: over,
            ..*base
        },
        "repository" => NewNotification {
            repository: over,
            ..*base
        },
        "subject" => NewNotification { subject: over, ..*base },
        "file" => NewNotification { file: over, ..*base },
        other => panic!(
            "DDL_CAPS names column {other:?} with no arm here — add one, and check \
             `validate_new` refuses it at all"
        ),
    }
}

fn ddl_clause(constraint: &str) -> String {
    let flat = SCHEMA_DDL.split_whitespace().collect::<Vec<_>>().join(" ");
    let needle = format!("CONSTRAINT {constraint} ");
    let start = flat.find(&needle).unwrap_or_else(|| {
        panic!(
            "SCHEMA_DDL declares no `CONSTRAINT {constraint}` — DDL_CAPS names a constraint the \
             schema never creates, so nothing backstops that column"
        )
    });
    let rest = &flat[start..];
    let end = ["),", ");"]
        .iter()
        .filter_map(|terminator| rest.find(terminator))
        .min()
        .map(|index| index + 1)
        .unwrap_or(rest.len());
    rest[..end].to_owned()
}

#[test]
fn every_contract_cap_matches_its_check_constraint_in_the_ddl() {
    for (constraint, column, max_bytes) in DDL_CAPS {
        let clause = ddl_clause(constraint);
        // OCTETS, not characters: the Rust twin is `str::len`, so a 200-character multibyte
        // title is more than 200 octets and only one of the two levels would refuse it.
        assert!(
            clause.contains(&format!("octet_length({column}) <= {max_bytes})")),
            "{constraint}: notificationsapi caps {column} at {max_bytes} OCTETS, but SCHEMA_DDL \
             says `{clause}`"
        );
    }
}

/// The reverse leg: a column the DDL caps that no contract cap names has no Rust twin, so
/// its 23514 reaches the caller as an unmapped `Internal` — an operator sees a 500 where a
/// 400 belongs. Derived from the CHECK expression, so a constraint whose NAME breaks the
/// house `_len_check` convention is caught too.
#[test]
fn every_octet_cap_in_the_ddl_is_mapped_by_a_contract_cap() {
    let declared = ddl_octet_caps();
    assert!(!declared.is_empty(), "SCHEMA_DDL declares no octet_length CHECK");
    for (column, bytes) in &declared {
        let mapped = DDL_CAPS
            .iter()
            .find(|(_, capped, _)| *capped == column.as_str())
            .unwrap_or_else(|| {
                panic!(
                    "SCHEMA_DDL caps `{column}` at {bytes} octets but no notificationsapi cap \
                     names it — its 23514 stays an unmapped Internal error instead of a 400"
                )
            });
        assert_eq!(
            mapped.2, *bytes,
            "the DDL caps `{column}` at {bytes} octets, the contract at {}",
            mapped.2
        );
    }
    for (constraint, column, _) in DDL_CAPS {
        assert!(
            declared.iter().any(|(capped, _)| capped.as_str() == *column),
            "{constraint}: the contract caps `{column}`, but SCHEMA_DDL declares no \
             `octet_length({column})` CHECK under it"
        );
    }
}

// ============================================================================
// 4. `retention_days_from_env` — ONLY an unset variable takes the default.
// ============================================================================

/// Restores the variable to whatever the process had, so one case cannot leak into another
/// (or into a `NotificationsModule::init` running in a later test).
struct EnvGuard(Option<String>);

impl EnvGuard {
    fn take() -> EnvGuard {
        EnvGuard(std::env::var(RETENTION_ENV).ok())
    }
    fn set(&self, value: impl AsRef<std::ffi::OsStr>) {
        std::env::set_var(RETENTION_ENV, value);
    }
    fn unset(&self) {
        std::env::remove_var(RETENTION_ENV);
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        match &self.0 {
            Some(v) => std::env::set_var(RETENTION_ENV, v),
            None => std::env::remove_var(RETENTION_ENV),
        }
    }
}

#[tokio::test]
async fn only_an_unset_retention_variable_takes_the_compiled_default() {
    let _serialized = DB_LOCK.lock().await;
    let guard = EnvGuard::take();
    guard.unset();
    assert_eq!(retention_days_from_env().unwrap(), DEFAULT_RETENTION_DAYS);
    guard.set("45");
    assert_eq!(retention_days_from_env().unwrap(), 45);
    guard.set("  7  ");
    assert_eq!(
        retention_days_from_env().unwrap(),
        7,
        "surrounding whitespace is trimmed, not a failure"
    );
}

/// A PRESENT-but-unusable value fails startup instead of silently pruning a 90-day inbox
/// two-thirds early. `NOTIFICATIONS_RETENTION_DAYS=${RETENTION_DAYS}` with the outer
/// variable unset expands to exactly the blank case.
#[tokio::test]
async fn a_present_but_unusable_retention_value_fails_startup() {
    let _serialized = DB_LOCK.lock().await;
    let guard = EnvGuard::take();
    // NOTE: `set_var(k, "")` REMOVES the variable on Windows, which would silently assert
    // the default instead of the bail — so the empty case is spelled as whitespace.
    for raw in ["   ", "\t", "0", "-1", "3651", "not-a-number", "30.5", "30 days"] {
        guard.set(raw);
        let err = retention_days_from_env().unwrap_err().to_string();
        assert!(
            err.contains(RETENTION_ENV),
            "{raw:?} must fail startup naming the variable, got {err}"
        );
    }
    guard.set(MAX_RETENTION_DAYS.to_string());
    assert_eq!(
        retention_days_from_env().unwrap(),
        MAX_RETENTION_DAYS,
        "the ceiling itself is usable — the range check must not be off by one"
    );
}

/// The `VarError::NotUnicode` arm: without it `std::env::var` returns an `Err` that a naive
/// `unwrap_or(default)` would swallow into the compiled default.
#[tokio::test]
async fn a_non_unicode_retention_value_fails_startup() {
    let _serialized = DB_LOCK.lock().await;
    let guard = EnvGuard::take();
    #[cfg(unix)]
    let bad = {
        use std::os::unix::ffi::OsStrExt;
        std::ffi::OsStr::from_bytes(&[0x66, 0xff, 0x6f]).to_os_string()
    };
    #[cfg(windows)]
    let bad = {
        use std::os::windows::ffi::OsStringExt;
        // A lone high surrogate: valid UTF-16 storage, not valid UTF-8.
        std::ffi::OsString::from_wide(&[0x0066, 0xD800, 0x006F])
    };
    guard.set(&bad);
    let err = retention_days_from_env().unwrap_err().to_string();
    assert!(
        err.contains("not valid unicode"),
        "a non-unicode value must bail, got {err}"
    );
}

// ============================================================================
// 5. Keyset paging — the `id` tiebreak on rows sharing one `created_at`.
// ============================================================================

/// Five rows, ONE `created_at`, paged three at a time. A bare `created_at <` predicate
/// (no `id` tiebreak) either loops on the same page forever or skips the rest of the tied
/// block — this walks the whole inbox and asserts every id exactly once.
#[tokio::test]
async fn keyset_paging_walks_rows_sharing_one_created_at_exactly_once() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool).await;
    let pid = unique_user(&pool).await;

    let key_prefix = operator_key(&pool).await;
    sqlx::query(
        "INSERT INTO notifications.messages \
             (id, user_id, kind, title, body, created_at, source_event_id) \
         SELECT gen_random_uuid(), $1::uuid, 'operator.mail', 'tied ' || n, 'b', \
                timestamptz '2026-01-02 03:04:05.678901+00', $2 || '-' || n \
           FROM generate_series(1, 5) AS n",
    )
    .bind(&pid)
    .bind(&key_prefix)
    .execute(&pool)
    .await
    .unwrap();

    let identity = Identity::user(pid.as_str());
    let mut seen: Vec<String> = Vec::new();
    let mut cursor = String::new();
    let mut pages = 0;
    let exhausted = loop {
        pages += 1;
        assert!(pages <= 6, "the walk never exhausted the inbox: saw {seen:?}");
        let page = svc
            .list(identity.clone(), cursor.clone(), 2, 0, String::new(), String::new())
            .await
            .unwrap();
        seen.extend(page.items.iter().map(|n| n.id.clone()));
        if page.next_cursor.is_empty() {
            break true;
        }
        assert_eq!(
            page.items.len(),
            2,
            "a non-final page must be full — a short page carrying a cursor means the \
             surplus-row probe is wrong"
        );
        cursor = page.next_cursor;
    };
    assert!(exhausted);
    assert_eq!(pages, 3, "5 rows at 2 per page is three pages, the last one short");

    let mut unique = seen.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(
        unique.len(),
        5,
        "every row must be seen EXACTLY once across the walk; saw {seen:?}"
    );

    cleanup(&pool, &[&pid]).await;
}

// ============================================================================
// 6. Ownership authz — 404, never 403, and A's row untouched.
// ============================================================================

/// The enumeration oracle. A 403 would confirm the id exists; ownership is a PREDICATE in
/// the statement, so B's call must be indistinguishable from a call on a row that never
/// existed — and it must leave A's `read_at` alone.
#[tokio::test]
async fn another_users_mark_read_is_not_found_and_changes_nothing() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool).await;
    let owner = unique_user(&pool).await;
    let stranger = unique_user(&pool).await;
    let id = seed_row(&svc, &pool, &owner, "owner's mail").await;

    let e = svc
        .mark_read(Identity::user(stranger.as_str()), id.clone())
        .await
        .expect_err("a stranger must not mark another user's row read");
    assert_eq!(
        e.status,
        Status::NotFound,
        "403 would confirm the id exists — the answer must be 404"
    );
    assert_eq!(
        rows_of(&pool, &owner).await,
        vec![(id.clone(), "operator.mail".to_string(), String::new())],
        "the owner's row must be UNREAD and still present after the stranger's call"
    );

    svc.mark_read(Identity::user(owner.as_str()), id.clone())
        .await
        .expect("the owner's own mark_read must succeed — the 404 above is not a broken query");

    cleanup(&pool, &[&owner, &stranger]).await;
}

#[tokio::test]
async fn another_users_delete_is_not_found_and_changes_nothing() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool).await;
    let owner = unique_user(&pool).await;
    let stranger = unique_user(&pool).await;
    let id = seed_row(&svc, &pool, &owner, "owner's mail").await;

    let e = svc
        .delete(Identity::user(stranger.as_str()), id.clone())
        .await
        .expect_err("a stranger must not delete another user's row");
    assert_eq!(e.status, Status::NotFound);
    assert_eq!(
        rows_of(&pool, &owner).await.len(),
        1,
        "the owner's row must survive the stranger's delete"
    );

    svc.delete(Identity::user(owner.as_str()), id.clone())
        .await
        .expect("the owner's own delete must succeed");
    assert!(rows_of(&pool, &owner).await.is_empty());
    assert_eq!(
        svc.delete(Identity::user(owner.as_str()), id).await.unwrap_err().status,
        Status::NotFound,
        "delete is not idempotent — a replay is a 404, which is why it is not #[retry_safe]"
    );

    cleanup(&pool, &[&owner, &stranger]).await;
}

/// `COALESCE(read_at, now())` is what licenses `#[retry_safe]` on `mark_read`: a replay must
/// answer with the SAME state. A bare `read_at = now()` passes "it returned Ok" but moves the
/// timestamp on every retry.
#[tokio::test]
async fn mark_read_twice_keeps_the_first_read_at() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool).await;
    let pid = unique_user(&pool).await;
    let id = seed_row(&svc, &pool, &pid, "read me").await;
    let identity = Identity::user(pid.as_str());

    svc.mark_read(identity.clone(), id.clone()).await.unwrap();
    let first = rows_of(&pool, &pid).await[0].2.clone();
    assert!(!first.is_empty(), "the first mark_read must stamp read_at");

    svc.mark_read(identity.clone(), id.clone()).await.unwrap();
    assert_eq!(
        rows_of(&pool, &pid).await[0].2,
        first,
        "a replay must keep the FIRST read timestamp"
    );

    let page = svc
        .list(identity, String::new(), 0, 0, String::new(), String::new())
        .await
        .unwrap();
    assert_eq!(page.items.len(), 1);
    assert!(
        !page.items[0].read_at.is_empty(),
        "the contract's read state is the non-empty read_at"
    );

    cleanup(&pool, &[&pid]).await;
}

// ============================================================================
// 7. Operator mail — the three outcomes of ONE dedup key (finding B3/19).
// ============================================================================

/// `ON CONFLICT DO NOTHING` collapses "the same form submitted twice" and "an edited form
/// resubmitted under its old key" into ONE SQL outcome. Only the first may read as success:
/// before the re-read, an operator's correction was silently discarded.
#[tokio::test]
async fn one_dedup_key_appends_dedups_and_refuses_an_edited_resubmit() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool).await;
    let pid = unique_user(&pool).await;
    let key = operator_key(&pool).await;
    let first = NewNotification {
        user_id: &pid,
        kind: "operator.mail",
        title: "Hello",
        body: "first",
        source_event_id: &key,
        ..Default::default()
    };
    let edited = NewNotification {
        body: "edited",
        ..first
    };

    assert!(
        matches!(svc.send_operator_mail(&first).await.unwrap(), Sent::Appended),
        "the first send under a fresh key appends"
    );
    assert!(
        matches!(svc.send_operator_mail(&first).await.unwrap(), Sent::Duplicate),
        "the IDENTICAL payload under the same key is the double-submit the key exists for"
    );
    assert!(
        matches!(svc.send_operator_mail(&edited).await.unwrap(), Sent::KeyReused),
        "a DIFFERENT body under the same key must not read as sent"
    );
    assert_eq!(rows_of(&pool, &pid).await.len(), 1, "exactly one row for one key");
    let (body,): (String,) = sqlx::query_as("SELECT body FROM notifications.messages WHERE source_event_id = $1")
        .bind(&key)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(body, "first", "the edited resubmit must NOT have overwritten the row");

    cleanup(&pool, &[&pid]).await;
}

/// The operator entry is where a key from the durable half of the shared column has to be
/// refused.
#[tokio::test]
async fn operator_mail_refuses_a_key_that_is_not_an_operator_key() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool).await;
    let pid = unique_user(&pool).await;
    let sent = svc
        .send_operator_mail(&NewNotification {
            user_id: &pid,
            kind: "operator.mail",
            title: "t",
            body: "b",
            source_event_id: "3f2504e0-4f89-11d3-9a0c-0305e82c3301",
            ..Default::default()
        })
        .await;
    let Err(e) = sent else {
        panic!("a bare uuid is the shape a durable event_id has — it must be refused")
    };
    assert_eq!(e.status, Status::Invalid);
    assert!(rows_of(&pool, &pid).await.is_empty());

    cleanup(&pool, &[&pid]).await;
}

// ============================================================================
// 8. Durable fan-in — reached through a REAL delivery, never by calling the guard.
// ============================================================================

/// The positive control for every skip assertion below: the same fixture, the same emit, one
/// delivery — and a row. Without it a green "no row" proves nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wallet_credit_becomes_one_inbox_row() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (ctx, _svc, transport) = wired_for_delivery(&pool).await;
    let pid = unique_user(&pool).await;

    emit_changed(&ctx, &pool, &pid, 120).await;
    assert_eq!(transport.deliver_all().await.unwrap(), 1);

    let rows = rows_of(&pool, &pid).await;
    assert_eq!(rows.len(), 1, "a credit is news — it must produce a row");
    assert_eq!(rows[0].1, KIND_WALLET_CREDIT);
    assert_subscription_unpoisoned(&pool, WALLET_CHANGED_SUB.id).await;

    cleanup(&pool, &[&pid]).await;
}

/// The `delta <= 0` guard, reached through a REAL delivery. `delivered == 1` proves the
/// handler RAN and answered `Ok(())`; the unpoisoned checkpoint proves the skip did not take
/// the subscription — every user's inbox — offline.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wallet_debit_is_skipped_without_pausing_the_subscription() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (ctx, _svc, transport) = wired_for_delivery(&pool).await;
    let pid = unique_user(&pool).await;

    emit_changed(&ctx, &pool, &pid, -50).await;
    assert_eq!(
        transport.deliver_all().await.unwrap(),
        1,
        "the debit must be DELIVERED and answered Ok — an Err handler is not counted"
    );
    assert!(rows_of(&pool, &pid).await.is_empty(), "a debit is not news");
    assert_subscription_unpoisoned(&pool, WALLET_CHANGED_SUB.id).await;

    emit_changed(&ctx, &pool, &pid, 0).await;
    assert_eq!(transport.deliver_all().await.unwrap(), 1);
    assert!(rows_of(&pool, &pid).await.is_empty(), "a zero delta is not news either");
    assert_subscription_unpoisoned(&pool, WALLET_CHANGED_SUB.id).await;

    cleanup(&pool, &[&pid]).await;
}

/// The `Status::Invalid` arm of `deliver_or_skip`, reached through a REAL delivery: a
/// producer's over-long `reason` renders a body past `MAX_BODY_BYTES`, the shared input
/// policy refuses it, and the handler must answer `Ok(())`. Propagating that `Err` would
/// back the subscription off and, after 20 tries, PAUSE it — every user's inbox offline
/// over one bad payload. The row-count assertion alone passes against that broken shape;
/// the unpoisoned checkpoint is the half that does not.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_over_long_payload_is_rejected_without_pausing_the_subscription() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (ctx, _svc, transport) = wired_for_delivery(&pool).await;
    let pid = unique_user(&pool).await;

    let mut tx = pool.begin().await.unwrap();
    let changed = walletevents::Changed {
        user_id: pid.clone(),
        currency: "gold".into(),
        delta: 120,
        balance_after: 100,
        reason: "r".repeat(MAX_BODY_BYTES + 1),
        ledger_id: "ledger-1".into(),
    };
    ctx.bus()
        .emit_tx(AnyTx::new(&mut *tx), &walletevents::CHANGED, &changed)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    assert_eq!(
        transport.deliver_all().await.unwrap(),
        1,
        "the rejected payload must be DELIVERED and answered Ok — an Err is not counted"
    );
    assert!(
        rows_of(&pool, &pid).await.is_empty(),
        "a body past the cap must not be written — the column CHECK would answer 23514"
    );
    assert_subscription_unpoisoned(&pool, WALLET_CHANGED_SUB.id).await;

    cleanup(&pool, &[&pid]).await;
}

/// The pre-check that avoids the 25P02 hazard: a non-canonical `user_id` must cost NO
/// statement, because a 22P02 inside the plane's delivery transaction aborts it and the
/// checkpoint `UPDATE` that follows an `Ok(())` then fails with 25P02 — which pauses the
/// subscription instead of skipping one payload.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_non_canonical_user_id_is_skipped_without_pausing_the_subscription() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (ctx, _svc, transport) = wired_for_delivery(&pool).await;
    let bogus = "not-a-uuid";

    emit_changed(&ctx, &pool, bogus, 120).await;
    assert_eq!(
        transport.deliver_all().await.unwrap(),
        1,
        "the payload must be DELIVERED and answered Ok, not faulted"
    );
    let (n,): (i64,) = sqlx::query_as("SELECT count(*) FROM notifications.messages WHERE kind = $1")
        .bind(KIND_WALLET_CREDIT)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_subscription_unpoisoned(&pool, WALLET_CHANGED_SUB.id).await;

    // The braced/uppercase spelling the tolerant operator cast folds is DELIVERED-strict:
    // it too must be skipped rather than cost a statement in the delivery transaction.
    let pid = unique_user(&pool).await;
    emit_changed(&ctx, &pool, &format!("{{{}}}", pid.to_uppercase()), 120).await;
    assert_eq!(transport.deliver_all().await.unwrap(), 1);
    assert!(rows_of(&pool, &pid).await.is_empty());
    assert_subscription_unpoisoned(&pool, WALLET_CHANGED_SUB.id).await;
    let (m,): (i64,) = sqlx::query_as("SELECT count(*) FROM notifications.messages WHERE kind = $1")
        .bind(KIND_WALLET_CREDIT)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, m, "neither malformed payload may have written a row");

    let _ = asyncevents::testing::cleanup_events(&pool, "user_id", bogus).await;
    cleanup(&pool, &[&pid]).await;
}

/// The OTHER half of `deliver_or_skip`'s verdict, and the only one no `Ok(())` proves:
/// anything that is NOT `Status::Invalid` is infrastructure and MUST propagate. Swallowed
/// into `Ok(())` it advances the checkpoint over an event that was never applied — the event
/// is LOST FOREVER, with no backoff and no `last_error` to find it by. `delivered == 0` plus
/// a recorded failure is what a retry looks like, and the decoy test proves both can move.
///
/// The failure is a 23514 raised INSIDE the delivery transaction by a `CHECK (false)` added
/// for the duration — 23514 is not the 22P02 the insert authority maps to `Invalid`, so it
/// takes exactly the arm under test. Nothing asserts between the two barrier calls: a panic
/// there would leave the shared table refusing every insert.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_infrastructure_failure_faults_the_delivery_and_keeps_the_event() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (ctx, _svc, transport) = wired_for_delivery(&pool).await;
    let pid = unique_user(&pool).await;
    emit_changed(&ctx, &pool, &pid, 120).await;

    set_insert_barrier(&pool, false).await;
    set_insert_barrier(&pool, true).await;
    let delivered = transport.deliver_all().await;
    let health = subscription_health(&pool, WALLET_CHANGED_SUB.id).await;
    let rows = rows_of(&pool, &pid).await.len();
    set_insert_barrier(&pool, false).await;

    assert_eq!(
        delivered.unwrap(),
        0,
        "an infrastructure failure must NOT be counted as a delivery — a counted one means \
         the checkpoint moved past an event that was never applied"
    );
    assert_eq!(rows, 0, "the barrier refused the insert");
    assert_eq!(
        health.1, 1,
        "the failure must be RECORDED so the plane retries and an operator can see it; \
         state = {:?}, last_error = {:?}",
        health.0, health.2
    );
    assert!(health.2.is_some(), "the failure must carry its error, not be swallowed");
    assert_eq!(health.0, "active", "one failure backs off, it does not pause yet");

    // The event was RETAINED, not skipped. The backoff is cleared as explicit state rather
    // than waited out on a real clock.
    clear_backoff(&pool, WALLET_CHANGED_SUB.id).await;
    assert_eq!(
        transport.deliver_all().await.unwrap(),
        1,
        "with the barrier gone the SAME event must still be there to deliver"
    );
    assert_eq!(
        rows_of(&pool, &pid).await.len(),
        1,
        "the retry lands the row the faulted attempt could not — nothing was lost"
    );
    assert_subscription_unpoisoned(&pool, WALLET_CHANGED_SUB.id).await;

    cleanup(&pool, &[&pid]).await;
}

/// Reads the subscription's checkpoint so a test can rewind it and have the plane deliver
/// the SAME `event_id` a second time — the operator re-drive the partial unique index exists
/// for.
async fn cursor_of(pool: &PgPool, id: &str) -> (i64, String, i64) {
    sqlx::query_as(
        "SELECT cursor_generation, cursor_xid::text, cursor_tie FROM asyncevents.subscriptions \
          WHERE subscription_id = $1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn rewind_cursor(pool: &PgPool, id: &str, cursor: &(i64, String, i64)) {
    sqlx::query(
        "UPDATE asyncevents.subscriptions \
            SET cursor_generation = $2, cursor_xid = $3::xid8, cursor_tie = $4 \
          WHERE subscription_id = $1",
    )
    .bind(id)
    .bind(cursor.0)
    .bind(&cursor.1)
    .bind(cursor.2)
    .execute(pool)
    .await
    .unwrap();
}

/// The dedup belt, driven END TO END: the checkpoint is rewound so the plane hands the
/// handler the SAME `event_id` again. Both halves matter — ONE row (the partial unique index
/// inferred by the repeated `WHERE`), and the second delivery answering `Ok(())` with the
/// subscription still active. The row count alone passes against the broken `Err`-on-23505
/// shape that takes every user's inbox offline.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_same_event_id_delivered_twice_yields_one_row_and_no_backoff() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (ctx, _svc, transport) = wired_for_delivery(&pool).await;
    let pid = unique_user(&pool).await;

    let before = cursor_of(&pool, WALLET_CHANGED_SUB.id).await;
    emit_changed(&ctx, &pool, &pid, 120).await;
    assert_eq!(transport.deliver_all().await.unwrap(), 1);
    assert_eq!(rows_of(&pool, &pid).await.len(), 1);

    rewind_cursor(&pool, WALLET_CHANGED_SUB.id, &before).await;
    assert_eq!(
        transport.deliver_all().await.unwrap(),
        1,
        "the re-drive must be delivered AND answered Ok — an Err would not be counted"
    );
    assert_eq!(
        rows_of(&pool, &pid).await.len(),
        1,
        "the partial unique index must collapse the re-drive onto the one row"
    );
    assert_subscription_unpoisoned(&pool, WALLET_CHANGED_SUB.id).await;

    cleanup(&pool, &[&pid]).await;
}

/// The instrument itself, proven by construction: a decoy subscription on the SAME topic
/// whose handler always fails, delivered in the same pass. Without it, `delivered == 1` and
/// `consecutive_failures == 0` are assertions nobody has shown can fail — every skip test
/// above would be "green by absence of errors".
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_faulting_handler_is_uncounted_and_backed_off() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    const DECOY_SUB: &str = "notifications.tests.poison-decoy.v1";
    ensure_schema(&pool).await;
    reset_subscription(&pool, WALLET_CHANGED_SUB.id).await;
    reset_subscription(&pool, USER_PROMOTED_SUB.id).await;
    reset_subscription(&pool, DECOY_SUB).await;

    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
    let m = NotificationsModule::new();
    m.register(&ctx).unwrap();
    m.init(&ctx).unwrap();
    ctx.bus().on_tx(
        bus::SubscriptionSpec {
            id: DECOY_SUB,
            start: bus::StartPosition::AfterRegistration,
        },
        &walletevents::CHANGED,
        |_delivery, _e: walletevents::Changed| {
            Box::pin(async move {
                Err(bus::Error::transport(std::io::Error::other(
                    "decoy handler: always fails",
                )))
            })
        },
    );
    transport.deliver_all().await.unwrap();

    let pid = unique_user(&pool).await;
    emit_changed(&ctx, &pool, &pid, 120).await;
    let (before_delivery,): (String,) = sqlx::query_as("SELECT clock_timestamp()::text")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        transport.deliver_all().await.unwrap(),
        1,
        "one event, two subscriptions: only the Ok delivery is counted — which is exactly \
         what `delivered == 1` asserts in the skip tests"
    );
    assert_eq!(rows_of(&pool, &pid).await.len(), 1);
    assert_subscription_unpoisoned(&pool, WALLET_CHANGED_SUB.id).await;

    let (state, failures, last_error, written_now, backed_off): (String, i32, Option<String>, bool, Option<bool>) =
        sqlx::query_as(
            "SELECT state, consecutive_failures, last_error, \
                updated_at > $2::timestamptz, \
                next_attempt_at - updated_at >= interval '1 second' \
           FROM asyncevents.subscriptions WHERE subscription_id = $1",
        )
        .bind(DECOY_SUB)
        .bind(&before_delivery)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(state, "active", "one failure backs off, it does not pause yet");
    // At least one, not exactly one: the 1 s backoff is wall-clock, and a drain pass over all
    // the module's subscriptions can outlast it, so `deliver_all`'s closing pass may retry
    // the decoy once more.
    assert!(
        failures >= 1,
        "a handler that returns Err DOES move consecutive_failures — so the `== 0` assertions \
         elsewhere are not vacuous (got {failures})"
    );
    assert!(last_error.is_some(), "the failure is recorded, not swallowed");
    // The count above tolerates retries, so it alone cannot show a backoff was set. Each
    // failure writes next_attempt_at = now() + backoff and updated_at = now() in one UPDATE,
    // so the last failure's row has a gap of at least the 1 s minimum backoff
    // (`BACKOFF_MIN_SECS` in core/asyncevents/src/worker.rs) however many retries ran, and an
    // updated_at past the stamp read before delivery ties that write to this delivery. Both
    // comparisons stay in SQL so only the database clock is involved.
    assert!(
        written_now,
        "the decoy row is written by this delivery, after the stamp read before it"
    );
    assert_eq!(
        backed_off,
        Some(true),
        "a failure sets next_attempt_at at least the 1 s minimum backoff past its write \
         (None = never set, Some(false) = set without a backoff)"
    );

    reset_subscription(&pool, DECOY_SUB).await;
    cleanup(&pool, &[&pid]).await;
}

// ============================================================================
// 9. Retention — the prune subscription and the watermarked batch loop.
// ============================================================================

/// Inserts one row at an explicit age, through plain SQL because no production path can
/// backdate `created_at`.
async fn seed_aged_row(pool: &PgPool, user_id: &str, key: &str, age_days: i32) {
    sqlx::query(
        "INSERT INTO notifications.messages \
             (id, user_id, kind, title, body, created_at, source_event_id) \
         VALUES (gen_random_uuid(), $1::uuid, 'operator.mail', 'aged', 'b', \
                 now() - make_interval(days => $2), $3)",
    )
    .bind(user_id)
    .bind(age_days)
    .bind(key)
    .execute(pool)
    .await
    .unwrap();
}

/// The prune reached through a REAL delivery of `scheduler.fired`: the subscription is
/// registered on the raw topic and its handler must match the schedule NAME.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_scheduler_fire_prunes_only_rows_past_retention() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (ctx, _svc, transport) = wired_for_delivery(&pool).await;
    let pid = unique_user(&pool).await;
    let old_key = operator_key(&pool).await;
    let fresh_key = operator_key(&pool).await;
    seed_aged_row(&pool, &pid, &old_key, DEFAULT_RETENTION_DAYS + 5).await;
    seed_aged_row(&pool, &pid, &fresh_key, 1).await;
    assert_eq!(rows_of(&pool, &pid).await.len(), 2);

    emit_fired(&ctx, &pool, PRUNE_SCHEDULE_NAME).await;
    // Two: this module hosts two raw sinks on `scheduler.fired` (retention and the purge
    // sweep), and every fire reaches both — each guards on the schedule name itself.
    assert_eq!(transport.deliver_all().await.unwrap(), 2);

    let keys: Vec<(String,)> =
        sqlx::query_as("SELECT source_event_id FROM notifications.messages WHERE user_id = $1::uuid")
            .bind(&pid)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        keys,
        vec![(fresh_key.clone(),)],
        "the row past retention must go and the fresh one must stay"
    );
    assert_subscription_unpoisoned(&pool, PRUNE_SUB.id).await;

    cleanup(&pool, &[&pid]).await;
}

/// The subscription receives EVERY schedule's fire (it is a raw sink on the whole topic), so
/// the name guard is the only thing standing between another module's daily fire and this
/// module's retention policy.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_foreign_schedule_name_prunes_nothing() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (ctx, _svc, transport) = wired_for_delivery(&pool).await;
    let pid = unique_user(&pool).await;
    let old_key = operator_key(&pool).await;
    seed_aged_row(&pool, &pid, &old_key, DEFAULT_RETENTION_DAYS + 5).await;

    emit_fired(&ctx, &pool, "audit-prune").await;
    assert_eq!(
        transport.deliver_all().await.unwrap(),
        2,
        "the foreign fire IS delivered to both raw sinks — the guard is in the handler"
    );
    assert_eq!(
        rows_of(&pool, &pid).await.len(),
        1,
        "another module's schedule must not prune this module's inbox"
    );

    // The positive control on the SAME row: this module's own name does prune it, so the
    // assertion above is not "nothing ever prunes".
    emit_fired(&ctx, &pool, PRUNE_SCHEDULE_NAME).await;
    assert_eq!(transport.deliver_all().await.unwrap(), 2);
    assert!(rows_of(&pool, &pid).await.is_empty());
    assert_subscription_unpoisoned(&pool, PRUNE_SUB.id).await;

    cleanup(&pool, &[&pid]).await;
}

/// The watermarked LOOP, with a statement-level probe as the instrument: every DELETE this
/// module issues is counted, so the test can assert that no single statement exceeds
/// `PRUNE_BATCH` (an unbounded DELETE would seq-scan and delete everything in one) and that
/// the sweep KEEPS GOING until a short batch (the per-fire cap this replaced left retention
/// permanently behind its inflow).
///
/// Everything — the probe, the rows and the deletes — lives in ONE transaction that is rolled
/// back, so the shared table is untouched and no cleanup can be skipped by a panic.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_fire_loops_batched_deletes_and_never_exceeds_the_batch_per_statement() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    ensure_schema(&pool).await;
    let pid = unique_user(&pool).await;
    let seeded = PRUNE_BATCH * 2 + 7;

    let mut tx = pool.begin().await.unwrap();
    sqlx::raw_sql(
        // `CREATE TRIGGER` takes SHARE ROW EXCLUSIVE on `notifications.messages`: unbounded,
        // a concurrent long transaction turns this test into a HANG that blocks every other
        // writer instead of a failure (`core/asyncevents/src/worker.rs` bounds the same
        // class).
        "SET LOCAL lock_timeout = '5s'; SET LOCAL statement_timeout = '60s'; \
         CREATE TEMP TABLE prune_probe (seq serial, n bigint) ON COMMIT DROP; \
         CREATE FUNCTION pg_temp.prune_probe_log() RETURNS trigger LANGUAGE plpgsql AS $fn$ \
           BEGIN INSERT INTO prune_probe (n) SELECT count(*) FROM removed; RETURN NULL; END $fn$; \
         CREATE TRIGGER notifications_prune_probe AFTER DELETE ON notifications.messages \
           REFERENCING OLD TABLE AS removed FOR EACH STATEMENT \
           EXECUTE FUNCTION pg_temp.prune_probe_log();",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO notifications.messages \
             (id, user_id, kind, title, body, created_at, source_event_id) \
         SELECT gen_random_uuid(), $1::uuid, 'operator.mail', 'aged', 'b', \
                now() - make_interval(days => 99), 'prune-probe-' || n \
           FROM generate_series(1, $2) AS n",
    )
    .bind(&pid)
    .bind(seeded)
    .execute(&mut *tx)
    .await
    .unwrap();

    let handler = PruneHandler {
        retention_days: DEFAULT_RETENTION_DAYS,
    };
    let payload = serde_json::to_vec(&schedulerevents::Fired {
        name: PRUNE_SCHEDULE_NAME.to_string(),
    })
    .unwrap();
    handler
        .call(
            bus::Delivery {
                event_id: "prune-probe-event",
                tx: AnyTx::new(&mut *tx),
            },
            payload,
        )
        .await
        .expect("the sweep must answer Ok");

    let counts: Vec<(i64,)> = sqlx::query_as("SELECT n FROM prune_probe ORDER BY seq")
        .fetch_all(&mut *tx)
        .await
        .unwrap();
    let counts: Vec<i64> = counts.into_iter().map(|(n,)| n).collect();
    assert!(
        counts.len() >= 3,
        "{seeded} stale rows at {PRUNE_BATCH} per statement must take at least 3 statements — \
         a per-fire CAP would stop after one; got {counts:?}"
    );
    assert!(
        counts.iter().all(|n| *n <= PRUNE_BATCH),
        "no single statement may delete more than PRUNE_BATCH rows; got {counts:?}"
    );
    assert!(
        *counts.last().unwrap() < PRUNE_BATCH,
        "the loop must end on a SHORT batch, not on a full one; got {counts:?}"
    );
    assert!(
        counts.iter().sum::<i64>() >= seeded,
        "every stale row must be swept in the one fire; got {counts:?} for {seeded} rows"
    );
    let (left,): (i64,) = sqlx::query_as("SELECT count(*) FROM notifications.messages WHERE user_id = $1::uuid")
        .bind(&pid)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(left, 0, "the fire must leave no stale row behind");

    tx.rollback().await.unwrap();
    // The rows cannot show the rollback — they were inserted AND deleted inside it, so the
    // count is 0 either way. The TRIGGER can: it is the artifact that would hurt the shared
    // database if this probe ever leaked, and it exists only if the transaction committed.
    let (triggers,): (i64,) = sqlx::query_as("SELECT count(*) FROM pg_trigger WHERE tgname = $1")
        .bind("notifications_prune_probe")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        triggers, 0,
        "the probe transaction rolled back — its trigger must not survive on the shared table"
    );
}

// ---------------------------------------------------------------------------
// The inbox nudge (Step 7): addressed by the ROW's user id, and only on an append
// ---------------------------------------------------------------------------

/// Records every `push::Sink::send` this process makes, so a test can assert WHAT was
/// addressed instead of that something was.
struct RecordingSink {
    sent: std::sync::Mutex<Vec<(push::Target, String, Vec<u8>)>>,
}

impl push::Sink for RecordingSink {
    fn send(&self, target: &push::Target, msg: &push::Message) -> Result<push::Delivered, push::Error> {
        self.sent
            .lock()
            .unwrap()
            .push((target.clone(), msg.topic.clone(), msg.payload.clone()));
        // The count a front with none of this user's devices answers — the nudge must
        // treat it as normal, not as a failure worth propagating.
        Ok(push::Delivered::Local(0))
    }
}

/// `wired`, plus a recording push sink installed on the context the service is built
/// from — the same seam `app::run` installs the gateway's `LocalSink` through.
async fn wired_with_sink(pool: &PgPool) -> (Arc<Service>, Arc<RecordingSink>) {
    ensure_schema(pool).await;
    let ctx = Context::with_db(pool.clone());
    let sink = Arc::new(RecordingSink {
        sent: std::sync::Mutex::new(Vec::new()),
    });
    ctx.push().install(sink.clone());
    let m = NotificationsModule::new();
    m.register(&ctx).unwrap();
    (m.svc(), sink)
}

/// The nudge is addressed to the user id the STATEMENT returned, never the caller's
/// spelling of it.
///
/// `$1::uuid` is a tolerant cast — an uppercase, braced or unhyphenated id addresses the
/// same row — while the front keys its connections by the session's `user_id`, which
/// accounts mints as `id::text` and is therefore always canonical lowercase. Nudging the
/// caller's spelling (an operator pastes an unchecked id into the send-mail form) resolved
/// to zero queues and answered `Local(0)`: indistinguishable from an offline user, and
/// invisible to any test that only asserts a nudge happened.
#[tokio::test]
async fn the_inbox_nudge_is_addressed_by_the_rows_canonical_user_id() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (svc, sink) = wired_with_sink(&pool).await;
    let canonical = unique_user(&pool).await;
    let shouted = canonical.to_ascii_uppercase();
    assert_ne!(shouted, canonical, "the fixture must actually differ in spelling");

    let key = operator_key(&pool).await;
    let sent = svc
        .send_operator_mail(&NewNotification {
            user_id: &shouted,
            kind: "operator.mail",
            title: "Hello",
            body: "first",
            source_event_id: &key,
            ..Default::default()
        })
        .await
        .expect("the cast accepts an uppercase uuid, so the row lands");
    assert!(matches!(sent, Sent::Appended));

    let recorded = sink.sent.lock().unwrap().clone();
    assert_eq!(recorded.len(), 1, "one appended row is one nudge");
    assert_eq!(
        recorded[0].0,
        push::Target::User(canonical.clone()),
        "the nudge must name the id the row holds, not the one the operator typed"
    );
    assert_eq!(recorded[0].1, notificationsapi::PUSH_NEW_TOPIC);
    assert_eq!(
        recorded[0].2,
        crate::service::PUSH_NEW_PAYLOAD.to_vec(),
        "an id-free payload: the row is not committed yet, so it cannot be named"
    );

    // A dedup no-op announces nothing — mail that already arrived must not be announced
    // twice by an operator re-drive.
    let again = svc
        .send_operator_mail(&NewNotification {
            user_id: &shouted,
            kind: "operator.mail",
            title: "Hello",
            body: "first",
            source_event_id: &key,
            ..Default::default()
        })
        .await
        .expect("a re-drive is a no-op, not an error");
    assert!(matches!(again, Sent::Duplicate));
    assert_eq!(
        sink.sent.lock().unwrap().len(),
        1,
        "the nudge lives inside the insert authority, so only an APPEND announces"
    );

    cleanup(&pool, &[canonical.as_str()]).await;
}

// ============================================================================
// Account-deletion purge (Steps 5-7): the tombstone, the sweep, and
// `deliver_or_skip`'s Ok(()) durable-path guard.
// ============================================================================

async fn purge_swept_at(pool: &PgPool, user_id: &str) -> Option<Option<String>> {
    sqlx::query_as::<_, (Option<String>,)>(
        "SELECT swept_at::text FROM notifications.purged_users WHERE user_id = $1::uuid",
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .unwrap()
    .map(|(s,)| s)
}

async fn stamp_purge_swept(pool: &PgPool, user_id: &str) {
    sqlx::query("UPDATE notifications.purged_users SET swept_at = now() WHERE user_id = $1::uuid")
        .bind(user_id)
        .execute(pool)
        .await
        .unwrap();
}

async fn cleanup_purge_row(pool: &PgPool, user_id: &str) {
    let _ = sqlx::query("DELETE FROM notifications.purged_users WHERE user_id = $1::uuid")
        .bind(user_id)
        .execute(pool)
        .await;
}

async fn message_count(pool: &PgPool, user_id: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM notifications.messages WHERE user_id = $1::uuid")
        .bind(user_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

fn purge_payload(name: &str) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({ "name": name })).unwrap()
}

async fn with_purge_cleanup<Fut>(
    pool: &PgPool,
    apps: Vec<String>,
    users: Vec<String>,
    tombstones: Vec<String>,
    body: Fut,
) where
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let mut task = tokio::spawn(body);
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(60), &mut task).await;
    if outcome.is_err() {
        task.abort();
        let _ = (&mut task).await;
    }
    if !matches!(outcome, Ok(Ok(()))) {
        for app in &apps {
            sqlx::query("SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE application_name = $1")
                .bind(app)
                .execute(pool)
                .await
                .unwrap();
        }
    }
    let refs: Vec<&str> = users.iter().map(String::as_str).collect();
    cleanup(pool, &refs).await;
    for pid in &tombstones {
        cleanup_purge_row(pool, pid).await;
    }
    match outcome {
        Ok(Ok(())) => {}
        Ok(Err(e)) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
        Ok(Err(e)) => panic!("notifications purge test task ended without completing: {e}"),
        Err(_) => panic!("notifications purge test body did not finish within 60s"),
    }
}

fn fixed_user(n: u64) -> String {
    format!("00000000-0000-0000-0000-{n:012x}")
}

async fn clear_fixed_user(pool: &PgPool, user_id: &str) {
    cleanup(pool, &[user_id]).await;
    cleanup_purge_row(pool, user_id).await;
}

async fn assert_claimed_by_the_next_fire(pool: &PgPool, user_id: &str) {
    let below: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM notifications.purged_users \
          WHERE swept_at IS NULL AND user_id < $1::uuid",
    )
    .bind(user_id)
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(
        below < crate::projection::NOTIFICATIONS_USERS_PER_FIRE,
        "precondition: {below} unswept tombstones sort below {user_id}, so the next fire \
         cannot claim it"
    );
}

async fn unstamped_tombstones(pool: &PgPool, ids: &[String]) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT user_id::text FROM notifications.purged_users \
          WHERE user_id = ANY($1::uuid[]) AND swept_at IS NULL ORDER BY user_id",
    )
    .bind(ids)
    .fetch_all(pool)
    .await
    .unwrap()
}

fn racer_pool(app: &str) -> PgPool {
    let options = testdb::dsn()
        .parse::<sqlx::postgres::PgConnectOptions>()
        .expect("DATABASE_URL parses")
        .application_name(app);
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(std::time::Duration::from_secs(60))
        .connect_lazy_with(options)
}

async fn racer_app(pool: &PgPool, what: &str) -> String {
    format!("notifications-{what}-{}", unique_user(pool).await)
}

async fn finish<T>(what: &str, handle: tokio::task::JoinHandle<T>) -> T {
    match tokio::time::timeout(std::time::Duration::from_secs(30), handle).await {
        Ok(Ok(value)) => value,
        Ok(Err(e)) => panic!("{what} task did not complete: {e}"),
        Err(_) => panic!("{what} did not finish within 30s"),
    }
}

async fn wait_advisory_parked<T>(pool: &PgPool, app: &str, key: i64, racer: &tokio::task::JoinHandle<T>) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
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
            "racer {app} neither parked on the advisory lock {key} nor finished"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

async fn wait_xact_parked<T>(pool: &PgPool, app: &str, xid: &str, racer: &tokio::task::JoinHandle<T>) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let parked: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid \
              WHERE a.application_name = $1 AND NOT l.granted AND l.locktype = 'transactionid' \
                AND l.transactionid::text = $2",
        )
        .bind(app)
        .bind(xid)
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
            "racer {app} neither parked on the transaction {xid} nor finished"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

async fn gate_dedup_key(gate: &mut sqlx::PgConnection, user_id: &str, key: &str) -> String {
    sqlx::query(
        "INSERT INTO notifications.messages (id, user_id, kind, title, body, source_event_id) \
         VALUES (gen_random_uuid(), $1::uuid, 'test.gate', 'gate', 'gate', $2)",
    )
    .bind(user_id)
    .bind(key)
    .execute(&mut *gate)
    .await
    .unwrap();
    sqlx::query_scalar("SELECT (pg_current_xact_id()::text::bigint % 4294967296)::text")
        .fetch_one(&mut *gate)
        .await
        .unwrap()
}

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

fn credit_of(user_id: &str) -> walletevents::Changed {
    walletevents::Changed {
        user_id: user_id.to_string(),
        currency: "gold".into(),
        delta: 10,
        balance_after: 10,
        reason: "test".into(),
        ledger_id: "ledger-race".into(),
    }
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

    let (n,): (i64,) = sqlx::query_as("SELECT count(*) FROM notifications.purged_users WHERE user_id = $1::uuid")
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

/// The sweep deletes ONLY the tombstoned target's inbox rows; a survivor is
/// untouched; a foreign `scheduler.fired` name sweeps nothing (positive control on
/// the same row); a redelivery (already swept) is a no-op.
#[tokio::test]
async fn sweep_deletes_target_survivor_untouched_and_ignores_foreign_schedule_name() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool).await;
    let target = fixed_user(0x100);
    clear_fixed_user(&pool, &target).await;
    let survivor = unique_user(&pool).await;

    let both = vec![target.clone(), survivor.clone()];
    with_purge_cleanup(&pool, vec![], both, vec![target.clone()], {
        let pool = pool.clone();
        let svc = svc.clone();
        async move {
            seed_row(&svc, &pool, &target, "Target row").await;
            seed_row(&svc, &pool, &survivor, "Survivor row").await;

            let mut conn = pool.acquire().await.unwrap();
            svc.store
                .plant_purged_user_tx(&mut conn, &target, "Target#0001")
                .await
                .unwrap();
            drop(conn);
            assert_claimed_by_the_next_fire(&pool, &target).await;

            let handler = crate::projection::PurgeSweepHandler { svc: svc.clone() };

            // Negative: a foreign schedule name sweeps nothing.
            let mut tx = pool.begin().await.unwrap();
            let delivery = bus::Delivery {
                event_id: "notifications:test",
                tx: AnyTx::new(&mut *tx),
            };
            handler.call(delivery, purge_payload("some-other-job")).await.unwrap();
            tx.commit().await.unwrap();
            assert_eq!(
                message_count(&pool, &target).await,
                1,
                "a foreign schedule name must not sweep"
            );
            assert_eq!(message_count(&pool, &survivor).await, 1);

            // Positive control, same row: the real name drains it, survivor untouched.
            let mut tx2 = pool.begin().await.unwrap();
            let delivery2 = bus::Delivery {
                event_id: "notifications:test",
                tx: AnyTx::new(&mut *tx2),
            };
            handler
                .call(delivery2, purge_payload(crate::projection::PURGE_SCHEDULE_NAME))
                .await
                .unwrap();
            tx2.commit().await.unwrap();
            assert_eq!(
                message_count(&pool, &target).await,
                0,
                "the target's inbox must be cleared"
            );
            assert_eq!(
                message_count(&pool, &survivor).await,
                1,
                "the survivor's inbox must be untouched"
            );
            assert!(purge_swept_at(&pool, &target).await.flatten().is_some());

            // Redelivery: swept_at excludes the target now — a no-op.
            let mut tx3 = pool.begin().await.unwrap();
            let delivery3 = bus::Delivery {
                event_id: "notifications:test",
                tx: AnyTx::new(&mut *tx3),
            };
            handler
                .call(delivery3, purge_payload(crate::projection::PURGE_SCHEDULE_NAME))
                .await
                .unwrap();
            tx3.commit().await.unwrap();
            assert_eq!(message_count(&pool, &target).await, 0);
        }
    })
    .await;
}

/// THE PREVIOUSLY-RISKY SHAPE: `deliver_or_skip` must answer `Ok(())` for a
/// tombstoned recipient — never `Err`, which would back off and eventually PAUSE
/// the wallet-credit subscription for EVERY user's inbox over one deleted
/// recipient. No inbox row is written for the purged user; a different,
/// non-tombstoned user on the identical handler still gets delivered.
#[tokio::test]
async fn deliver_or_skip_answers_ok_for_a_purged_recipient_without_pausing_the_subscription() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool).await;
    let purged = unique_user(&pool).await;
    let other = unique_user(&pool).await;

    let mut conn = pool.acquire().await.unwrap();
    svc.store
        .plant_purged_user_tx(&mut conn, &purged, "Purged#0001")
        .await
        .unwrap();
    drop(conn);

    let mut tx = pool.begin().await.unwrap();
    let delivery = bus::Delivery {
        event_id: "notifications:test-purged",
        tx: AnyTx::new(&mut *tx),
    };
    let purged_evt = walletevents::Changed {
        user_id: purged.clone(),
        currency: "gold".into(),
        delta: 100,
        balance_after: 100,
        reason: "test".into(),
        ledger_id: "ledger-1".into(),
    };
    let outcome = crate::projection::on_wallet_changed(svc.clone(), delivery, purged_evt).await;
    tx.commit().await.unwrap();
    assert!(
        outcome.is_ok(),
        "a purged recipient must answer Ok(()) — an Err here pauses every user's inbox"
    );
    assert_eq!(
        message_count(&pool, &purged).await,
        0,
        "no inbox row for a tombstoned recipient"
    );

    // Same handler, a DIFFERENT non-tombstoned recipient: still delivered normally.
    let mut tx2 = pool.begin().await.unwrap();
    let delivery2 = bus::Delivery {
        event_id: "notifications:test-other",
        tx: AnyTx::new(&mut *tx2),
    };
    let other_evt = walletevents::Changed {
        user_id: other.clone(),
        currency: "gold".into(),
        delta: 50,
        balance_after: 50,
        reason: "test".into(),
        ledger_id: "ledger-2".into(),
    };
    crate::projection::on_wallet_changed(svc.clone(), delivery2, other_evt)
        .await
        .expect("a non-tombstoned recipient must still be delivered");
    tx2.commit().await.unwrap();
    assert_eq!(message_count(&pool, &other).await, 1);

    cleanup(&pool, &[&purged, &other]).await;
    cleanup_purge_row(&pool, &purged).await;
}

async fn race_write(
    svc: Arc<Service>,
    push: Arc<push::Push>,
    operator: bool,
    app: String,
    user_id: String,
    key: String,
) -> Result<(), String> {
    if operator {
        let racer = Service::new(racer_pool(&app), push);
        let sent = racer
            .send_operator_mail(&NewNotification {
                user_id: &user_id,
                kind: "operator.mail",
                title: "Race",
                body: "race",
                source_event_id: &key,
                ..Default::default()
            })
            .await;
        return match sent {
            Ok(Sent::Appended) => Ok(()),
            Ok(_) => Err("operator mail did not append".to_string()),
            Err(e) => Err(format!("{:?}: {}", e.status, e.msg)),
        };
    }
    let racer = racer_pool(&app);
    let mut tx = racer.begin().await.map_err(|e| e.to_string())?;
    let delivery = bus::Delivery {
        event_id: &key,
        tx: AnyTx::new(&mut *tx),
    };
    let out = crate::projection::on_wallet_changed(svc, delivery, credit_of(&user_id)).await;
    tx.commit().await.map_err(|e| e.to_string())?;
    out.map_err(|e| e.to_string())
}

async fn race_key(pool: &PgPool, operator: bool) -> String {
    if operator {
        operator_key(pool).await
    } else {
        format!("notifications:race-{}", unique_user(pool).await)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn user_lock_key_is_one_per_uuid_across_spellings() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool).await;
    let canon = "a2b7e8c1-0000-4000-8000-0000000000f1";
    let hex = canon.replace('-', "");

    let key = taken_user_key(&pool, &svc, canon).await;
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
        "hyphens must not change the key"
    );
    assert_ne!(
        key,
        taken_user_key(&pool, &svc, "a2b7e8c1-0000-4000-8000-0000000000f2").await,
        "a genuinely different uuid must take a different key"
    );
    taken_user_key(&pool, &svc, "not-a-uuid").await;
}

#[tokio::test]
async fn operator_mail_to_a_malformed_user_id_is_invalid() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool).await;
    let key = operator_key(&pool).await;
    let e = svc
        .send_operator_mail(&NewNotification {
            user_id: "not-a-uuid",
            kind: "operator.mail",
            title: "t",
            body: "b",
            source_event_id: &key,
            ..Default::default()
        })
        .await
        .err()
        .expect("a malformed user id must be refused");
    assert_eq!(
        (e.status, e.msg.as_str()),
        (Status::Invalid, crate::service::MALFORMED_USER_ID)
    );
    let (n,): (i64,) = sqlx::query_as("SELECT count(*) FROM notifications.messages WHERE source_event_id = $1")
        .bind(&key)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, 0);
}

async fn sweep_waits_for_an_in_flight_write_case(operator: bool, base: u64) {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (ctx, svc) = wired(&pool).await;
    let target = fixed_user(base);
    clear_fixed_user(&pool, &target).await;
    let lock_key = taken_user_key(&pool, &svc, &target).await;
    let key = race_key(&pool, operator).await;
    let gate_app = racer_app(&pool, "race1-gate").await;
    let writer_app = racer_app(&pool, "race1-writer").await;
    let sweep_app = racer_app(&pool, "race1-sweep").await;
    let push = ctx.push().clone();

    let apps = vec![gate_app.clone(), writer_app.clone(), sweep_app.clone()];
    with_purge_cleanup(&pool, apps, vec![target.clone()], vec![target.clone()], {
        let pool = pool.clone();
        let svc = svc.clone();
        async move {
            let gate_pool = racer_pool(&gate_app);
            let mut gate = gate_pool.begin().await.unwrap();
            let gate_xid = gate_dedup_key(&mut gate, &target, &key).await;

            let writer = tokio::spawn(race_write(
                svc.clone(),
                push,
                operator,
                writer_app.clone(),
                target.clone(),
                key.clone(),
            ));
            assert!(
                wait_xact_parked(&pool, &writer_app, &gate_xid, &writer).await,
                "the write must be held at its INSERT, past its lock and its tombstone guard"
            );

            let mut conn = pool.acquire().await.unwrap();
            svc.store
                .plant_purged_user_tx(&mut conn, &target, "Race#0001")
                .await
                .unwrap();
            drop(conn);
            assert_claimed_by_the_next_fire(&pool, &target).await;

            let sweep = tokio::spawn({
                let handler = crate::projection::PurgeSweepHandler { svc: svc.clone() };
                let racer = racer_pool(&sweep_app);
                async move {
                    let mut tx = racer.begin().await.unwrap();
                    let delivery = bus::Delivery {
                        event_id: "notifications:race1",
                        tx: AnyTx::new(&mut *tx),
                    };
                    handler
                        .call(delivery, purge_payload(crate::projection::PURGE_SCHEDULE_NAME))
                        .await
                        .unwrap();
                    tx.commit().await.unwrap();
                }
            });
            let parked = wait_advisory_parked(&pool, &sweep_app, lock_key, &sweep).await;

            gate.rollback().await.unwrap();
            finish("race-1 write", writer)
                .await
                .expect("the write passed its guard before the tombstone");
            finish("race-1 sweep", sweep).await;

            assert_eq!(
                message_count(&pool, &target).await,
                0,
                "the in-flight write's row survived the erasure"
            );
            assert!(
                purge_swept_at(&pool, &target).await.flatten().is_some(),
                "the fire must stamp swept_at"
            );
            assert!(parked, "the sweep must have parked on the recipient's advisory lock");
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn sweep_waits_for_an_in_flight_durable_delivery() {
    sweep_waits_for_an_in_flight_write_case(false, 0x200).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn sweep_waits_for_an_in_flight_operator_mail() {
    sweep_waits_for_an_in_flight_write_case(true, 0x210).await;
}

async fn write_parks_behind_an_open_sweep_case(operator: bool, base: u64) {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (ctx, svc) = wired(&pool).await;
    let target = fixed_user(base);
    clear_fixed_user(&pool, &target).await;
    let lock_key = taken_user_key(&pool, &svc, &target).await;
    let key = race_key(&pool, operator).await;
    let sweep_app = racer_app(&pool, "race2-sweep").await;
    let writer_app = racer_app(&pool, "race2-writer").await;
    let push = ctx.push().clone();

    let apps = vec![sweep_app.clone(), writer_app.clone()];
    with_purge_cleanup(&pool, apps, vec![target.clone()], vec![target.clone()], {
        let pool = pool.clone();
        let svc = svc.clone();
        async move {
            let mut conn = pool.acquire().await.unwrap();
            svc.store
                .plant_purged_user_tx(&mut conn, &target, "Race#0002")
                .await
                .unwrap();
            drop(conn);
            assert_claimed_by_the_next_fire(&pool, &target).await;

            let sweep_pool = racer_pool(&sweep_app);
            let mut sweep_tx = sweep_pool.begin().await.unwrap();
            let handler = crate::projection::PurgeSweepHandler { svc: svc.clone() };
            let delivery = bus::Delivery {
                event_id: "notifications:race2",
                tx: AnyTx::new(&mut *sweep_tx),
            };
            handler
                .call(delivery, purge_payload(crate::projection::PURGE_SCHEDULE_NAME))
                .await
                .unwrap();
            let stamped: bool = sqlx::query_scalar(
                "SELECT swept_at IS NOT NULL FROM notifications.purged_users \
                  WHERE user_id = $1::uuid",
            )
            .bind(&target)
            .fetch_one(&mut *sweep_tx)
            .await
            .unwrap();
            assert!(stamped, "the open sweep must have locked and swept this user");

            let writer = tokio::spawn(race_write(
                svc.clone(),
                push,
                operator,
                writer_app.clone(),
                target.clone(),
                key.clone(),
            ));
            let parked = wait_advisory_parked(&pool, &writer_app, lock_key, &writer).await;
            assert!(
                parked,
                "the write must park on the recipient's lock while the sweep is open"
            );

            sweep_tx.commit().await.unwrap();
            let out = finish("race-2 write", writer).await;
            if operator {
                assert_eq!(
                    out,
                    Err(format!("{:?}: {}", Status::Invalid, crate::service::USER_DELETED)),
                    "operator mail to a purged recipient must answer USER_DELETED"
                );
            } else {
                assert_eq!(out, Ok(()), "a purged recipient must not pause the subscription");
            }
            assert_eq!(
                message_count(&pool, &target).await,
                0,
                "the refused write must add no row"
            );
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn durable_delivery_parks_behind_an_open_sweep_then_writes_nothing() {
    write_parks_behind_an_open_sweep_case(false, 0x300).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn operator_mail_parks_behind_an_open_sweep_then_answers_user_deleted() {
    write_parks_behind_an_open_sweep_case(true, 0x310).await;
}

async fn write_takes_the_user_lock_before_it_reads_the_tombstone_case(operator: bool, base: u64) {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (ctx, svc) = wired(&pool).await;
    let target = fixed_user(base);
    clear_fixed_user(&pool, &target).await;
    let lock_key = taken_user_key(&pool, &svc, &target).await;
    let key = race_key(&pool, operator).await;
    let gate_app = racer_app(&pool, "guard-gate").await;
    let writer_app = racer_app(&pool, "guard-writer").await;
    let push = ctx.push().clone();

    let apps = vec![gate_app.clone(), writer_app.clone()];
    with_purge_cleanup(&pool, apps, vec![target.clone()], vec![target.clone()], {
        let pool = pool.clone();
        let svc = svc.clone();
        async move {
            assert_eq!(
                purge_swept_at(&pool, &target).await,
                None,
                "precondition: no tombstone yet"
            );
            let gate_pool = racer_pool(&gate_app);
            let mut gate = gate_pool.begin().await.unwrap();
            svc.store.lock_user_tx(&mut gate, &target).await.unwrap();

            let writer = tokio::spawn(race_write(
                svc.clone(),
                push,
                operator,
                writer_app.clone(),
                target.clone(),
                key.clone(),
            ));
            let parked = wait_advisory_parked(&pool, &writer_app, lock_key, &writer).await;
            assert!(
                parked,
                "the write must park on the recipient's lock before its tombstone read"
            );

            let mut conn = pool.acquire().await.unwrap();
            svc.store
                .plant_purged_user_tx(&mut conn, &target, "Guard#0001")
                .await
                .unwrap();
            drop(conn);
            gate.rollback().await.unwrap();

            let out = finish("guard-order write", writer).await;
            if operator {
                assert_eq!(
                    out,
                    Err(format!("{:?}: {}", Status::Invalid, crate::service::USER_DELETED)),
                    "operator mail to a purged recipient must answer USER_DELETED"
                );
            } else {
                assert_eq!(out, Ok(()), "a purged recipient must not pause the subscription");
            }
            assert_eq!(
                message_count(&pool, &target).await,
                0,
                "a write that read the tombstone before the lock would insert after the release"
            );
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn durable_delivery_takes_the_user_lock_before_it_reads_the_tombstone() {
    write_takes_the_user_lock_before_it_reads_the_tombstone_case(false, 0x500).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn operator_mail_takes_the_user_lock_before_it_reads_the_tombstone() {
    write_takes_the_user_lock_before_it_reads_the_tombstone_case(true, 0x510).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn one_sweep_fire_stamps_at_most_64_users() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool).await;
    // The LOWEST fixed range, below the race tests' ids: a sibling that failed mid-race and
    // left its tombstone unswept must not sort among these.
    let ids: Vec<String> = (0x01..0x01 + 65).map(fixed_user).collect();
    for id in &ids {
        cleanup_purge_row(&pool, id).await;
    }
    let foreign_below: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM notifications.purged_users \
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

    let app = racer_app(&pool, "fire-bound").await;
    with_purge_cleanup(&pool, vec![app.clone()], vec![], ids.clone(), {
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

            let handler = crate::projection::PurgeSweepHandler { svc: svc.clone() };
            let mut tx = pool.begin().await.unwrap();
            let delivery = bus::Delivery {
                event_id: "notifications:cap",
                tx: AnyTx::new(&mut *tx),
            };
            handler
                .call(delivery, purge_payload(crate::projection::PURGE_SCHEDULE_NAME))
                .await
                .unwrap();
            tx.commit().await.unwrap();
            assert_eq!(
                unstamped_tombstones(&pool, &ids).await,
                vec![ids[64].clone()],
                "one fire must stamp exactly the 64 lowest of 65 tombstones"
            );

            let mut tx2 = pool.begin().await.unwrap();
            let delivery2 = bus::Delivery {
                event_id: "notifications:cap",
                tx: AnyTx::new(&mut *tx2),
            };
            handler
                .call(delivery2, purge_payload(crate::projection::PURGE_SCHEDULE_NAME))
                .await
                .unwrap();
            tx2.commit().await.unwrap();
            assert!(
                unstamped_tombstones(&pool, &ids).await.is_empty(),
                "the next fire must resume and stamp the last one"
            );
        }
    })
    .await;
}

async fn holds_advisory(pool: &PgPool, app: &str, key: i64) -> bool {
    let held: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid \
          WHERE a.application_name = $1 AND l.granted AND l.locktype = 'advisory' \
            AND l.objsubid = 1 AND ((l.classid::bigint << 32) | l.objid::bigint) = $2",
    )
    .bind(app)
    .bind(key)
    .fetch_one(pool)
    .await
    .unwrap();
    held > 0
}

fn probe_holds_advisory(app: &str, key: i64) -> bool {
    std::thread::spawn({
        let app = app.to_owned();
        move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async move {
                    let probe = PgPool::connect(&testdb::dsn()).await.unwrap();
                    holds_advisory(&probe, &app, key).await
                })
        }
    })
    .join()
    .unwrap()
}

#[tokio::test]
async fn operator_mail_releases_the_lock_before_it_answers_a_refusal() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (ctx, svc) = wired(&pool).await;
    let target = fixed_user(0x400);
    clear_fixed_user(&pool, &target).await;
    let lock_key = taken_user_key(&pool, &svc, &target).await;
    let app = racer_app(&pool, "release").await;
    let key = operator_key(&pool).await;
    let push = ctx.push().clone();

    let mut conn = pool.acquire().await.unwrap();
    svc.store
        .plant_purged_user_tx(&mut conn, &target, "Release#0001")
        .await
        .unwrap();
    drop(conn);

    let racer_db = racer_pool(&app);
    let racer = Service::new(racer_db.clone(), push);
    let mut control = racer_db.begin().await.unwrap();
    racer.store.lock_user_tx(&mut control, &target).await.unwrap();
    assert!(
        probe_holds_advisory(&app, lock_key),
        "the probe must see the racer's held user lock"
    );
    control.rollback().await.unwrap();

    let sent = racer
        .send_operator_mail(&NewNotification {
            user_id: &target,
            kind: "operator.mail",
            title: "t",
            body: "b",
            source_event_id: &key,
            ..Default::default()
        })
        .await;

    let held = probe_holds_advisory(&app, lock_key);
    drop(racer);
    cleanup_purge_row(&pool, &target).await;

    let e = sent.err().expect("operator mail to a purged recipient must be refused");
    assert_eq!(
        (e.status, e.msg.as_str()),
        (Status::Invalid, crate::service::USER_DELETED)
    );
    assert!(
        !held,
        "a refused operator mail must not leave its transaction's lock held"
    );
}

// ============================================================================
// Inbox screen ops: list filters, the unread count, mark_all_read, the old-table refusal.
// ============================================================================

/// One row with the structured fields, through the insert authority; returns its id.
async fn seed_review_row(svc: &Service, pool: &PgPool, user_id: &str, kind: &str, repository: &str) -> String {
    let key = unique_user(pool).await;
    let mut conn = pool.acquire().await.unwrap();
    assert!(svc
        .deliver_on(
            &mut conn,
            &NewNotification {
                user_id,
                kind,
                title: "Fix the loader",
                body: "quoted",
                source_event_id: &key,
                actor_handle: "Alice#1234",
                repository,
                subject: "mr-1",
                number: 4,
                file: "src/a.rs",
                line: 7,
            },
        )
        .await
        .unwrap());
    let (id,): (String,) = sqlx::query_as("SELECT id::text FROM notifications.messages WHERE source_event_id = $1")
        .bind(&key)
        .fetch_one(pool)
        .await
        .unwrap();
    id
}

async fn list_ids(svc: &Service, pid: &str, unread_only: i64, repository: &str, kind: &str) -> (Vec<String>, i64) {
    let page = svc
        .list(
            Identity::user(pid),
            String::new(),
            0,
            unread_only,
            repository.to_string(),
            kind.to_string(),
        )
        .await
        .unwrap();
    (page.items.into_iter().map(|n| n.id).collect(), page.unread)
}

#[tokio::test]
async fn list_filters_rows_and_counts_unread_over_the_whole_inbox() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool).await;
    let pid = unique_user(&pool).await;
    let stranger = unique_user(&pool).await;

    let r1 = seed_review_row(&svc, &pool, &pid, "review.requested", "repo-a").await;
    let r2 = seed_review_row(&svc, &pool, &pid, "review.mentioned", "repo-a").await;
    let r3 = seed_review_row(&svc, &pool, &pid, "review.requested", "repo-b").await;
    let r4 = seed_review_row(&svc, &pool, &pid, "wallet.credit", "").await;
    seed_review_row(&svc, &pool, &stranger, "review.requested", "repo-a").await;
    svc.mark_read(Identity::user(pid.as_str()), r1.clone()).await.unwrap();

    let sorted = |mut ids: Vec<String>| {
        ids.sort();
        ids
    };
    let expect = |ids: &[&String]| sorted(ids.iter().map(|s| s.to_string()).collect());

    let (all, unread) = list_ids(&svc, &pid, 0, "", "").await;
    assert_eq!(sorted(all), expect(&[&r1, &r2, &r3, &r4]));
    assert_eq!(
        unread, 3,
        "three of the caller's rows are unread; the stranger's never count"
    );

    let (ids, unread) = list_ids(&svc, &pid, 1, "", "").await;
    assert_eq!(sorted(ids), expect(&[&r2, &r3, &r4]), "unread_only drops the read row");
    assert_eq!(unread, 3);

    let (ids, unread) = list_ids(&svc, &pid, 0, "repo-a", "").await;
    assert_eq!(sorted(ids), expect(&[&r1, &r2]), "the repository filter is exact");
    assert_eq!(unread, 3, "the count ignores the filters");

    let (ids, _) = list_ids(&svc, &pid, 0, "", "review.requested").await;
    assert_eq!(sorted(ids), expect(&[&r1, &r3]), "the kind filter is exact");

    let (ids, unread) = list_ids(&svc, &pid, 1, "repo-a", "review.requested").await;
    assert!(ids.is_empty(), "the filters combine: r1 matches both but is read");
    assert_eq!(unread, 3, "an empty page still carries the unread count");

    let e = svc
        .list(
            Identity::user(pid.as_str()),
            String::new(),
            0,
            2,
            String::new(),
            String::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(e.status, Status::Invalid, "unread_only is 0 or 1, nothing else");

    // A filtered walk pages through the filtered rows only.
    let mut seen = Vec::new();
    let mut cursor = String::new();
    for _ in 0..4 {
        let page = svc
            .list(
                Identity::user(pid.as_str()),
                cursor.clone(),
                1,
                0,
                String::new(),
                "review.requested".to_string(),
            )
            .await
            .unwrap();
        seen.extend(page.items.into_iter().map(|n| n.id));
        if page.next_cursor.is_empty() {
            break;
        }
        cursor = page.next_cursor;
    }
    assert_eq!(sorted(seen), expect(&[&r1, &r3]));

    let page = svc
        .list(
            Identity::user(pid.as_str()),
            String::new(),
            0,
            0,
            String::new(),
            "review.mentioned".to_string(),
        )
        .await
        .unwrap();
    let row = &page.items[0];
    assert_eq!(
        (
            row.actor_handle.as_str(),
            row.repository.as_str(),
            row.subject.as_str(),
            row.number,
            row.file.as_str(),
            row.line
        ),
        ("Alice#1234", "repo-a", "mr-1", 4, "src/a.rs", 7),
        "the structured fields round-trip through insert_tx and the page"
    );

    let (ids, unread) = list_ids(&svc, "not-a-uuid", 0, "", "").await;
    assert!(ids.is_empty());
    assert_eq!(unread, 0, "a non-uuid identity owns an empty inbox, not a 500");

    cleanup(&pool, &[&pid, &stranger]).await;
}

#[tokio::test]
async fn mark_all_read_stamps_only_the_callers_unread_rows_and_keeps_first_timestamps() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool).await;
    let pid = unique_user(&pool).await;
    let stranger = unique_user(&pool).await;

    let first = seed_row(&svc, &pool, &pid, "first").await;
    seed_row(&svc, &pool, &pid, "second").await;
    seed_row(&svc, &pool, &pid, "third").await;
    seed_row(&svc, &pool, &stranger, "theirs").await;
    sqlx::query(
        "UPDATE notifications.messages SET read_at = timestamptz '2026-01-02 03:04:05+00' \
          WHERE id = $1::uuid",
    )
    .bind(&first)
    .execute(&pool)
    .await
    .unwrap();

    let identity = Identity::user(pid.as_str());
    let up_to = newest_of(&svc, &pid).await;
    svc.mark_all_read(identity.clone(), up_to.clone(), String::new(), String::new())
        .await
        .unwrap();
    let after_once = rows_of(&pool, &pid).await;
    assert!(
        after_once.iter().all(|(_, _, read_at)| !read_at.is_empty()),
        "{after_once:?}"
    );
    let first_read = |rows: &[(String, String, String)]| rows.iter().find(|(id, _, _)| *id == first).unwrap().2.clone();
    assert!(
        first_read(&after_once).starts_with("2026-01-02 03:04:05"),
        "an already-read row keeps its FIRST read timestamp: {after_once:?}"
    );

    svc.mark_all_read(identity.clone(), up_to.clone(), String::new(), String::new())
        .await
        .unwrap();
    assert_eq!(rows_of(&pool, &pid).await, after_once, "a replay changes nothing");

    assert!(
        rows_of(&pool, &stranger)
            .await
            .iter()
            .all(|(_, _, read_at)| read_at.is_empty()),
        "another user's rows are never touched"
    );
    assert_eq!(list_ids(&svc, &pid, 0, "", "").await.1, 0);

    svc.mark_all_read(Identity::user("not-a-uuid"), up_to, String::new(), String::new())
        .await
        .unwrap();

    cleanup(&pool, &[&pid, &stranger]).await;
}

/// The `newest` of the caller's first unfiltered page.
async fn newest_of(svc: &Service, pid: &str) -> String {
    let page = svc
        .list(Identity::user(pid), String::new(), 0, 0, String::new(), String::new())
        .await
        .unwrap();
    let first = page.items.first().expect("the inbox has a row");
    assert_eq!(page.newest, encode_cursor(&first.created_at, &first.id));
    page.newest
}

#[tokio::test]
async fn mark_all_read_leaves_a_row_newer_than_the_listed_page_unread() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool).await;
    let pid = unique_user(&pool).await;
    let identity = Identity::user(pid.as_str());

    let page = svc
        .list(identity.clone(), String::new(), 0, 0, String::new(), String::new())
        .await
        .unwrap();
    assert_eq!(page.newest, "", "an empty page has no newest row");

    let shown = [
        seed_row(&svc, &pool, &pid, "a").await,
        seed_row(&svc, &pool, &pid, "b").await,
    ];
    let up_to = newest_of(&svc, &pid).await;
    let late = seed_row(&svc, &pool, &pid, "arrived after the list").await;
    // Never race the clock: the late row sorts above the page by construction.
    sqlx::query(
        "UPDATE notifications.messages SET created_at = created_at + interval '1 hour' \
          WHERE id = $1::uuid",
    )
    .bind(&late)
    .execute(&pool)
    .await
    .unwrap();

    svc.mark_all_read(identity.clone(), up_to.clone(), String::new(), String::new())
        .await
        .unwrap();
    let after_once = rows_of(&pool, &pid).await;
    let read_at = |id: &str| after_once.iter().find(|row| row.0 == id).unwrap().2.clone();
    assert!(shown.iter().all(|id| !read_at(id).is_empty()), "{after_once:?}");
    assert_eq!(read_at(&late), "", "a row the screen never showed stays unread");

    svc.mark_all_read(identity.clone(), up_to, String::new(), String::new())
        .await
        .unwrap();
    assert_eq!(rows_of(&pool, &pid).await, after_once, "a replay changes nothing");

    let over_cap = "A".repeat(MAX_CURSOR_BYTES + 1);
    for (up_to, why) in [("", "empty"), ("!!!", "malformed"), (over_cap.as_str(), "over-long")] {
        let e = svc
            .mark_all_read(identity.clone(), up_to.to_string(), String::new(), String::new())
            .await
            .unwrap_err();
        assert_eq!(e.status, Status::Invalid, "an {why} up_to is refused");
        if why == "over-long" {
            assert_ne!(e.msg, MALFORMED_CURSOR, "the cap answers before the decode");
        }
    }
    assert_eq!(rows_of(&pool, &pid).await, after_once, "a refused call stamps nothing");

    cleanup(&pool, &[&pid]).await;
}

/// The gateway's own decode → in-process invoke, fed a body that predates `up_to`: the
/// generated request struct reads the missing key as empty, which must be refused, not read
/// as "mark everything".
#[tokio::test]
async fn a_mark_all_read_body_without_up_to_is_refused() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool).await;
    let pid = unique_user(&pool).await;
    seed_row(&svc, &pool, &pid, "unread").await;

    let op = notificationsapi::user_rpc::operations(svc.clone())
        .into_iter()
        .find(|op| op.operation.path == "/notifications/read")
        .expect("mark_all_read is an #[http] op");
    let wire = (op.binding.decode)(Some(b"{}"), &Default::default()).expect("a body without up_to decodes");
    let response = (op.local.invoke)(Identity::user(pid.as_str()), wire).await.unwrap();
    let answer: serde_json::Value = serde_json::from_slice(&response).unwrap();
    assert_eq!(answer["status"], "Invalid", "{answer}");
    assert_eq!(answer["err"], EMPTY_UP_TO, "{answer}");
    assert!(rows_of(&pool, &pid).await.iter().all(|row| row.2.is_empty()));

    cleanup(&pool, &[&pid]).await;
}

/// A delivery whose transaction began BEFORE another row was stamped, committed and listed,
/// must still sort above that row: `DEFAULT now()` would stamp it with its transaction's
/// start, below the listed `newest`, so `mark_all_read` would mark a row nobody showed and
/// the first page would not carry it. No clock is raced: the setup asserts that A's `now()`
/// is below B's `created_at`, the ordering the old stamp would have sorted by.
#[tokio::test]
async fn a_delivery_committed_after_the_list_sorts_above_it_whatever_its_start() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool).await;
    let pid = unique_user(&pool).await;
    let identity = Identity::user(pid.as_str());

    let mut a = pool.begin().await.unwrap();
    let (a_started,): (String,) = sqlx::query_as("SELECT now()::text").fetch_one(&mut *a).await.unwrap();

    let b = seed_row(&svc, &pool, &pid, "committed first").await;
    let up_to = newest_of(&svc, &pid).await;
    let (setup_holds,): (bool,) =
        sqlx::query_as("SELECT $1::timestamptz < created_at FROM notifications.messages WHERE id = $2::uuid")
            .bind(&a_started)
            .bind(&b)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(setup_holds, "A's transaction began before B was stamped");

    let key = operator_key(&pool).await;
    assert!(svc
        .deliver_on(
            &mut a,
            &NewNotification {
                user_id: &pid,
                kind: "operator.mail",
                title: "began first, committed last",
                body: "seeded",
                source_event_id: &key,
                ..Default::default()
            },
        )
        .await
        .unwrap());
    a.commit().await.unwrap();
    let (late,): (String,) = sqlx::query_as("SELECT id::text FROM notifications.messages WHERE source_event_id = $1")
        .bind(&key)
        .fetch_one(&pool)
        .await
        .unwrap();

    svc.mark_all_read(identity.clone(), up_to, String::new(), String::new())
        .await
        .unwrap();
    let rows = rows_of(&pool, &pid).await;
    let read_at = |id: &str| rows.iter().find(|row| row.0 == id).unwrap().2.clone();
    assert!(!read_at(&b).is_empty(), "the listed row is read: {rows:?}");
    assert_eq!(
        read_at(&late),
        "",
        "a row committed after the list stays unread: {rows:?}"
    );
    assert_eq!(
        list_ids(&svc, &pid, 0, "", "").await.0,
        [late, b],
        "commit order, newest first"
    );

    cleanup(&pool, &[&pid]).await;
}

/// The clock-regression arm of the stamp: with the user's newest row an hour AHEAD of the
/// database clock (a clock stepped back, or a row stamped by a faster host), the next delivery
/// is stamped exactly one microsecond past it, never at `clock_timestamp()`, so it still sorts
/// first and above every `newest` a screen was handed.
#[tokio::test]
async fn a_delivery_after_a_future_stamped_row_sorts_one_microsecond_above_it() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool).await;
    let pid = unique_user(&pool).await;

    let ahead = seed_row(&svc, &pool, &pid, "stamped an hour ahead").await;
    sqlx::query(
        "UPDATE notifications.messages SET created_at = now() + interval '1 hour' \
          WHERE id = $1::uuid",
    )
    .bind(&ahead)
    .execute(&pool)
    .await
    .unwrap();
    let next = seed_row(&svc, &pool, &pid, "delivered after").await;

    let (one_past,): (bool,) = sqlx::query_as(
        "SELECT n.created_at = a.created_at + interval '1 microsecond' \
           FROM notifications.messages n, notifications.messages a \
          WHERE n.id = $1::uuid AND a.id = $2::uuid",
    )
    .bind(&next)
    .bind(&ahead)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(
        one_past,
        "the next row is stamped one microsecond past the user's newest"
    );
    assert_eq!(
        list_ids(&svc, &pid, 0, "", "").await.0,
        [next, ahead],
        "commit order, newest first"
    );

    cleanup(&pool, &[&pid]).await;
}

/// A screen filtered to one repository and kind marks only what that filter lists: a row of
/// another repository or kind that sorts BELOW the page's `newest` stays unread.
#[tokio::test]
async fn mark_all_read_stamps_only_the_rows_its_filters_list() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool).await;
    let pid = unique_user(&pool).await;

    // Seeded oldest first, so both strangers to the filter sort below the listed newest.
    let other_repo = seed_review_row(&svc, &pool, &pid, "review.mentioned", "repo-y").await;
    let other_kind = seed_review_row(&svc, &pool, &pid, "review.commented", "repo-x").await;
    let listed = seed_review_row(&svc, &pool, &pid, "review.mentioned", "repo-x").await;

    let page = svc
        .list(
            Identity::user(pid.as_str()),
            String::new(),
            0,
            0,
            "repo-x".to_string(),
            "review.mentioned".to_string(),
        )
        .await
        .unwrap();
    assert_eq!(
        page.items.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(),
        [listed.as_str()]
    );
    svc.mark_all_read(
        Identity::user(pid.as_str()),
        page.newest,
        "repo-x".to_string(),
        "review.mentioned".to_string(),
    )
    .await
    .unwrap();

    let rows = rows_of(&pool, &pid).await;
    let read_at = |id: &str| rows.iter().find(|row| row.0 == id).unwrap().2.clone();
    assert!(!read_at(&listed).is_empty(), "the listed row is read: {rows:?}");
    assert_eq!(
        read_at(&other_repo),
        "",
        "another repository's row stays unread: {rows:?}"
    );
    assert_eq!(read_at(&other_kind), "", "another kind's row stays unread: {rows:?}");
    assert_eq!(list_ids(&svc, &pid, 0, "", "").await.1, 2);

    cleanup(&pool, &[&pid]).await;
}

/// The parsed column list against Postgres itself: a table created from `MESSAGE_COLUMNS`
/// passes the refusal, and `information_schema` reports exactly the `(name, data_type)`
/// pairs `message_columns` derives, so a wrong `DATA_TYPES` row or a misparsed column fails
/// here instead of being copied into a hand-written expectation.
#[tokio::test]
async fn message_columns_match_a_table_created_from_the_column_list() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let suffix = unique_user(&pool).await.replace('-', "");
    let schema = format!("notifications_cols_{suffix}");
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE SCHEMA {schema}; CREATE TABLE {schema}.messages ({});",
        crate::MESSAGE_COLUMNS
    )))
    .execute(&pool)
    .await
    .unwrap();
    let refused = crate::refuse_stale_messages(&pool, &schema).await;
    let found: Result<Vec<(String, String)>, _> = sqlx::query_as(
        "SELECT column_name::text, data_type::text FROM information_schema.columns \
          WHERE table_schema = $1 AND table_name = 'messages' ORDER BY ordinal_position",
    )
    .bind(&schema)
    .fetch_all(&pool)
    .await;
    let _ = sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&pool)
        .await;
    refused.expect("a table created from MESSAGE_COLUMNS passes the refusal");
    let declared: Vec<(String, String)> = crate::message_columns()
        .unwrap()
        .into_iter()
        .map(|(name, data_type)| (name.to_string(), data_type.to_string()))
        .collect();
    assert_eq!(found.unwrap(), declared);
}

/// `message_columns` splits the column list by hand: a comment, a non-empty string literal
/// or a quoted identifier there could hide or invent a comma. The empty default `''` is
/// the one quote it admits.
#[test]
fn the_messages_column_list_holds_nothing_the_hand_parser_misreads() {
    let list = crate::MESSAGE_COLUMNS;
    let without_empty_literals = list.replace("''", "");
    for token in ["--", "/*", "'", "\"", "$$"] {
        assert!(
            !without_empty_literals.contains(token),
            "the messages column list contains {token}: {list}"
        );
    }
}

#[tokio::test]
async fn migrate_refuses_a_messages_table_without_a_declared_column() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    ensure_schema(&pool).await;
    crate::migrate_in(&pool, "notifications").await.unwrap();

    let suffix = unique_user(&pool).await.replace('-', "");
    let schema = format!("notifications_stale_{suffix}");
    crate::migrate_in(&pool, &schema)
        .await
        .expect("a schema without a messages table passes the refusal");

    // Every column the DDL declares but its last one, `line`: the refusal must read the
    // whole column list out of MESSAGE_COLUMNS, not just its head.
    let columns = crate::message_columns().unwrap();
    assert_eq!(columns.first().map(|c| c.0), Some("id"), "{columns:?}");
    assert_eq!(columns.last().map(|c| c.0), Some("line"), "{columns:?}");

    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE SCHEMA {schema}; \
         CREATE TABLE {schema}.messages (id uuid PRIMARY KEY, user_id uuid NOT NULL, \
           kind text NOT NULL, title text NOT NULL, body text NOT NULL, \
           created_at timestamptz NOT NULL DEFAULT now(), read_at timestamptz, \
           source_event_id text, actor_handle text NOT NULL DEFAULT '', \
           repository text NOT NULL DEFAULT '', subject text NOT NULL DEFAULT '', number bigint NOT NULL DEFAULT 0, \
           file text NOT NULL DEFAULT '');"
    )))
    .execute(&pool)
    .await
    .unwrap();
    let refused = crate::migrate_in(&pool, &schema).await;
    let _ = sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&pool)
        .await;
    let msg = refused.expect_err("an old messages table must be refused").to_string();
    assert!(
        msg.contains("has no line column") && msg.contains(&format!("DROP SCHEMA {schema} CASCADE")),
        "{msg}"
    );

    // Every declared column present, but `line` as an `integer`: the names alone match.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE SCHEMA {schema}; \
         CREATE TABLE {schema}.messages (id uuid PRIMARY KEY, user_id uuid NOT NULL, \
           kind text NOT NULL, title text NOT NULL, body text NOT NULL, \
           created_at timestamptz NOT NULL DEFAULT now(), read_at timestamptz, \
           source_event_id text, actor_handle text NOT NULL DEFAULT '', \
           repository text NOT NULL DEFAULT '', subject text NOT NULL DEFAULT '', number bigint NOT NULL DEFAULT 0, \
           file text NOT NULL DEFAULT '', line integer NOT NULL DEFAULT 0);"
    )))
    .execute(&pool)
    .await
    .unwrap();
    let refused = crate::migrate_in(&pool, &schema).await;
    let _ = sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&pool)
        .await;
    let msg = refused
        .expect_err("a column of another type must be refused")
        .to_string();
    assert!(
        msg.contains("messages.line is integer, SCHEMA_DDL declares bigint")
            && msg.contains(&format!("DROP SCHEMA {schema} CASCADE")),
        "{msg}"
    );
}

/// The gateway's own decode → in-process invoke → encode, fed a body that predates the
/// filters: the generated request struct must read the missing keys as "no filter".
#[tokio::test]
async fn a_list_body_without_the_filter_fields_lists_everything() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool).await;
    let pid = unique_user(&pool).await;
    let read = seed_row(&svc, &pool, &pid, "read").await;
    seed_row(&svc, &pool, &pid, "unread").await;
    svc.mark_read(Identity::user(pid.as_str()), read).await.unwrap();

    let op = notificationsapi::user_rpc::operations(svc.clone())
        .into_iter()
        .find(|op| op.operation.path == "/notifications/list")
        .expect("list is an #[http] op");
    let wire = (op.binding.decode)(Some(br#"{"cursor":"","limit":0}"#), &Default::default())
        .expect("a body without the filter keys decodes");
    let response = (op.local.invoke)(Identity::user(pid.as_str()), wire).await.unwrap();
    let (body, status) = (op.binding.encode)(&response).unwrap();
    assert_eq!(status, Status::Ok);
    let page: Page = serde_json::from_slice(&body.unwrap()).unwrap();
    assert_eq!(page.items.len(), 2, "no filter applies: {page:?}");
    assert_eq!(page.unread, 1);

    cleanup(&pool, &[&pid]).await;
}

async fn emit_shipping(
    ctx: &Context,
    pool: &PgPool,
    order_id: &str,
    user_id: &str,
    status: shippingevents::Status,
    tracking: &str,
) {
    let mut tx = pool.begin().await.unwrap();
    let changed = shippingevents::StatusChanged {
        order_id: order_id.into(),
        user_id: user_id.into(),
        status,
        tracking: tracking.into(),
    };
    ctx.bus()
        .emit_tx(AnyTx::new(&mut *tx), &shippingevents::STATUS_CHANGED, &changed)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

async fn shipping_rows(pool: &PgPool, user_id: &str) -> Vec<(String, String)> {
    sqlx::query_as("SELECT kind, body FROM notifications.messages WHERE user_id = $1::uuid ORDER BY kind")
        .bind(user_id)
        .fetch_all(pool)
        .await
        .unwrap()
}

/// One notice per notifying status, the tracking number in the shipped one, nothing for
/// `awaiting` and `cancelled`; a second event for an already-noticed `(order, status)`, as a
/// replay produces, adds no row.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shipment_status_adds_one_notice_and_a_replay_adds_nothing() {
    use shippingevents::Status;
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (ctx, _svc, transport) = wired_for_delivery(&pool).await;
    let pid = unique_user(&pool).await;
    let order = unique_user(&pool).await;

    for status in [Status::Awaiting, Status::Shipped, Status::Delivered, Status::Cancelled] {
        emit_shipping(&ctx, &pool, &order, &pid, status, "TRACK-9").await;
    }
    assert_eq!(transport.deliver_all().await.unwrap(), 4);
    let rows = shipping_rows(&pool, &pid).await;
    assert_eq!(rows.len(), 2, "only shipped and delivered notify: {rows:?}");
    assert_eq!(rows[0].0, crate::projection::KIND_SHIPMENT_DELIVERED);
    assert!(!rows[0].1.contains("TRACK-9"), "{rows:?}");
    assert_eq!(rows[1].0, crate::projection::KIND_SHIPMENT_SHIPPED);
    assert!(rows[1].1.contains("TRACK-9"), "{rows:?}");

    emit_shipping(&ctx, &pool, &order, &pid, Status::Shipped, "TRACK-9").await;
    emit_shipping(&ctx, &pool, &order, &pid, Status::Delivered, "").await;
    assert_eq!(transport.deliver_all().await.unwrap(), 2);
    assert_eq!(shipping_rows(&pool, &pid).await, rows, "a replay must add nothing");

    cleanup(&pool, &[&pid]).await;
}

/// No tracking at `shipped` gives the plain notice.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shipped_notice_without_tracking_omits_the_number() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (ctx, _svc, transport) = wired_for_delivery(&pool).await;
    let pid = unique_user(&pool).await;
    let order = unique_user(&pool).await;

    emit_shipping(&ctx, &pool, &order, &pid, shippingevents::Status::Shipped, "").await;
    assert_eq!(transport.deliver_all().await.unwrap(), 1);
    let rows = shipping_rows(&pool, &pid).await;
    assert_eq!(rows.len(), 1);
    assert!(!rows[0].1.contains("Tracking"), "{rows:?}");

    cleanup(&pool, &[&pid]).await;
}
