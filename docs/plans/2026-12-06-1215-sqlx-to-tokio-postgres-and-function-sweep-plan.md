# sqlx → tokio-postgres and one function call per DB op

Status: approved 2026-12-06 (owner: "reszte zapisz jak rekomendujesz")

## Context

Owner, 2026-12-06: "dobra claude nie ma co wiecej sie krecic w kolko realnie zostalo nam tylko przepisanie
requestow i migracja na tokio-postgress". The trial plan (`2026-12-05-1327-tokio-postgres-storage-trial-plan.md`)
closed as "full migration". Owner on this plan: "narazie tylko zrob plan nie implementuj go odrazu".

Outcome:
- Every module and every core crate talks to Postgres through `core/pgpipe` (tokio-postgres): pipelined shared
  clients for single statements, the deadpool pool for transactions, dedicated sessions where a session is the point.
- Every DB operation that takes more than one round trip becomes one call of a `CREATE OR REPLACE FUNCTION`, one
  pattern everywhere whatever its measured cost (precedent: `storage.create_object`, `modules/storage/src/store.rs:62`).
  Redundant queries go in the same pass. The per-op inventory is
  `docs/research/2026-12-06-1032-one-function-call-per-db-op-summary.md` (anchors at 142d1f4a); each module step
  takes its module's rows from there.
- Both are done once per op: an op is moved to pgpipe and folded into its function in the same step.
- At the end sqlx is gone: no workspace dependency, no `vendor/sqlx-core`, no `[patch.crates-io]` entry, no second rail.

Excluded: HTTP/WS write coalescing, QUIC datagram batching, the mio epoll emulation (`docs/todo/performance.md`
Not doing); the C# client; Rust functions inside Postgres (idea only).

### Owner decisions (2026-12-06, "tak, tak zrob jak rekomendujesz")

1. **Emit from SQL.** Rust encodes the event payload as today and passes it as a parameter; the module's plpgsql
   function calls `asyncevents.emit_event(_topic, _version, _policy, _days, _payload)` (`core/asyncevents/src/store.rs:179`),
   which already seeds the history contract and appends in one function. `emit_event(` joins
   `ASYNCEVENTS_SQL_ALLOW` (`tools/archcheck/src/main.rs:148`). No event JSON is built in SQL; the contract stays in Rust.
2. A cross-service call (Directory, authz, loreserver, SMTP) runs before the transaction; the rest is one function.
3. Event plane: a `claim_next` function (6+N → 5+N statements per delivery). The SAVEPOINT stays.
4. One `statement_timeout` at connection level (pgpipe, 30 s); `SET LOCAL statement_timeout` goes. Long sweeps are
   bounded by the `clock_timestamp()` budget (7). Exceptions: see Open question Q1 (mail) and decision 8.
5. Request-path prunes move to the scheduler (`/authorize` prune_oidc_codes, `/device_authorization` prune_device_codes,
   oauth new_state prune, admin login expired sessions). Admin: see Q2.
6. Cache the revocation snapshot in `verify_access_token`. TTL: see Q3.
7. Budgeted sweeps become one plpgsql loop bounded by `clock_timestamp()`.
8. Scheduler (session lock, its own `statement_timeout` handling, `modules/scheduler/src/lib.rs:305-331,449-499`) and match
   (pre-check skips rating on replay) keep their structure; they move to pgpipe only.

### Design decisions this plan makes (research 2026-12-06, three researchers; core-reviewer pass applied)

- **No emit through Rust any more.** After decision 1 every producer emits from SQL, so `Bus::emit_tx` (`core/bus/src/lib.rs:321`)
  and `Transport::enqueue_tx` (`core/bus/src/lib.rs:538`, `core/asyncevents/src/transport.rs:105`) lose every caller and are
  deleted in the plane cut (Step 23). Production callers leave in their module steps (wallet service.rs; scheduler lib.rs;
  review service.rs, merge_checks.rs; characters service.rs, projection.rs; lore event_log.rs; accounts lib.rs; match lib.rs;
  friends projection.rs, service.rs; groups admin.rs, projection.rs, service.rs) and in Step 22 (core/admin lib.rs:639,759,792,1020).
  Test callers leave in their module steps through the Step 5 fixture (inventory, notifications, mail projection_tests.rs,
  lore tests/prune.rs, party purge_tests.rs, wallet, characters tests.rs); the rest (core/app tests.rs:1709, asyncevents
  tests.rs, bus tests.rs) go with the cut.
