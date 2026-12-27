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
  time**, the `safe-verification` skill
  (`.agents/skills/safe-verification/SKILL.md`) and the machine lock below.

Load testing the monolith on all client fronts (`loadgen run`) is not a test
stage: see `docs/reference/loadtest.md`.

## Machine rollout lock and ad-hoc tests

- **Lock.** `processctl::rollout_lock_path(root)` is `SWAROG_ROLLOUT_LOCK` when it is set, non-empty and absolute, else
  `<root>/run/rollout.lock`, where `root` is the nearest ancestor of the cwd holding `Cargo.toml` and `tools/processctl`:
  without the variable every slot has its own lock. Plan step 9 of `parallel-session-slots` sets it to
  `G:/Projects/swarog/run/rollout.lock` in `.claude/settings.local.json` and as a Windows user variable, so a tool started
  outside a Claude session uses the same lock. `verifyctl`, `devctl up` and `splitproof` take it and fail when it is held.
- **`verifyctl test -- <cargo test args>`** is the ad-hoc test run (from a build: `cargo run -p verifyctl -- test -- <args>`).
  It runs `cargo test --no-run <args>` without the lock, so builds of parallel slots overlap, then tries the lock every 5 s,
  printing its holder once, for up to 60 min, and runs `cargo test <args>` under it. Ctrl-C exits 130. Both cargo runs are
  owned child processes and never see `SWAROG_ROLLOUT_LOCK`, so a test that resolves a lock path for its own temp root gets that
  root's lock. On Windows it renames its own running exe aside for the run, so a test of verifyctl's package can relink it.
- **Hook.** `.claude/hooks/cargo_test_guard.py` denies `cargo test` and `cargo nextest` in Bash and PowerShell, through
  `cargo t`, cargo's global options and nested shells; `cargo test --no-run` is allowed and the word `force-cargo-test`
  in the command overrides it (only on the owner's say). It does not look inside `tracker main run -- ...`: a
  `cargo test` run that way is not denied.
- **targetsweep.** `targetsweep [--keep-days N] [--dry-run] [--slots <root>] <target-dir>...` (`tools/targetsweep`) deletes
  stale cargo units per profile directory. It keeps units touched within `--keep-days` (default 2), the newest unit of each
  (name, kind, profile), every unit a kept one depends on (read from the fingerprint json) and units it cannot read, and skips a
  profile directory whose `.cargo-lock` a running cargo holds; it never touches the uplifted files in the profile directory.
  `--slots <root>` adds every `<root>/slot-*/target`. `verifyctl` sweeps its target after the summary and after releasing the
  lease, and `step finish` runs `TRACKER_SLOT_SWEEP` on the freed slot's `target`. `scripts/targetsweep-task.ps1` registers the
  daily 04:00 Task Scheduler task "swarog targetsweep" (`targetsweep.exe G:/Projects/swarog/target --slots G:/lore-work`).
  Known limit: cargo releases `.cargo-lock` before it runs the test binaries, so a sweep in that gap can delete an old test
  exe that has a newer twin; cargo then reports it missing. The first dry run on `G:/Projects/swarog/target`
  reported 132 GB that would be freed.

## Dev prerequisites

- `node` on `PATH` for `cargo run -p admindiff -- mock|diff`, which render the UILayout
  mockup through it; a missing `node` is an error, not a skip.
- `node` 24 or newer and `npm` for a change in `portal/viewer` (below). Building and testing the portal needs neither.

## The portal's model viewer (`portal/viewer`)

TypeScript sources with their own pinned packages; the portal ships the built file, so both are committed.

- `cd portal/viewer && npm ci` once, then `npm test` (Node's own runner over `tests/*.test.ts`; no database, no machine
  lock). `verifyctl` does not run these tests: run them on every change there.
- `npm run test:browser` opens the built viewer (run `npm run build` first) in headless Chrome on a page with the policy
  read from `portal/src/main.rs`, and looks at the pictures, the requests and the page's texts. It draws without a graphics
  card, needs Chrome (`CHROME` overrides its path) and takes about a minute. `VIEWER_PICTURES=<folder>` keeps the pictures.
  `verifyctl` does not run it either: run it on every change in `portal/viewer`.
- `npm run build` type-checks and writes `built/viewer.js` and three.js's licence beside it. Commit both with the sources.
  `portal/src/viewer_tests.rs` fails with this command when the built file is not the build of the sources, the lock file
  and the build settings; it compares hashes, with CRLF read as LF, and needs no Node.
- `npm run samples -- [--full] <folder or file>...` checks real `.glb` files, read only: their headers, with `--full` the
  whole files, which three.js then loads with the JSON of the file and with the one the check wrote and must show the same. Models are not copied into the repository; the tests make their own.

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
  `TRACKER_CLI_BIN=target/debug/tracker.exe cargo run -p verifyctl -- test -- -p server --test tracker_cli -- --ignored`
  (`target/debug/tracker` off Windows). It is one rollout: the machine lock runs it alone.
- `modules/lorehub/src/tests/live_lore.rs` (archiving a branch and asking what a merge touches, on a real loreserver) and `live_merges.rs` beside it (a merge and an update built and pushed with a person's token, no token in a debug log) and `live_changes.rs` (a branch created and changed, and `lorehub.commitChange`), `live_suggestions.rs` (a line followed and replaced, once) and `live_uploads.rs` (files stored over gRPC as an uploader does, each with the address and bytes of the CLI's own) are `#[ignore]`d, so `verifyctl` never
  runs them: `bash scripts/lore-live-test/loreserver.sh` starts a stock loreserver v0.16.0 in docker on throwaway data, runs it
  and removes the container (needs docker, node and the `lore` CLI). Run it when the Lore version changes: it pins
  the refusal messages `modules/lorehub/src/archive.rs` reads and the diffs `touched.rs` beside it reads. `loreserver.sh portal` runs the portal's test instead
  (`portal/src/lore/transfer_tests.rs`): a file of 1.2 GB downloaded and compared, with a pause of a minute in it.
  `loreserver.sh portal-merges` runs the merge base test of `portal/src/lore/history_tests.rs`: targets merged into a source once and twice.
  `loreserver.sh loreclient` runs `core/loreclient/src/live_tests.rs`, `live_squash_tests.rs`, `live_update_tests.rs`, `live_change_tests.rs`, `live_stored_tests.rs`, `live_branch_tests.rs`, `live_line_tests.rs` and `live_replay_tests.rs`: merges, squashes, updates of a branch, changed files, new branches, one replaced line, reverts and cherry-picks made in memory and pushed, compared with the
  `lore` CLI's own. `loreserver.sh loreclient-measure` prints the memory and threads of 240 merges in a release build.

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
  once per test; module DDL is create-only plus additive `Ddl::migration`s and takes its own advisory lock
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
