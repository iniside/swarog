//! V2 event-log storage: the XID-ordered shared log (`asyncevents.events`), the
//! commit-safe append protocol, and the plane's identity/generation metadata.
//! This is the LIVE append path: [`crate::transport::LogTransport::enqueue_tx`]
//! calls [`append`] directly on the producer's own transaction, which is one
//! statement: `asyncevents.emit_event` seeds the topic's history contract, checks
//! drift and appends. The legacy `outbox`/`inbox` push path has been dropped
//! ([`crate::LEGACY_DROP_DDL`] tears down those tables plus the pre-rename
//! `messaging` schema) — there is no separate producer module anymore.
//!
//! Correctness model (docs/plans/2026-07-09-2234-durable-event-log-fresh-plan.md):
//! a position is `(generation, producer_xid, tie_breaker)` — `bigserial` is never
//! a cursor. `producer_xid` is `pg_current_xact_id()` of the producing top-level
//! transaction; a reader may only observe current-generation rows satisfying
//! `producer_xid < pg_snapshot_xmin(pg_current_snapshot())` (the frontier), so an
//! earlier-xid transaction that commits LATER can never fill a gap behind an
//! advanced cursor. Every writer takes the transaction-scoped SHARED advisory
//! lock on [`WRITER_LOCK_KEY`] before reading `plane_meta.generation`; a
//! generation bump takes the EXCLUSIVE form, waiting every in-flight writer out,
//! so no event of generation N is ever inserted after the bump to N+1 commits.
//!
//! xid8 codec convention: sqlx has no `xid8` codec, so every bind/decode crosses
//! the boundary as text (`$n::xid8` in, `producer_xid::text` out);
//! `bus::EventPosition::xid` is a `u64` parsed from that text; ORDER/comparison
//! happens in SQL (row comparison), never in Rust.

use anyhow::Context as _;
use bus::{EventContract, HistoryPolicy};
use sqlx::{PgConnection, PgPool};

/// The one fixed advisory-lock key of the writer protocol. Shared form: every
/// appender (Rust [`append`] and any module-owned SQL calling
/// `asyncevents.append_event`, e.g. config's trigger at plan Step 7). Exclusive
/// form: [`bump_generation`] only. ASCII `"asyncevt"` as a positive i64.
pub const WRITER_LOCK_KEY: i64 = 0x6173_796E_6365_7674;

/// Serializes concurrent [`ensure_schema`] runs (parallel test binaries / split
/// processes booting against one DB): idempotent DDL racing itself can still
/// deadlock on catalog locks or fail `CREATE OR REPLACE FUNCTION` with "tuple
/// concurrently updated". ASCII `"asyncmig"`.
const MIGRATE_LOCK_KEY: i64 = 0x6173_796E_636D_6967;

/// Bound on EVERY lock wait in the V2 DDL transaction before it gives up loudly
/// (SQLSTATE `55P03`): the `pg_advisory_xact_lock` wait on the migrate key, any
/// relation lock a later statement waits for, and the `plane_meta` seed's wait
/// on an open updater of that row alike ([`lock_timeout_message`] names which
/// one). Mirrors `core/lifecycle`'s `MODULE_MIGRATE_LOCK_TIMEOUT`
/// (same 60s convention). `SET LOCAL`, not `SET` + `RESET`: the migrate lock is
/// transaction-scoped (`pg_advisory_xact_lock`, not `_lock`), so `SET LOCAL`
/// self-resets at `COMMIT`/`ROLLBACK` — simpler than lifecycle's session-lock
/// dance (`SET` before, `RESET` after on the same connection) which exists only
/// because that lock spans many independent transactions.
const V2_MIGRATE_LOCK_TIMEOUT: &str = "60s";

/// The exact number of top-level statements in [`V2_DDL_TEMPLATE`], INCLUDING
/// the literal `BEGIN;`/`COMMIT;` pair (which the executor skips). Pinned as a
/// loud tripwire for [`split_sql_statements`]: the splitter is deliberately
/// minimal (dollar-quote-aware only — it does not lex `--` comments or `'...'`
/// string literals, because the template contains no top-level `;` inside
/// either), so if a future edit to the template adds one, the count assert in
/// [`ensure_schema_with_lock_timeout`] fails at the first migrate with a
/// message naming this constant — a missplit statement must never reach
/// Postgres half-parsed. UPDATE THIS COUNT (and re-check the splitter's
/// assumptions) whenever a statement is added to or removed from the template
/// in `core/asyncevents/src/store.rs`.
const V2_DDL_STATEMENT_COUNT: usize = 17;

