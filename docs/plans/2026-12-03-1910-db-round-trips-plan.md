# Fewer DB round trips per request

Status: done


## Context

Owner, 2026-12-03, after the saturation profile (`run/loadgen/20261203-184733`): "najwiecej
czasu marnujemy na bazie danych. a pewnie najlepsza metoda zeby tego nie robic jest ograniczyc
ilosc zapytan i transakcji". Approved items: "1,3,4 zrobimy" (pool ping off, party round trips,
accounts.me in one statement), then "ok to popraw" for item 2 (the asyncevents empty probing,
fixed locally instead of the log-relocation research of 2026-11-28). Excluded by the owner: the
gateway token cache (PERF-01) and the Docker bridge cost (PERF-02) stay in
`docs/todo/performance.md`; the party handle cache was not approved and is not here.

Measured baseline (monolith, 1 CPU, `20261203-184733`): sqlx about 51% of server CPU
inclusive, of which `PgConnection::ping` under pool acquire is 20.7%; party handlers about 22%;
party is 26% of ops but about 69% of request statements; the event plane issued about 807k
round trips in 900 s with the event select finding a row 0.19 times per call.

Overlap: no new module, service, event, topic or admin section. Every change is inside an
existing owner: `core/app` (the one production pool), `core/asyncevents` (worker pass),
`modules/party` (store and DDL), `modules/accounts` (store). No contract in `api/` changes,
no wire shape changes. Stored functions in a module schema have precedents:
`modules/config/src/lib.rs:139`, `:159` and `core/asyncevents/src/store.rs:140-176`, all
shipped through `lifecycle::Ddl::sql` (`core/lifecycle/src/ddl.rs:107`) as
`CREATE OR REPLACE FUNCTION`, re-applied on every boot, so no DROP is needed for a body change.

Change from what was proposed to the owner for item 2: no topic-targeted wake. The fused probe
of Step 6 makes a whole pass one statement when idle, so filtering wakes by topic would save
little and would add the wake-before-eligibility hazard (a NOTIFY can arrive before its event is
frontier-eligible, and no second NOTIFY follows). The NOTIFY path stays as it is.

## Invariants every step keeps

- Lock-then-read: a read guarded by an advisory lock starts after the lock is held. As separate
  client statements (today) or as separate statements inside one plpgsql function body (each
  statement of a VOLATILE plpgsql function takes a fresh READ COMMITTED snapshot). Never fused
  into one SQL statement or CTE with the lock.
- Party revision order: `nextval('party.revision_seq')` is drawn after the `members`
  INSERT/DELETE of the same change (`modules/party/src/store.rs:289-297`).
- Advisory lock keys stay computed in Rust (`party_lock_key`, `player_lock_key`,
  `store.rs` FNV-1a) and are passed to SQL functions as `bigint` parameters, so the
  test helpers that hold the same locks keep working. Player lock before party lock.
- Every error a handler answers today is answered the same way (same `Error` kind and
  message); a function returns an outcome code that the store maps onto today's branches, and a
  23505 from the `members` primary key still reaches `write_error` unchanged.
- Both topologies: every change runs the same code in `cmd/server` and in each `*-svc`.
- Event plane: pull model, 1 s poll floor, cursor read and event read in one
  `FOR UPDATE SKIP LOCKED` transaction, frontier rule
  `generation < plane_meta.generation OR producer_xid < pg_snapshot_xmin(pg_current_snapshot())`
  unchanged, `mark_pass_ok` stamped on every healthy pass.

## Step 1 — Pool: no ping on acquire [sonnet]

(a) `core/app/src/lib.rs:871` and the doc comment at `core/asyncevents/src/store.rs:289-305`.
(b) First: smallest change, removes the largest single cost (20.7%), and makes Steps 2-6
measurable without the ping noise.
(c) Build the pool options in one function `fn pool_options(cfg: &Config) -> PgPoolOptions<Postgres>`
in `core/app` with `.max_connections(cfg.db_pool_max).test_before_acquire(false)`; `:871`
connects with it. A constant, not an env knob (owner accepted the dead-connection trade-off:
after a Postgres restart the first query on each stale connection fails once). Rewrite the
store.rs ERRATA paragraph: the guarantee that a connection whose `Transaction::drop` ROLLBACK
failed never serves the next borrower comes from sqlx's on-release ping
(`sqlx-core-0.8.6/src/pool/connection.rs:307-322`, `return_to_pool`, which runs
unconditionally and `close_hard`s on error), not from `test_before_acquire`. Tool pools
(`tools/*`) stay on defaults.
Tests: a unit test in `core/app` that `pool_options(&cfg).get_test_before_acquire()` is
`false` and `get_max_connections()` equals `db_pool_max`.

