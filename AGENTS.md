# Swarog - Agent Reference

This file is the entry point for agents working in this repo. It does not
duplicate the full project policy; the shared rules live under `.agents/`.

Swarog is a game backend in **Rust** (Cargo workspace): a **modular monolith with
a proven split** — one `cmd/server` binary for the monolith, and every domain
module also compiles and boots as its own `cmd/<name>-svc` process. The system
grows by addition (Open/Closed at the architecture level): new modules, contract
traits, and subscriptions, with no module importing another's implementation.
Architecture facts (seams, fortresses, commands)
live in `.agents/shared/gamebackend.md` — do not treat this index as the
architecture doc.

## Rules

Every section in `.agents/shared/` and `.claude/rules/` is binding; where an
adapter in `.agents/adapters/` disagrees, the shared rule wins except for the
runtime mechanics the adapter translates. Hooks
enforce git safety (no stash, restore or checkout over uncommitted work), the
commit subject format and trailer, an explicit `model` on every Agent call (plus
`effort` for built-in agent types), no worktrees, and no private cargo target
directories.

## Read Before The Action

Read this file and your runtime adapter first (`.agents/adapters/claude.md` in
Claude Code, `.agents/adapters/antigravity.md` in Antigravity). Before each concrete
action, load every authority named by its matching row. Classify only that
next action; if it is unclear, keep it read-only and use the research row
until it is classified. Reuse authorities already read this session when
their files have not changed. Area rules in `.claude/rules/` load by path;
`.agents/adapters/antigravity.md` maps the same rules for Antigravity.

| Action | Required authority |
| --- | --- |
| Edit source/config/docs/memory; add or commit | `.agents/shared/core-rules.md` |
| Commit to Lore (main session after each commit on `master`; git copy after a Lore agent step) | `.agents/shared/core-rules.md` **Lore commits**; `lore-commit` skill |
| Research APIs/usages/data flow/overlap; navigate Rust | `.agents/shared/research-navigation.md`; `code-navigation` skill |
| Write/review a plan | `.agents/shared/research-navigation.md`; `.agents/shared/planning-dispatch.md`; `research-plan-present` skill |
| Implement/delegate a step | `.agents/shared/core-rules.md`; `.agents/shared/planning-dispatch.md`; `implementation-dispatch` skill |
| Review a diff/commit or triage review findings | `.agents/shared/planning-dispatch.md`; `diff-review` skill |
| Touch `core/`, `modules/`, `api/`, `cmd/`, `demos/`, `tools/`, or `weles/` | `.agents/shared/gamebackend.md`; for a new module, the `add-game-module` skill |
| Run, or delegate a step that runs, `verifyctl` (`verifyctl test`) or `devctl` | `safe-verification` skill; `.agents/shared/gamebackend.md` **One test rollout at a time**; `docs/reference/testing.md` |
| Build or change admin UI | `mockup-implementation` skill |

Durable technical references live in `docs/reference/`; workflow policy lives
in `.agents/`. Do not invent APIs, tools, models, or paths.

## Non-Negotiables

- At most one Postgres-touching rollout at a time on the machine (`devctl up`,
  `verifyctl`, `splitproof`, ad-hoc tests as `verifyctl test -- <args>`), held by
  the machine rollout lock; a bare `cargo test` is denied. Builds may run in
  parallel in different slots. Check for an active fleet before launching another.
- No module→module imports, every domain module boots as `cmd/<name>-svc`,
  and a schema/event contract break is a forward migration that keeps the live
  host's data, written per change with the owner's go (no DROP on the host) — no
  dual-writes or long-lived data-migration bridges.