/// The V2 DDL. Idempotent; runs in ONE transaction under
/// the exclusive migrate advisory lock (`{migrate_key}`), bounded by
/// `SET LOCAL lock_timeout = '{lock_timeout}'` (see [`V2_MIGRATE_LOCK_TIMEOUT`]).
/// `asyncevents.append_event`
/// owns the WHOLE writer protocol so there is exactly one implementation:
/// shared advisory lock -> read `plane_meta.generation` -> INSERT stamped with
/// `pg_current_xact_id()` -> return the stable `event_id`. `ensure_history_contract`
/// is the only implementation of the history-contract rule (insert ON CONFLICT DO
/// NOTHING, then raise on drift): a module-owned writer (config's trigger seed) calls
/// it WITHOUT touching the plane's tables (archcheck-enforced), and the Rust
/// [`ensure_history_contract`] is a one-statement call of it. `emit_event` is the
/// native emit: `ensure_history_contract`, then `append_event`, so a drift raise
/// aborts before the writer's shared advisory lock is taken. `has_subscriber` lets a producer of a command
/// say that nothing will act on it: whether an active or paused subscription reads the topic.
/// `subscription_caught_up` tells the module that owns a subscription whether it has read every event of its
/// contract that is in the log; one that never started or is retired has not, and an event that waits for the
/// frontier counts as unread.
/// `tie_breaker` is a table-wide identity: within one transaction it is strictly
/// increasing in append order, which is all the position ordering needs.
///
/// A steady-state run (every object already present) takes no lock on
/// `asyncevents.events`, so a booting process never queues live appends behind
/// it: the scan index and the notify trigger are created inside `DO` blocks only
/// when a catalog probe finds them missing, because an index create guarded only
/// by `IF NOT EXISTS` (SHARE) and a trigger create using `OR REPLACE` (SHARE ROW
/// EXCLUSIVE) lock the table even when the object exists. The probes run after the migrate advisory lock,
/// so two migrators cannot both see "missing". A changed index or trigger
/// definition is therefore never applied in place: changing one is a separate,
/// owner-approved forward migration that keeps the live data
/// (`.agents/shared/core-rules.md` **No Dual-Write, No Topology Branch, Forward Migration**).
const V2_DDL_TEMPLATE: &str = r#"
BEGIN;
SET LOCAL lock_timeout = '{lock_timeout}';
SELECT pg_advisory_xact_lock({migrate_key});
CREATE SCHEMA IF NOT EXISTS asyncevents;
CREATE TABLE IF NOT EXISTS asyncevents.plane_meta (
	singleton         bool    PRIMARY KEY DEFAULT true CHECK (singleton),
	generation        bigint  NOT NULL,
	system_identifier numeric NOT NULL
);
CREATE TABLE IF NOT EXISTS asyncevents.events (
	generation       bigint      NOT NULL,
	producer_xid     xid8        NOT NULL,
	tie_breaker      bigint      GENERATED ALWAYS AS IDENTITY,
	event_id         text        NOT NULL UNIQUE DEFAULT gen_random_uuid()::text,
	topic            text        NOT NULL,
	contract_version integer     NOT NULL CHECK (contract_version > 0),
	payload          jsonb       NOT NULL,
	created_at       timestamptz NOT NULL DEFAULT now(),
	PRIMARY KEY (generation, producer_xid, tie_breaker)
);
DO $$
BEGIN
	IF to_regclass('asyncevents.events_scan') IS NULL THEN
		CREATE INDEX events_scan
			ON asyncevents.events (topic, contract_version, generation, producer_xid, tie_breaker);
	END IF;
