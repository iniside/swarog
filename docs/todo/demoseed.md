# Demoseed

Last updated: 2026-12-14

## In progress

_None._

## Open

- [ ] **Scenario test does not know the review ops**
  `tools/demoseed/src/scenarios_tests.rs:148` fails: the seed can skip eleven `review.*` ops
  (`review.create`, `review.list`, …) the expected list lacks (workspace run and verifyctl, 2026-12-03).
  Source: db-round-trips plan end, owner asked to record it (2026-12-03).
  Still failing on 2026-12-11 with more ops: the list now also lacks 19 `lorehub.*` ops (`lorehub.create`, `lorehub.locks`,
  `lorehub.users`, …), `notifications.markAllRead` and `review.openCounts`/`review.ready` (workspace run).
  The catalog refresh of 2026-12-13 (tracker-f1-5-dogfood-prep step 4) adds 33 `tracker.*` and 6 agent
  ops to the gap. The real demoseed run is red too, not only the scenario test: `Report::render`
  (`tools/demoseed/src/report.rs:232`) marks every uncovered op failed, and `main.rs:25` renders
  against the whole catalog.
  Proposed fix: a reviewed `NOT_DRIVEN` list of `(op, reason)` in `tools/demoseed/src/ops.rs`, one op
  per entry and no prefix exclusion, which `Report::coverage` (`report.rs:179`) skips; plus a test that
  every entry is in the catalog and is not an op demoseed calls.
- [ ] **Monolith logs empty under `devctl up`**
  DEMOSEED-03. `run/devctl/monolith.out.log` / `.err.log` stayed 0 bytes during a full demoseed run
  although the server answered every call; check whether logging is off (`RUST_LOG`) or routed
  elsewhere before any future profiling.
  Source: owner live acceptance (2026-11-01).

### Known limits (demoseed-client-simulator step 5)

- [ ] **Accept-entry cleanup after a demoseeded crawl**
  The former admin-redesign Step 24b4: on a demoseeded monolith, run `admindiff crawl` + `diff`
  and delete only the `data difference` entries in `tools/admindiff/accept/*.txt` the crawl no
  longer produces; rows that vary per run (throwaway guests' deletion receipts, audit rows,
  tombstones) go to the owner, never into the accept files. The commit gets a `proof-auditor`.
  Deferred by the owner 2026-11-22 (the live run's goal was seeding).
- [ ] **Split fleet is not seeded by demoseed**
  The mockup-implementation skill's split crawl seeds only with `eventctl seed-mockup`, so a
  `FirstRow` follower on an empty split table fails the crawl, and once the accept entries above
  are cleaned the split diff shows them as `NEW`. Nothing in demoseed is monolith-specific
  (`--base-url http://127.0.0.1:8082`). Deferred by the owner 2026-11-22.
