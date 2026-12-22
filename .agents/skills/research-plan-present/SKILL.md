---
name: research-plan-present
description: Research, plan, present, then edit - for a feature, a new module, event, service or admin section, a contract change or a cross-seam refactor in swarog. Also the checklist for reviewing a written plan. Skip it for small fixes, renames, docs and config.
---

# Research, plan, present, then edit

0. **Keep the owner's shape.** The Context opens with the requested outcome and
   the exclusions in the owner's words. An unrequested module, topic, cache or
   contract names the requirement that needs it, or becomes a question.
1. **Check the overlap.** A capability often already exists behind the module
   registry, the service registry, the event bus or a contribution slot. For each
   near-twin say why it is not extended.
2. **Research what the decisions depend on**, yourself or with a `researcher` for
   a wide area. Close questions about scope, architecture, compatibility and
   topology now; leave private details to the implementer.
3. **Write it short**: goal, decisions, invariants, steps. No "TBD" on a decision.
4. **Steps.** One step is one merge request (`.agents/shared/planning-dispatch.md`
   **Implementation Mode**): a coherent piece of usually 200-600 changed lines with
   its tests, and one line saying when it is done. Cut a piece that will clearly run
   past 600 lines into two steps here, in the plan. Otherwise few steps; order them by
   dependency. A user-visible feature is deployed for the
   owner's live test first; goldens, splitproof and the full verify run once, after it.

   Format: title `# <title>`, `Priority:` and `Area:` lines, no `Status:` line, one
   `## Steps` section, headings `### Step <id>: <title> [<agent>, <model>, <effort>]`
   (tags from `.agents/shared/plan-tags.toml`; default `core-implementer, sonnet,
   medium`). Rules: `docs/reference/tracker-cli.md` **Plan files**.
5. **Review** by `core-reviewer` only for a plan that adds a module, a contract or a
   migration, or when the owner asks. It checks scope substitution first, then
   missing pieces (`migrate`, `requires()`, an event mutated instead of extended, an
   import of another module's implementation, a cross-module foreign key).
6. **Present and wait for approval.** Run `tracker doc check <file>` before, `tracker
   doc sync <file>` after writing, and commit the file with the keys sync wrote. An
   approved plan changes through `tracker plan ...` or `tracker set-fields`, then
   `tracker doc export <slug> --out <file>`.