END
$$;
CREATE TABLE IF NOT EXISTS asyncevents.subscriptions (
	subscription_id      text        PRIMARY KEY,
	topic                text        NOT NULL,
	contract_version     integer     NOT NULL,
	state                text        NOT NULL CHECK (state IN ('active','paused','retired')),
	cursor_generation    bigint      NOT NULL,
	cursor_xid           xid8        NOT NULL,
	cursor_tie           bigint      NOT NULL,
	next_attempt_at      timestamptz,
	consecutive_failures integer     NOT NULL DEFAULT 0,
	last_error           text,
	spec_hash            text        NOT NULL,
	start_kind           text        NOT NULL,
	updated_at           timestamptz NOT NULL
);
CREATE TABLE IF NOT EXISTS asyncevents.history_contracts (
	topic              text    NOT NULL,
	contract_version   integer NOT NULL,
	policy             text    NOT NULL CHECK (policy IN ('min_retention','keep_forever')),
	min_retention_days integer NOT NULL DEFAULT 7,
	PRIMARY KEY (topic, contract_version)
);
CREATE OR REPLACE FUNCTION asyncevents.append_event(_topic text, _version integer, _payload jsonb)
	RETURNS text LANGUAGE plpgsql AS $$
DECLARE
	_generation bigint;
	_event_id   text;
BEGIN
	PERFORM pg_advisory_xact_lock_shared({writer_key});
	SELECT generation INTO STRICT _generation FROM asyncevents.plane_meta WHERE singleton;
	INSERT INTO asyncevents.events (generation, producer_xid, topic, contract_version, payload)
	VALUES (_generation, pg_current_xact_id(), _topic, _version, _payload)
	RETURNING event_id INTO _event_id;
	RETURN _event_id;
END;
$$;
CREATE OR REPLACE FUNCTION asyncevents.ensure_history_contract(
	_topic text, _version integer, _policy text, _days integer)
	RETURNS void LANGUAGE plpgsql AS $$
DECLARE
	_stored_policy text;
	_stored_days   integer;
BEGIN
	INSERT INTO asyncevents.history_contracts (topic, contract_version, policy, min_retention_days)
	VALUES (_topic, _version, _policy, _days)
	ON CONFLICT (topic, contract_version) DO NOTHING;
	SELECT policy, min_retention_days INTO _stored_policy, _stored_days
		FROM asyncevents.history_contracts WHERE topic = _topic AND contract_version = _version;
	-- Day count only matters under min_retention; keep_forever's stored days are a
	-- NOT-NULL placeholder, never compared. A drifted policy fails loud (a topic's
	-- history promise is immutable), never silently adopts the stored one.
	IF _stored_policy IS DISTINCT FROM _policy
		OR (_policy = 'min_retention' AND _stored_days IS DISTINCT FROM _days) THEN
		RAISE EXCEPTION 'asyncevents: history_contracts for (%, v%) records policy %/%d, but the caller''s contract declares %/%d — a topic''s history policy is immutable; reconcile the code or migrate the row deliberately (never adopt silently)',
			_topic, _version, _stored_policy, _stored_days, _policy, _days;
	END IF;
END;
$$;
CREATE OR REPLACE FUNCTION asyncevents.emit_event(
	_topic text, _version integer, _policy text, _days integer, _payload jsonb)
	RETURNS text LANGUAGE plpgsql AS $$
BEGIN
	PERFORM asyncevents.ensure_history_contract(_topic, _version, _policy, _days);
	RETURN asyncevents.append_event(_topic, _version, _payload);
END;
$$;
CREATE OR REPLACE FUNCTION asyncevents.has_subscriber(_topic text, _version integer)
	RETURNS boolean LANGUAGE sql STABLE AS $$
	SELECT EXISTS (
		SELECT 1 FROM asyncevents.subscriptions
		WHERE topic = _topic AND contract_version = _version AND state <> 'retired')
$$;
-- ORDER BY and LIMIT, not EXISTS over events: they keep the planner on events_scan.
CREATE OR REPLACE FUNCTION asyncevents.subscription_caught_up(_subscription_id text)
	RETURNS boolean LANGUAGE sql STABLE AS $$
	SELECT EXISTS (
		SELECT 1 FROM asyncevents.subscriptions s
		WHERE s.subscription_id = _subscription_id AND s.state <> 'retired'
			AND (SELECT e.event_id FROM asyncevents.events e
				WHERE (e.topic, e.contract_version, e.generation, e.producer_xid, e.tie_breaker)
						> (s.topic, s.contract_version, s.cursor_generation, s.cursor_xid, s.cursor_tie)
					AND (e.topic, e.contract_version) <= (s.topic, s.contract_version)
				ORDER BY e.topic, e.contract_version, e.generation, e.producer_xid, e.tie_breaker
				LIMIT 1) IS NULL)
$$;
CREATE OR REPLACE FUNCTION asyncevents.notify_events() RETURNS trigger
	LANGUAGE plpgsql AS $$