- **The delivery transaction type is `tokio_postgres::Client`**, re-exported as `pgpipe::Client`. `AnyTx` needs a
  `'static` type (`core/bus/src/lib.rs:432-460`), which `tokio_postgres::Transaction<'a>` is not; the worker already drives
  BEGIN / SAVEPOINT / COMMIT as SQL on its own session (`core/asyncevents/src/worker.rs:280-356`); a deadpool `Object`
  derefs (mutably) to the same `Client` (deadpool-postgres 0.14.2 `ClientWrapper` Deref/DerefMut, lib.rs:295,303).
  A downcast mismatch fails at run time (`TxEngineMismatch`, bus lib.rs:451-459), so every handler flip has a test that
  delivers one event through the real plane.
- **One way to call a function on a raw Client.** A bare `Client::query` prepares first (2 trips) and bypasses pgpipe's
  statement cache and counter (`core/pgpipe/src/lib.rs:305-340`). pgpipe gains `pgpipe::call(&Client, sql, &[&str-or-null])`
  (and the same on `TxConn` and `Session`) built on `query_typed` with TEXT parameter types: one trip, counted by
  the statements counter. Handlers and transactions use it; nothing calls `Client::query` directly (archcheck rule, Step 27).
- **Where a call runs.** An op that is one function call runs autocommit on the shared pipelined client, never in a pool
  transaction. A pool transaction exists only where Rust work must sit between two statements (named per op in its step).
- **Dedicated sessions are a pgpipe API**, `Pipe::dedicated()` → `pgpipe::Session`: a fresh tokio-postgres connection with the
  pipe's DSN, **no** `statement_timeout` / `lock_timeout` options, driven by a task that forwards
  `AsyncMessage::Notification` to a stream (pgpipe drops them today, `core/pgpipe/src/lib.rs:445-452`), and closed on drop.
  Users: the migrate lock and `Ddl` (today no statement timeout; on the 30 s pool a long `CREATE INDEX` would be cut),
  the event-plane workers and their terminate/control sessions, the wake-up and invalidation listeners, the scheduler's fire
  connection. One authority for connect settings.
- **No TLS to Postgres, recorded.** pgpipe connects with `NoTls` and refuses any `sslmode` but `disable`
  (`core/pgpipe/src/lib.rs:173-175,195,443`). Today sqlx is the only TLS-capable client; after Step 28 none is. Every deployment
  we run (local, compose, Hetzner host) reaches Postgres over loopback or a private network, so this plan keeps it so and
  says it in the docs (Step 29); adding TLS to pgpipe is a separate decision (owner note N1).
- **weles stays outside.** weles is zero-sharing (no workspace crate), so `pgfloor.rs` uses tokio-postgres directly with no TLS
  feature, never pgpipe; it stays C-free.
- **Generated ids an event carries are made in Rust.** `characters.created` carries `character_id`
  (`api/characters/events/src/lib.rs:21`), today `DEFAULT gen_random_uuid()` (`modules/characters/src/lib.rs:50`). The op
  generates it with the `uuid` crate (v4, latest version; not in `Cargo.lock` today) and passes it in. Each module step
  lists the ids this applies to.
- **Values the database computes for a payload** (wallet `Changed.balance_after`, `api/wallet/events/src/lib.rs:27`; review
  `Commented` repository/title/author_id read in the transaction, `modules/review/src/service.rs:701-711`) follow Q4. A
  `player_id` that is canonicalised by a RETURNING today (wallet `service.rs:363-372`) is canonicalised in Rust by parsing
  it as a `uuid` before encoding.
- **Parameters.** As in storage: values SQL casts (`$n::uuid`, `$n::jsonb`, `$n::timestamptz`) are sent as TEXT, so the cast and its
  errors (22P02, 23514) happen on the server. Event payloads go as TEXT cast to `jsonb`.
- **One emit authority.** `asyncevents::store::policy_columns` (`store.rs:493`, pub(crate)) moves to bus as the one mapping
  from `HistoryPolicy` to `(policy, days)`; bus gains `EventType::<T>::sql_emit(&T) -> SqlEmit { topic, version, policy, days, payload: String }`.
  Modules cannot import asyncevents; bus is their contract.
