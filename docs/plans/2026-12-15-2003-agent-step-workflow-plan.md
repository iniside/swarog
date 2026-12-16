# Agent step workflow: step and review commands, scope check, step log
Version: 6

Priority: next
Area: tracker

## Context

Owner, 2026-12-15: the goal is LoreHub, "odpowiednik github dla lore", and the LoreHub + CLI agent workflow is the
main test of it ("bo to jest glowny test"). On the step ceremony: "im mniej ceremoni tym mniejsza szansa, ze agent
sie pomyli". Git stays the backup ("nie pozwole ci commitowac tylko do lore. backup"). Decisions are recorded in
`docs/design/2026-12-15-1902-agent-step-workflow-and-structured-plans-summary.md` (decisions 1-4, 9; this is
plan A of decision 9).

Outcome: an implementer runs a plan step with three commands, `tracker step start`, `step submit`, `step finish`,
and asks `step status` what comes next; a reviewer gives a verdict with `tracker review start` and
`review pass|reject`. Every refusal has its own exit code and, with `--json`, a `state` and a `next` command.
`submit` checks the changed files against the task's area paths in the project's scope mode (off, warn, enforce).
Every `step` command is logged on the task on the server and the log shows on the item page.

Excluded (owner): plan B (structured plans, decision 5, 10), the direction of main-session commits and a Lore -> git
mirror, a git backup off the Hetzner host, MCP tools, a stored step phase (decision 4: progress is the task state
plus its merge request state). Also out: admindiff/admincheck, the C# client.

### What exists (research 2026-12-15)

- **CLI** (`tools/tracker-cli`, binary `tracker`, hand-rolled args, no clap): commands are one `match` in
  `main.rs:174-233`; `Fail { Usage, Failed, Duplicates }` (`main.rs:33-44`) becomes an exit code only in
  `report()` (`main.rs:~285`); codes 1, 2, 3 are taken (`main.rs:27-30`), and `tracker lore` passes Lore's own code
  through (`lore.rs:82-104`). `Duplicates` is the precedent for a typed failure carrying its own JSON. Flag
  allowlists `args.rs:7-17`; usage text and `help` come from the `USAGE` const in `main.rs`.
- **Pieces to reuse in process:** `claims::claim`/`current`/`change` (`claims.rs:29-245`); `lore::sign` builds the
  `Task/Agent/Model` trailers (`lore.rs:251-297`), `claim_model` (`:230`), `known_task` (`:243`); `trait Runner`
  (`lore.rs:23-28`) is the test seam for every Lore call; `mr create` (`mr.rs:322`) adopts the open draft and is
  idempotent; `mr merge` (`mr.rs:527-580`) checks the gate and the reviewed head, merges, pushes, leaves the working
  copy on the target, reports conflicts only as "Latest unchanged"; `LoreSteps` (`mr.rs:583-636`) is private;
  `verdict` (`mr.rs:482-501`) takes `--head`. `mr.rs` is 731 lines and `mr_tests.rs` 998: new code goes in new
  files.
- **Lore:** `lore --json status --scan` prints one JSON event per file (`RepositoryStatusFile`: `path`, `action`,
  `type`, `flagStaged`, `fromPath`; `G:/References/lore` `lore-revision/src/repository/status.rs:168-190`); the
  envelope and the action spelling are not confirmed (Step 4 records a fixture). Not found is exit 79-99
  (`mr.rs:639`). `.loreignore` filters `status --scan`; untracked local files (`.claude/launch.json`, `*.pyc`) still
  show. The git copy today is by hand (`.agents/skills/lore-merge-request/SKILL.md` step 8): message from
  `lore --json revision info`, plus `Co-Authored-By`, `git add` of the paths the branch committed, which nothing
  records.
- **Tracker:** a step task is a `tracker.items` row (claim columns, `state`, `area_id`; `item_schema.rs:31`); the merge
  request is linked to it by `implemented-by` (`to_kind lore-review`, `review_links.rs:57-72`). `tracker.areas` holds
  only `id, project_id, name, archived, created_at` (`schema.rs:72`); area ops are on `User`
  (`api/tracker/api/src/lib.rs:350-362`) and need project admin. `tracker.projects` has no settings, and a new column
  on an existing table is refused on the live host (`refuse_stale_tables`, `schema.rs:232`), so all new state is in
  new tables. Precedent for a new table plus op: `tracker.setDocumentStatus` (swg-55, commit `8217f559`): api method
  with `#[http]`, module file, one plpgsql function per write, `migrate` `.sql`/`.index`, `purge_schema.rs` entries
  per user column (checked by `purge_columns_tests.rs`), conformance probe and `tools/conformance/src/policy.rs`
  entries, `opscatalog/src/generated.rs`, `modules/apikeys/src/lib.rs` dev policy, `scripts/lib/tracker.sh:17-18`
  agent policies (tested in `tools/apikeysctl/src/tests.rs:288-332`), `scripts/lib/portal.sh` portal policy, CLI
  `routes.rs`. A new op on an existing trait needs no edge or `cmd/tracker-svc` wiring (the rpc macro).
