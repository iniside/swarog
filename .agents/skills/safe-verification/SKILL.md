---
name: safe-verification
description: Run tests/verification on this machine WITHOUT tripping the one-test-rollout-at-a-time constraint (shared local Postgres, events-plane advisory locks). Use BEFORE any test run, devctl fleet, verifyctl rollout, or dispatching a subagent that will run tests — and whenever a test run hangs, fails with "tuple concurrently updated", or seems stuck on migration. Also selects the minimal verification stage for the change instead of defaulting to full verify.
---

# Safe Verification

Every rollout-bearing run here (`verifyctl`, `verifyctl test`, `devctl up`, `splitproof`)
shares ONE local Postgres. Concurrent runs contend on the events plane's migrate advisory
lock and concurrent DDL — which looks like a hang or fails with
`tuple concurrently updated`. The machine rollout lock serialises them. This protocol is mandatory (`.agents/shared/gamebackend.md` → "One test
rollout at a time"; rollout tooling runs on Windows, Linux and macOS, per-OS
commands in `docs/reference/platform-notes.md`), and it exists because the failure mode looks like *your*
change is broken when it isn't.

## Step 1 — Pre-flight: is a rollout or a fleet running?

The machine rollout lock is the gate, not a cargo/rustc process: builds (`cargo build`,
`check`, `clippy`, `test --no-run`) take no lock and may run at any time, also in
several slots at once. Tests and fleets take it:

- Ad-hoc tests: `verifyctl test -- <cargo test args>` (in a slot:
  `cd <slot> && cargo run -p verifyctl -- test -- <args>`). It compiles without the lock,
  then waits for it (every 5 s, up to 60 min, printing the holder once) and runs the tests
  under it; Ctrl-C exits 130. `.claude/hooks/cargo_test_guard.py` denies a bare
  `cargo test` / `cargo nextest`; `cargo test --no-run` stays allowed, and
  `force-cargo-test` in the command overrides the hook, only on the owner's say.
- `verifyctl`, `devctl up` and `splitproof` do not wait: they fail when the lock is held.

To inspect or stop an already-running foreground `devctl` fleet, use the already-built direct
binary: `target/debug/devctl.exe status` / `down` on Windows or
`target/debug/devctl status` / `down` on Unix (under the configured
`CARGO_TARGET_DIR` when it differs). Wait for or stop the owning rollout; if you started
it in the background, monitor it. Before launching a fleet or a `verifyctl` run,
`cargo run -p devctl -- status` must report no active fleet. Then launch exactly one selected
rollout. Never start a second run "to check something quickly" — that is the classic cause.

`devctl up` keeps its parent Cargo alive for the life of the foreground fleet, so
no other Cargo command may start in that checkout while it runs. `devctl status` says "starting
(N/N healthy)" while booting, even at N/N: wait for "running", never for
"healthy" (a loop keyed on "healthy" once fired mid-boot and a following
`devctl down` aborted a split start). Never launch a rollout in the background
and then start a second one: it fails on the held lock.

