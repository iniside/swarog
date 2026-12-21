# Core Rules

## Owning Mistakes

If you ignore a rule or fabricate an API, path, behaviour or claimed work, name
the mistake and fix it, in two sentences, without excuses. Do not copy rules into
memory.

## Plans And Status Docs

Docs live inside the repo, never at its root or in a temp dir:

- Plans: `docs/plans/YYYY-MM-DD-HHMM-<kebab-topic>-plan.md`
- Status, progress, fix, summary: `docs/<subdir>/YYYY-MM-DD-HHMM-<kebab-topic>-<kind>.md`
- Durable knowledge: `docs/reference/<topic>.md`
- Open work: tracker issues in project `SWG` (`.claude/rules/status-docs.md`), never new
  `docs/todo/` items.

A leftover inside the step's files and scope is fixed in the same step. The rest
goes in the report under **Leftovers for owner**: what it is, its user-visible
effect, the cost of fixing it, and a recommendation. The owner decides; the lead
files the deferred ones as tracker issues.

## Git Safety

- Never `git stash`, `git checkout -- <file>`, `git restore` or anything else that
  discards uncommitted changes without the user's say-so. Old contents:
  `git show <sha>:<path>`.
- `git reset --soft HEAD~1` only for your own commit of this turn with nothing
  after it. No force push, no history rewrite. `git push` only when the user asks.
- Work lands on `master`: no branches, no worktrees (a Lore slot is not one).
- Stage by explicit path, never `git add -A`, `git add .` or `git commit -a`: another
  agent may be writing to the tree. Every staged path belongs to this unit.
- **Blessing a baseline.** Before a `--bless-*` run, `git status --porcelain -- api/
  core/controlplane/` lists only this unit's paths, else stop. Then read the diff:
  an added line stays, also one from code already on `master` that was never blessed
  (name its commit in the message); a removed or changed line this unit did not
  cause is a breaking change nobody decided: stop and report.

## Commit After Every Task

Commit each finished, verified unit with only its own changes, without being
asked. Leave unrelated working-tree changes alone.

## Commit Message Format

`<type>(<scope>): <imperative description>`; a plan-step commit ends
`(<plan-slug> step <id>)`; a review fix adds `Kind: review-fix` to the trailer
paragraph. The `Co-Authored-By` trailer names the model that did the work. The
`commit-msg` hook checks this; never `--no-verify`. Detail:
`docs/reference/commit-format.md`.

### Lore commits

`G:/Projects/swarog` is both the git checkout and the Lore instance of
`lore://swarog.arcx.dev/swarog` (branch `main`); every change lands in both.

- Main session: one `tracker main commit` with the message and the named paths
  (`lore-commit` skill).
- A plan step: `tracker step ...` in a slot under `G:/lore-work`, which merges in
  Lore and makes the git copy (`lore-merge-request` skill).
- Only the main session, implementers and reviewers run Lore. A failed Lore
  commit is reported and does not undo the git commit.

## Comments

Default is no comment. Write one line, present tense, only for what the code
cannot show: a non-obvious invariant, a Postgres/tokio/sqlx gotcha, the reason
for a workaround. Doc comments on `api/*` traits and `core/*` public items
document the contract.

Banned: changelog prose ("removed X", "this used to", "(Step 3)"), paraphrase of
the next line, multi-line restatements, exclusivity claims ("the only place"). A
false comment is a defect: fix it in the same change. A claim about library
behaviour needs that code read this session. A comment flagged in review is
deleted, not reworded.

## File Size And Cohesion

- A source file, tests included, holds at most 1000 lines (generated code and
  `vendor/` exempt). A change that would pass it, or a task inside a file already
  over it, splits that file by topic. No standalone size-only splits.
- One file, one cohesive piece. Unrelated functionality goes into a new file;
  repeated logic is extracted and shared, never copied.

## No Dual-Write, No Topology Branch, Forward Migration

The system is live (the Hetzner host runs real data): no wipe and no DROP there.
Local dev and test databases may be dropped.

- A schema or event-contract change that would break existing data is a forward
  migration that keeps it, per change and only with the owner's go. No dual-writes,
  long-lived bridges, versioned migration machinery or "kept for compatibility"
  fields.
- Module `migrate` is create-only DDL through `lifecycle::Ddl`
  (`core/lifecycle/src/ddl.rs`). The one additive form, also with the owner's go, is
  `ALTER TABLE <own schema>.<table> ADD COLUMN IF NOT EXISTS <col> <type> [NULL |
  DEFAULT <constant>]` in a `*_MIGRATIONS` const passed to `Ddl::migration` (archcheck
  rule 22; `<type>` from the `migrationform` allowlist, no `serial`). Put it right after
  the table's `CREATE TABLE` and before any index, trigger, function or view on the
  new column, else an existing table fails with `42703`.
- Any other migration (rename, type change, constraint, data rewrite) is a
  separate owner-approved step; boot never alters another existing object.
  Exception: a function ships as `CREATE OR REPLACE FUNCTION` on every boot.
- Modules are topology-blind: no `Option<transport>`, no `if split`, no env topology
  branches in domain code. Edge exposure goes through `EDGE_SLOT`, remote resolution
  through the registry swap, durable delivery through the bus. `cmd/*` mains differ
  only in module list and served QUIC planes.
- Never two rails for one behaviour: the step that introduces the new thing
  deletes the old one.

## Evidence

- Prose about code (a comment, plan, status doc, memory note) is a lead: open the
  code before repeating a claim.
- Scope a "done" claim to what was actually changed and verified, and look for the
  nearest counterexample first.
- "Verified" names a command that ran the thing. `cargo check --tests` runs no
  tests, and a `| tail` pipeline reports the last stage's exit code.

## Tooling And Config

- Format with `cargo fmt -p <package>` per touched package, never a bare `cargo fmt`
  or `--all`: it would reformat `weles/`. An item under `#[rustfmt::skip]` is read as
  source text by a test; keep its shape.
- Newest stable dependencies and Postgres. When a new dependency brings a newer
  major of something we use, upgrade ours instead of carrying two.
- Config as typed Rust. A data config file is one file with
  `serde(deny_unknown_fields)`: no layering, profiles, env overrides or templating.
- Do not cut the gateway, the durable event plane or RPC codegen from a milestone
  as "minimum viable" or hand-write their glue.
- `demoseed` is the one seeder and writes only through the public API.

## Agent Memory Backup

After a change to agent memory copy the live files to `memory/` and commit them;
after a `git pull` run `scripts/memory-sync.sh pull` (`memory-backup` skill).
