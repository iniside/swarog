# Event-plane ops: xmin pinning and delivery staleness

Operational notes for the durable `asyncevents` plane (see `.agents/shared/gamebackend.md`
seam #3 and lifecycle rule #8) that don't belong in the terse top-level guidance.

## The idle-in-tx belt only covers this plane's OWN sessions

Each worker's delivery session (`core/asyncevents/src/worker.rs::connect`) sets
`idle_in_transaction_session_timeout` to 2x `ASYNCEVENTS_HANDLER_TIMEOUT` on
connect. This is a belt against a worker leaking its OWN open transaction — a
dropped future between statements would otherwise leave the session
idle-in-transaction, holding a row lock and pinning `xmin` indefinitely. The
handler-timeout arm's `pg_terminate_backend` only reaches a backend wedged
INSIDE a statement; the per-session `SET` is what bounds the "silently never
resumed" case.

**It does not, and cannot, cover a rogue idle-in-transaction session anywhere
ELSE in the cluster** — a stuck migration, a forgotten `psql` session, another
service's leaked transaction, an ad-hoc admin query left open in a `BEGIN`.
Any such session still pins `xmin` cluster-wide and can stall the plane's
safe-delete frontier and, transitively, delivery, even though every
`asyncevents` worker session is individually well-behaved.

## Mitigation

- Set a **global** `idle_in_transaction_session_timeout` in `postgresql.conf`
  (or `ALTER SYSTEM SET idle_in_transaction_session_timeout = '...'`) so no
  session anywhere in the cluster — plane-owned or not — can idle-in-tx
  indefinitely. This is a cluster-wide operator decision, not something the
  plane can enforce from inside its own connections.
- Alert on the existing `asyncevents_safe_frontier_age_seconds` gauge: a
  growing frontier age is the first externally visible symptom of an xmin
  pin, whether the cause is a plane worker or an unrelated session.
- `/readyz` independently flags DELIVERY STALENESS (no worker completed a
  healthy pass in 30s) as well as a dead worker task — see `gamebackend.md` lifecycle
  rule #8 — but that check is process-local and only catches this process's
  own workers stalling, not the upstream xmin pin causing the stall.

## Test isolation: `deliver_all()`'s tally is global, not per-test

`asyncevents::testing::TestTransport::deliver_all()` (`core/asyncevents/src/lib.rs`,
`pub mod testing`) drains every eligible delivery over the SAME shared
`asyncevents.events` log and `asyncevents.subscriptions` checkpoints every other
crate's tests use. `f5e30c8`/`4e093a7` made an unreachable Postgres fail the test
run instead of skipping it green, so for the first time every crate's DB tests
actually execute in the same `cargo test --workspace` pass — which immediately
turned two `modules/wallet` starter-grant tests red (fixed in `cddfc3b`). The
failures were revealed by the skip fix, not caused by it.

A raw `deliver_all()` tally can move in two directions once other crates' tests
are genuinely running alongside it:

- **Over-count**: a foreign crate's test appends to a topic this crate also
  subscribes to, and that foreign event gets drained and counted inside the
  window (observed: `modules/accounts` emitting `player.registered` while
  wallet's `AfterRegistration` subscription was draining).
- **Under-count**: eligibility is frontier-bounded — the worker's query gates
  current-generation rows on `producer_xid < pg_snapshot_xmin(pg_current_snapshot())`
  (`core/asyncevents/src/worker.rs:236`), so ANY concurrently open transaction
  anywhere in the cluster can defer a just-committed event past a single
  `deliver_all()` call. `deliver_all`'s own doc comment already warns
  round-trip tests to poll rather than call it once.

The fix, landed as `deliver_until_consumed` in `modules/wallet/src/tests.rs`:
drain in a loop until THIS test's own subscription checkpoint has passed THIS
test's own event rows (matched by a per-test key), bounded by a deadline that
is a hang guard, not a timing assertion.

**Known-latent, not yet fixed:** the `deliver_all()` call sites in the
`notifications` and `mail` tests are tracked in
[docs/todo/event-plane.md](../todo/event-plane.md). `core/asyncevents/src/tests.rs`
(:164, :174) is NOT at risk — it uses a unique per-test topic and subscription
id and already polls.

See also the broader (2026-07-14, pre-dates this class) survey of
timing-sensitive tests: `docs/research/2026-07-14-2058-timing-sensitive-tests-survey.md`
— that document is a dated historical snapshot and is not updated for this
class; this section is the living reference for it going forward.

## A retention sweep can block on a roster op's row lock

`groups`' retention sweep (`modules/groups/src/projection.rs`,
`groups.prune-on-scheduler.v1`) deletes stale `invited`/`requested` rows via
`SELECT … FOR UPDATE SKIP LOCKED` batches, unlike every roster-deciding op
(`join`/`invite`/`respond`/`decide`), which takes a per-group
`pg_advisory_xact_lock` before touching `groups.memberships`. The sweep takes no
such lock. `SKIP LOCKED` means the sweep never blocks waiting for a row a
concurrent `decide`/`respond` already holds — it just skips that row this pass
and picks it up next fire, so no deadlock is possible. The other direction is
real, though: a row the sweep DID lock (not skipped) blocks a concurrent
`decide`/`respond` targeting that same row until the sweep's transaction
commits, which can take up to `PRUNE_BUDGET` (5s) if the sweep is mid-batch.
The batch query's `WHERE state IN ('invited','requested')` also re-evaluates
against current state on every batch, so a row a concurrent `decide`/`respond`
already promoted to `member` before a given batch's `SELECT` simply no longer
matches — the sweep never deletes a row out from under an accept that landed
first.

`inventory`'s grants prune (`modules/inventory/src/projection.rs`,
`scheduler.fired{inventory-grants-prune}`) deletes `inventory.operator_grants` request
ids past `OPERATOR_GRANT_RETENTION_DAYS` in the same `FOR UPDATE SKIP LOCKED` batches
and takes no player or character lock. A resubmit of a request id the prune has locked
blocks in its `INSERT … ON CONFLICT DO NOTHING` claim until the prune's transaction
commits (about `SWEEP_BUDGET`, 5s, plus the last batch), then inserts and grants again,
the same outcome as a resubmit after the prune. The claim is the grant's first statement,
so the waiting grant holds no lock the prune could need, and the prune never waits on a
row, so no deadlock is possible.

