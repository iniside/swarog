# sqlx 0.9.1 and no ping on pool release

## Context

Owner, 2026-12-04, after the sqlx research on run `run/loadgen/20261203-223441`: "zobacz czy jest poprawione w
nowszej wersji. Jak nie jest to popraw, mozesz od razu uzyc nowszej wersji tak czy inaczej", "3. mozemy sprawdzic"
(a smaller pool measured), "ok zrob". Target: [throughput on one server core](../../docs/todo/performance.md),
4000 ops/s = success; today about 2350 ops/s with the server CPU at 100%.

Measured: sqlx's on-release ping is 878 of 5586 profile samples (15.7% of server CPU), most of it kernel time.
`return_to_pool` calls `self.raw.ping().await` unconditionally in sqlx-core 0.8.6
(`src/pool/connection.rs`) and still does in 0.9.1 (checked in the 0.9.1 crate source). The Postgres ping is a
Sync plus a wait for ReadyForQuery: one round trip per pool release. No pool option turns it off
(`test_before_acquire(false)` is already set, `core/app/src/lib.rs:512-516`, and governs acquire only).

What the ping is for (its own comment): flush a ROLLBACK queued by a dropped `Transaction` and drain a stream
dropped mid-rowset, so the next borrower gets a clean connection; close the connection if that fails. In
sqlx-postgres 0.9.1 `Connection::flush` is `wait_until_ready`: it flushes the write buffer (the queued
ROLLBACK) and reads until `pending_ready_for_query_count == 0`. On a clean connection it does no I/O. So
`flush` keeps every cleanup guarantee and drops only the liveness probe of an idle-clean connection.

sqlx upstream does not accept agent-authored changes (AI policy in the 0.9.1 CHANGELOG), so the fix lives in this
repo as a `[patch.crates-io]` copy of sqlx-core 0.9.1. Owner: "ich strata".

Overlap: no module, contract, event, topic or admin change. Both topologies run the same pool code
(`core/app` builds the pool for `cmd/server` and every `*-svc`).

## Invariants every step keeps

- A connection that had a dropped transaction or an unfinished stream is never handed to the next borrower
  before the ROLLBACK and the pending ReadyForQuery are completed; if that completion fails the connection is
  closed (`close_hard`), as today.
- The only behaviour given up: a connection that died while idle-clean is no longer detected at release; its next
  query fails once (the owner accepted this trade-off for acquire in the db-round-trips plan, Step 1).
- `weles` stays C-free: it keeps `default-features = false` with no TLS feature (`weles/Cargo.toml`);
  `tls-rustls` in 0.9.1 maps to `tls-rustls-ring`, the same backend as 0.8.
- No `cargo fmt`; hand-format. One test rollout at a time.

## Step 1 — sqlx 0.8 → 0.9.1 across the workspace [opus]

(a) Root `Cargo.toml:258` (`sqlx = { version = "0.8", ... }`), `weles/Cargo.toml` (its own `0.8` pin), every
call site the compiler flags.
(b) First, so the patch in Step 2 is written against the version we run.
(c) Bump both pins to `0.9.1`, keep the feature sets. Fix the breaking changes the compiler reports; known ones
from the 0.9.0 CHANGELOG: `query*()` take `impl SqlSafeStr` (only `&'static str` and `AssertSqlSafe`) — wrap
runtime-built SQL in `AssertSqlSafe(...)` at the call site, never by widening a helper to accept any string;
`Migrate` trait changes (`core/app`, `core/lifecycle`, test sites); `Arguments` lost its lifetime;
`PgAdvisoryLockGuard` lost its lifetime (no users today). No behaviour change: same SQL, same binds.
If the error count is large, cut the sweep into tasks by directory (`core/`, `modules/`, `tools/`+`weles/`), each
with its own commit.
sqlx 0.9.1 needs Rust >= 1.94 (`rust-version`): local rustc is 1.99.1; check the Dockerfile builder image tag and
say in the report what it resolves to. Commit `Cargo.lock` with the step.
Tests: `cargo check --workspace --all-targets` and `cargo clippy --workspace --all-targets` clean (pre-existing
warnings excepted); the C-free dependency check (`dep_invariants.rs`, weles and `vendor/lore-wire`) re-run and
green, because sqlx-core's tree under weles changes. No new tests: no behaviour changes.