## Step 2 — accounts.me in one statement [sonnet]

(a) `modules/accounts/src/store.rs` (new `me_row` next to `player_summary` :1474 and
`identities_of` :1506), `modules/accounts/src/lib.rs:1214` `me_view`.
(b) Independent of the rest; small.
(c) One statement:
`SELECT p.id::text, p.display_name, p.discriminator, coalesce((SELECT array_agg(i.provider ORDER BY i.provider, i.subject) FROM accounts.identities i WHERE i.player_id = p.id), '{}'), coalesce((SELECT array_agg(i.subject ORDER BY i.provider, i.subject) FROM accounts.identities i WHERE i.player_id = p.id), '{}') FROM accounts.players p WHERE p.id = $1::uuid`,
two `text[]` columns decoded as `Vec<String>` and zipped (the workspace sqlx has no `json`
feature, `Cargo.toml:258`). `player_id` comes from `p.id::text` as today (lib.rs:1214-1222
reads it from the database; `is_canonical_uuid` accepts upper case, so echoing the input
would change the answer),
behind the same `is_canonical_uuid` pre-check as `players_by_id` (a malformed id stays
`Ok(None)` → NotFound, never a cast 500). `SUMMARY_SELECT` and `player_summary` stay
untouched (directory batch, `player_by_handle`, `verify_for` share them). `identities_of`
stays only if a non-test caller remains; otherwise its tests move to `me_row`.
Tests: `me` for a player with zero identities returns an empty list; with two identities returns
them ordered by provider, subject; an unknown and a malformed id are NotFound. Existing pins:
`modules/accounts/src/tests.rs:976`, `tests/guest.rs:290`, `tests/directory.rs:295-310`.

## Step 3 — party heartbeat and get in one statement [opus]