BEGIN
	PERFORM pg_notify('asyncevents_events', NEW.topic);
	RETURN NULL;
END;
$$;
DO $$
BEGIN
	IF NOT EXISTS (
		SELECT 1 FROM pg_trigger
		WHERE tgrelid = 'asyncevents.events'::regclass
			AND tgname = 'events_notify'
			AND NOT tgisinternal
	) THEN
		CREATE TRIGGER events_notify
			AFTER INSERT ON asyncevents.events
			FOR EACH ROW EXECUTE FUNCTION asyncevents.notify_events();
	END IF;
END
$$;
COMMIT;"#;

/// How many characters of a failing statement a relation-lock timeout quotes:
/// enough, after whitespace collapsing, to reach the object name inside the
/// `DO` blocks of [`V2_DDL_TEMPLATE`] (`events_notify` ends ~130 chars in).
const LOCK_TIMEOUT_STMT_EXCERPT_CHARS: usize = 160;

/// Run last in the V2 DDL transaction.
const PLANE_META_SEED_SQL: &str = "INSERT INTO asyncevents.plane_meta (generation, system_identifier) \
     VALUES (1, $1::numeric) ON CONFLICT DO NOTHING";

/// The context for a `55P03` in the V2 DDL transaction. `SET LOCAL lock_timeout`
/// bounds every lock wait there, so the error names the migrate advisory lock
/// only when the failing statement IS that acquisition — a prefix match, never
/// `contains`: `append_event`'s body mentions `pg_advisory_xact_lock_shared`.
/// The [`PLANE_META_SEED_SQL`] seed waits on the transaction holding the
/// `plane_meta` row. Any other statement waited on a relation lock, and the
/// message quotes it.
pub(crate) fn lock_timeout_message(stmt: &str, lock_timeout: &str) -> String {
    if stmt.trim_start().starts_with("SELECT pg_advisory_xact_lock(") {
        return format!(
            "asyncevents: V2 plane advisory lock not acquired within {lock_timeout} — \
             another process is stuck mid plane-DDL; see pg_stat_activity"
        );
    }
    if stmt == PLANE_META_SEED_SQL {
        return format!(
            "asyncevents: plane_meta seed waited {lock_timeout} on an open transaction that \
             changed the plane_meta row (e.g. `eventctl bump-generation`); see pg_locks / \
             pg_blocking_pids"
        );
    }
    let collapsed = stmt.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut excerpt: String = collapsed.chars().take(LOCK_TIMEOUT_STMT_EXCERPT_CHARS).collect();
    if excerpt.len() < collapsed.len() {
        excerpt.push('…');
    }
    format!(
        "asyncevents: plane lock (relation or catalog row) not acquired within {lock_timeout} while \
         running `{excerpt}` — an open transaction holds a conflicting lock; see pg_locks / \
         pg_blocking_pids"
    )
}

/// Creates the V2 schema (idempotent, advisory-locked — see [`V2_DDL_TEMPLATE`])
/// and seeds the `plane_meta` singleton: generation 1, the CURRENT cluster's
/// `pg_control_system().system_identifier`, `ON CONFLICT DO NOTHING` so an
/// existing identity is never overwritten. Reading the identity is therefore a
/// prerequisite of the FIRST migrate, not just of the startup guard — hence the
/// GRANT bootstrap surfaces here too (via [`control_identity`]).
pub(crate) async fn ensure_schema(pool: &PgPool) -> anyhow::Result<()> {
    ensure_schema_with_lock_timeout(pool, V2_MIGRATE_LOCK_TIMEOUT).await
}

/// [`V2_DDL_TEMPLATE`] with every placeholder filled — the one renderer, so
/// tests split and execute exactly the text production runs.
pub(crate) fn render_v2_ddl(lock_timeout: &str) -> String {
    // Tripwire, not a security boundary: the value is crate-internal (const or
    // test literal), but it is spliced into quoted SQL, so a malformed value
    // should die loudly here rather than as a cryptic DDL syntax error.
    assert!(
        !lock_timeout.is_empty() && lock_timeout.chars().all(|c| c.is_ascii_alphanumeric()),
        "asyncevents: lock_timeout {lock_timeout:?} must be ASCII alphanumeric \
         (digits + unit, e.g. \"60s\")"
    );
    V2_DDL_TEMPLATE
        .replace("{lock_timeout}", lock_timeout)
        .replace("{migrate_key}", &MIGRATE_LOCK_KEY.to_string())
        .replace("{writer_key}", &WRITER_LOCK_KEY.to_string())
}