- **Admin login keeps two functions.** argon2 verification must run between the user read and the session write; it stays
  BEGIN, function, argon2 in Rust, function, COMMIT (4 trips). Admin login is rare; folding it would move password
  hashing into SQL.
- **Transitional state, named.** Between a module's step and the plane cut, that module's event handlers call their one
  function on the plane's sqlx connection (`downcast::<PgConnection>`). `Context::db()` lives until Step 25 and
  `testdb::test_pool` until Step 28. Nothing else in a migrated module stays on sqlx.

### Overlap

No second database client to extend: pgpipe is the only tokio-postgres code (`core/pgpipe/src/lib.rs`), already injected
into every module (`Context::with_pipe` / `pipe()`, `core/lifecycle/src/context.rs:98,134`; built in
`core/app/src/lib.rs:925,962`). `testdb::test_pipe` (`tools/testdb/src/lib.rs:90`) and `Pipe::unreachable`
(`core/pgpipe/src/lib.rs:224`) are extended, not twinned. Precedents read: storage functions and error mapping
(`store.rs:62,211,356`), party's five plpgsql functions taking advisory locks (`modules/party/src/lib.rs:37-145`),
config's trigger emitting through the plane (`modules/config/src/lib.rs:213`).

### Footprint (lower bounds, ripgrep at 142d1f4a)

sqlx production call sites: modules at least 470 (accounts 113, review 59, lore 43, authz 41, groups 33, party 28,
inventory 24, wallet 20, friends 20, mail 19, notifications 15, characters 15, apikeys 15, storage 12, scheduler 9,
config 9, audit 6, match 3, leaderboard 2, rating 2), core at least 85 (asyncevents 53, admin 23, lifecycle 7, app 1).
One `FromRow` (review store.rs:126); no macros, no `.sqlx` data. Handler downcast sites (production):
wallet projection.rs:237, lib.rs:286,302,331; audit lib.rs:163,205; accounts lib.rs:1882; storage projection.rs:137,
lib.rs:131; leaderboard lib.rs:161; characters lib.rs:236, projection.rs:136; friends projection.rs:137, lib.rs:204;
inventory projection.rs:335,377, lib.rs:273,295,310,336; authz projection.rs:136, lib.rs:252,268; groups
projection.rs:120,199,503; lore prune.rs:86; review purge.rs:45,56,75, merge_checks.rs:54; rating lib.rs:187;
notifications projection.rs:199,222,246,272,308,327,407; party lib.rs:331; mail projection.rs:101,155; plus asyncevents
tests.rs:340, worker_tests.rs:60,148, transport.rs:111.

## Invariants every step keeps

- One rollout at a time; gate on live cargo/rustc/loadgen/server before any cargo command; no `cargo fmt`; comments
  default none. Every step tells its subagent these.
- Answers do not change: same verdicts, status codes, bodies and events (topic, version, payload as stored jsonb) as before
  the step. The module's existing tests are the proof and move to `test_pipe` in the same step.
- Each SQL function keeps the locks, checks and their order of the code it replaces. An event emitted by the function
  commits iff the domain change commits; each module's existing emit-failure rollback test keeps proving it through the
  Step 5 failure hook (characters tests.rs:270, wallet :861, friends :71, review :313, accounts :885, authz wire_tests.rs:31).
- Errors keep one mapping per module from SQLSTATE and constraint name to verdict (23505, 23503, 23514, 55P03, 40P01
  and the names matched today), from pgpipe's `Error::code()` / constraint. No matching on messages.
- Functions live in the module's `SCHEMA_DDL`, applied by `Ddl` in `migrate` as `CREATE OR REPLACE`; a changed
  signature drops the old one in the same DDL (contract breaks are DROP + boot fresh, no bridges).
- Shared pipelined clients run single autocommit statements only; a transaction takes a pool connection.
- Every module still boots as `cmd/<name>-svc`; nothing branches on topology.

## Steps

Tags: [opus] = `core-implementer`, model opus, effort medium; [sonnet] = `core-implementer`, model sonnet, effort
medium; [docs] = `docs-writer` sonnet. A **step is one commit**; a **part** (a, b, ...) is one dispatch, and the parts of a
step land together in its commit. After every part one `core-reviewer` (≥ author tier) on the working-tree diff;
`proof-auditor` added on Steps 26 and 27. Per-step check: the touched crates' tests. End of each phase:
`cargo run -p verifyctl -- --fast`. Test files over 1500 lines get their own part.

