# Parallel orchestrator sessions: Lore slots, one test lock, target sweep
Version: 1

Priority: next
Area: tracker

## Context

Owner, 2026-12-18, about SWG-127 and docs/research/2026-12-16-2055-lore-parallel-sessions-summary.md: "powinnismy sie
tym zajac". Then: several main sessions run in G:/Projects/swarog at once, each orchestrating its own plan with
subagents, "wiec te slot-1,2,3,4 i tak dalej to raczej per sesja orkiestratora". On disk use: "to nam zajebie nvme,
trzeba to jakos inaczej ogarnac", "czy da sie jakos wymusic zeby stare smieci nie zostawaly bo ten problem non stop
wraca", and on the shape below: "tak, mozemy tego sprobowac".

Outcome: several orchestrator sessions in G:/Projects/swarog each run their own plan's Lore steps at the same time.
Each session's steps run in a Lore slot (a separate working folder under G:/lore-work over the shared store
G:/lore-stores) with its own cargo `target/`; G:/Projects/swarog stays on Lore `main` and keeps the git copy; tests
and rollouts stay one at a time on the machine; every `target/` is swept of stale artifacts automatically. Closes
SWG-127.

Excluded: a shared cargo `target/` across slots (unsafe, see Facts), git worktrees, VFS/ProjFS/hardlinks, Weles (owner:
out of scope; its own `run/rollout.lock` copy is left as it is), the C# client, admindiff and admincheck, several
steps at once inside one session, a second local Postgres. No module, service, event or contract changes.

### Facts the plan rests on

Measured 2026-12-18 (scratch instances, test branches `swg-test-127`/`swg-test-127-base` pushed, then archived):
- An instance with its own store (like G:/Projects/swarog) gets, with `lore sync <branch>@LATEST`, a merge made and
  pushed from an instance on the shared store; its uncommitted edits to other files and its untracked files stay.