/// [`ensure_schema`]'s body, parameterized on the `lock_timeout` GUC value so
/// tests can wait milliseconds instead of [`V2_MIGRATE_LOCK_TIMEOUT`]'s real
/// 60s (mirrors `core/lifecycle`'s `App::migrate_with_lock_timeout`).
/// `lock_timeout` is a trusted crate-internal/test string, never user/network
/// input — it is spliced into the DDL text because `SET LOCAL` cannot take a
/// bind parameter; [`render_v2_ddl`]'s alphanumeric assert is a tripwire for a
/// malformed caller value, not a security boundary.
///
/// Runs the DDL statement-by-statement inside ONE `sqlx::Transaction` (an
/// EXPLICIT connection, held for the whole batch, not `.execute(pool)`
/// per-statement, which would borrow a random pooled connection each time):
/// a 55P03 lock-wait abort — or any other mid-batch failure — can leave the
/// session in Postgres's ABORTED-TRANSACTION state, and a later borrower of
/// that same pooled connection would see every statement rejected with
/// "current transaction is aborted" until a ROLLBACK runs (confirmed by
/// `migrate_lock_timeout_fails_fast_without_poisoning_pool`'s
/// `max_connections(1)` reuse probe). `Transaction`'s `Drop` issues a
/// best-effort ROLLBACK whenever it goes out of scope without `commit()`, so
/// an early `?` return on ANY statement failure cleans up automatically —
/// the pool never gets back a poisoned connection.
///
/// ERRATA — invariant narrowing vs `4b7d41c` ("discard connection on failed
/// rollback"): that commit's `raw_sql` executor handled the
/// rollback-ITSELF-failed-but-connection-alive edge with an explicit
/// `PoolConnection::detach()` so the unknown-state session could never serve
/// a later borrower. This `sqlx::Transaction`-based executor delegates that
/// edge to sqlx: `Transaction::drop` only queues the ROLLBACK
/// (`sqlx-postgres-0.9.1/src/transaction.rs:69-78`), and the pool's release flush
/// (`vendor/sqlx-core/src/pool/connection.rs` `return_to_pool`, patched from ping to
/// `flush`, which is `PgConnection::wait_until_ready`,
/// `sqlx-postgres-0.9.1/src/connection/mod.rs:94`) sends it and drains its
/// ReadyForQuery before the connection is idle again; when that fails the pool
/// `close_hard`s the connection. The production pool disables the acquire ping
/// (`core/app` `pool_options`). The flush clears an aborted transaction only
/// because the Drop-ROLLBACK was queued (why that is still needed); a dead or
/// protocol-broken connection whose ROLLBACK fails is discarded (why the
/// explicit detach no longer is).
///
/// Individual `sqlx::query(stmt)` calls (extended/prepared-statement
/// protocol) rather than one `sqlx::raw_sql(..)` multi-statement batch
/// (simple-query protocol) — [`split_sql_statements`] below splits the
/// template on top-level `;` (dollar-quote-aware, so a `;` inside a
/// PL/pgSQL function body is never treated as a boundary). This is NOT a
/// style preference: `sqlx::raw_sql(..).execute(&mut PgConnection)` does not
/// produce a generally-`Send` future in sqlx 0.8.6 — verified there (not
/// re-checked since the move to sqlx 0.9.1) by spawning an equivalent single-call helper in complete isolation
/// (every parameter owned, `'static`, no surrounding generator, no
/// composition with any other future) and still hitting rustc's
/// "implementation of Executor is not general enough" auto-trait leak check.
/// Nothing in production requires this function's future to be generally
/// `Send` today (`core/app::run` is a plain `async fn` its callers `.await`
/// or `select!` on one task), but the raw_sql form makes ANY future
/// Send-requiring composition over `Plane::migrate`'s call graph
/// unprovable; `sqlx::query(..).execute(&mut PgConnection)` has no such
/// problem (used pervasively elsewhere in this crate already —
/// [`control_identity_on`], the `plane_meta` seed insert below).
/// `raw_sql(..).execute(&Pool<DB>)` (the blanket impl every OTHER
/// `SCHEMA_DDL` migration in this workspace uses) also doesn't have the
/// problem, but does not admit holding one connection for the whole batch.
pub(crate) async fn ensure_schema_with_lock_timeout(pool: &PgPool, lock_timeout: &str) -> anyhow::Result<()> {
    let ddl = render_v2_ddl(lock_timeout);

    let identity = control_identity(pool).await?;

    let mut tx = pool
        .begin()
        .await
        .context("asyncevents: acquire V2 schema DDL connection")?;

    // Splitter tripwire (see [`V2_DDL_STATEMENT_COUNT`]): a top-level `;`
    // the minimal splitter does not understand (in a future `--` comment or
    // `'...'` string literal) would missplit a statement — fail loudly here,
    // before anything half-parsed reaches Postgres.
    let statements = split_sql_statements(&ddl);
    assert_eq!(
        statements.len(),
        V2_DDL_STATEMENT_COUNT,
        "asyncevents: split_sql_statements produced {} statements from V2_DDL_TEMPLATE, \
         expected V2_DDL_STATEMENT_COUNT = {} — either the template changed (update the \
         constant in core/asyncevents/src/store.rs) or the template now contains a \
         top-level ';' the splitter missplits (extend the splitter first)",
        statements.len(),
        V2_DDL_STATEMENT_COUNT,
    );

    // `BEGIN`/`COMMIT` are literal statements in the template (it predates
    // this sqlx::Transaction-based executor and was written for
    // `raw_sql`'s simple-query protocol); `sqlx::Transaction` already owns
    // that lifecycle, so skip them here rather than edit the long-lived,
    // carefully reviewed DDL text.
    for stmt in statements {
        let bare = stmt.trim_end_matches(';').trim();
        if bare.eq_ignore_ascii_case("BEGIN") || bare.eq_ignore_ascii_case("COMMIT") {
            continue;
        }
        if let Err(err) = sqlx::query(sqlx::AssertSqlSafe(stmt.as_str())).execute(&mut *tx).await {
            // `tx` drops here (the `?`/early-`return` below), issuing sqlx's
            // own best-effort ROLLBACK — no manual detach/rollback dance
            // needed.
            let timed_out = matches!(
                &err,
                sqlx::Error::Database(db) if db.code().as_deref() == Some("55P03")
            );
            return if timed_out {
                Err(err).with_context(|| lock_timeout_message(&stmt, lock_timeout))
            } else {
                Err(err).context("asyncevents: V2 schema DDL failed")
            };
        }
    }

    if let Err(err) = sqlx::query(PLANE_META_SEED_SQL).bind(&identity).execute(&mut *tx).await {
        let timed_out = matches!(
            &err,
            sqlx::Error::Database(db) if db.code().as_deref() == Some("55P03")
        );
        return if timed_out {
            Err(err).with_context(|| lock_timeout_message(PLANE_META_SEED_SQL, lock_timeout))
        } else {
            Err(err).context("asyncevents: plane_meta seed failed")
        };
    }
    tx.commit().await.context("asyncevents: V2 schema DDL commit failed")?;
    Ok(())
}