`lore`'s events prune (`modules/lore/src/prune.rs`, `scheduler.fired{lore-events-prune}`)
deletes the `lore.events` rows older than 90 days, cut off by the database's `now()`, in the
same watermarked `FOR UPDATE SKIP LOCKED` batches of 256 inside the delivery transaction; a
fire that spends its 5 s budget keeps its batches and the next fire resumes. A redelivered or
concurrent fire repeats the same delete and finds nothing left to remove.

## A paused purge subscription: what an operator sees, and why `/readyz` stays green

The account-deletion purge (ten `player.deleted` purge consumers: nine with `player-purge` sweeps, plus `party`) can
strand a player half-deleted if one of those consumer subscriptions pauses. `/readyz`
deliberately does **not** flip on a paused subscription: it is a boot/restart gate
(`weles`'s supervisor kills a `NotReady` process past its health deadline), and a
paused subscription is durable state in `asyncevents.subscriptions` — the verdict
would be identical after every respawn, so the check would convert one stalled
subscription into a guaranteed kill-loop of a process that is otherwise serving HTTP
correctly, including killing the very worker `eventctl resume` needs alive to drain
the backlog.

The operator surface instead is:

- `asyncevents_subscription_paused_state{subscription}` and
  `asyncevents_subscriptions_paused` (`core/asyncevents/src/plane_metrics.rs`),
  scoped to the process's own subscription ids;
- `cargo run -p eventctl -- list`, which prints `paused_since` for a paused row;
- the control-plane portal's Events page (`core/admin/src/events_provider.rs`): a paused
  subscriptions tile and attention item, and per-subscription Pause, Resume and Retry now
  plus Resume and Skip on the previewed poison event;
- **Purges pending**, a conditional `DashboardAttention` item (not a KPI tile) that a
  purging module contributes from its own schema — `characters` (order 61), `wallet`
  (62), `inventory` (63), `friends` (64), `groups` (65), `storage` (66) and
  `notifications` (67) each contribute one — and shows only while its sweep is behind (rows with
  `swept_at IS NULL`, plus the oldest pending `created_at`). It reports outstanding sweep
  work, not a paused *subscription*, and there is no cross-schema admin view: a module
  contributes it as a `controlplane` contribution at `Point::DashboardAttention`
  answering `AttentionItems` (none at 0 pending), `core/*` contributes no purges item,
  and archcheck bans a foreign module reading another schema's tables.

## Changing a topic's history policy fails an old database at startup

A topic's history policy is fixed per `(topic, contract_version)` in
`asyncevents.history_contracts`. `asyncevents.ensure_history_contract`
(`core/asyncevents/src/store.rs`, in `V2_DDL_TEMPLATE`) inserts the row once and then raises
on any drift; it is the only copy of that rule. It runs when a typed subscription is reconciled
at boot (`store::ensure_history_contract`, called from `core/asyncevents/src/catalog.rs:43`)
and on every emit, inside `asyncevents.emit_event` on the producer's transaction
(`store::append`, called from `LogTransport::enqueue_tx` in
`core/asyncevents/src/transport.rs`). So after a policy change in the
code (for example `character.created` going from `MinRetention{7}` to `KeepForever`), a
database seeded under the old policy makes every process that subscribes to the topic fail
startup, and the producer fail its emit. The rollout is the usual one for a contract break:
drop and boot fresh. Events the old policy already let the retention sweep delete do not come
back, so a new `Genesis` consumer on such a database sees a partial history.

## Topic-filtered cursor queries must lead with `topic`

A query that reads `asyncevents.events` for one topic after a cursor must put
`topic` first in both the row comparison and the `ORDER BY`, as
`(topic, generation, producer_xid, tie_breaker) > ($1, $3, $4::xid8, $5)` and
`ORDER BY topic, generation, producer_xid, tie_breaker`. Prepared statements
switch to a generic plan after five executions; with the comparison on
`(generation, producer_xid, tie_breaker)` alone, the generic plan walks
`events_pkey` and filters `topic` row by row, a scan of the whole table per
poll of a topic with no new event. With `topic` leading, it is an index scan of
`events_scan` `(topic, generation, producer_xid, tie_breaker)` bounded by
`topic = $1`.

The worker's select (`NEXT_EVENT_SQL`, built from `next_eligible_event!`,
`core/asyncevents/src/worker.rs`), the pass probe (`DUE_SUBS_SQL`, same file; both
share `first_after_cursor!`) and the retention batch (`GC_BATCH_SQL`,
`core/asyncevents/src/retention.rs`, which adds a type-minimum floor for the
same purpose) follow this. `next_event_generic_plan_bounds_events_scan_by_topic`,
`due_subs_generic_plan_bounds_events_scan_by_topic` and
`gc_batch_generic_plan_bounds_events_scan_by_topic`
(`core/asyncevents/src/worker_tests.rs`) force the generic plan on seeded data
and assert it uses `events_scan` with the topic in the index condition.

## Related

- `cargo run -p eventctl -- list` — lag/retry/pause/resume/skip/retire per
  subscription; the portal's Events page covers pause, resume, retry and skip.
- `.agents/shared/gamebackend.md`, "The point of this codebase" seam #3 (durable event bus) and
  lifecycle rule #8 (readyz/idle-in-tx summary).