- When the incoming revision changes a file the instance has modified, `lore sync` exits 44 ("Local modifications
  prevent synchronization") and changes nothing.
- A clone over the shared store took 2.8 s (first) and 1.6 s (content in the store), 2843 files, 35 MiB, while another
  process synced; `lore repository instance delete --repository <dir>` deregisters and deletes an instance.
- `lore --repository <dir> stage <path>` resolves `<path>` against the process cwd, not `<dir>` ("Ignoring invalid
  path"); run in the instance's directory it stages. So the tracker runs Lore with the slot as the process cwd, not
  with `--repository`.
- A shared cargo target is unsafe: two copies of one workspace (same relative paths), one shared `target-dir`; copy A
  (edited, newer files) built first, then copy B (older files) ran A's code ("value 1" instead of "value 2"). Cargo
  names workspace units by their workspace-relative path and trusts mtimes, so a fresh clone's older files look
  fresh against another tree's artifacts.
- `target/debug/deps` of G:/Projects/swarog: 83 586 files, 161 GB; the newest copy of each artifact is 6.3 GB
  (workspace) + 1.1 GB (dependencies). Keeping units touched in the last 2 days plus the newest unit per crate name
  keeps 17.8 GB (1 day 12.5 GB, 7 days 46.5 GB). Profile already lean: `[profile.dev] debug = "line-tables-only"`,
  `incremental = false` (Cargo.toml:263-269). G: has 780 GB free.
- Cargo holds `target/<profile>/.cargo-lock` while it builds (exists at `target/debug/.cargo-lock`).

Code (read 2026-12-18):
- Every Lore call of the tracker goes through `LoreSteps` (`tools/tracker-cli/src/lore_steps.rs:8-27`) to
  `Runner::run/capture` (`lore.rs:23-34`) and `lore::command` (`lore.rs:50`), which sets no cwd. Git goes through
  `Git(Option<&Path>)` (`git.rs:15-31`), already able to take a directory; all callers pass `None` (`main.rs:296,304,307`).
- `LoreSteps` is built at `step_start.rs:206`, `step_submit.rs:389,583`, `step_finish.rs:256`, `mr.rs:542,905,944`,
  `step.rs:60`. Test runners: `test_support::Scripted` (`test_support.rs:143-177`), `lore_tests::Recording` (:22),
  `mr_tests::Scripted` (:568); they record the joined argv only.
- `step start` (`step_start.rs:193-340`) reads `lore --json status --scan` of the cwd, refuses a working copy on
  neither `main` nor the task branch (111) or with staged changes (110), saves a `Baseline {task, baseline, agent}`
  at `<config root>/steps/<profile>/<session>.json` (`config.rs:138`), claims, then `branch create` + `branch switch`.
  The session key is `TRACKER_SESSION_ID`, `CODEX_THREAD_ID` or `CLAUDE_CODE_SESSION_ID`; subagents inherit the
  orchestrator's `CLAUDE_CODE_SESSION_ID`.
- `step finish` (`step_finish.rs:240-430`): `mr::merge_view` (`mr.rs:893-940`: `branch switch <target>`, `branch merge
  start`, `push`) in the cwd instance, then `revision_info`, `on_merge` (`:150-193`, the working copy must be on the
  target at exactly the merge revision; skipped right after its own merge, `:330`), `revision_paths`, then `git add` /
  `git commit -- <paths>` in the cwd, which takes the files as they are on disk.
- Tracker file lock: `Lock::acquire(path, deadline)` (`auth.rs:31-34,239-288`) takes over a lock older than 30 s without
  checking its holder and gives up after 40 s: fit for token refresh, not for a lock held through a merge and a copy.
  `std::fs::File::lock` (rustc 1.99) is an OS lock a crash releases. `auth::Slot` exists (`lore.rs:10`, `auth.rs:62`):
  the new module is `slots`, its type `SlotLease`. The tracker depends on no workspace crate but `planmarkdown`
  (tools/tracker-cli/Cargo.toml, archcheck rule 24).
- Step files are never deleted (`step_finish.rs` removes none); the reader is `step_submit.rs:325`. Session file names
  come from `session.rs:25-35` (percent-encoded stem).
- `merge_view` (`mr.rs:917-931`) runs `branch switch`, `merge start`, `push` with no sync: a slot whose local `main` is
  behind gets the 132 push refusal, whose recovery the skill marks untested (`lore-merge-request/SKILL.md:85-90`).
- Review today uses one shared clone `G:/References/swarog-review` (+ `-base`) and tests in G:/Projects/swarog
  (`lore-merge-request/SKILL.md:130-149`); the rule "no git or Lore commits in this folder while a step is out" is
  `SKILL.md:179`.
- One-rollout rule today (`.agents/shared/gamebackend.md:205-215`, `AGENTS.md` Non-Negotiables,
  `safe-verification/SKILL.md:15-40`): no Cargo command at all while any cargo/rustc runs; a plain `cargo test` takes no
  lock. With several sessions that rule serialises every build on the machine.
- Over the 1000-line limit among files this plan changes: `mr.rs` 1001, `mr_tests.rs` 1294, `step_submit_tests.rs` 1046.
- Rollout lock: `processctl::rollout_lock_path(root) = <root>/run/rollout.lock` (`tools/processctl/src/lock.rs:19-21`),
  callers `verifyctl/src/runner.rs:47,62`, `devctl/src/supervisor.rs:167`, `splitproof/src/main.rs:730`;
  `workspace_root()` is the nearest ancestor of the cwd with `Cargo.toml` and `tools/processctl`
  (`verifyctl/src/runner.rs:331-340`), so each slot would get its own lock. A plain `cargo test` takes no lock.
  `WorkspaceLayout` (`processctl/src/layout.rs`) resolves `target/` from `CARGO_TARGET_DIR` or `<root>/target`;
  slots use the default, so nothing changes there.
- Hooks see `agent_id`/`agent_type` of a subagent (`view_guard.py:1029`, `context_budget_guard.py:306-337`), run from
  `$CLAUDE_PROJECT_DIR` (G:/Projects/swarog for every session and its subagents) and need no `.git`. `target_dir_guard.py`
  stays as it is: slots use their own default `target/`, no `CARGO_TARGET_DIR`.
- `.claude/settings.local.json` `autoMode` scopes the tracker and Lore flow to "In G:/Projects/swarog" (:24-32); no
  `additionalDirectories`.

### Overlap

No existing slot, pool or sweep: the tracker knows only the cwd working copy; processctl's lock is per workspace root;
nothing deletes from `target/`. `lore repository instance clone` (block cloning) needs ReFS (owner ruled it out);
git worktrees are banned and solve neither Lore branches nor disk. Extending the tracker (it already owns branch,
merge and copy) and processctl (it already owns the lock) beats a new wrapper.

### Decisions

- D1 (owner 2026-12-18): one slot per orchestrator session, reused for its next steps; a slot is free when no step is
  open in it; a session whose slot was taken takes another free one; new slots up to a limit, default 3.
- D2 (owner 2026-12-18): each slot its own `target/`; stale artifacts swept automatically (after `step finish` in the
  slot, at the end of every `verifyctl` run, daily from the Windows Task Scheduler); window 2 days.
- D3 (owner 2026-12-18): one rollout lock for the machine, at G:/Projects/swarog/run/rollout.lock.
- D4: slots switch on through `TRACKER_SLOT_ROOT`. This plan's own steps run without slots; slots switch on in Step 9;
  Step 10 removes the cwd mode (D7).
- D5: the slot of a step is known only from its lease (task + session); step files do not record it.
- D6: one machine-wide main-folder lock (`<config root>/slots/main.lock`, OS file lock) serialises every write to
  G:/Projects/swarog's Lore and git state: `step finish` holds it from before the merge to the end of the copy, and the
  main session's own Lore and git commits run under it through `tracker main run -- <command>`. (Owner 2026-12-18: "tak".)
- D7: after the trial the cwd mode is deleted: every step runs in a slot, `TRACKER_SLOT_*` become required for step
  commands. (Owner 2026-12-18: "tak".)
- D8: builds may run in parallel in different slots; tests that touch Postgres go one at a time mechanically: an ad-hoc
  test run is `verifyctl test -- <cargo test args>`, which compiles outside the lock and runs under the machine
  rollout lock; a hook denies a bare `cargo test`. (Owner 2026-12-18: "tak".)

## Steps

### Step 1 (SWG-212): split mr.rs, mr_tests.rs and step_submit_tests.rs [core-implementer, sonnet, medium]

(a) `tools/tracker-cli/src/mr.rs` (1001), `mr_tests.rs` (1294), `step_submit_tests.rs` (1046).
(b) Steps 2 and 4b change `mr.rs` and add tests next to these files; all three are over the limit.
(c) Pure moves, no behaviour change: the merge half of `mr.rs` (`merge` :784, `allowed` :827, `MergeStop`/`Merged`,
`merge_view` :893, `branch_id` :943, `repository_line`, `merge_message`, `Signature`) moves to a new `mr_merge.rs`,
re-exported from `mr` so callers (`step_finish.rs`, `main.rs`) keep their paths; `mr_tests.rs` splits along the same
line into `mr_merge_tests.rs` with the shared fakes (`Scripted` :568) in a `mr_fixtures.rs` test module;
`step_submit_tests.rs` splits by command phase into two files with shared helpers in a fixtures module. Every file
ends under 1000 lines. `cargo test -p tracker-cli` passes with the same test count.

### Step 2 (SWG-213): the tracker runs Lore in a given directory [core-implementer, opus, medium]

(a) `lore.rs` (`Runner`, `command`), `lore_steps.rs`, the eight `LoreSteps` construction sites listed in Facts and
the test-side literals (`step_finish_tests.rs:676,689`, `step_submit_tests.rs:1013,1040` before Step 1's split), the
test runners in `test_support.rs`, `lore_tests.rs`, `mr_fixtures.rs`.
(b) Steps 3b-4b run Lore in a slot while the process cwd stays G:/Projects/swarog.
(c) `Runner::run` and `Runner::capture` take `dir: Option<&Path>`; `lore::command` calls `current_dir(dir)` when it
is `Some`. `LoreSteps` gains `dir: Option<PathBuf>`, passed to the runner on every call; every construction site
passes `None` (no behaviour change in this step). `tracker lore -- ...` keeps `None`. Test runners record the
directory next to the argv (a `dirs()` accessor), existing assertions unchanged. New test: a `LoreSteps` with
`Some(dir)` hands that directory to the runner on `capture`, `run` and `info`.

### Step 3a (SWG-214): slot leases, the main-folder lock and the slot commands [core-implementer, opus, medium]

(a) New `tools/tracker-cli/src/slots.rs` (+ `slots_tests.rs`), `config.rs` (paths), `main.rs` (commands).
(b) Steps 3b-4b take, read and free leases and the lock.
(c) Configuration from the environment: `TRACKER_SLOT_ROOT` (G:/lore-work), `TRACKER_SLOT_STORE` (G:/lore-stores),
`TRACKER_SLOT_REMOTE` (lore://swarog.arcx.dev/swarog), `TRACKER_SLOT_LIMIT` (default 3, 1..=16); a missing store or
remote while the root is set is a usage error.
- `SlotLease {slot, path, session, task, profile, since, state}` in `<config root>/slots/slot-<n>.json`
  (`Store::slot_path`, `Store::slot_files`); `state` is `cloning` or `ready`. Every read-modify-write of leases
  runs under an OS lock on `<config root>/slots/.lock` (`std::fs::File::lock`, blocking, released on drop or crash);
  the lock is never held while Lore runs, except the main-folder lock below.
- `slots::leased(task) -> Option<SlotLease>`: the lease whose `task` equals the key (case-insensitive). This is the only
  way any command finds a step's slot (D5).
- `slots::pick(session, task)` (under the lease lock, no Lore): the lease of `task`; else a free lease (empty `task`)
  whose `session` is this session; else any free lease; else, below the limit, a new `slot-<n>` (lowest free n) in
  `state: cloning`; else exit `EXIT_NO_SLOT` = 115 state `no-free-slot` listing each slot's session and task. The
  chosen lease is written with `session`, `task`, `profile`, `since` before the lock is released.
- `slots::free(task)`: clears `task` and keeps `session` (affinity).
- `slots::main_lock()`: an OS lock on `<config root>/slots/main.lock` (blocking, prints "waiting for the main folder
  lock held by <pid> since <time>" once after 2 s; the holder writes its pid, command and time into the file).
- Commands: `tracker slot list` (slot, path, state, session, task, since; `--format json`); `tracker slot release <n>
  [--force]` (clears `task` when the slot's `lore --json status --scan` shows no change outside the `never` paths;
  `--force` clears it regardless, says the slot's branch and edits are left as they are); `tracker main run --
  <program> <args...>` runs one command with the process cwd under `main_lock` and returns its exit code (for the main
  session's `git commit`, `lore sync`, `lore commit`, `lore push`, D6).
- Tests (temp `TRACKER_CONFIG_DIR`): pick creates slot-1 then slot-2 for two sessions; the first session's next task
  reuses slot-1; a session whose slot is busy takes a free one; limit gives 115; `free` keeps the session; release
  refuses a dirty slot and `--force` clears it; `leased` finds the slot and finds none after `free`; two threads
  taking `.lock` and `main.lock` serialise (the second waits, never takes over); `main run` returns the child's code.

### Step 3b (SWG-215): step start in a slot [core-implementer, opus, medium]

(a) `step_start.rs`, `step.rs` (`EXIT_NO_SLOT`), `slots.rs`, `step_start_tests.rs` (new cases in a new
`step_start_slot_tests.rs` if the file would pass 1000 lines).
(b) Needs Steps 2 and 3a.
(c) When `TRACKER_SLOT_ROOT` is set, `step start` in this order:
1. Claim as today (114 stops here, before any lease is written). A claim or step file of another session on this task
   gives 114 with a hint naming the holder and `--take-over`. Only `step start SWG-<n> --take-over` (owner 2026-12-18)
   moves the claim, the step file and the lease's session to this session; without the flag nothing is adopted.
2. `slots::pick`. A lease in `cloning` whose folder lacks `.lore`: remove the folder: `lore repository instance delete
   --repository <dir>` with cwd `<root>` first, and when it fails delete the directory (no `instance list`: it exits 89
   from the root) and clone again: `lore clone <remote> <path>
   --branch main --use-shared-store --shared-store-path <store>` with cwd `<root>`; then `state: ready`.
3. A re-run of the same task is known by this session's step file for the task (written only after a successful
   sync), not by the lease: it skips the clean check and goes to 5 (a crashed implementer's work stays). A lease with
   the task but no step file (a failed first start) goes through 4.
4. A newly taken slot (cwd = slot): `lore --json status --scan` must show no change outside the `never` paths, else free
   the lease and exit 110 `slot-dirty` naming the slot and paths; then `branch switch main` when not on main, `sync
   main@LATEST`.
5. `branch create swg-<n>` when missing, `branch switch swg-<n>` when not on it; the baseline is the slot's scan.
   Adoption of another session's step file happens only with `--take-over` (replacing `on_main`). The cwd
   working copy is not scanned or switched.
Output: the human text gains `slot  <path>`; the JSON document and the start event's `detail` gain `slot`.
Tests: the order above (claim refused leaves no lease; clone argv and cwd root; a `cloning` lease with no `.lore` is
re-cloned and its delete argv runs, with the directory removed when the delete fails; dirty new slot gives 110 and
frees the lease; re-run on a dirty slot continues; a failed first start re-checks cleanness; another session's step
gives 114 without `--take-over` and is adopted with it; second session gets slot-2); unset `TRACKER_SLOT_ROOT` runs today's argv in the cwd (existing tests unchanged).

### Step 4a (SWG-216): submit, status and comments in the slot [core-implementer, opus, medium]

(a) `step_submit.rs`, `step.rs` (`StepBranches`, `compute`), the `mr::open`/`branch_ids` path, their tests.
(b) Needs Step 3b's lease.
(c) When `slots::leased(key)` names a slot, these commands' `LoreSteps` get its path; `mr::open`/`branch_ids` and
`branch_files` run there too; git log reads (`TaskLog`) stay in the cwd. No lease: today's cwd behaviour. Tests:
submit and status with a lease run every Lore command in the slot (recorded dirs) and git in the cwd; without a lease,
existing argv and cwd.

### Step 4b (SWG-217): finish in the slot under the main-folder lock [core-implementer, opus, medium]

(a) `step_finish.rs`, `mr_merge.rs` (`merge_view`), `slots.rs`, `step_finish_tests.rs` (new cases in a new
`step_finish_slot_tests.rs` if the file would pass 1000 lines).
(b) Needs Steps 3a and 4a.
(c) With a lease for the task:
1. When git already holds the copy (`task_commits` + `is_copy`), skip to 5.
2. Take `slots::main_lock()` and hold it to the end of 4 (D6: no other merge, sync or main-session commit in between, so
   merge order equals copy order and the main folder only moves forward).
3. Unless already merged: in the slot, `branch switch main`, `sync main@LATEST`, then `merge_view`'s `merge start` and
   `push` (`merge_view` gains the sync before `merge start`, also for the cwd mode).
4. In the cwd (must hold `.lore` and be the git toplevel, else 111 naming the cwd): `lore sync main@<merge number>`;
   exit 44 gives `EXIT_COPY_BLOCKED` (140) state `main-folder-dirty` ("the main folder has local edits to files the
   merge changes: commit or move them, then `tracker step finish <key>`; the merge is pushed"); then `on_merge`,
   `revision_paths`, the git copy as today. The main folder only moves forward (owner 2026-12-18): when it is already
   past the merge number (a re-run after 140 or a crash, after another finish or a main-session commit moved it on),
   sync `main@LATEST` instead and copy the merge's paths from there; the git copy may then carry later edits to the
   same files, never an older state.
5. `slots::free(key)`; when `TRACKER_SLOT_SWEEP` names a program, run it with `<slot>/target`; a failure or a missing
   program is a warning on stderr.
Without a lease: today's behaviour plus the sync in `merge_view`.
Tests: with a lease the merge runs in the slot and the sync/copy in the cwd, all inside one main-lock hold (a fake
lock records acquire/release around the recorded commands); a second finish blocks until the first releases; exit 44
gives 140 and no git command; the re-run after 140 copies without merging; a re-run after another merge moved the main folder past the merge
number syncs LATEST, never the older number; with a lease, the 132 (push refused) message and `next` name the slot; an existing copy skips the lock and frees
the lease; the sweep program gets the slot's target; `merge_view` syncs before `merge start`.

### Step 5 (SWG-218): one rollout lock for the machine and locked ad-hoc tests [core-implementer, sonnet, medium]

(a) `tools/processctl/src/lock.rs` (`rollout_lock_path`), `lock_tests.rs`; `tools/verifyctl` (new `test` subcommand);
new `.claude/hooks/cargo_test_guard.py` + `.claude/hooks/tests/test_cargo_test_guard.py`; `.claude/settings.json`.
(b) Independent of Steps 1-4b; needed before slots switch on (Step 9). D3, D8.
(c) `rollout_lock_path(root)` wraps `rollout_lock_path_from(root, Option<&OsStr>)`: `SWAROG_ROLLOUT_LOCK` when set,
non-empty and absolute, else `<root>/run/rollout.lock`. Callers unchanged; `verifyctl test` and the verifyctl runner start test processes without `SWAROG_ROLLOUT_LOCK`
(owner 2026-12-18), so a test never resolves the machine lock. `verifyctl test -- <args>`: runs
`cargo test --no-run <args>` without the lock, then waits for the rollout lock (`RolloutLock::acquire_exclusive` retried
every 5 s, printing the holder from the lock metadata once, giving up after 60 min), then runs `cargo test <args>`
under it and returns its exit code. The hook denies `cargo test` / `cargo nextest` in Bash and PowerShell (same
command parsing as `target_dir_guard.py`), reason pointing to `verifyctl test -- <args>`; override `force-cargo-test`
in the command. Tests: lock path unset/absolute/relative; `verifyctl test` argument split and the wait loop against a
held lock (fake clock); hook cases (plain, wrapped, chained, override, `cargo build` allowed, `verifyctl test` allowed).

### Step 6 (SWG-219): targetsweep [core-implementer, opus, medium]

(a) New `tools/targetsweep` (lib + bin), workspace member in Cargo.toml; `tools/verifyctl/src/runner.rs` (end of run);
`scripts/targetsweep-task.ps1`.
(b) Steps 4b and 9 call it.
(c) `targetsweep [--keep-days N] [--dry-run] [--slots <root>] <target-dir>...` (default 2 days; `--slots` adds every
`<root>/slot-*/target`). For each profile directory (`<t>/debug`, `<t>/release`, `<t>/<triple>/{debug,release}`)
with a `.fingerprint`:
- take `<profile>/.cargo-lock` with `std::fs::File::try_lock`; when held, skip the directory and say so. Before relying
  on it, prove in a test or a recorded manual check that a running `cargo build` makes `try_lock` fail (cargo's own
  lock code read and cited);
- a unit is `.fingerprint/<name>-<16 hex>`; its kind is the set of file-name prefixes inside it (`lib-`, `test-lib-`,
  `bin-`, `test-bin-`, `build-script-build-script-build`, `run-build-script-build-script-build`, …) together with the
  `profile` value of its `<kind>.json`, so a build and a check unit of one crate are different kinds; its time is the
  newest mtime inside it;
- keep a unit when its time is within the window or it is the newest unit of its (name, kind), plus every unit a kept
  unit depends on, transitively (owner 2026-12-18), read from cargo's fingerprint files (`<unit>/<kind>.json` `deps`
  entries `[pkg_hash, name, public, fp_hash]`, matched to the unit whose hash file holds `fp_hash`); delete the rest:
  first `.fingerprint/<unit>` (so a partial failure leaves a unit cargo rebuilds), then `build/<unit>` and the `deps/`
  files whose stem is `<name>-<hash>` or `lib<name>-<hash>` (`-` in the name also tried as `_`); uplifted files in
  `<profile>/` are never touched;
- print freed bytes per directory; exit 0 also when a directory was skipped.
verifyctl: after its stages, once the summary is printed and the rollout lease is released, call the library on
`WorkspaceLayout::target_dir`; an error is logged, never a failed run. Known limit: cargo releases `.cargo-lock` before it
runs test binaries, so a sweep in that gap can delete an old test exe with a newer twin; cargo then reports it missing.
`scripts/targetsweep-task.ps1` registers or updates the daily Task Scheduler task "swarog targetsweep" at 04:00:
`G:/Projects/swarog/target/debug/targetsweep.exe G:/Projects/swarog/target --slots G:/lore-work`.
Tests: a fixture target dir (old, recent and newest-of-kind units; two kinds under one name; `lib`-prefixed and
underscore-named deps files; a build-script dir) proves exactly the stale units go and the fingerprint goes first; an older unit that a kept unit depends on (two
versions of one crate; a build and a check unit) stays; a
held `.cargo-lock` skips the directory; `--dry-run` deletes nothing; an uplifted binary stays.

### Step 7 (SWG-220): guard against main-folder edits during a slot step [core-implementer, sonnet, medium]

(a) New `.claude/hooks/slot_edit_guard.py`, `.claude/hooks/tests/test_slot_edit_guard.py`, `.claude/settings.json`
(PreToolUse `Edit|Write|NotebookEdit`).
(b) In a slot, LSP and memory point agents at G:/Projects/swarog paths; an edit there lands in the wrong tree.
(c) Deny `Edit`, `Write`, `NotebookEdit` from a subagent (`agent_id` set) whose `agent_type` is `core-implementer`,
`test-author`, `docs-writer` or `mockup-implementer` when the path is inside `$CLAUDE_PROJECT_DIR` and a lease in
`<TRACKER_CONFIG_DIR or %APPDATA%/swarog-tracker>/slots/slot-*.json` has a non-empty `task` and `session` equal to the
payload's `session_id` (leases store the raw session key; a session keyed by `TRACKER_SESSION_ID` is not matched,
documented in the hook). The reason names the slot path and the same relative path there. Internal errors allow.
Tests: denied with a matching lease; allowed with no lease, a lease of another session, an empty task, for the main
session, for read-only agents and for a path inside the slot.

### Step 8 (SWG-221): rules, skills and reference docs [docs-writer, sonnet, medium]

(a) `.agents/skills/lore-merge-request/SKILL.md`: start prints the slot; the implementer builds and tests in the slot
(`cd <slot> &&` on every shell command); the reviewer reads, builds and tests in the slot (it sits at the source head
while the implementer waits) and diffs with `lore branch diff main` there, replacing the shared
`G:/References/swarog-review` clones for slot steps; rule :179 replaced by D6 (`tracker main run`); drop "never build in
a clone" for slots. `.agents/skills/implementation-dispatch/SKILL.md`: brief line with the slot path from `step start`
(also for the reviewer). `.agents/shared/gamebackend.md` **One test rollout at a time**, `AGENTS.md` Non-Negotiables and
`.agents/skills/safe-verification/SKILL.md`: builds may run in parallel in different slots; tests that touch Postgres
only through `verifyctl`, `verifyctl test`, `devctl` and `splitproof` under the machine lock; the cargo/rustc
process check is no longer the gate. `.agents/shared/core-rules.md`: the main folder stays on `main`; slots are not
worktrees. `.agents/skills/lore-commit/SKILL.md`: `tracker main run -- lore sync main@LATEST`, then stage, commit and
push through `tracker main run --`; exit 44 handling. `.agents/skills/code-navigation/SKILL.md`: LSP answers come
from the main folder; read and edit slot paths. `docs/reference/tracker-cli.md` (slot env, `slot list/release`,
`main run`, exit 115, the finish phases, 140 `main-folder-dirty`), `docs/reference/testing.md` (machine lock,
`verifyctl test`, targetsweep), the research summary's "Where this leaves us" with the measured facts above.
(b) After Steps 2-7 land, so the prose matches the code.
(c) Prose only, against the landed code; names every env variable and its value on this machine.

### Step 9 (SWG-222): switch on and try it [main, opus, medium]

(a) `.claude/settings.local.json`: `env` `TRACKER_SLOT_ROOT=G:/lore-work`, `TRACKER_SLOT_STORE=G:/lore-stores`,
`TRACKER_SLOT_REMOTE=lore://swarog.arcx.dev/swarog`, `TRACKER_SLOT_LIMIT=3`,
`SWAROG_ROLLOUT_LOCK=G:/Projects/swarog/run/rollout.lock` (also set for the Windows user with `setx`, owner
2026-12-18, so a tool started outside a Claude session uses the machine lock),
`TRACKER_SLOT_SWEEP=G:/Projects/swarog/target/debug/targetsweep.exe`; `permissions.additionalDirectories`
`["G:/lore-work"]`; `autoMode` lines extended to "G:/Projects/swarog and its slots under G:/lore-work" and to
`tracker main run`, `verifyctl test`. Build `tracker`, `verifyctl` and `targetsweep`; run `targetsweep` once on
G:/Projects/swarog/target (expect about 140 GB freed); register the daily task with `scripts/targetsweep-task.ps1`.
(b) The plan's own steps ran without slots (D4).
(c) Trial with the owner: two orchestrator sessions each run one small Lore step (start, edit, `verifyctl test -- -p
<crate>`, submit, review in the slot, finish) at the same time; check `tracker slot list`, both git copies on master in
merge order, G:/Projects/swarog on `main@LATEST`, a second `verifyctl test` waiting while one runs, `step status` of a
finished step from the main session. Remove the empty registration of the 2026-12-16 test store if Lore offers a way.

### Step 10 (SWG-223): remove the cwd mode [core-implementer, sonnet, medium]

(a) `step_start.rs`, `step_submit.rs`, `step.rs`, `step_finish.rs`, `mr_merge.rs` and their tests; `docs/reference/
tracker-cli.md`; `lore-merge-request/SKILL.md`.
(b) After the trial (D7); no in-flight cwd-mode step may remain (`tracker slot list` and open step tasks checked first).
(c) Step commands require `TRACKER_SLOT_*` (usage error naming the variables when missing) and always run in the
leased slot; the cwd branch checks (110/111 on the main folder) and their tests go; `mr merge` without a step keeps
running in the cwd. Closes SWG-127.
