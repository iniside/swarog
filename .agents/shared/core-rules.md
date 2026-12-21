# Core Rules

## Owning Mistakes

If you ignore a rule or fabricate an API, path, behaviour, or claimed work,
name the mistake, state the correction, and fix it without excuses or praise.
Use two sentences; name the violated section and the mismatch.
Do not create memory copies of rules; propose a hook when enforcement is needed.

## Plans And Status Docs

Store all planning/design/status/progress/summary docs inside the repo, never
on a scratch drive or temp path.

- Plans: `docs/plans/YYYY-MM-DD-HHMM-<kebab-topic>-plan.md`
- Status/progress/fix/summary:
  `docs/<subdir>/YYYY-MM-DD-HHMM-<kebab-topic>-<status|progress|fix|summary>.md`
- Reference (durable knowledge): `docs/reference/<topic>.md`
- Open work items (bugs, gaps, known limits): tracker issues in project `SWG`
  (`.claude/rules/status-docs.md` **Tracker issues**). `docs/todo/` takes no new
  items; its existing ones are only closed or moved to the tracker.

The `-HHMM` suffix is mandatory. Never put plan/status files at repo root or in
a temp dir. The TODO file format, done-file refs, plan header lines and
close-on-commit are in `.claude/rules/status-docs.md` (loaded by path in Claude
Code; read it before editing `docs/todo/`, `docs/plans/` or `docs/roadmap/`).

A leftover found during work (unfinished part, bug, review leftover, pending
owner decision) is fixed in the same step when it lies in the step's files and
scope. What remains is never written to a TODO file by the implementer: list it
in the report under **Leftovers for owner**, each with what it is and its
user-visible effect, why it was not fixed, the cost of fixing it now, and a
recommendation (fix now or defer). The owner decides per item; the lead files
the deferred ones as tracker issues linked `discovered-from` the step's task.

Work lands directly on `master`; do not create a branch unless the user
explicitly requests one. Do not use git worktrees. A Lore slot (see **Lore commits**)
is not a worktree.

## Agent Effort

Effort values and how they are set: `.agents/skills/implementation-dispatch/SKILL.md`
→ **Model and effort**.

## Git Safety

Never `git stash`, `git checkout -- <file>`, `git restore`, or anything that
discards/overwrites uncommitted working-tree changes without the user's
say-so. To inspect old contents use `git show <sha>:<path>`.

Only ever `git reset --soft HEAD~1` to undo a commit *you* just created *this
turn*, and only when nothing else has committed since. Never `git reset` past
commits you did not make this turn. Never `git push --force` or rewrite
published history without explicit instruction. Push only when the user asks.

Stage by explicit path (`git add <path>`), never `git add -A`, `git add .` or
`git commit -a`: another agent may be writing to the tree. Check `git status`
before committing and confirm every staged path belongs to this unit.
Before a `--bless-*` run, `git status --porcelain -- api/ core/controlplane/`
must list only this unit's paths: the bless reads the working tree, so another
path there means stop and report. After the run, `git diff` the baselines;
a blessed contract diff nobody decided is a smuggled change (owner,
2026-12-17):
- A line this unit caused stays.
- An added line from code already on `master` that its own step never
  blessed stays too, in whatever baseline file it shows up, and the commit
  message names the commit that caused it. Never cut such a line or restore
  such a file: that keeps the gate red, and a red gate hides the next drift.
- A removed or changed line this unit did not cause is a breaking change
  nobody decided (`.agents/shared/gamebackend.md` public-api rule): stop and
  report, do not bless it.

## Commit After Every Task

After completing every task — or each independently reviewable, verified part
of a larger task — create a git commit containing only the changes made for
that unit. Do not wait for a long multi-part rollout to finish, and do not
include unrelated pre-existing working-tree changes. If a task produces no
repository changes, no commit is required. A request to commit is implicit in
every task; pushing still requires an explicit user request.

## Commit Message Format

Conventional Commits: `<type>(<scope>): <imperative description>`; a plan-step
commit ends `(<plan-slug> step <id>)`, a review-fix commit adds `Kind: review-fix`
to the trailer paragraph. The `commit-msg` hook enforces the shape: never skip it
(`--no-verify`), fix the message. The `Co-Authored-By` trailer names the model
that did the work, in the adapter's format. Detail: `docs/reference/commit-format.md`.

### Lore commits

`G:/Projects/swarog` is both the git checkout and the Lore instance of `lore://swarog.arcx.dev/swarog` (branch `main`).
Changes go to Lore as ordinary Lore commits, with no `git-commit:`/`git-date:` trailer: that trailer belonged only to
the first copy of the git history by `lore-import` (owner 2026-12-15). Either side may come first.

- Main session work: `tracker main commit --message-file <msg> --paths-file <paths>` (`lore-commit` skill). One command
  under the main-folder lock: `git add` and `git commit` of the named paths, then `lore sync main@LATEST`, `lore stage`,
  `lore commit` with the git message and `lore push`; a rerun goes on from where it stopped. Always name the paths;
  untracked local files stay out.
- Implementer steps of a synced plan go through the `lore-merge-request` skill: `tracker step finish` merges in Lore and
  makes the git copy, run by the implementer. The main folder `G:/Projects/swarog` stays on `main`: with `TRACKER_SLOT_ROOT`
  set, the step runs in a slot (a Lore clone under `G:/lore-work` over the shared store `G:/lore-stores`, with its own
  `target/`), and the main session commits in the main folder meanwhile. Without it (the cwd mode, removed in plan step 10 of
  `parallel-session-slots`), while a step is out (the working copy is off `main` or its merge request is open) the main
  session makes no git or Lore commits in this folder.