/// Splits a semicolon-separated SQL script into individual top-level
/// statements, treating text between a matching pair of bare `$$` dollar
/// quotes as opaque — so a `;` inside a PL/pgSQL function body (this
/// crate's DDL uses only the bare `$$...$$` form, never a tagged
/// `$tag$...$tag$`) is never mistaken for a statement boundary. Blank
/// segments (trailing/leading whitespace between statements) are dropped.
/// See [`store_tests::split_sql_statements_respects_dollar_quoting`] for the
/// case this exists to get right.
fn split_sql_statements(script: &str) -> Vec<String> {
    let mut statements = Vec::new();
    let mut current = String::new();
    let mut in_dollar_quote = false;
    let mut chars = script.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '$' && chars.peek() == Some(&'$') {
            current.push(c);
            current.push(chars.next().expect("peeked Some"));
            in_dollar_quote = !in_dollar_quote;
            continue;
        }
        if c == ';' && !in_dollar_quote {
            let stmt = current.trim();
            if !stmt.is_empty() {
                statements.push(stmt.to_string());
            }
            current.clear();
            continue;
        }
        current.push(c);
    }
    let tail = current.trim();
    if !tail.is_empty() {
        statements.push(tail.to_string());
    }
    // Guard: an ODD number of `$$` markers means the scan ended inside what it
    // believed was a dollar-quoted body — every split decision after the
    // unmatched `$$` was made in the wrong mode. Fail loudly instead of
    // returning silently-misgrouped statements.
    assert!(
        !in_dollar_quote,
        "asyncevents: split_sql_statements ended inside an unterminated $$ dollar quote — \
         the script's $$ markers are unbalanced (or use a tagged $tag$ form this minimal \
         splitter does not understand)"
    );
    statements
}