- **Review:** verdicts per head, `merge_allowed`, blockers and threads are read with `review.get`
  (`api/review/api/src/lib.rs:281-291`); a verdict at a moved head is a Conflict (`:562`).
- **Portal:** areas are edited on the tracker project settings page (`portal/src/tracker_settings_pages.rs:39-51`,
  `templates/tracker-project-settings.html:46-70`, the repo route reuses it); the item page reads each panel with its
  own `read_*` helper and pager (`tracker_item_detail.rs`, `tracker_item_view.rs`, `templates/tracker-item.html`);
  the merge request description is rendered as markdown (`merge_request_pages.rs:291`), so the "Out of scope"
  section written by the CLI needs no portal change. Mockups: `UILayout/portal/tracker-project-settings.html`,
  `repo-tracker-settings.html`, `tracker-item.html`, `repo-issue.html`.

### Why not extend

- **`item_history` for the step log:** every history row bumps the item version (`(item_id, version)` key); a log
  entry must not, or every `step` command would make the next `set-fields` a Conflict. Own table.
- **A phase column, or the tracker reading review:** a copy of review facts in the tracker is a second source; a
  tracker -> review contract read adds `requires("review")` and a boot dependency of tracker-svc on review-svc. The
  CLI already talks to both and composes them (decision 4).
- **A `projects` column for the scope mode:** refused on the live host (above). New table.
- **Server-side scope check:** the server never sees the working copy; the CLI computes the changed set, the server
  only stores the paths, the mode and the log.

### Decisions (proposed, for approval)

1. **Area paths.** New table `tracker.area_paths` (area, pattern, position; key `(area_id, pattern)`; cascade with
   the area). Patterns are repo-relative globs (`portal/**`, `docs/reference/tracker-cli.md`). Op
   `tracker.setAreaPaths(project, area, patterns[])` replaces the set, project admin. A task with no area, or whose
   area has no paths, is checked as off (never paths only), whatever the project's mode. Every table of this plan
   cascades with its parent (project, area, item).
2. **Scope mode.** New table `tracker.project_scope` (project, mode `off|warn|enforce`, updated by, at); no row means
   `warn`. Op `tracker.setScopeMode(project, mode, from_mode)`, project admin, compare-and-set as
   `set_document_status`. One read `tracker.stepScope(project)` returns the mode and each live area with its paths;
   agents (implementer and reviewer) may read it.
   All five ops of this plan go on the `User` trait beside the area ops (`api/tracker/api/src/lib.rs`, 378 lines;
   `modules/tracker/src/service.rs`, 563): `Items` is at 789 (api) and 962 (`modules/tracker/src/items.rs`) lines and
   would pass 1000. No new trait, so no new edge or registry wiring.
3. **Step log and extensions.** New table `tracker.step_events` (id, item, command, exit code, state, detail jsonb,
   actor, on behalf of, model, at) and, per the design's storage table, new table `tracker.step_extensions` (id, event,
   item, kind `path|area`, value, why, at) with foreign keys to the event and the item. Both are written in one
   transaction by `tracker.recordStepEvent(item, command, exit_code, state, detail, extensions[], model,
   on_behalf_of)` with WRITE on the item's project; `tracker.stepEvents(item, cursor, limit)` reads the events with
   their extensions. `detail` is a capped (16 KiB), immutable measurement record (the changed and outside files of a
   submit, the merge revision and git sha of a finish); nothing reads it to act, and the git copy does not use it
   (decision 7). The implementer role gets `recordStepEvent` and the reads, the reviewer the reads (its key policy
   leaves the write out); `setAreaPaths` and `setScopeMode` stay out of both agent roles, as `addArea` is, and go in
   the CLI's own policy (`scripts/lib/tracker.sh:11`) and the portal's. A failed `recordStepEvent` prints a warning
   and never changes the command's exit code.