### Phase A — core foundations

**Step 1 — pgpipe: sessions, call, batch, Client re-export [opus]**
(a) `core/pgpipe/src/lib.rs`, new `core/pgpipe/src/session.rs` for `Session`, their tests.
(b) Every later step needs dedicated sessions, multi-statement DDL, the delivery type and the one call helper.
(c) `Pipe::dedicated() -> Result<Session>` as designed above; `Session` derefs to `pgpipe::Client` and has
`notifications()` (a stream that ends when the connection ends, so listeners see the loss); `batch_execute` on
`TxConn` and `Session`; `pgpipe::call` on `query_typed`, counted; `pub use tokio_postgres::Client`;
`Error` converts from a `tokio_postgres::Error` raised on any of them. Connect bounded by the existing connect timeout.
Tests (testdb): a dedicated session has no statement_timeout; LISTEN/NOTIFY arrives on the stream; dropping the session
ends its backend (pid gone from `pg_stat_activity` within the connect timeout); a session advisory lock is released by
drop; `call` costs one statement in the counter and maps 22P02 from a bad uuid.

**Step 2 — testdb on tokio-postgres [sonnet]**
(a) `tools/testdb/src/lib.rs`, `tools/testdb/src/drift.rs`.
(b) Module steps move their tests to `test_pipe`; the strict probe must not need sqlx.
(c) The connect probe (`lib.rs:122-130`) uses pgpipe; add `test_session()`; `test_pool` stays until Step 28.
`drift.rs:33` `EAGER_CONNECT` gains `tokio_postgres::connect(` and `Config::connect(`, each with a test that
flags it; the sqlx spellings go in Step 28.

**Step 3 — lifecycle: Ddl and the migrate lock on sessions [opus]**
(a) `core/lifecycle/src/ddl.rs`, `ddl_tests.rs`, `core/lifecycle/src/app.rs` (`LockConn`, `:58,141-215`),
`core/lifecycle/src/context.rs`, `core/app/src/lib.rs` (`MIN_DB_POOL_MAX`, `validate_pool_max`).
(b) Every module's `migrate` goes through `Ddl`; it must stop needing a `PgPool` before modules move.
(c) `Ddl::new(&Pipe)`; `run` opens a dedicated session, BEGIN, `SET LOCAL lock_timeout` (unchanged value),
`pg_advisory_xact_lock`, the `to_regclass` probes, `batch_execute` of the DDL, COMMIT. `LockConn` holds the
session lock on a `Session` (drop releases it; the hazard at `app.rs:148-160` goes), so `MIN_DB_POOL_MAX` /
`validate_pool_max` are deleted. `ddl_tests.rs` (:62,266,305,328,356,382-439) moves to pipe in this step; 55P03 still maps
as today. Lands in one commit with Step 4 (they compile only together).

**Step 4 — Ddl call sites [sonnet]** (same commit as Step 3)
(a) exactly: wallet lib.rs:208; storage store.rs:357; core/admin lib.rs:230 (`migrate_users(&PgPool)` becomes
`&Pipe`, with its caller `tools/adminctl/src/lib.rs:128`) and :356; scheduler lib.rs:708; inventory :204; review :185;
rating :169; groups :152; match :329; party :289; audit :266; leaderboard :143; friends :120; apikeys :96;
notifications :140; config :601; lore :214; mail :217; accounts lib.rs:1989 and `signing_keys.rs:320-325` (its pool
parameter becomes `&Pipe`); characters :145; authz :177. The archcheck test strings (`tools/archcheck/src/tests.rs:1686-1955`)
are source text, unchanged.
(c) `Ddl::new(ctx.pipe())`. No other change. Check: `cargo check --workspace --tests` plus the lifecycle tests and one
migrate test each for storage and characters.

