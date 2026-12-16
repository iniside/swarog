# Agent step workflow and structured plans — design decisions

Status: decisions recorded; plans: `docs/plans/2026-12-15-2003-agent-step-workflow-plan.md`, `docs/plans/2026-12-16-1125-structured-plans-plan.md`

Owner discussion of 2026-12-15. Records the decisions so far; the plan comes after research.

## Context

- The goal is LoreHub, the GitHub equivalent for Lore; the game backend is the test workload.
- The LoreHub + CLI agent workflow is the main test of the product. Ceremony an agent can get wrong
  is a product defect: less ceremony, fewer agent mistakes.
- Git stays as the backup of the Lore repository; committing to Lore only is ruled out.

## Decided

1. **Three step commands instead of ~12 operations.** `tracker step start` (status check, claim,
   branch create and switch), `step submit` (stage the step's scope, commit with trailers, push,
   create or adopt the merge request, `Closes` line, `Kind: review-fix` added after a reject),
   `step finish` (merge, sign, back to `main`, git copy). Plus `step status` (state and the one
   allowed next command) and `step comments` (open threads, compact). Reviewer side:
   `review start <mr>` records the head, `review pass|reject <mr>` gives the verdict at that head.
2. **Every command is idempotent and resumable.** Errors get distinct exit codes and `state` and
   `next` fields in `--json`, instead of one message with several meanings ("merge has conflicts").
3. **Step scope, three levels.**
   - in scope: passes without a question;
   - out of scope: `submit` refuses and names the files; `--extend <path> --why "<reason>"`
     records the extension and adds an "Out of scope" section to the merge request for the reviewer;
   - never (`*.pyc`, `.claude/launch.json`, `target/`, secrets, `.loreignore` patterns): hard
     refusal, `--extend` does not apply.
   An extension into another architectural area means the step is cut wrong: stop and hand back to
   the main session rather than extend.

   Scope comes from the task's area: `area_paths` (a new table) gives each area its path patterns,
   set once per project. The out-of-scope check has three modes per project:
   - **off**: no check, only the never level (legacy projects, areas without paths);
   - **warn** (default): `submit` passes and lists the out-of-scope files in the merge request's
     "Out of scope" section by itself, no extra command;
   - **enforce**: `submit` refuses; `--extend-area <area> --why "<reason>"` once per area (or
     `--extend <path>`) records the extension.
   An area without paths behaves as off. Swarog starts in warn; the step log shows how often steps
   leave their area, and that decides a later switch to enforce.
4. **Step state lives on the server**, on the step's task item, so it survives compaction and a
   change of agent: scope, extensions and a log of `step *` commands (also the measurement data).
   There is no separate phase field: a step's progress is the task's own state (open, in-progress,
   done, ...) plus the state of its merge request in review (open, verdicts at the head, merged).
   `step status` shows both and derives the one allowed next command from them; storing a phase
   would copy review facts into the tracker.
5. **An approved plan on the server is the source of truth, and it is structured**, not a stored
   markdown blob. The local markdown file is the authoring format until approval; `doc sync` parses
   it into records. After approval changes go through the CLI or the portal, and
   `docs/plans/*.md` becomes an export generated from the server (kept in git as backup).
6. **Fixed core, free prose.** The core the tools act on (plan, steps, status, scope, dependencies,
   owner, model) is structured and validated and is not customised per project. Prose sections and
   per-project templates are free. Typed per-project custom fields are deferred until a real need.
   The plan markdown format does not grow new structured lines; new structured data is set on the
   server.
7. **The brief comes from the server.** The implementer reads its step with `tracker step show`;
   the main session does not copy the step into the prompt by hand.
8. **Storage: relational core, JSONB for prose.**

   | Data | Where |
   | --- | --- |
   | plan: title, status, version, priority, area | columns |
   | step: id, order, title, tags, scope, model | columns / child tables |
   | dependencies, scope extensions, command log | own tables with foreign keys |
   | step text | `text` (markdown prose) |
   | plan prose sections | JSONB (ordered `{kind, title, body}`) |
   | plan revisions | JSONB snapshot plus rendered markdown |

   Why not JSONB with a schema for everything: no referential integrity for step dependencies and
   links, state transitions become read-modify-write of a whole document, no native JSON Schema
   validation in Postgres, and versioned JSON documents grow read-side converters, which is the
   long-lived migration bridge the core rules forbid. All tables belong to the tracker module,
   behind its contract.

9. **Two plans.** Plan A, the agent step workflow (step and review commands, exit codes, step
   state tables), goes first: new tables only, no data migration on the host. Plan B, structured
   plans (server-side structure, approval status, portal, migration of the stored plans and
   revisions), follows after a read-only count of the live plans on the host.

10. **A step is its task; the plan orders tasks (plan B).** A task always owns its title and text,
   whether it came from a plan or was created by hand, so there is one task model. A plan's step row
   holds only what belongs to the plan: the plan, the order, the step id and the tags (tags may move
   to the task if they prove useful outside plans). A plan is its header, its prose sections and an
   ordered list of task references; its markdown is rendered from them. The step text is stored once,
   in `items.body` (64 KiB, the same cap the plan format puts on a step). Open for plan B: whether
   editing a plan task's text bumps the plan's version, or the plan history shows only sync and
   approval versions.

## Deferred

- Direction of main-session commits (Lore first, then a one-way Lore → git mirror that replaces
  the hand-made git copy).
- Pushing the git backup off the Hetzner host.
- MCP tools for the step transitions.

## Consequences

- New fields and operations in the tracker module and its contract, working in the split too.
- A forward migration on the host that turns the stored plans into the structure without losing
  data; needs the owner's go before deploy.
- Contract, input and public-api goldens blessed once, at the end of the plan.
- Portal and mockups for the step state and the "Out of scope" section.
- Success measure: calls, refusals and interventions per step, before and after, on 3–4 plan steps.

## Next

Research what `tracker.syncDocument` stores today (body, revisions, steps) and what a task item
holds (claim, links, revisions), then a plan for approval, synced to SWG.
