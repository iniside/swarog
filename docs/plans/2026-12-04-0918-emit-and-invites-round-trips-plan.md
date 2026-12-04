# Fewer Postgres round-trips on emit and on `party.invites`

## Context

Owner, 2026-12-04, after the unix-socket measurement ("tylko zapisz i wracamy do tcp", then "ok zrob z
rekomendacja"). The goal is [throughput on one server core](../todo/performance.md). The baseline is
`run/loadgen/20261204-084356` over TCP: client-side peak 3206 ops/s, steady state about 2893 ops/s over the last
150 s. Postgres traffic costs about 27% of server CPU: socket and kernel 15.0%, sqlx 12.2%. Each client op issues
1.79 top-level statements (1,321,384 / 738,575, `pg_stat_statements`).

The owner chose the recommendation on each point:
1. **History contracts.** Every emit sends one statement, through one new plane SQL function that seeds the
   contract, checks drift and appends. There is **no per-process cache**: the decision recorded at
   `core/asyncevents/src/transport.rs:67-73` (commit 4424ec74) stands.
2. **`party.leave`** stays at its current round-trips. Folding `party_of` into it would need the party lock key
   in SQL, which this plan does not do.
3. **`party.invites`** folds its lease renewal and its invite read into one statement. `decline` stays as it is,
   because one statement there could deadlock against `accept` (not verified).
4. **Batched deliveries in the asyncevents worker** get their own plan later.

Measured today:
- `LogTransport::enqueue_tx` (`transport.rs:100-116`) calls `store::ensure_history_contract` (`store.rs:494`),
  which sends an INSERT … ON CONFLICT DO NOTHING and then a SELECT drift check. It then calls `store::append`
  (`store.rs:452`, `SELECT asyncevents.append_event`). That is 3 statements per emit, about 47k emits in the
  baseline run.
- `party.invites` (`modules/party/src/service.rs:467`) calls `store.renew` (`store.rs:209`), then
  `store.invites_of` (`store.rs:566`), each on its own pooled connection.

Overlap:
- The SQL function `asyncevents.ensure_history_contract` (`store.rs:153-173`, inside `V2_DDL_TEMPLATE`) already
  holds the same seed-and-drift rule in SQL; config's trigger seed calls it. The Rust copy at `store.rs:494`
  duplicates it.
- This plan makes the SQL function the only copy of the rule. Both the new emit function and the Rust wrapper used
  by catalog reconcile (`catalog.rs:42-43`) call it.
- `append_event` stays the single writer implementation, and the new function calls it.
- `get` and `heartbeat` already renew and read in one statement (`RENEW_VIEW_SQL`, `modules/party/src/store.rs:103`).
  Step 2 copies that CTE shape.
- No module, contract, topic, wire, admin or `api/` change. Both topologies run the same code: one `LogTransport`
  per process, one shared Postgres.

## Invariants every step keeps

1. **Seeding stays in the producer's transaction.** The history-contract seed and the event append run on the
   producer's transaction connection. They commit if and only if the domain change commits. A rolled-back emit
   leaves no `history_contracts` row and no event, and the next emit seeds again. No state outside Postgres
   remembers a seed.
2. **One drift rule.** `asyncevents.ensure_history_contract` (SQL) is the only implementation of
   "insert on conflict do nothing, then raise on a different policy, or a different day count under
   `min_retention`". Both callers keep their behaviour:
   - the emit path, now through the new function;
   - the Rust `store::ensure_history_contract`, used by catalog reconcile at boot, which becomes a one-statement
     call of the SQL function.

   A drifted contract still fails the emit or the boot. The error text changes shape: it becomes the database
   error raised by the SQL function (`store.rs:170`), wrapped by `bus::Error::transport`, instead of today's Rust
   `io::Error`. It still contains `history_contracts` and `immutable`, which the existing tests match
   (`store_tests.rs:328-329,340`). The Rust message's operator hint ("reconcile the code or migrate the row
   deliberately, never adopt silently") moves into the `RAISE` text itself, not a `USING HINT` clause, so config's
   migrate-time seed shows it too.

   A drift raise now aborts the producer's transaction (state 25P02), where today the Rust check returned `Err`
   with the transaction still usable. No caller continues in the transaction after that error: native producers
   propagate with `?` (`transport.rs:112-113`), catalog reconcile runs without a transaction (`catalog.rs:42-45`),
   and wallet's delivery path recovers through `ROLLBACK TO SAVEPOINT deliver` (`modules/wallet/src/service.rs:290`).
3. **Plane DDL is additive.** The new function is `CREATE OR REPLACE` inside `V2_DDL_TEMPLATE` and is applied
   on every boot under the migrate advisory lock. `V2_DDL_STATEMENT_COUNT` (`store.rs:64`, 14 today) becomes 15.
   No table changes, so no DROP is needed. A process running an older binary keeps working against the same
   schema.
4. **`party.invites` still renews, even when the caller has no invites.** The renewal is a data-modifying CTE,
   which Postgres runs exactly once whether or not the main query reads it. The answer is unchanged: the same
   rows, the same `expires_at > now()` filter, the same `ORDER BY expires_at, id`. A caller who is in no party
   updates nothing, as today.
5. **No `cargo fmt`.** One test rollout at a time.

## Step 1 — Emit in one statement [opus, core-implementer, effort medium]

(a) What is touched:
- `core/asyncevents/src/store.rs`:
  - `V2_DDL_TEMPLATE`: a new function `asyncevents.emit_event(_topic text, _version integer, _policy text,
    _days integer, _payload jsonb) RETURNS text`, placed after `ensure_history_contract`. Its body is
    `PERFORM asyncevents.ensure_history_contract(...)` and then `RETURN asyncevents.append_event(...)`.
  - `V2_DDL_STATEMENT_COUNT` and the template's doc comment: the sentence at `:73-75` that says the SQL function
    "mirrors [`ensure_history_contract`]'s semantics in SQL" is inverted. The SQL function is the rule, and the
    Rust wrapper calls it.
  - The module doc at `store.rs:3-4` ("calls [`ensure_history_contract`] then [`append`]") follows the new path.
  - The `RAISE` text of `asyncevents.ensure_history_contract` gains the operator hint (invariant 2).
  - `append` becomes the single call `SELECT asyncevents.emit_event($1, $2, $3, $4, $5::jsonb)`. It takes the
    contract's `history` through `policy_columns`, so its signature still takes `&EventContract`.
  - `ensure_history_contract` (Rust) becomes `SELECT asyncevents.ensure_history_contract($1, $2, $3, $4)` with
    the same signature and the same `bus::Error::transport` mapping. The Rust drift check and its message are
    deleted.
- `core/asyncevents/src/transport.rs`: `enqueue_tx` calls only `store::append`. The doc comments at `:67-73` and
  in `enqueue_tx` say that each emit is one statement and that no cache exists, keeping the reason (4424ec74).
- `docs/reference/event-plane-ops.md` (section "Changing a topic's history policy…"): the anchors and the wording
  "on every emit" follow the new call path.
- `modules/wallet/src/projection.rs:54-58`: the comment that names two steps before `append_event` says it is one
  function now, and that drift aborts the transaction, which the savepoint recovers.
- Tests in `core/asyncevents/src/store_tests.rs`.

(b) First. This is the larger saving, and it is independent of Step 2.

(c) How: the order of operations in the function is ensure, then append, so a drift raise aborts before the
writer's shared advisory lock is taken. Every caller of `store::append` and `store::ensure_history_contract`
(LSP `findReferences`) keeps compiling, with the same semantics.

(d) Tests:
- Existing: `history_contract_conflict_fails_emit` (`store_tests.rs:304`, which includes the emit path at
  `:330-340`), `history_contract_seeds_and_is_idempotent` (`:353`), the retention tests and config's seed test
  (`modules/config/src/tests.rs:597`) stay green, unchanged.
- New: **a rolled-back emit leaves nothing behind, and the next emit seeds again.** On a fresh topic:
  1. Open a transaction, emit, roll back. Assert there is no `history_contracts` row and no event.
  2. Emit in a committed transaction on the same `LogTransport`. Assert the row and the event exist.

  This pins invariant 1, the 4424ec74 case that no test covers today. It is a regression guard: it passes on
  today's three-statement code too, and it fails if seeding is later moved out of the producer's transaction or
  cached in the process. No unit test pins "one statement per emit"; Step 3 measures that.
- New: **the boot path still fails on drift.** The Rust `ensure_history_contract` on a drifted row returns an
  error containing `history_contracts` and `immutable`. If the existing conflict test already calls it directly,
  extend that test instead of adding one.
- Run `cargo test -p asyncevents -- --test-threads=1` (memory: plane tests run single-threaded), then
  `cargo test -p config`, one at a time, each after the gate check.

## Step 2 — `party.invites` in one statement [opus, core-implementer, effort medium]

(a) What is touched:
- `modules/party/src/store.rs`: a new `renew_and_invites(&self, player_id: &str, lease_secs: i64) ->
  Result<Vec<InviteRow>, sqlx::Error>` on the pool. It runs one statement:

  `WITH renewed AS (UPDATE party.members SET lease_until = clock_timestamp() + make_interval(secs => $2::double
  precision) WHERE player_id = $1::uuid RETURNING 1)`, followed by today's `invites_of` SELECT.

  `invites_of` is deleted if `invites` was its only caller (LSP); otherwise it is kept.
- `modules/party/src/service.rs:467` `invites`: one call replaces `renew` and `invites_of`.
- `renew` stays for `decline`.

(b) After Step 1 only so the two land as separate commits; it does not depend on Step 1.

(c) How: copy the CTE shape of `RENEW_VIEW_SQL` (`store.rs:103-110`). The invite read does not touch
`party.members`, so the pre-update snapshot does not matter here (invariant 4).

(d) Tests:
- Existing: `every_member_op_renews_the_lease_and_reads_never_stamp_or_push` (`modules/party/src/service_tests.rs:518`,
  "invites renews" at `:536`) stays green. Every other test in `service_tests.rs`, `race_tests.rs` and
  `sweep_tests.rs` that calls `invites` stays green.
- New: **`invites` with no pending invites still renews the caller's lease.** A party member with zero invites
  calls `invites`; assert that `lease_until` moved forward. This must fail if the CTE renew depends on the main
  query returning rows. If `:536` already runs with zero invites, assert it there instead.
- Run `cargo test -p party` after the gate check.

## Step 3 — Proof run [main session]

Run `target/release/loadgen run --players 8000 --generators 5 --duration-secs 300` over TCP, unprofiled, with the
profile at HEAD. Compare with `run/loadgen/20261204-084356`:
- client-side peak and steady state over the last 150 s;
- server CPU;
- the failed-call rate;
- top-level statements per client op (`pg-after.json`).

The expected statements per op are about `(1,321,384 − 2 × emits − invites calls) / ops`. The run reports emits
and invites calls measured, not estimated.

The results go into `docs/todo/performance.md` Notes. The note says that the statement count fell even if ops/s
did not move.

## Not in this plan

- Folding `party_of` into `party.leave` (owner, 2026-12-04: leave it).
- `decline` in one statement. Its deadlock risk against `accept` is unchecked.
- Batched deliveries in the asyncevents worker: a separate plan.
- The index behind the 5.5 ms poll SELECT, and the ~1.75% 503s at saturation. Both are still on the open decision
  list.