**Step 5 — bus SQL emit helper; asyncevents test fixtures; archcheck allows emit_event [opus]**
(a) `core/bus/src/lib.rs` (`EventType` `:697`, `HistoryPolicy`), `core/asyncevents/src/store.rs` (`policy_columns`
callers), `core/asyncevents/src/lib.rs` `pub mod testing`, `tools/archcheck/src/main.rs:148` and its tests.
(b) Every module step emits from SQL and needs the contract columns from one place, plus test hooks that work without
`emit_tx` and `failing_transport()`.
(c) Bus owns `HistoryPolicy -> (&'static str, i32)` (moved; asyncevents calls it) and `EventType::<T>::sql_emit` with the
encoding `emit_tx` uses today. `asyncevents::testing` gains:
`emit(&Pipe, &EventType<T>, &T)` (one `emit_event` call via `SqlEmit`, replaces test `emit_tx` calls), and
`fail_emits(&Pipe, topic, marker)` returning a guard: a trigger on the events table that raises for that topic when the
payload carries the marker, dropped with the guard, so concurrent tests are unaffected (replaces `failing_transport()`).
`ASYNCEVENTS_SQL_ALLOW` gains `"emit_event("`. Tests: the helper's stored jsonb equals `emit_tx`'s for one event of
each policy; the failure hook rolls back a function's domain write and leaves another topic's emit alone; archcheck accepts
`asyncevents.emit_event(` in module SQL and still rejects other plane functions.

### Phase B — modules and core/admin, one step each

Each module step: (a) the module's `src/` and tests; (b) after Phase A; (c) every request-path, admin and background op
moves from `ctx.db()` to `ctx.pipe()`; every op with more than one round trip in the research table becomes one function
(redundant reads named there dropped); emits move into the function via `asyncevents.emit_event` with `SqlEmit` parameters;
each handler's DB work becomes one function, still called on the delivery's sqlx connection until the cut; budgeted sweeps
become one `clock_timestamp()` loop and lose `SET LOCAL statement_timeout`; cross-service calls run before the
transaction; test `emit_tx` calls and `failing_transport()` move to the Step 5 fixtures. The module's tests move to
`test_pipe` except the `Plane::new` / `testing::transport` wiring, which moves in the cut. The step report lists every
function created and the trips before/after per op.

- **Step 6 — storage [sonnet].** `pending_purges`, `plant_purged_player_tx`, `delete_owner_objects_tx` (handler, one
  function), admin reads, `OWNER_LOCK_SQL`; admin `saves` 2 → 1.
- **Step 7 — characters [opus].** create (7 → 1, id from Rust via `uuid`, count inside the insert under the lock),
  delete (4 → 1), projection handler (`projection.rs:136`). Adds `uuid` to the workspace.
- **Step 8 — inventory [opus], (a) code, (b) `tests.rs` (2433 lines).** dev grant (7 → 1, the list returned by the function),
  admin grant (9 → 1), admin revoke (one autocommit delete), prepare_grant, handlers (`lib.rs` 4, `projection.rs` 2).
  `list_character` per Q7.
- **Step 9 — wallet [opus], (a) code, (b) `tests.rs` (2861 lines).** credit/debit and admin grant/revoke (8 → 1; ledger row
  written after the balance is computed, so `set_balance_after_tx` goes; `balance_after` per Q4), move_currency
  (Directory first, then 1), ledger/tiles, handlers.
- **Step 10 — friends [opus], (a) code, (b) `tests.rs` (2593 lines).** request, accept/decline/remove (Directory call
  first, then 1), list/pending, handlers; purge emits per Q6.
- **Step 11 — party [opus].** create (create + view → 1), leave (party_of + leave → 1), invite (cross-service first),
  sweep (`store.rs:640` `begin_bounded` → one budgeted loop).
- **Step 12 — groups [opus], (a) service ops** (`service.rs`, 9 emits), **(b) projection** (3 handlers), admin, purge
  sweep; prune emits per Q6.
- **Step 13 — notifications [opus], (a) code** (7 handlers and ops), **(b) `tests.rs`** (2444 lines).
- **Step 14 — mail [opus].** worker statements and `bounded_tx` per Q1.
- **Step 15 — apikeys + config [sonnet].** apikeys panel reads 3 → 1, change_role 2 → 1; config keeps its trigger.
- **Step 16 — audit, leaderboard, rating [sonnet].**
- **Step 17 — match + scheduler [opus].** Decision 8: structure unchanged; the scheduler's fire runs on a `Session` (its
  session `statement_timeout` from the tick budget stays), its `scheduler.fired` emit moves into SQL.
