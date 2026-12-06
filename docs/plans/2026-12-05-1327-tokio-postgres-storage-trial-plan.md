# tokio-postgres trial: the storage request path on a pipelined client

Status: done (owner decision 2026-12-06: full migration of every module from sqlx to tokio-postgres, done once per module together with the one-function-call-per-DB-op sweep)

## Context

Owner, 2026-12-05: "ja i tak sklaniam sie ku opcji przechodzimy na tokio, ale na poczatek mozemy tez po prostu
zaczac od jednego modulu zeby sprawdzic". The goal of the move is cross-request pipelining to Postgres: sqlx
0.9.1 runs one query at a time per connection (`sqlx-postgres-0.9.1 src/connection/executor.rs:320`, `run()`
waits for every pending ReadyForQuery; `:283-288` notes pipelining is not implemented), so N concurrent requests
cost N send syscalls. tokio-postgres pipelines requests from concurrent tasks on one shared `Client`: its
connection task drains the request channel before it flushes (`tokio-postgres connection.rs` `poll_write` /
`poll_message_inner`, read 2026-12-05 on GitHub master, 0.7.19). Measured cost today: TCP sends to Postgres about
27 µs of server CPU per op (`run/loadgen/20261204-232615`, `docs/todo/performance.md` Batching).

Scope: one module, `storage`, its request path only. Excluded in this plan: every other module, removing sqlx,
the core seams typed on sqlx (`lifecycle::Ddl`, `bus::AnyTx` / asyncevents `on_tx` connection), any SQL text
change.

Why storage: most-called module in the loadgen mix (`storage.get` 7, `storage.list` 6, `storage.put` 12 of
100, `tools/loadgen/src/mix.rs`; loadgen puts are CAS updates, `mix.rs:18`); get, list, put and delete are
single autocommit statements; create is a real transaction (`modules/storage/src/service.rs:266-331`: begin,
`pg_advisory_xact_lock`, tombstone check, count, insert); it emits no events, makes no audit call, and its request
path touches no sqlx-typed core API (`Ddl` only in `migrate`, `store.rs:250`). Characters and accounts commit
events through `bus::emit_tx` on a sqlx transaction and cannot move alone. Both `cmd/server` (`main.rs:100`) and
`cmd/storage-svc` (`main.rs:26`) go through `app::run`.