(a) `modules/party/src/store.rs` `renew` (:172) and `player_view` (:112, `PLAYER_VIEW_SQL`
:76); `modules/party/src/service.rs` `get` (:407) and `heartbeat` (:704).
(b) Before Steps 4-5: smallest party change, same store file.
(c) New store method `renew_and_view(player, lease_secs) -> ViewRow`: one statement
`WITH r AS (UPDATE party.members SET lease_until = clock_timestamp() + ... WHERE player_id = $1 RETURNING lease_until)`
followed by the `PLAYER_VIEW_SQL` select, driven by the player id (not by `r`, so a player in
no party still gets the no-party revision), with `lease_until` = `coalesce(r.lease_until, <view's lease_until>)`: the
CTE's snapshot does not see its own UPDATE, and when the UPDATE waits on a concurrent leave's
DELETE and then skips the row, `r` is empty while the outer select (statement-start snapshot)
still shows the member, so the coalesce keeps the lease from being empty. `renew` stays for its other callers (decline
:486, :563).
Tests: heartbeat returns the renewed `lease_until` (later than the one before the call; a
version reading the view's own column fails this); a player in no party gets its own revision;
existing `service_tests.rs:425`, `:454`, `sweep_tests.rs:93`, `:129` stay green.

## Step 4 — party removal as one function [opus]

(a) `modules/party/src/lib.rs` `SCHEMA_DDL` (:38), `store.rs` `remove_member_tx` (:409),
`remove_expired_tx` (:447 caller), `settle_removal_tx` (:453); `service.rs` `leave` (:572),
`begin_locked` (:150, kept for kick/promote/ready), purge (:322), kick (:617).
(b) Before Step 5: removal is shared by leave, kick, the sweep and the purge, and leave is the
most expensive op (about 11 statements).
(c) Two plpgsql functions in `SCHEMA_DDL`:
- `party.settle_removal(p_party uuid, p_removed uuid[]) RETURNS TABLE(out_revision bigint, out_dissolved boolean)`:
  the leader select, `nextval`, the UPDATE or the invites+party DELETE, one
  `player_revisions` upsert per removed player (one `INSERT ... SELECT unnest ... ORDER BY`
  the player id, keeping the sweep's sorted order, `store.rs:447`). Same SQL
  and order as `settle_removal_tx` today. `settle_removal_tx` becomes one call;
  `remove_member_tx` becomes `DELETE ... RETURNING` plus that call, or one
  `party.remove_member(p_party, p_player)` function, implementer's choice.
- `party.leave(p_player uuid, p_party uuid, p_party_key bigint) RETURNS TABLE(out_outcome text, out_revision bigint, out_dissolved boolean)`:
  `pg_advisory_xact_lock(p_party_key)`, then re-read `members.party_id` for the player; if it
  is not `p_party` return `outcome = 'moved'`; else remove and settle as above, `'left'`.
  `leave` in the service becomes: `party_of` on the pool (autocommit; today's first read was
  already unlocked), then one `SELECT * FROM party.leave(...)` in autocommit (the function call
  is its own transaction and the lock is released at its end); `'moved'` retries up to
  `MEMBERSHIP_ATTEMPTS` (intended: today's nested loops allow up to `MEMBERSHIP_ATTEMPTS²`
  lock attempts; under heavy membership churn leave can answer "changed concurrently" a bit
  sooner), and the no-party branch keeps today's `player_view` re-check. Then
  the post-commit `party_view` for the push as today.
Result: leave goes from about 11 round trips to 3 (party_of, leave, party_view).
Steps 4 and 5 rewrite the `next_revision_tx` doc comment (`store.rs:289-293`) to name the
functions as the callers of the revision source, so the order rule has one current home.
Tests: `race_tests.rs:230` changes one assertion: the racer's last statement is now the
autocommit `party_of` read, not `ROLLBACK` (`:250-253`; the gate still pauses the
`player_view` checkout). `:279`, `:142`, `:185`, `purge_tests.rs:75`, `:110`,
`service_tests.rs:262`, `:313`, `:500`, `:531` pin the semantics and must stay green with the
tests calling the new store entry points where they called `remove_member_tx`. New: a leave
whose party changes between `party_of` and the lock (hold the party lock from the test, move
the player, release) returns 'moved' and the retry leaves the new party; `migrate` run twice
on the same schema succeeds (function re-apply).

## Step 5 — party create and accept as one function each [opus]

(a) `SCHEMA_DDL`; `store.rs` `create_tx` (:344), `join_tx` (:367), `count_members_tx`,
`consume_invite_tx`, `is_player_purged_tx` (:217); `service.rs` `create` (:387),
`accept` (:510), `refuse_purged_tx` (:285).
(b) Last party step: uses the revision helper shape settled in Step 4.
(c) Two plpgsql functions:
- `party.create(p_player uuid, p_player_key bigint, p_lease_secs double precision) RETURNS TABLE(out_outcome text, out_party_id uuid, out_revision bigint)`:
  lock the player key; if `purged_players` has the player return `'purged'`; INSERT member
  (a 23505 propagates as today), `nextval`, INSERT party, upsert `player_revisions`;
  `'created'`.
- `party.accept(p_player uuid, p_party uuid, p_invite uuid, p_player_key bigint, p_party_key bigint, p_lease_secs double precision, p_max_members int) RETURNS TABLE(out_outcome text, out_revision bigint)`:
  lock player key; purged → `'purged'`; lock party key; check the invite with a non-deleting
  SELECT using the same predicate as `consume_invite_tx` (`store.rs:553-556`, incl. `expires_at`)
  → `'no_invite'`; then count members ≥ max → `'full'` (nothing written, so the invite is kept
  as today, `race_tests.rs:63`, `:96`); then DELETE the invite; join (INSERT member, `nextval`,
  UPDATE parties, upsert revisions); `'joined'`. This keeps today's precedence: an
  expired/foreign invite on a full party answers NotFound, not Conflict. Both checks and the
  DELETE run under the party lock, so the check-then-delete is not racy.
  The `pending_invite_party` pre-read stays (it finds the party id for the key).
Service maps `purged` and `no_invite` → NotFound with today's messages, `full` → today's
Conflict. `create_tx`/`join_tx` remain only if a non-test caller remains; tests that used
them inside an open tx (`race_tests.rs:34` uncommitted-join race) call the functions inside the
test's tx instead, which keeps the uncommitted interleaving.
Result: create from about 10 to 2 round trips (function, `player_view`), accept from about 14
to 3.
Tests: `purge_tests.rs:167`, `:212` (create parked behind an uncommitted purge sees the
tombstone; now the lock wait happens inside the function, and the test's blocked-backend probe
must still observe it), `race_tests.rs:34`, `:63`, `:96`, `service_tests.rs:174`,
`:193` (full party keeps the invite) green; new: accept with an expired invite into a full
party answers NotFound `INVITE_NOT_FOUND`.

Steps 4-5: every function's output columns carry an `out_` prefix, so no output name collides
with a table column (`party_id`, `revision`) under the default `variable_conflict = error`.
Functions are VOLATILE (the default) and called as `SELECT * FROM party.f(...)`, never
`(party.f(...)).*`.

## Step 6 — asyncevents: one probe per pass instead of a transaction per subscription [opus]

(a) `core/asyncevents/src/worker.rs` (`next_eligible_event!` :196-216, `drain_pass_on`
:520, `run` :468-516), `core/asyncevents/src/admin.rs` (:367, :468 reuse the macro).
(b) Independent of party; last code step because it is the riskiest and gets its own review.
(c) At the start of each pass, `drain_pass_on` runs ONE non-locking probe on the worker's
connection, in autocommit:
`SELECT s.subscription_id FROM unnest($1::text[], $2::text[], $3::int[]) AS l(id, topic, version) JOIN asyncevents.subscriptions s ON s.subscription_id = l.id AND s.state = 'active' AND (s.next_attempt_at IS NULL OR s.next_attempt_at <= now()) WHERE EXISTS (SELECT 1 FROM asyncevents.events e WHERE e.topic = l.topic AND e.contract_version = l.version AND (e.topic, e.generation, e.producer_xid, e.tie_breaker) > (l.topic, s.cursor_generation, s.cursor_xid, s.cursor_tie) AND <frontier predicate>)`
with the arrays built once from `ctx.subs` (only locally registered subscriptions, so in the
split each process probes its own). The frontier predicate and the topic-leading row
comparison come from one shared SQL fragment used by `next_eligible_event!` too (a macro
that takes the topic/version/cursor operands as literal arguments into `concat!`, since the
worker uses `$1`/`$3..$5` and the probe uses `l.topic`/`s.cursor_*`), so the
worker, `eventctl skip` and the poison preview cannot drift. The pass then visits only the
returned ids, in `ctx.subs` order, with today's `deliver_one_on` (BEGIN, locked select,
event select, deliver, COMMIT) and the same 64-delivery quantum. The probe is a hint: a stale
hit ends as `Step::Empty`/`Skipped` as today; a stale miss is picked up by the next pass
(1 s floor or next NOTIFY). A pass with no hits still calls `mark_pass_ok`. A probe error returns `(0, false)` like a
failed delivery today, so `run` reconnects and does not stamp `mark_pass_ok`
(`worker.rs:503-508`). Wake, poll, and
the `delivered == 0` idle rule are unchanged.
Result: an idle pass goes from about 4 × 69 statements to 1.
Tests: `worker_tests.rs:109`, `:157` (fairness, two hot subscriptions), `:312`, `:388`,
`:439`, `:521`, `:758` (poll floor) green. New: (1) a generic-plan test for the probe like
`:950`, proving `events_scan` is used with topic leading; (2) with three subscriptions and
an event on one topic, one pass visits only that subscription (count `deliver_one_on`
calls through the existing test seam or a counter in the pass result); (3) a current-generation
event hidden by an older open transaction is not returned by the probe, and is delivered by a
later pass once that transaction ends. Run with `--test-threads=1`.

## Step 7 — Measure [inline]

(a) `tools/loadgen` run with the same parameters as `20261203-184733` (4000 players, ramp
20/s, 300 s, `--profile-cpu 60`), monolith, server limited to 1 CPU.
(b) After all code steps are reviewed and committed.
(c) Compare the plateau req/s, p50/p99 at the old plateau, server CPU per request, PG CPU,
and the sqlx and ping shares of the profile against `20261203-184733`. Report the numbers to
the owner; no further fixes from this step without the owner.

## Verification

Per step: the touched crate's tests (`-p app`, `-p accounts`, `-p party`, `-p asyncevents
-- --test-threads=1`), one rollout at a time. After Step 6: the workspace test suite once,
then the split proof (party and the event plane run per process in the split). Each code step
gets one core-reviewer pass on its commit.
