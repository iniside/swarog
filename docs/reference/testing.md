# Testing — placement and fixture-isolation conventions

This file owns only where tests live and how they stay isolated on the shared
database. Everything else has an owner:

- Test database (strict `testdb` gate, local Postgres, no Docker/testcontainers):
  `.agents/shared/gamebackend.md` **Database**.
- Stage map and how to run the gates: `.agents/shared/gamebackend.md` **Commands**
  (entry commands) and the `tools/verifyctl/src/stages` sources (stage list).
  verifyctl's `split-proof` stage alone does not build: it runs the debug `splitproof` binary with
  `SPLITPROOF_SKIP_BUILD=1`, so the fleet is the `*-svc` binaries of the last build. Against fresh
  code run `cargo run -p verifyctl -- --stage build --stage split-proof`.
- One rollout at a time: `.agents/shared/gamebackend.md` **One test rollout at a
  time** and the `safe-verification` skill
  (`.agents/skills/safe-verification/SKILL.md`).

Load testing the monolith on all client fronts (`loadgen run`) is not a test
stage: see `docs/reference/loadtest.md`.

## Dev prerequisites

- `node` on `PATH` for `cargo run -p admindiff -- mock|diff`, which render the UILayout
  mockup through it; a missing `node` is an error, not a skip.

## Placement

- Unit and live-Postgres tests live in sibling files, never inline in impl files
  (`.agents/shared/gamebackend.md`, persistence rule). The impl file wires them with
  `#[cfg(test)] #[path = "x_tests.rs"] mod x_tests;` (e.g.
  `core/asyncevents/src/retention.rs`), or `#[cfg(test)] mod tests;` for the
  crate-wide `src/tests.rs`.
- Tests that need a `cmd` crate's real wiring — its binary, its module set, or the
  glue crates only a composition root may depend on — live in `cmd/<name>/tests/`;
  `cmd/server/tests/tls_front.rs` and `cmd/server/tests/tracker_cli.rs` spawn the real binary.
- `cmd/server/tests/tracker_cli.rs` (the tracker CLI end to end, dev seeds on) is `#[ignore]`d and
  needs a prebuilt CLI, since `server` may not depend on it: `cargo build -p tracker-cli`, then
  `TRACKER_CLI_BIN=target/debug/tracker.exe cargo test -p server --test tracker_cli -- --ignored`
  (`target/debug/tracker` off Windows). It is one rollout: run it alone.

## Fixture isolation on the shared database

- Tests run in parallel against one Postgres. Each test creates its own rows or
  topics under a unique name (`unique_topic` in `core/asyncevents/src/tests.rs`,
  `unique` in `retention_tests.rs`) and asserts only on those, never on global
  counts.
- When a test needs something global, serialize it with a named guard instead of
  relying on timing. These live in `core/asyncevents/src/` and their doc comments are
  the contract:
  - `GLOBAL_SWEEP` (`retention_tests.rs`): tests that sweep database-wide take
    `.write()`, tests that depend on their fixtures surviving take `.read()`.
  - `WRITER_LOCK_CHOREOGRAPHY` (`store_tests.rs`): taken by any test that holds an
    uncommitted write across an await on another connection or takes a conflicting
    lock on `asyncevents.events`. Lock order: `GLOBAL_SWEEP` first.
  - `PLANE_META_MIGRATE_GUARD` (`store_tests.rs`): tests that migrate take `.read()`;
    tests that hold a conflicting lock on the plane metadata take `.write()`.
- A test builds its schema through the module's own `migrate` (`Context::with_db`),
  once per test; module DDL is create-only and takes its own advisory lock
  (`lifecycle::Ddl`), so there is no "migrate once" cache. Where a crate has a migrate
  guard, its test migrate helper takes `.read()` around the migrate (asyncevents
  `PLANE_META_MIGRATE_GUARD`; accounts `GHOST_USER`).
- Tests in one crate that plant or sweep `purged_users` rows share one crate-level
  `DB_LOCK`: the sweep is a whole-table `FOR UPDATE SKIP LOCKED` batch, so it skips rows
  a sibling's open sweep holds (`modules/friends/src/tests.rs`,
  `modules/characters/src/tests/purge.rs`).
- A module race test parks a writer after its guard at a point inside the module
  wherever one exists, for example a uniqueness conflict on an uncommitted row held by
  a gate transaction, detected by the gate's transaction id. Only when the module has
  no such point may the test hold `asyncevents::store::WRITER_LOCK_KEY` exclusively,
  to park the writer at its event append. That hold stalls every event append in the
  database, so it is taken only under the crate's `DB_LOCK` and held only until the
  competing transaction is parked behind the racer, then released (precedent: Race 1 in `modules/characters/src/tests/purge.rs`).
- Never let an assertion race a real clock. To pass a backoff, TTL or interval
  window, set the persisted state (`next_attempt_at = now()+'1h'`,
  `expires_at = now()-'1m'`) instead of sleeping toward it. Deplete a rate
  limiter by concurrent fan-out with wide margin, not call speed (the edge client
  limiter treats rps 0.0 as disabled). Prove in-process latency with
  `#[tokio::test(start_paused = true)]` and `tokio::time::Instant`. Delete or
  convert upper-bound latency asserts to hang-guards.
- Tests prove correctness, not speed. Wait on an explicit signal (for example
  `Notify`) wrapped in a `tokio::time::timeout` with generous headroom, a hang-guard
  and not a latency bound (`core/asyncevents/src/tests.rs`,
  `stop_terminates_active_backend_…`); never use a sleep as proof.