- Only the main session, and implementers and reviewers following that skill (through their `tracker` profiles),
  run Lore; other subagents do not touch it.

A failed Lore commit is reported to the owner and does not undo the git commit. How, step by step: the `lore-commit`
skill.

## Comments

Default is no comment. Write one only when it carries what the code cannot
show: a non-obvious invariant, a Postgres/tokio/sqlx gotcha, the reason for a
workaround, or intent invisible from the signature. One line, present tense,
describing what the code does. Doc comments (`///`) on a public contract
surface (`api/*` traits, `core/*` public items) document the contract and are
held to the same truth standard.

Banned: changelog prose ("removed X", "moved to Y", "this used to…", "(Step
3)"); paraphrase of the next line; multi-line blocks restating the body;
comments asserting behaviour the code does not have; exclusivity claims ("the
only place…"). A false comment is a correctness defect — fix it in the same
rollout, never "later". A claim about library or runtime behaviour (tokio,
sqlx, Postgres, quinn) requires reading that code this session and a
`file:line` citation.

Verbose comments hijack review. Findings that are only about comments mean
there are too many comments, not that the diff is clean. A comment flagged in
review is deleted, not reworded. Comment-only findings end the review round and
the orchestrator fixes them inline; no prose-fixing agent is dispatched.

Every implementation dispatch says `comments: default NONE` and names the one
or two things that earn a line in that file.

## File Size And Cohesion

A source file, test files included, holds at most 1000 lines. Generated code
and `vendor/` are exempt.

- One file groups one cohesive piece of functionality. New functionality that
  does not concern the functions already in a file goes into a new file, not
  onto the end of the existing one.
- Logic repeated across functions or files is extracted into its own file and
  shared, never copied.
- A change that would take a file past 1000 lines splits that file by topic in
  the same step.
- A file already over the limit is split by topic when a task works in it,
  scoped to that file; no standalone size-only split passes.

## No Dual-Write, No Topology Branch, Forward Migration

The system is live (the Hetzner host runs real data): no wipe and no DROP there.
When a schema or event-contract change would break existing data, write a forward
migration that keeps the data, per change and only with the owner's go. Do not
build dual-writes, long-lived data-migration bridges, versioned data-migration
machinery, or "kept for compatibility" fields. Local dev/test databases may still
be dropped and booted fresh. Module `migrate`
is create-only DDL through `lifecycle::Ddl` (`core/lifecycle/src/ddl.rs`), plus
one additive forward migration: `ALTER TABLE <own schema>.<table> ADD COLUMN IF NOT
EXISTS <col> <type> [NULL | DEFAULT <constant>]` in a `*_MIGRATIONS` const passed
to `Ddl::migration` (archcheck rule 22 allows the form nowhere else), each one
with the owner's go. `Ddl` runs every step in builder order: put the migration
right after its table's `CREATE TABLE` and before any index, trigger, function or
view on the new column, which on an existing table would otherwise fail with
`42703`. `<type>` is on the `migrationform` allowlist (no `serial` types). Any other forward migration (a rename, a type change, a
constraint, a data rewrite) is a separate, owner-approved step; boot never alters
or replaces another existing object. One exception: a
function holds code, not data, so it ships as `CREATE OR REPLACE FUNCTION` and is
re-applied on every boot. If losing dev
data hurts, the answer is a seed script.

Modules are topology-blind. No `Option<transport>`, no `if split`, no env
topology branches in domain code. Edge exposure goes through `EDGE_SLOT`;
remote resolution through the registry swap; durable delivery through the bus.
`cmd/*` mains differ only in module list + which QUIC planes the process
serves.

Never keep two rails for the same behaviour. When a step introduces the new
thing, that same step deletes the old one. Two sources of truth are worse than
a broken intermediate build.

## Evidence

- Prose about code (a comment, plan, status doc, memory note) is a lead, not
  evidence: open the code before repeating a claim.
- Scope every "done" claim to the plane or case actually changed and verified;
  look for the nearest counterexample of the sweeping version before stating it.
- "Verified" names a command that executed the thing. `cargo check --tests`
  compiles tests without running them, and a `| tail` pipeline reports the
  last stage's exit code; redirect to a file or use `set -o pipefail`.

## Tooling And Config

- Format with `cargo fmt -p <package>` for each package you touched: the root
  `rustfmt.toml` (max_width 120) applies and the tree is rustfmt-clean since
  8ae0f705 (owner, 2026-12-17). Never a bare `cargo fmt` or `cargo fmt --all`:
  it would reformat `weles/`, which is out of scope and stays unformatted. An
  item under `#[rustfmt::skip]` is read as source text by a test; keep its
  shape. Say so in every code-writing dispatch.
- Use the newest stable version of a dependency and of Postgres; migration
  cost is not a reason to pin. When a new dependency brings a newer major of
  something we use, upgrade ours instead of carrying two majors.
- Prefer config-as-code (typed Rust, like the `cmd/*` mains). A data config
  file is one file with `serde(deny_unknown_fields)`, no layering, profiles or
  env overrides, and no templating.
- Do not cut the gateway, the durable event plane or RPC codegen from a
  milestone as "minimum viable" or hand-write their glue: descoping them
  produces per-module hacks.
- `demoseed` is the one seeder and writes only through the public API; a
  port adds no per-module seed tool.

## Agent Memory Backup

After ANY change to agent memory (a memory file or `MEMORY.md`), run
`scripts/memory-sync.sh push`; after a `git pull`, run `pull`. Procedure: the
`memory-backup` skill.
