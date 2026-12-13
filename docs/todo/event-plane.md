# Event plane

Last updated: 2026-12-13

## In progress

_None._

## Open

- [ ] **`stop_terminates_active_backend_and_rolls_back_effect_and_checkpoint` fails**
  `core/asyncevents/src/tests.rs:377` panics with "delivery backend survived stop", in the workspace run and when run
  alone (2026-12-11, local PostgreSQL 19). Not investigated; core/asyncevents was last changed 2026-12-04.
  Source: lore-portal-review workspace run (2026-12-11).
- [ ] **`deliver_all` retries a backed-off subscription in the same call**
  `TestTransport::deliver_all` (`core/asyncevents/src/lib.rs`) loops drain passes until nothing is delivered, and the
  1 s backoff is wall-clock, so a slow pass lets the same call retry a failed subscription again. Tests cannot pin
  an exact failure count: `a_faulting_handler_is_uncounted_and_backed_off` (`modules/notifications/src/tests.rs`)
  asserts `failures >= 1` plus `next_attempt_at` past a stamp. Fix: try each faulted subscription at most once per
  call, or a test hook that pushes `next_attempt_at` out. Source: review-notifications step 11c review, owner asked
  to record it (2026-12-08).
- [ ] **Due-subscription probe is expensive under load**
  Load run `run/loadgen/20261203-223441`: the db-round-trips step 6 probe (`unnest … CROSS JOIN LATERAL` over
  `asyncevents.events`) averaged 16.6 ms and 2775 blocks per call, 57.9 s of DB time in 3482 calls; its plan
  (`run/loadgen/20261203-223441/pg-plans.txt` #2) seq-scans `subscriptions` and walks `events_scan` once per subscription. The
  per-subscription event fetch also went from 0.92 ms / 130 blocks to 2.09 ms / 314 blocks per call; the plane
  spent about 131 s of DB time against about 42 s in `run/loadgen/20261203-184733`. Cause not diagnosed.
  Source: db-round-trips plan end, owner asked to record it (2026-12-03).
- [ ] **`drain_pass` has no due probe**
  `core/asyncevents/src/worker.rs:502` still visits every subscription; the test driver
  `TestTransport::deliver_all` goes through it (db-round-trips step 6 review, structural). Source: db-round-trips plan end, owner asked to record it (2026-12-03).
- [ ] **Version overflow: reconcile rejects, `version_i32` clamps**
  The catalog reconcile rejects a contract version above i32, while `SubEntry::version_i32`
  (`core/asyncevents/src/transport.rs:49`) clamps it. Pre-existing, not verified at HEAD
  (db-round-trips step 6 review). Source: db-round-trips plan end, owner asked to record it (2026-12-03).
- [ ] **Contract golden does not pin enumerated string values**
  `tools/topiccheck/src/golden.rs:444-446` (`flatten_shape`) keeps only `key:kind`, so a rename or
  removal of a `REASON_*` value (the friends and groups reason consts) passes every gate. Fix: one
  typed set per enumerated field (an enum with `as_str()` and an exhaustive `ALL`), from which
  topiccheck emits value lines, so a rename or removal shows as BREAKING.
  Source: proof-auditor review of admin-second-pass step 17a (2026-11-24).
- [ ] **Scheduled prune tests seed rows far from the retention edge**
  The audit, groups, mail and notifications prune tests seed stale rows well past retention
  (e.g. modules/notifications/src/tests.rs:1315 at DEFAULT_RETENTION_DAYS + 5, modules/audit/src/tests.rs:326),
  so a cutoff in the wrong unit (hours for days) or off by days still passes. The inventory grants
  prune test now seeds RETENTION±1 days and pins the constant (modules/inventory/src/tests.rs). Apply
  the same pattern to each sibling, and prove each with an hours-unit revert check.
  Source: proof-auditor review of the inventory grants prune, admin-second-pass step 14 (2026-11-24).
- [ ] **deliver_all call sites in notifications and mail tests**
  EVENT-PLANE-01. `modules/notifications/src/tests.rs` has 16 and
  `modules/mail/src/projection_tests.rs` has 13 `deliver_all()` call sites
  (Grep counts at HEAD); notifications is exposed to foreign emitters in both
  directions, mail to under-count only. The fix hoists `deliver_until_consumed`
  (today private to `modules/wallet/src/tests.rs:1240`) into
  `asyncevents::testing`, which changes a `core/*` public surface and needs
  `--bless-public-api` (docs/reference/event-plane-ops.md:69-80 @ fd797b3a, 2026-07-14).

### Known limits (admin-control-plane-redesign step 24)

- [ ] **Plane verb errors carry eventctl wording into the portal**
  `VerbError`'s `Display` (`core/asyncevents/src/admin.rs:180-206`) prefixes every text with
  "eventctl:", so the admin portal shows "eventctl: no such subscription …". Related: the skip
  path's NotFound says "no subscription" (a second text for one case), and `poison_event` mixes
  the "asyncevents:" and "eventctl:" prefixes. Fix: one neutral wording in the core and the
  CLI prefix added by eventctl itself (review of 8ac46dab).

### Known limits (sqlx-to-tokio-postgres-and-function-sweep step 0)

- [ ] **GC batch keeps the equality shape on skewed topics**
  `GC_BATCH_SQL` (`core/asyncevents/src/retention.rs:248-262`) still filters with `topic = $1 AND
  contract_version = $2` and orders by three columns. Only a uniform-spread plan test covers it
  (`gc_batch_generic_plan_bounds_events_scan_by_topic`), so on the skewed spread of
  `run/loadgen/20261206-110847` its generic plan may fall back to `events_pkey`. Fix: the same
  both-ends bound shape as `NEXT_EVENT_SQL`, plus a GC case in
  `skewed_generic_plans_stay_on_events_scan` (core/asyncevents/src/worker_tests.rs).