- **Step 18 — lore [opus], three parts.** (a) `admin.rs` lines 1-1170, (b) `admin.rs` 1171-2336 (the implementer
  cuts at the nearest function boundary and names it), (c) `event_log.rs`, `prune.rs`, the rest and the tests.
- **Step 19 — review [opus], two parts.** (a) service + store (the one `FromRow`; `Commented` per Q4), (b) merge_checks
  (per Q6), purge.
- **Step 20 — authz [opus]** (keeps its `lock_timeout` via `set_config`, `store.rs:331`).
- **Step 21 — accounts [opus], six parts.** (a) `store.rs` lines 1-845, (b) `store.rs` 846-1689 (cut at a function
  boundary); (c) `lib.rs` OIDC/device/oauth endpoints, whose request-path prunes move into `PruneHandler`
  (`lib.rs:1880-1912`), which also gains the `oidc_codes`, `device_codes` and oauth-state prunes it lacks today;
  JWT signing per Q5; (d) `verify_access_token` revocation snapshot cache per Q3, the remaining `lib.rs` ops and the
  handler; (e) `admin.rs` lines 1-860, (f) `admin.rs` 861-1720. `tests.rs` (2406 lines) moves with the part whose ops
  each test covers.
- **Step 22 — core/admin [opus], three parts.** (a) `lib.rs` (`Deps`, login per the design decision above with
  `pg_advisory_xact_lock`, sessions, logout, `emit_action` from SQL at :639,759,792,1020, `conformance.rs` →
  `Pipe::unreachable`), `tools/adminctl`; login's expired-session prune per Q2; (b) `engine/forms.rs`, `actions.rs`, `roles.rs`;
  (c) `tests.rs` (5160 lines) sqlx helpers, except the plane wiring.

### Phase C — the plane cut (Steps 23-24, ONE commit)

The delivery type, the handlers and every plane constructor caller must change together: there is no runnable state in
between. The parts are dispatched and reviewed one by one on the working tree, nothing is committed in between, and the
gate runs once after the last part.

**Step 23 — asyncevents on pgpipe, probe plan fix, and Rust emit path removed [opus], four parts**
(a) `DUE_SUBS_SQL` / `NEXT_EVENT_SQL` plan fix: `store.rs` (`events_scan`), `worker.rs`, `worker_tests.rs`. In
`run/loadgen/20261206-110847`, `DUE_SUBS_SQL` burned 441 s of PG CPU (1.167B shared blocks) and `NEXT_EVENT_SQL`
50.7 s because the generic plan fell back to an unbounded `events_pkey` scan on a skewed topic distribution despite
the existing uniform-seed plan test. Keep `events_pkey (generation, producer_xid, tie_breaker)` (used by
`plane_metrics.rs:180` `frontier_age`), widen `events_scan` to `(topic, contract_version, generation, producer_xid,
tie_breaker)` (enabling Index-Only Scan for the probe), and ensure both the probe and `claim_next` never pick
`events_pkey` on skewed tables (e.g. `SET plan_cache_mode = force_custom_plan` on the SQL functions or query shape
proven by `EXPLAIN (GENERIC_PLAN)`). Add a skewed-distribution regression test in `worker_tests.rs` that reproduces
the `events_pkey` fallback pre-fix and proves `events_scan` post-fix.
(b) delivery on pgpipe: `worker.rs`, `lib.rs` (stop/terminate `:89-98`), `wakeup.rs`, `store.rs` (`claim_next`),
`worker_tests.rs`. Workers and the control/terminate path use `Session`s with today's session settings
(`idle_in_transaction_session_timeout`, `statement_timeout '15s'`, lock_timeout). `asyncevents.claim_next` folds the
subscription lock and the next-event read (6+N → 5+N); SAVEPOINT kept. Delivery passes `AnyTx::new(&mut client)` with
`pgpipe::Client`. Wake-up uses `Session::notifications()`. Tests: poison/skip/terminate paths and a handler that fails
after the savepoint.
(c) the rest of asyncevents: `catalog.rs`, `retention.rs`, `plane_metrics.rs`, `admin.rs`, `testing` and its tests
(`tests.rs`, `admin_tests.rs`, `retention_tests.rs`); `Plane::new(Pipe, dsn)` (`lib.rs:263`), `testing::transport(Pipe)`;
`core/app/src/lib.rs:935` plane wiring.
(d) the Rust emit path: `emit_tx` and `enqueue_tx` deleted from `core/bus/src/lib.rs` and its `tests.rs`,
`LogTransport::enqueue_tx` (`transport.rs:105-114`), `core/app/src/tests.rs:1709`, and every `enqueue_tx` double:
`tools/conformance/src/main.rs`, `tools/topiccheck/src/main.rs`, `tools/routecheck/src/main.rs`, `tools/requirecheck/src/main.rs`, `tools/checkmodules/src/manifests.rs`, `modules/scheduler/src/tests.rs:115`, `modules/mail/src/store.rs`.

