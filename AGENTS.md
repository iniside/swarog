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
commit subject format and trailer, an explicit `model` on every Agent call, no
worktrees, no private cargo target directories, no recursive shell greps, and
`verifyctl test` instead of a bare `cargo test`.

## Read Before The Action

The process is plan, approval, LoreHub merge requests, one review each
(`.agents/shared/planning-dispatch.md`). Your runtime adapter is
`.agents/adapters/claude.md` in Claude Code and `.agents/adapters/antigravity.md`
in Antigravity. Before an action, read the authority in its row unless you
already have it this session. Area rules in `.claude/rules/` load by path;
`.agents/adapters/antigravity.md` maps the same rules for Antigravity.

| Action | Required authority |
| --- | --- |
| Edit source/config/docs/memory; add or commit | `.agents/shared/core-rules.md` |
| Commit to Lore (main session after each commit on `master`; git copy after a Lore agent step) | `.agents/shared/core-rules.md` **Lore commits**; `lore-commit` skill |
| Search the code; owner decisions research may not reopen | `code-navigation` skill; `.agents/shared/research-navigation.md` |
| Write/review a plan | `research-plan-present` skill; `.agents/shared/planning-dispatch.md` |
| Implement/delegate a step | `.agents/shared/core-rules.md`; `.agents/shared/planning-dispatch.md`; `lore-merge-request` skill |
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