/// Emits one durable event in ONE statement, `asyncevents.emit_event`: it seeds
/// the `(topic, version)` row in `asyncevents.history_contracts` and fails on a
/// drifted policy (`asyncevents.ensure_history_contract`), then appends through
/// `asyncevents.append_event`, the single writer implementation (shared advisory
/// lock, generation read, xid8 stamp). Both run on the CALLER's open transaction
/// connection, so the seed and the event commit iff the producer's domain change
/// commits. A drift raise aborts that transaction. Returns the stable `event_id`.
/// This is the live call made from [`crate::transport::LogTransport::enqueue_tx`].
pub async fn append(conn: &mut PgConnection, contract: &EventContract, payload: &[u8]) -> Result<String, bus::Error> {
    // Bind the payload as text so `::jsonb` parses it (the bus already
    // JSON-encoded it, so it is valid UTF-8).
    let text = std::str::from_utf8(payload).map_err(bus::Error::transport)?;
    let version = i32::try_from(contract.version).map_err(bus::Error::transport)?;
    let (policy, days) = policy_columns(contract.history);
    let (event_id,): (String,) = sqlx::query_as("SELECT asyncevents.emit_event($1, $2, $3, $4, $5::jsonb)")
        .bind(contract.topic)
        .bind(version)
        .bind(policy)
        .bind(days)
        .bind(text)
        .fetch_one(&mut *conn)
        .await
        .map_err(bus::Error::transport)?;
    Ok(event_id)
}

/// The `(policy, min_retention_days)` column pair for a [`HistoryPolicy`].
/// `KeepForever` carries no meaningful day count, so it takes the table default
/// (7) purely to satisfy `NOT NULL` — retention never reads it for that policy.
pub(crate) fn policy_columns(history: HistoryPolicy) -> (&'static str, i32) {
    match history {
        HistoryPolicy::MinRetention { days } => ("min_retention", i32::try_from(days).unwrap_or(i32::MAX)),
        HistoryPolicy::KeepForever => ("keep_forever", 7),
    }
}

/// Seeds this event stream's row in `asyncevents.history_contracts` (the
/// retention GC's per-`(topic, version)` policy source) on the CALLER's open
/// connection, and FAILS LOUDLY ([`bus::Error`]) if a stored row records a
/// DIFFERENT policy than this code's contract: a topic's history promise is
/// immutable, so a drifted code contract must break the boot, never silently adopt
/// the stored one. One statement calling `asyncevents.ensure_history_contract`,
/// the only implementation of that rule. Typed-subscription reconcile
/// ([`crate::catalog`]) calls this; the emit path reaches the same SQL function
/// through [`append`]. Takes primitives (not `&EventContract`) so the reconcile
/// path need not leak a `&'static str`.
pub async fn ensure_history_contract(
    conn: &mut PgConnection,
    topic: &str,
    version: u32,
    history: HistoryPolicy,
) -> Result<(), bus::Error> {
    let (policy, days) = policy_columns(history);
    let version = i32::try_from(version).map_err(bus::Error::transport)?;
    sqlx::query("SELECT asyncevents.ensure_history_contract($1, $2, $3, $4)")
        .bind(topic)
        .bind(version)
        .bind(policy)
        .bind(days)
        .execute(&mut *conn)
        .await
        .map_err(bus::Error::transport)?;
    Ok(())
}

/// Bumps the log generation — an offline operator action (`eventctl
/// bump-generation`, plan Step 5), e.g. after restoring onto a new cluster.
/// Takes the EXCLUSIVE form of [`WRITER_LOCK_KEY`], which waits out every
/// in-flight shared writer, then atomically advances `generation` and adopts the
/// current cluster's `system_identifier`: no event of the old generation can
/// commit after the bump does. Returns the new generation.
pub async fn bump_generation(pool: &PgPool) -> anyhow::Result<i64> {
    let identity = control_identity(pool).await?;
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(WRITER_LOCK_KEY)
        .execute(&mut *tx)
        .await?;
    let (generation,): (i64,) = sqlx::query_as(
        "UPDATE asyncevents.plane_meta \
         SET generation = generation + 1, system_identifier = $1::numeric \
         WHERE singleton RETURNING generation",
    )
    .bind(&identity)
    .fetch_one(&mut *tx)
    .await
    .context("asyncevents: generation bump failed (plane_meta unseeded?)")?;
    tx.commit().await?;
    Ok(generation)
}