A fleet found up during pre-flight may be the owner's, started from another
terminal: report it and ask whose it is before stopping or waiting on it
(an orchestrator once stopped the owner's fleet after waiting ~55 min on it).

If status says no active fleet but `*-svc` or `server` processes remain, treat
them as leftovers and identify ownership before stopping anything; never kill
unrelated processes by name.

One `target/` per checkout or slot: never set `CARGO_TARGET_DIR` or pass `--target-dir` to
dodge a running build. Each private directory is a full workspace rebuild that
nobody deletes (they once filled 250+ GB); wait for the running build instead.
`.claude/hooks/target_dir_guard.py` denies it. The one sanctioned exception is
verifyctl's own fixed `target/verifyctl-self`, which it reuses on every run.

## Step 2 — Check for leftovers from a dead/hung run

A killed run can orphan test binaries holding advisory locks or
idle-in-transaction sessions. Check Postgres:

```bash
PGPASSWORD=gamebackend "/c/Program Files/PostgreSQL/19/bin/psql.exe" -U gamebackend -h localhost -d gamebackend -c \
 "SELECT pid, state, application_name, left(query,80) AS query, now()-xact_start AS xact_age
  FROM pg_stat_activity
  WHERE datname='gamebackend' AND pid <> pg_backend_pid()
  ORDER BY xact_start NULLS LAST;"
```

Suspects: `idle in transaction` sessions with old `xact_age`, or sessions
sitting on `asyncevents` statements. Kill the orphaned OS process first
(stray test binaries under `target\debug\deps\`), then if a session persists:
`SELECT pg_terminate_backend(<pid>);`. Only then retry.

## Step 3 — Pick the MINIMAL stage for the change

Don't reflexively run full verify after every edit. Match stage to blast
radius (cheapest that actually exercises the change):

| Change | Minimal check |
|---|---|
| Single-crate logic edit | `verifyctl test -- -p <crate>` (+ `cargo clippy -p <crate> --all-targets -- -D warnings`) |
| Touches a contract crate (`api/*`) | build workspace + tests of producer AND consumers; expect the `public-api` stage to need a bless if intentional |
| Adds, removes or renames an op in `api/*` | also `verifyctl test -- -p apikeysctl` (from a build: `cargo run -q -p verifyctl -- test -- -p apikeysctl`): it checks the portal and agent role policies and the tracker CLI routes against every op (owner, 2026-12-17: home-activity-and-pins left it red unnoticed) |
| New/changed event or subscription | `cargo run -p topiccheck` + the consumer's tests |
| New require/capability wiring | `cargo run -p requirecheck` + `cargo run -p archcheck` (both cheap, no test DB contention) |
| Cross-process behavior, new module, gateway/edge change | Targeted/static checks now; reserve the live split-proof for the single terminal `verifyctl` manifest in Step 4 |
| Anything in core/ | `verifyctl test -- --workspace` |

archcheck / topiccheck / requirecheck are static (seconds); they compile first, like any build.

## Step 4 — Full net LAST, once, at the end

When the rollout is done, run exactly one selected `verifyctl` manifest; it is
the local safety net and includes the blocking split-proof. Use
`cargo run -p verifyctl -- --fast` for blocking tiers only,
`cargo run -p verifyctl -- --all --strict` when the advisory tiers must also
block, or `cargo run -p verifyctl -- --stage <name>...` (repeatable, runs in
manifest order, mutually exclusive with `--fast`/`--all`/`--slow`, e.g.
`--stage split-proof` after a workspace test run or `--stage public-api --strict`)
when only specific stage(s) are needed. Never rehearse with `--fast` before a
broader terminal manifest. Re-run pre-flight (Step 1) before launching it.

All rollout tools take the machine rollout lock (`SWAROG_ROLLOUT_LOCK`, else `<workspace root>/run/rollout.lock`); `verifyctl` hands its
split-proof child a one-shot inherited lease, and a competing or malformed
borrower fails closed. The blocking split-proof stage (`tools/splitproof`) boots
the real split fleet (typed env from `tools/processctl/src/fleet.rs`), asserts
named scenarios through gateway-svc and the DB, then re-runs the monolith for
parity; it needs a reachable Postgres at `DATABASE_URL`, and its fleet-drift
preflight fails if the processctl fleet differs from `cmd/*-svc` on disk. A new
module needs its fleet entry and a named assertion; a monolith-only feature is
never shipped.

## Subagents

A subagent runs tests only as `verifyctl test -- <args>` (or the Step 4 manifest); the lock
serialises it against every other session, and its prompt names this skill. Builds and
static checks (archcheck/topiccheck) need no scheduling.

## When a run hangs

Do not immediately kill and retry — that creates the Step-2 leftovers. First
check `pg_stat_activity` (Step 2 query): if the run is *waiting on the migrate
advisory lock*, something else holds it — find and resolve the holder. Kill the
run only after identifying what it's stuck on.