4. **Exit codes.** `Fail` gains `Step { code, state, next, message }`; `--json` prints the same `"error"` object as
   today (`{status, message}`, `http::error_json`) plus top-level `"state"` and `"next"`. The codes sit at 110 and
   above, outside every range Lore uses (16-19, 28-33, 40, 79-99, `G:/References/lore/lore-base/src/error.rs`), so
   no code means two things in the one binary: 110 staged changes at start, 111 working copy on the wrong branch,
   112 out of scope in enforce, 113 a never path, 114 task claimed by someone else (or, for `submit` and `finish`, the caller holds no live claim on it), 120 waiting for review,
   121 changes requested, 122 the head moved since the review started, 123 merge request draft or closed,
   130 merge conflict, 132 push refused because the target moved, 140 git copy blocked by staged changes outside the
   step. Step commands never pass a Lore child's code through: a failing Lore command is 1 with Lore's code in the
   message, unless it maps to one of the codes above. 0-3 keep their meaning; existing commands, `mr merge`
   included, keep their codes and output.
5. **Never paths and the baseline.** Never paths are a CLI constant (`*.pyc`, `__pycache__/`, `.claude/launch.json`,
   `.claude/settings.local.json`, `target/`, `.env*`, `*.pem`, `*.key`), applied in every mode; `.loreignore` hides the
   rest from Lore. `step start` refuses only staged changes (110) and a wrong branch (111); the files already
   modified or untracked when it runs (this checkout always has some) are its baseline, saved in a session file
   beside the claim files (`steps/<profile>/<session>.json`: it describes this working copy, not the task). `submit`
   leaves baseline paths out of the changed set unless `--include <path>` names one. Patterns are matched with the
   `globset` crate (newest stable).
6. **Step status** is computed by the CLI: the task (`getItem`: state, claim), its merge request (among the item's `implemented-by` links to `lore-review`, the one whose
   source branch is `swg-<n>`, the branch `step start` creates; failing that, the newest whose description carries
   `Closes <key>`: the tracker links every request that merely mentions the key, `review_links.rs:1-4`) and `review.get` (verdicts at the head, `merge_allowed`, open threads)
   give one state and the one allowed next command:

   | State | Next |
   | --- | --- |
   | open, unclaimed | `step start` |
   | claimed by someone else, lease live (114) | none, report |
   | in progress, someone else's lease lapsed | `step start` (re-claims, as `claim` allows a lapsed lease) |
   | in progress, no merge request | `step submit` |
   | merge request draft (123) | `step submit` (makes it ready) |
   | merge request closed, not merged (123) | none: a person closed it; report to the owner, never reopen or resubmit (owner, 2026-12-16) |
   | merge request open, no verdict at the head | wait (120) |
   | changes requested (121) | `step comments`, fix, `step submit` |
   | merge allowed | `step finish` |
   | merged, task not yet done (`Closes` is applied asynchronously) | `step finish` (copies, then waits for done) |
   | merged, no git commit with the merge message | `step finish` (copies) |
   | done and copied | none |