**Step 24 — handler flip and plane callers [sonnet], three parts**
Each handler site in the Footprint list becomes `downcast::<pgpipe::Client>` with its call through `pgpipe::call`; each
`Plane::new` / `testing::transport` caller takes the pipe.
(a) wallet, storage, characters, inventory, friends, party, groups (incl. `groups/src/projection_tests.rs`, `party/src/purge_tests.rs`);
(b) audit, leaderboard, rating, authz, accounts (`tests.rs`, `tests/init_router.rs`, `tests/exchange.rs`), lore (`tests.rs`,
`tests/bridge_config.rs`, `tests/prune.rs`, `tests/reconcile.rs`), review, notifications, mail (`projection_tests.rs`, `tests.rs`),
match, config;
(c) `core/admin/src/tests.rs`, `core/admin/src/events_provider.rs`, `events_provider_tests.rs`, `core/invalidation/src/tests.rs`, `tools/eventctl`
(verbs on a `Pipe`, `seed_tests.rs`).
Gate after (c): `cargo check --workspace --tests`, then the plane tests (sequential, per the asyncevents deadlock note),
then full `verifyctl` and splitproof (split is the at-risk topology for delivery). Then the commit.

### Phase D — remaining core and tools

**Step 25 — invalidation + core/app + session budget [opus].** `core/invalidation/src/lib.rs:442-472` listener on a
`Session`, keeping today's loss-surfacing (no silent auto-reconnect); `core/app` stops opening the sqlx pool
(`lib.rs:550,903-929`), `readyz` on the pipe (`:1706`); `Context::db`/`with_db*` removed. The step first
computes the per-process connection count in both topologies (shared clients + tx pool + dedicated sessions: plane
workers, control, wake-up, invalidation, scheduler fire) and states it against `max_connections` in the report; the
`processctl` budget (`fleet.rs:254-273`) and weles `pgfloor.rs` mirror drop the pool term and count those sessions.

**Step 26 — splitproof [opus], five parts** of `tools/splitproof/src/main.rs` (7632 lines, about 1500 each, cut at function
boundaries the implementer names) plus its other sqlx files (27 files hold `sqlx`; each part takes the files its functions
call). Reviewed with `proof-auditor`: each assertion must still read what it read.

**Step 27 — devctl, processctl, weles, accountsctl, check tools, archcheck [sonnet], two parts.** (a) devctl schema wipe
(`supervisor.rs:427-472`, `batch_execute` on a session), processctl capacity query (`fleet.rs:607-620`), weles
`pgfloor.rs:237` on tokio-postgres without TLS (check: `cargo tree -p weles` shows no ring/aws-lc/`*-sys`),
accountsctl; (b) archcheck rules naming sqlx (`main.rs:572-576,892-909,2065,2162`) retargeted to tokio-postgres spellings, plus
the new rule "no direct `Client::query` / `query_one` / `execute` outside pgpipe", each with a test that fails on the
spelling. `proof-auditor` on part (b).

### Phase E — removal and docs