Stays on sqlx in this trial: storage `migrate` (`store.rs:249-264`), the purge event handlers (`lib.rs:113-142`,
`projection.rs`, on the delivery worker's sqlx connection, including its owner lock at `projection.rs:93-96`),
the admin reads (`store.rs:519-600`, `pending_purges`).

Overlap: there is no second database client in the tree (`Cargo.lock` has no tokio-postgres or deadpool; no
wrapper around `PgPool`, `core/lifecycle/src/context.rs:34`). The vendored `sqlx-core` patch is the only driver
customisation; patching `sqlx-postgres` for pipelining was the alternative and the owner chose tokio-postgres.

## Invariants every step keeps

- One rollout at a time; no `cargo fmt`; comments default none.
- Storage SQL text is unchanged. Parameters the SQL casts (`$n::uuid`, `$n::jsonb`, `$n::timestamptz`) are sent
  typed `TEXT`, so the cast and its errors (22P02, 23514) still happen on the server, as today.
- Storage's answers are unchanged: same verdicts and bodies, same `None` for a malformed id
  (`read_visible_object`, `store.rs:366`). Existing storage, conformance and splitproof storage checks prove it.
- One authority per rule across both drivers: one owner-lock SQL constant fed by `owner_lock_key`
  (`store.rs:126`) for create (pipe) and the sweep (sqlx); one SQLSTATE-to-verdict mapping that both drivers'
  error adapters call (`write_error`, `is_invalid_uuid`, which the sqlx admin reads at `store.rs:543,602` keep
  using).
- The shared clients run single autocommit statements only. No `BEGIN`, `LISTEN` or per-call session state on
  them; transactions take a connection of their own. Session settings are fixed at connect.
- Every query costs one round trip once its statement is cached: no unnamed prepare per call.
- Every wait is bounded by a typed `Config` value: connect, redial (single-flight per client), transaction
  connection wait, lock wait on the shared clients (Owner decisions, 1).
- Both topologies: the handle is built in `core/app` for every process with a database; no topology branch in
  the module. Its sessions are counted in the split's Postgres session budget and the loadgen preflight.
- ring only for TLS; aws-lc-rs never enters the tree (`Cargo.toml:283,331,336`).

## Step 1a — `core/pgpipe` crate [opus]

(a) New crate `core/pgpipe` (workspace member, depends on no swarog crate); `Cargo.toml` (tokio-postgres 0.7,
deadpool-postgres; only the features storage's binds need).
(b) The handle must exist and be proven before anything is wired to it.
(c) `pgpipe::Pipe`, cheap to clone:
- K shared `Client`s, picked round-robin per call. Dialled lazily on first use (no sessions until a module
  calls it); each dial is `tokio_postgres::Config::connect_raw` on a TCP stream wrapped in a counting
  `AsyncWrite`, bounded by the connect timeout; the connection future is spawned and aborted on `Pipe::close`.
- A closed client is redialled by the first call that finds it closed; concurrent callers wait on that one dial
  (single-flight). Calls in flight on a dead client fail with an error; nothing is retried. Its statement cache
  goes with it.
- Per-client prepared-statement cache keyed by SQL text and parameter types (`prepare_typed` on a miss).
- `Pipe::transaction()` hands out a connection from a deadpool-postgres pool of size T with a typed wait timeout
  (default 30 s, sqlx's acquire default); the shared clients never run a transaction.
- Methods: query, query_opt, query_one, execute, taking `&[(&(dyn ToSql + Sync), Type)]`.
- Raw counters (socket writes and statements sent on the shared clients) exposed as plain atomics; pgpipe does not
  depend on `core/metrics`.
- `sslmode=disable` connects without TLS; any sslmode that requires TLS is an error naming this trial limit,
  never a silent downgrade.
- A constructor for a handle that never dials successfully (dead DSN), for verify tools and conformance.
Tests (live PG; single-threaded runtime, statements warmed first): 64 concurrent `query_one` joined in one task
on K=1 give at most 8 socket writes; the same 64 sequential give exactly 64. A `&str` as `TEXT` into
`$1::uuid` works, a malformed one yields 22P02. A failing statement leaves the next pipelined one on the same
client intact. A `pg_terminate_backend`-killed client is redialled once for concurrent callers. A transaction
dropped uncommitted rolls back and releases its `pg_advisory_xact_lock`: a second transaction takes the same lock
without waiting. `cargo test -p pgpipe`.

## Step 1b — wiring, budget, tools [opus]

(a) `core/app/src/lib.rs` (`Config`: K default 4, T default 4, timeouts, env-overridable like `db_pool_max` at
`:312`; build the `Pipe` next to the sqlx pool at `:869-884`; close it after modules stop, beside the pool, not
with the plane at `:1361-1370`; register its counters the way the plane's are registered at `:998-999`),
`core/lifecycle/src/context.rs` (`Option<Pipe>` beside `db`, a builder like `with_invalidation` at `:89`, a
getter like `db()`), `tools/testdb/src/lib.rs` (`test_pipe()` under the existing skip authority),
`tools/processctl/src/fleet.rs` (`PoolBudget` at `:386-413` charges K + T per database process, from core
constants mirrored the way the `AE_*` ones are), `tools/loadgen/src/native.rs:1038` (preflight `needed` adds
K + T), and the verify tools that boot storage with a lazy pool: `tools/conformance/src/main.rs:120`,
`tools/routecheck/src/main.rs:195`, `tools/requirecheck/src/main.rs:160`, `tools/checkmodules/src/manifests.rs:62`,
`tools/topiccheck/src/main.rs:432` (each gets the dead-DSN pipe).
(b) Storage (Step 2) needs the handle in both topologies and in every tool that registers it.
(c) Wiring only; no module uses the pipe yet. Tests: the fleet budget test counts the pipe's sessions and fails
when a mirrored constant drifts; `cargo test -p app -p lifecycle -p processctl -p loadgen`.

## Step 2 — storage request path on `Pipe` [opus]

(a) `modules/storage/src/store.rs` (get, list, put CAS, delete, the create helpers `lock_owner_tx`,
`is_player_purged_tx`, `count_objects_tx`, `insert_object_tx`, the error mapping), `service.rs` (create
transaction at `:266-331`), `projection.rs` (the sweep's lock uses the shared lock constant), `lib.rs` (take the
pipe from `ctx` next to the pool), tests (`store_tests.rs` including the sqlx-typed helper calls at `:40-63`,
`service_tests.rs`, `admin_tests.rs`, `conformance.rs`).
(b) Needs Step 1b.
(c) `Store` holds both handles: `Pipe` for get, list, put, delete and create; `PgPool` for migrate, admin reads
and the sweep. Rows decode with `Row::get`; `query_opt` where sqlx used `fetch_optional`. The explicit rollback
at `service.rs:323` becomes the tokio-postgres transaction's rollback. Create keeps its order: advisory lock,
tombstone check, count, insert. Lock-taking writes (CAS, delete) follow Owner decisions, 1.
Tests: existing storage tests pass on the pipe; `concurrent_cas_rechecks_version_after_waiting_on_the_row_lock`
(`store_tests.rs:90-121`) runs with its two CAS on different shared clients. New: the sweep holds the owner lock
on sqlx, a create on the pipe blocks, then reads the committed tombstone and answers 409 with no row; and the
reverse (a create holds the lock, the sweep waits, then deletes the new row). `cargo test -p storage`, then the
terminal `cargo run -p verifyctl` per the safe-verification skill (includes the blocking split-proof;
`tools/splitproof/src/storage_checks.rs` runs storage in `storage-svc`).

## Step 3 — measurement and the exit [main session]

Loopback worker mode on IPv4 and IPv6 checked first. Same command as `run/loadgen/20261204-232615` (12000 players,
server on CPU 47), same xperf window. Report against that run: ops/s, server CPU, µs/op, the send cost per op from
the butterfly, and statements per socket write on the shared clients (the pipe counters from the server's
`/metrics`). Storage is about a quarter of the mix, so the expected gain is about a quarter of the PG send cost.
Numbers go to `docs/todo/performance.md` Notes. Then the owner rules, and either ruling ends the two-driver state:
a full-migration plan that moves every module and the sqlx-typed core seams, or a revert step that deletes
`core/pgpipe` and returns storage to sqlx.

## Step 4 — where a create's time goes [opus, then main session]

Owner ruling (2026-12-05): measure before choosing between fixing the create path and returning to sqlx. Step 3's
run timed out 2296–3941 puts per front at the client's 30 s while every storage statement in
`pg_stat_statements` stayed under 12 ms, the pool's 1 s wait bound almost never fired (3 Internals), and about
937 creates committed after their client gave up. The time is spent in the process; this step finds which part.

(a) `core/pgpipe/src/lib.rs` (+ its `metrics` module and `tests.rs`), `modules/storage/src/service.rs`
(`create`).
(b) Needs Step 2.
(c) pgpipe owns two histograms, exported through `Pipe::collectors` (so every process that holds a pipe serves
them, monolith and split alike): `pgpipe_tx_acquire_seconds` (the wait inside `Pipe::transaction`, observed on
success and on error) and `pgpipe_tx_phase_seconds{op,phase}`, which a caller observes through a small pgpipe
method taking `op`, `phase` and a `Duration`. Buckets from 0.5 ms to 60 s, so a 30 s stall lands in its own
bucket. Storage's `create` observes op `storage.create` with phases `begin`, `lock`, `purged`, `count`,
`insert`, `commit`, `rollback` (each the client-side time of that await) and `total` (from before the
acquire to the answer). An error path still records the phases it reached. No behaviour change: same statements,
same order, same errors. Tests: a pgpipe unit test that a `transaction()` and a phase observation show up in
`collectors()` output; `cargo test -p pgpipe -p storage` per the safe-verification skill.
Main session: the Step 3 command again, then read the histograms from `metrics-after.txt`. Client-side phase time
far above the statement's `pg_stat_statements` time means the process (runtime or connection task), not
Postgres; a large `acquire` means the pool size T. The findings and the options go to the owner.

## Step 5 — create as one function call on the shared clients [opus, then main session]

Owner ruling (2026-12-05), after Step 4: "zrobmy opcje 2". Step 4 (`run/loadgen/20261205-170935`) showed creates
waiting on average 10.4 s for one of the T = 4 transaction connections: each of a create's six awaits (begin, lock,
purged, count, insert, commit) costs about 8 ms client-side on the saturated core, so a create holds its connection
about 50 ms. This step makes create one statement, so it needs no dedicated connection and pipelines like the other
storage ops. T stays 4 on purpose (owner): a multi-round-trip transaction shows up as pool waits.

(a) `modules/storage/src/store.rs` (schema DDL, create helpers), `modules/storage/src/service.rs` (`create`),
`modules/storage/src/store_tests.rs`, `tools/conformance/src/policy.rs` (a rationale string only).
(b) Needs Step 4.
(c) Invariants:
- A plpgsql function `storage.create_object` is added to storage's schema DDL as `CREATE OR REPLACE FUNCTION`, so
  every boot re-applies it and no DROP is needed. Precedent: `party.create` / `party.accept`
  (`modules/party/src/lib.rs:121-170`, called from `modules/party/src/store.rs:322-361`): lock key as a bigint
  parameter, `RETURNS TABLE(out_outcome text, ...)`, early `RETURN` per refusal. The function is VOLATILE (written out, not
  left to the default): each statement inside it then takes a fresh READ COMMITTED snapshot, so the tombstone check
  and the count see what the sweep or an earlier create committed before the lock was granted.
- Its parameters: the owner lock key (bigint, computed in Rust by `owner_lock_key`, which stays the one key
  authority shared with the purge sweep), owner uuid, collection, key, value jsonb, acl, and the cap (passed from
  `storageapi::MAX_OBJECTS_PER_OWNER`, never a second literal in SQL).
- Same order as today, inside the function: `pg_advisory_xact_lock(key)`, tombstone check, count, insert
  `ON CONFLICT DO NOTHING RETURNING version`. Outcomes: `created` (with the version), `purged`, `cap`, `taken`.
  Rust maps them to today's answers word for word: `PLAYER_DELETED`, the cap message, the address-taken message.
  An at-cap owner rewriting a held address still gets the cap message.
- Create runs as ONE autocommit statement on the pipe's shared clients (the path get/list/CAS/delete use), so the
  owner lock is held for that statement only. The call is one SQL constant in `store.rs` with explicit casts
  (`$n::uuid`, `$n::jsonb`, ...), so the same text runs on pgpipe and on a sqlx bind in tests. A store method
  (e.g. `Store::create_object(...) -> Result<CreateOutcome, pgpipe::Error>`) runs it and returns the raw error;
  `service.rs` maps the outcome to answers and the error through `pipe_error` → `db_verdict`. The length/acl
  CHECK verdicts answer as today; a malformed owner uuid stays Internal, unchanged (no 22P02 mapping is added).
- Consequence (flag to the owner in the report): the shared clients' `lock_timeout` of 250 ms now applies to
  create. A create that waits longer answers 55P03 → `Unavailable` "storage: object busy", as Owner decision 1
  does for CAS and delete. It waits behind: the sweep's owner lock (held for up to `STORAGE_OWNERS_PER_FIRE` purged
  owners until the sweep commits, `modules/storage/src/projection.rs:81-96`), another create for the same owner,
  and the INSERT's wait on a conflicting row a concurrent CAS or delete is changing.
- Removed from storage: `create_tx`, `create_on_pipe`, `lock_owner_tx`, `is_player_purged_tx`,
  `count_objects_tx`, `insert_object_tx`, the `timed` helper and `CREATE_OP`, `tx_error` if nothing else uses
  it, and storage's use of `Pipe::transaction`. `OWNER_LOCK_SQL` stays for the sweep (`lock_owner_delivery`);
  its doc comment names the function as create's half of the lock. Prose naming the removed code is rewritten:
  `store.rs` the `db_verdict` doc (names `tx_error` and the create transaction) and the READ-predicate doc (names
  `insert_object_tx`), `service.rs` the `create` doc, `tools/conformance/src/policy.rs` the `storage.put`/`acl`
  rationale. pgpipe is not touched: the transaction pool and the Step 4 histograms stay (owner), with no production
  caller after this step; the run compares create totals and pipe counters, not phases.
Tests (in this step):
- The two CHECK-mapping tests (`store_tests.rs` around :30-68) call the store method, assert the same raw SQLSTATE
  and constraint names, and the mapped errors through `pipe_error`.
- `create_behind_the_sweeps_owner_lock_reads_the_tombstone_and_inserts_nothing` (:327) runs on
  `Fixture::with_pipe` with a long `lock_timeout` (precedent `store_tests.rs:96-101`, 60 s), so no real clock is
  raced.
- `sweep_behind_a_creates_owner_lock_deletes_the_created_row` (:347): the create holds the lock by running the
  same SQL constant with the key from `owner_lock_key` inside `f.pool().begin()` (sqlx), so storage tests no longer
  use `Pipe::transaction`.
- New: a create blocked behind an owner lock that is released only after the create has answered gets
  `Unavailable` "storage: object busy" and inserts nothing (the 250 ms bound, no race: the holder never releases
  first).
- The owner-cap test (:72) and the purged and taken answers pass unchanged.
- `cargo test -p storage` and `cargo clippy -p storage --all-targets` per the safe-verification skill. No
  verifyctl and no split run (owner, 2026-12-05: "splity nie testujemy narazie").
Main session: `cargo build --release -p server -p loadgen`, then the Step 3 command; compare ops/s, server CPU,
µs/op, storage put timeouts and the pipe counters against Steps 3 and 4; the numbers go to
`docs/todo/performance.md` Notes and the result to the owner.

## Owner decisions (2026-12-05)

1. CAS and delete run on the shared clients with a session `lock_timeout` of 250 ms set at connect; a timed-out
   write answers as today's busy/unavailable error. Reason: puts are half of storage's load, and the stall behind a
   row-lock wait is bounded.
2. The create transaction runs on a deadpool-postgres pool, T = 4 per process, counted in the session budget.
3. K = 4 shared clients per process by default.
4. A session `statement_timeout` of 30 s set at connect on every pipe session (shared clients and the transaction
   pool), a typed `Config` value like `lock_timeout`; it bounds the wait for a response.
5. The two pgpipe nits from the Step 1a review are fixed in Step 1b: the DSN parse error names the parse failure,
   not the trial; the `statements` counter counts only statements actually handed to the connection.

## Errata

- Step 1b (2026-12-05): the split's sessions with the pipe (20 database processes × (2 + 4 + K + T) + 2) exceed
  the old budget of `REQUIRED_MAX_CONNECTIONS` = 150. Owner ruling: local Postgres `max_connections` goes to
  512 (`ALTER SYSTEM` done; takes effect on the service restart); `REQUIRED_MAX_CONNECTIONS` in
  `tools/processctl/src/fleet.rs` moves to 512 and `PoolBudget` charges K + T per database process honestly.
- Step 1b (2026-12-05): the loadgen default DSN (`tools/loadgen/src/native.rs` `DEFAULT_PG_DSN`) has no sslmode,
  which pgpipe refuses; `server_database_url()` writes `sslmode=disable` when the DSN has none and refuses a TLS
  sslmode with the trial-limit message (no silent downgrade).
- Step 1b (2026-12-05): Owner decisions 4 and 5 land in `core/pgpipe` in this step.
- Step 2 (2026-12-05): storage had no busy error (every database failure answered Internal). A CAS or delete cut
  off by `lock_timeout` (55P03) answers `Unavailable` "storage: object busy" (503), as authz's `busy_or_internal`
  (`modules/authz/src/service.rs:67`). Step 2 runs as two commits (part A: get, list, CAS, delete; part B: create,
  the shared owner-lock constant, the sweep/create lock tests, verifyctl).
- Step 2 (2026-12-05): the "One authority per rule" invariant names `write_error` as the sqlx adapter. After part B
  (b0deb1e4) no sqlx path in storage maps a SQLSTATE: create runs on the pipe transaction. The one mapping is
  `db_verdict`, reached by `pipe_error` (shared clients) and `tx_error` (pipe transaction); the invalid-uuid check is
  one `is_invalid_uuid` fed by `pipe_code` and `sqlx_code` (admin reads stay on sqlx).
- Step 5 (2026-12-05): Owner decision 2 no longer covers storage's create, which runs as one statement on the shared
  clients (Step 5). The transaction pool (T = 4) stays in pgpipe, unused by storage, so a later multi-statement
  transaction shows up as pool waits.