7. **Git copy in `finish`.** The path set comes from Lore, not from the log: the files the source branch changes
   against the target, listed by `lore branch diff <target> --source <source>` before the merge (`branch.rs:336` in
   the Lore source; Step 7 records a fixture of its output and stops on an output it cannot read rather than guess).
   The message is the one `mr merge` builds (`merge_message`, `mr.rs:697`), plus a `Co-Authored-By` line passed with
   `--co-author` (the agent's own model identity, adapter **Commit Trailers**); after a recovered push it is read
   back with `lore --json revision info`. `finish` first checks whether the request is already merged (`review.get`)
   and skips the merge then; it does not rely on `mr merge`'s "Latest unchanged". The copy is
   `git add -- <paths>` and `git commit -m <message> -- <paths>` (only those paths; untracked files are ignored; staged
   changes outside the set refuse with 140). Idempotent: a commit found by the same search `step status` uses (`git log --fixed-strings --grep "Task: <KEY>"`,
   no depth limit, `step::copied`) whose whole message equals the merge message means "already copied" (exit 0, the sha in the log); a staged but uncommitted copy is finished.
   The git runner uses only `status`, `add`, `commit` and `log`; the commit-msg hook exempts "Merge " subjects
   (`.claude/hooks/commit_format.py`).
8. **Review commands.** `review start <mr>` saves the source head in a session file beside the claim files
   (`reviews/<profile>/<session>.json`); `review pass|reject <mr> [--body-file f]` gives the verdict at that head
   (moved head: 122). Reviewer commands write no step events (the reviewer's key policy leaves the write out; the
   merge request timeline keeps the verdicts).

## Steps

### Step 1a (SWG-67): area paths on the server [core-implementer, opus, medium]

(a) New `modules/tracker/src/scope_schema.rs` (`tracker.area_paths` and its write function), new
`modules/tracker/src/scope.rs` (guards, op body), `modules/tracker/src/lib.rs` (`mod` lines),
`api/tracker/api/src/lib.rs` (`set_area_paths` on `User`), types in a new `api/tracker/api/src/scope.rs`,
`modules/tracker/src/service.rs` (the delegation), `schema.rs` `migrate`, conformance probe and `policy.rs` entry,
`opscatalog`, `modules/apikeys/src/lib.rs`, `scripts/lib/tracker.sh` (CLI policy), `scripts/lib/portal.sh`,
`tools/apikeysctl/src/tests.rs`, CLI `routes.rs`. (b) First; starts after swg-58 merges (same files). (c) Decision 1, the
`setDocumentStatus` pattern (`8217f559`). Patterns validated: non-empty, relative, no `..`, at most 64 per area,
256 bytes each. Tests in a new `scope_tests.rs`: the replace-set keeps order and drops removed patterns; an archived
area is refused; a non-admin is refused; deleting the area removes its paths.

### Step 1b (SWG-68): scope mode and `stepScope` [core-implementer, opus, medium]

(a) `scope_schema.rs` (`tracker.project_scope`, its compare-and-set function), `scope.rs`, `api/tracker/api/src/lib.rs`
(`set_scope_mode`, `step_scope` `#[retry_safe]`, on `User`), `api/tracker/api/src/scope.rs`, `service.rs`, `schema.rs`,
`purge_schema.rs` (`project_scope.updated_by`) and `purge_columns_tests.rs`, conformance, `opscatalog`, the three policy
files (`stepScope` in both agent roles), apikeysctl tests, `routes.rs`. (b) After 1a. (c) Decision 2. Tests:
`setScopeMode` with a stale `from_mode` is a Conflict naming the current mode; no row answers `warn`; `stepScope` lists
live areas with their paths and leaves archived ones out; purge clears `updated_by`.

### Step 2a (SWG-69): step log tables and `recordStepEvent` [core-implementer, opus, medium]

(a) New `modules/tracker/src/step_event_schema.rs` (both tables, `tracker.record_step_event` taking the item
`FOR UPDATE` and calling `lock_users`), new `step_events.rs`, `lib.rs` `mod` lines, `api/tracker/api/src/lib.rs`
(`record_step_event` on `User`), a new `api/tracker/api/src/step_events.rs` (types, commands `start|submit|finish|status`,
caps: detail 16 KiB, 32 extensions, why 1 KiB, model 64), `service.rs`, `schema.rs` (tables, the `(item_id, id)`,
actor and on-behalf-of indexes), `purge_schema.rs` (actor, on_behalf_of) and `purge_columns_tests.rs`. (b) Before
the CLI steps that log. (c) Decision 3. Tests in a new `step_events_tests.rs`: a write changes neither the item's
version nor its history; event and extensions land together or not at all; a caller without WRITE is refused;
over-cap detail or extensions are refused; purge of the actor clears it and keeps the row.

### Step 2b (SWG-70): `stepEvents` and the wire registration [core-implementer, sonnet, medium]

(a) `step_events.rs` (the read, newest first, cursor), `api/tracker/api/src/lib.rs` (`step_events` `#[retry_safe]`),
`service.rs`, conformance probes and `policy.rs` entries for both ops, `opscatalog`, the three policy files
(`recordStepEvent` for the implementer, `stepEvents` for both roles), apikeysctl tests, `routes.rs` and its test.
(b) After 2a. (c) Decision 3. Tests: pages newest first with extensions attached, the cursor, a reader without
access refused.

### Step 3 (SWG-71): exit-code contract, `step status` and `step comments` [core-implementer, opus, medium]

(a) `tools/tracker-cli/src/main.rs` (`Fail::Step`, `report()`, dispatch, `USAGE`), `args.rs`, new `step.rs`
(state computation shared by every step command) and `step_tests.rs`, every `Fail` match (`claims.rs:243-245` and any
other the compiler names).
(b) Every later step command reports through it. (c) Decisions 4 and 6. `step comments` prints the open threads
of the step's merge request as `id · file:line · author · text`. Tests: one per row of the decision 6 table on a
fake gateway, the JSON error shape (the `error` object unchanged, `state` and `next` beside it), codes 0-3 and `mr`
output unchanged, a failing Lore child mapped to 1.

### Step 4 (SWG-72): `step start` [core-implementer, sonnet, medium]

(a) `tools/tracker-cli/src/step.rs` (or `step_start.rs` if `step.rs` passes ~500 lines), `LoreSteps` moved out of
`mr.rs` into a new `lore_steps.rs` (`pub(crate)`), a recorded `lore --json status --scan` fixture under the CLI's
test data, tests in a new file. (b) First command of a step. (c) `--agent` and `--model` required. Sequence: the
working copy is on `main` (111) with nothing staged (110), the baseline saved (decision 5), `claim` with the model
(114 when someone else holds it), `branch create swg-<n>` (an existing branch of this task is reused), `branch switch`,
log the event. A re-run after any partial success continues and keeps the first baseline. Tests on a fake `Runner`:
each refusal, untracked and modified files become the baseline instead of a refusal, the re-run after the claim and
after the branch create, the event written.

### Step 5 (SWG-73): `step submit`: changed set, scope check, commit and push [core-implementer, opus, medium]

(a) New `tools/tracker-cli/src/step_submit.rs` and its tests, `step.rs`, `args.rs` (`--extend`, `--extend-area`,
`--why`, `--desc`, `--include`). (b) After 4; 6 adds the merge request half. (c) Decisions 3-5. The changed set from
`lore --json status --scan` (files only, moves split into delete and add) minus the baseline plus `--include`;
never paths refuse (113); the scope check
reads `stepScope` and the task's area: off passes, warn passes and keeps the outside files for the description,
a task without an area or with a pathless area is off; enforce refuses (112) unless each outside file is covered by `--extend <path>` or `--extend-area <area>` with
`--why`. Stage the exact paths, commit through `lore::sign` (`Task/Agent/Model` from the step), add
`Kind: review-fix` when the merge request has changes requested, push. A re-run with nothing to commit and the
branch pushed goes straight to the merge request half. Tests: each mode with an outside file, a task with no area and one
with a pathless area in warn (nothing listed), a never path, a baseline file left out and taken in with `--include`,
an extension without `--why` (usage), the review-fix trailer, the re-run.

### Step 6 (SWG-74): `step submit`: merge request and log [core-implementer, sonnet, medium]

(a) `step_submit.rs`, `mr.rs` only to expose `create`'s body as a function. (b) Completes `submit`. (c) Create or
adopt the merge request through `mr create`'s logic with the title from `-m`, the description from `--desc` followed
by an "## Out of scope" section (the warn files, or the extensions with their reasons) and a `Closes SWG-<n>` line
when absent, reviewers from `--reviewer`; a later submit updates the description; the event carries the changed
and outside files in `detail` and the extensions as rows. A draft is made ready; a closed request is refused (123, no next command) before anything is staged, committed or pushed. Tests: first submit creates, second updates without a second request,
the Out of scope section in both modes, `Closes` not duplicated.

### Step 7 (SWG-75): `step finish` with the git copy [core-implementer, opus, medium]

(a) New `tools/tracker-cli/src/step_finish.rs` and tests, `mr.rs` (the merge sequence exposed as a function that
returns the message it built; `mr merge`'s own codes and output unchanged), a small git runner beside `Runner`
(`git status --porcelain`, `git add`, `git commit`, `git log` only), a recorded `lore branch diff` fixture, recorded after `main` has moved ahead of the branch, to show whether it lists files changed only on `main` (`step submit` reads the same command for its Out of scope list, !36 comment 191bdb0b). (b) Last implementer command. (c) Decision 7. Sequence: list the branch's files, skip the merge
when `review.get` says merged, else merge (`--override` passed through; a conflict is 130; push refused because
`main` moved is 132 with `next` naming the recovery and no automatic `sync`, the recovery being untested,
`lore-merge-request` step 7), git copy, log the event with the revision and the sha. Tests: the copy commits exactly
the branch's files with untracked files present, the already-merged re-run, the already-copied re-run, the
staged-but-uncommitted re-run, a staged foreign path (140), the message passed as one argument.

### Step 8 (SWG-76): `review start`, `review pass|reject` [core-implementer, sonnet, medium]

(a) New `tools/tracker-cli/src/review_cmd.rs` and tests, `config.rs` (the `reviews/` session path beside
`claim_path`), `main.rs` dispatch. (b) Independent of 4-7, after 3. (c) Decision 8, through `mr::verdict`.
Tests: the verdict carries the saved head; a moved head is 122; `pass` without `start` is a usage error naming
`review start`.

### Step 9 (SWG-77): mockups [mockup-implementer, sonnet, low]

(a) `UILayout/portal/tracker-project-settings.html` and `repo-tracker-settings.html` (a Paths column with an edit
form per area, a "Step scope check" panel with off/warn/enforce), `tracker-item.html` and `repo-issue.html` (a
"Step log" panel: time, command, actor, model, exit code, state, expandable detail), `merge-request.html` (a
description with an Out of scope section), `UILayout/portal/README.md`. (b) Before 10-11. (c) Ugly is fine; the main
session republishes the Lore Portal mockups artifact after the commit.

### Step 10 (SWG-78): portal: area paths and scope mode [core-implementer, sonnet, medium]

(a) `portal/src/tracker_settings_pages.rs`, `templates/tracker-project-settings.html`, `portal/src/gateway/tracker.rs`,
`fake_gateway/tracker_ops.rs` and `fake_gateway/tracker.rs`, `tracker_settings_pages_tests.rs`,
`gateway/tracker_tests.rs`. (b) After 1 and 9. (c) Admin-only forms with the CSRF field; the mode form sends the
shown mode as `from_mode`. Tests: a non-admin sees no forms, a save round-trips, a stale mode shows the conflict.

### Step 11 (SWG-79): portal: step log on the item page [core-implementer, sonnet, medium]

(a) `portal/src/tracker_item_detail.rs`, `tracker_item_view.rs` (`StepLogRow`, pager), `templates/tracker-item.html`,
the gateway and fake gateway files, `tracker_item_detail_tests.rs`. (b) After 2 and 9. (c) A `read_step_log` helper
as the other panels; the panel hides when the task has no events. Tests: rows newest first, the pager, a task
without events shows no panel.

### Step 12 (SWG-80): docs, skills and rules [docs-writer, sonnet, low]

(a) `docs/reference/tracker-cli.md` (step and review commands, the exit-code table, scope), `.agents/skills/lore-merge-request/SKILL.md`
rewritten around `step start/submit/finish/status` and `review start/pass/reject`,
`.agents/skills/implementation-dispatch/SKILL.md` and `.agents/shared/core-rules.md` **Lore commits** where they
describe the step flow, `docs/reference/lorehub.md` if it lists the CLI flow. (b) Against the landed commands.
(c) The skill keeps only what the commands do not enforce; the rule "a non-zero code: do what `next` says, else
stop and report"; an extension into another architectural area means stop and hand the step back (design
decision 3).

### Step 12b (SWG-91): step state survives a new session; project from the task key [core-implementer, sonnet, medium]

(a) `tools/tracker-cli/src/step_start.rs`, `step_submit.rs`, `step_finish.rs`, `config.rs` and their tests,
`.agents/skills/lore-merge-request/SKILL.md` and `docs/reference/tracker-cli.md` where they state the limits. (b) After 12, before 13.
(c) Owner, 2026-12-16 (option A): when `step start` finds no step file for its own session, it adopts the step file of
another session of the same profile for the same task (the newest when several), moves it to its own session key and
continues as a re-run; a file for another task is never adopted. `submit` and `finish` keep requiring the caller's own live
claim (114); a claim that lapsed is re-taken by `step start` as today. The project of `submit` comes from the task key's
prefix when `--project` is absent. The 130 message stops telling the agent to resolve by hand (stop and report, as the skill
says). The skill's part hand-off says the last part passes a full `--desc` and the next part continues at work, then
submit. Tests: a new session adopts the other session's baseline and submits only the step's files; a file for another
task is not adopted; submit without `--project` opens the request in the key's project; the 130 message.

### Step 13 (SWG-81): deploy, live test, goldens and verify [main]

(a) Deploy to the Hetzner host with the host profile (owner's go; new tables only, no data migration), set the SWG
area paths and leave the mode `warn`, run `tracker step status` on a real task against the host, the owner clicks
through settings and an item page, then bless the contract,
public-api and conformance goldens once, `verifyctl`. (b) Last. (c) Live test before the heavy suites.

### Step 14 (SWG-82): measurement [main]

(a) The next 3-4 plan steps run on the step commands. (b) After 13. (c) Compare with 3-4 steps before this plan:
tool calls per step (`.claude/scripts/agent_token_report.py --session`), refusals and their codes (step log),
interventions by the main session or the owner. Recorded in the plan's outcome; enforce is considered only from
these numbers.