/// Boot-time invariants of the position model, checked at the earliest point
/// with a pool (`Plane::migrate`). Fails loud on:
/// - a changed cluster `system_identifier` (XID positions are not comparable
///   across clusters — the operator must bump the generation);
/// - `max_prepared_transactions != 0` or any row in `pg_prepared_xacts` (a
///   prepared event-producing tx would hold its xid outside every snapshot
///   indefinitely, stalling the delivery frontier).
pub async fn startup_guards(pool: &PgPool) -> anyhow::Result<()> {
    let mut conn = pool.acquire().await?;
    startup_guards_on(&mut conn).await
}

/// Connection-scoped form so a test can stage an identity mismatch inside an
/// uncommitted transaction (never visible to concurrently running suites).
pub(crate) async fn startup_guards_on(conn: &mut PgConnection) -> anyhow::Result<()> {
    let current = control_identity_on(conn).await?;
    let recorded: Option<String> =
        sqlx::query_scalar("SELECT system_identifier::text FROM asyncevents.plane_meta WHERE singleton")
            .fetch_optional(&mut *conn)
            .await?;
    let recorded =
        recorded.context("asyncevents: plane_meta is unseeded — the V2 migrate must run before the guards")?;
    if current != recorded {
        anyhow::bail!(
            "asyncevents: cluster system_identifier {current} does not match plane_meta \
             ({recorded}) — the database moved to a different cluster (restore/promotion), \
             so recorded XID positions are not comparable; run `eventctl bump-generation` \
             to fence the old positions and adopt the new identity"
        );
    }
    let mpt: String = sqlx::query_scalar("SELECT current_setting('max_prepared_transactions')")
        .fetch_one(&mut *conn)
        .await?;
    if mpt.trim() != "0" {
        anyhow::bail!(
            "asyncevents: max_prepared_transactions = {mpt}, must be 0 — a prepared \
             event-producing transaction sits outside every snapshot indefinitely, \
             stalling the delivery frontier"
        );
    }
    let prepared: i64 = sqlx::query_scalar("SELECT count(*) FROM pg_prepared_xacts")
        .fetch_one(&mut *conn)
        .await?;
    if prepared != 0 {
        anyhow::bail!(
            "asyncevents: {prepared} prepared transaction(s) in pg_prepared_xacts — \
             commit or roll them back before booting the event plane"
        );
    }
    Ok(())
}

/// The current cluster identity as text (numeric has no cheap sqlx codec either;
/// text is exact). A permission failure names the documented one-time superuser
/// bootstrap — `pg_control_system()` is not executable by ordinary roles by
/// default.
async fn control_identity(pool: &PgPool) -> anyhow::Result<String> {
    let mut conn = pool.acquire().await?;
    control_identity_on(&mut conn).await
}

async fn control_identity_on(conn: &mut PgConnection) -> anyhow::Result<String> {
    match sqlx::query_scalar::<_, String>("SELECT system_identifier::numeric::text FROM pg_control_system()")
        .fetch_one(&mut *conn)
        .await
    {
        Ok(v) => Ok(v),
        Err(err) => {
            let role: String = sqlx::query_scalar("SELECT current_user")
                .fetch_one(&mut *conn)
                .await
                .unwrap_or_else(|_| "gamebackend".to_string());
            anyhow::bail!(
                "asyncevents: cannot read pg_control_system() (cluster-identity check): {err}; \
                 apply the one-time superuser bootstrap: \
                 GRANT EXECUTE ON FUNCTION pg_control_system() TO {role};"
            )
        }
    }
}

/// The xid8-as-text decode side of the codec convention: `producer_xid::text`
/// comes out of SQL, `EventPosition.xid` is the parsed `u64`. The encode side is
/// a text bind cast `$n::xid8`. Comparisons stay in SQL.
pub fn parse_xid8(text: &str) -> anyhow::Result<u64> {
    text.parse::<u64>()
        .with_context(|| format!("asyncevents: xid8 text {text:?} is not a u64"))
}

#[cfg(test)]
#[path = "store_tests.rs"]
pub(crate) mod store_tests;