**Step 28 — remove sqlx and its rails [sonnet].** Workspace `sqlx` (`Cargo.toml:256`), `[patch.crates-io]` (`:497-498`),
`exclude` (`:221-223`), `vendor/sqlx-core/`, `core/app/src/pool_release_tests.rs`, `testdb::test_pool`, the sqlx
`EAGER_CONNECT` spellings, every crate's sqlx dependency line; the verifyctl audit ignore for `libsqlite3-sys`
(`tools/verifyctl/src/stages/audit.rs:57-70`, `audit_tests.rs:19`); `DATABASE_POOL_MAX_CONNECTIONS` everywhere it is read or
set: `core/app/src/lib.rs`, `compose.yaml`, `weles/fleet.monolith.toml`, `weles/fleet.split.toml`, `weles/master/src/manifest.rs`, `manifest_tests.rs`, `fleet_toml_tests.rs`, `weles/src/pgfloor.rs`, `pgfloor_tests.rs`, `cmd/server/tests/tls_front.rs`, `scripts/lib/env.sh`, `scripts/tests/modules_test.sh:158`, `tools/processctl/src/fleet.rs`, `fleet_tests.rs`, `tools/loadgen/src/native.rs`, `native_tests.rs`.
Check: `cargo tree -i sqlx` fails (not in the graph); `rg DATABASE_POOL_MAX_CONNECTIONS` finds only docs/plans; full
`verifyctl` and splitproof.

**Step 29 — docs [docs].** `docs/reference/` (testing, event-plane-ops, `weles-fleet-parity.md`, `loadtest.md`, every
page naming sqlx, `PgPool` or the pool env var), `core/asyncevents/README.md` (:9,82,154), `.agents/shared/gamebackend.md`,
the add-game-module skill (new modules: pgpipe + one function per op + SQL emit), the no-TLS-to-Postgres fact,
`docs/todo/performance.md` (close the direction item). Historical plans untouched.

**Step 30 — measurement.** One loadgen run with the setup of `run/loadgen/20261206-100248`; report ops/s, server CPU per
op, statements per op (pg_stat_statements) against that run. No change follows from it inside this plan.

## Owner answers to Q1-Q7 (2026-12-06: every recommendation accepted)

- **Q1 (Step 14) — mail keeps its lease-derived timeouts?** `bounded_tx` (`modules/mail/src/worker.rs:306`) bounds writes by
  lease (3 × send timeout) − send timeout − 5 s, floor 5 s (15 s by default). A blanket 30 s lets a status write outlive the
  lease, so another worker can re-send the mail. Decided: mail keeps `SET LOCAL statement_timeout` before its
  function call (an exception to decision 4, like the scheduler's).
- **Q2 (Step 22a) — admin login prune.** No scheduled prune exists for `admin.*` and core/admin cannot subscribe to a
  module's topic. Decided: the prune goes inside the login function (no extra trip; admin login is rare).
- **Q3 (Step 21d) — revocation cache TTL.** My premise was wrong: the gateway does not honour a revoked token for a TTL.
  `JwtVerifier` (`modules/gateway/src/verifier.rs`) re-checks every request against the snapshot it pulls every 5 s
  (`accountsapi::TOKEN_STATE_PULL_INTERVAL`, stale after 60 s). Decided: TTL = 5 s, the staleness the gateway already has.
- **Q4 (Steps 9, 19) — payload fields only the database knows.** Wallet `balance_after` and review `Commented`
  repository/title/author_id are read or computed inside the transaction, so Rust cannot encode the whole payload first.
  Decided: Rust encodes everything it knows; the function overlays only the named scalar keys
  (`_payload || jsonb_build_object('balance_after', v_balance)`); a test per event asserts the stored jsonb equals Rust's
  encoding of the final struct. Alternative: two calls with Rust in between (back to 2+ trips).
- **Q5 (Step 21c) — JWT signing after the function.** Signing runs inside the transaction today. Decided: the
  function commits and returns the claims, Rust signs after; a signing failure leaves a session row that expires on its own.
- **Q6 (Steps 10, 12, 19b) — emits for rows SQL selects.** The groups prune, friends purge and review merge-checks emit one
  event per row the SQL chooses, so Rust cannot encode those payloads before the call. Decided: the same rule as Q4,
  whole payload built by `jsonb_build_object` in the function, pinned by the same stored-jsonb test; no new multi-row plane
  function (the plpgsql loop already costs one trip). Alternative: the function returns the rows, Rust encodes, a second
  call deletes and emits.
- **Q7 (Step 8) — inventory `list_character`.** Use the local `inventory.character_owners` projection instead of calling
  characters? It can lag behind a new character. Decided: keep the call (no behaviour change in this plan).

## Owner notes (no decision needed)

- **N1 — no TLS to Postgres.** pgpipe has none; after Step 28 no client has. Today's deployments do not use it. Adding it
  is a separate item if you want one.