## Step 2 — Patched sqlx-core: flush instead of ping on release [opus]

(a) New `vendor/sqlx-core/` (the published sqlx-core 0.9.1 crate, unmodified except one call), root `Cargo.toml`
`[patch.crates-io] sqlx-core = { path = "vendor/sqlx-core" }` and `vendor/sqlx-core` in `[workspace] exclude`
(third-party code is not linted or tested as ours; confirm with `cargo metadata` that it is not a member and that
`Cargo.lock` resolves sqlx-core to the path source), the `vendor/*` comment at `Cargo.toml:191` and
`docs/reference/architecture-enforcement.md:33-35` reworded from "byte for byte" to "byte for byte unless a
`SWAROG-PATCH.md` in the crate names the one patch" (archcheck rule 23 already accepts `vendor/*`,
`tools/archcheck/src/main.rs:302`), the ERRATA paragraph in
`core/asyncevents/src/store.rs` that cites the on-release ping (around `:289-305`), `docs/todo/performance.md`.
(b) After Step 1, against 0.9.1.
(c) In `vendor/sqlx-core/src/pool/connection.rs` `Floating<Live>::return_to_pool` replace
`self.raw.ping().await` with `self.raw.flush().await`; error handling (`close_hard`, return `false`) unchanged.
Add a short `SWAROG PATCH` comment there and a `vendor/sqlx-core/SWAROG-PATCH.md` naming the one change, why
(profile numbers above) and the rule for a future sqlx bump: re-copy the new crate and re-apply the one line.
Rewrite the store.rs ERRATA so it names `flush` (`wait_until_ready`) as the mechanism.
Tests (real local Postgres, in `core/app`). The guarantee is cleanup AT RELEASE, which only another session can
see: every executor path starts with `wait_until_ready` (`sqlx-postgres-0.9.1/src/connection/executor.rs`), so a
test that re-borrows the same connection passes even with a no-op flush. So: a pool of 1 under test plus a separate
`PgConnection` as observer; wait for the release by polling `pool.num_idle() == 1` (a state signal, no clock; the
connection becomes idle only after flush). Read the pooled backend's pid first (`pg_backend_pid()`).
  1. In the pool connection begin a transaction, take `pg_advisory_xact_lock(k)`, drop the transaction and the
     connection; once idle, the observer sees that pid in `pg_stat_activity.state = 'idle'` and
     `pg_try_advisory_lock(k)` succeeds (with a no-op flush: `idle in transaction` and the lock still held).
  2. Start `fetch` over a rowset well beyond the socket buffers (e.g. `generate_series` of wide rows), take one row,
     drop the stream and the connection; once idle, the observer sees that pid `idle`, not `active` with
     `wait_event = 'ClientWrite'`. Draining costs test time; keep the rowset just large enough and say its size.
  No test pins "no round trip on a clean release": a bare Sync starts no transaction, so no server counter tells
  ping from flush. Step 3's profile proves it.
  Each test must fail with `flush` replaced by a no-op (record that check in the report).
Then the workspace test suite once (safe-verification skill), since every DB path goes through this pool.

## Step 3 — Load measurement [main session]

Two unprofiled runs, one at a time: `loadgen run --players 8000 --generators 5 --duration-secs 300
--ramp-per-sec 40`, first with `DATABASE_POOL_MAX_CONNECTIONS=100` (today's `compose.loadgen.yaml`), then 20
(temporary edit, reverted). Compare with `run/loadgen/20261203-225238`: steady-state ops/s per front and total,
server CPU, HTTP server-side mean, waits. Then one profiled run to confirm `return_to_pool` left the profile.
Results go to `docs/todo/performance.md` Notes; the pool size becomes a code change only if the owner picks one.

## Not in this plan

PERF-01 (gateway JWT cache), host networking and a unix socket in the bench, the party/asyncevents statement
folds — next, in the owner's order, after Step 3.
