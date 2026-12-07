# Antigravity Adapter

Read after `AGENTS.md`, alongside `claude.md`. This maps the repo's agent lanes
and path-scoped area rules onto Antigravity, which discovers workspace plugins
under `.agents/plugins/` and skills under `.agents/skills/` — it does not
automatically load `.claude/agents/` or `.claude/rules/`.

## The port

`.agents/plugins/swarog/` is a workspace-scoped plugin tracked in git:

- **`agents/<id>.md`** exists for each of the eight specialized agents, with
  the same `name` as `.claude/agents/<id>.md`. Each file carries Antigravity
  frontmatter (`subagent: true`, `mainAgent: false`, native `tools:`) plus a
  **pointer body** instructing the agent to read `.claude/agents/<id>.md` and
  follow it. The `.claude/agents/` file stays the single source of truth for
  the prompt.
- **`rules/<area>.md`** mirrors the path triggers of `.claude/rules/<area>.md`
  using Antigravity's `trigger: glob` frontmatter and a pointer body back to
  `.claude/rules/<area>.md`.
- **Skills** are already discovered natively from `.agents/skills/*/SKILL.md`
  and are not duplicated in the plugin.

A prompt or rule change in `.claude/agents/` or `.claude/rules/` propagates to
Antigravity automatically. Update `.agents/plugins/swarog/` only when adding or
removing an agent/rule file, changing an agent's tool set, or changing a rule's
path globs.

## Models

Antigravity's `invoke_subagent` accepts `Model` tiers (`inherit`, `pro`,
`flash`, `flash_lite`) rather than Claude slugs (`opus`, `fable`, `sonnet`,
`haiku`). Map the lanes from `claude.md` as follows:

| Lane / Agent | `invoke_subagent` `Model` | Notes |
| --- | --- | --- |
| `core-reviewer`, `proof-auditor` | `pro` (or `inherit` if session is already top tier) | Review/audit stays on top tier (≥ author's tier) |
| `core-implementer`, `test-author` | `flash` default; `pro` / `inherit` only for complex `core/*` or cross-seam work | Default fast tier for routine implementation and tests |
| `mockup-implementer` | `flash` | UI / portal fidelity work |
| `researcher` | `flash` default (`pro` / `inherit` for design judgments) | Maps ordinary area research vs top-tier architectural calls |
| `docs-writer` | `flash` default (`pro` only for seam-judgment docs) | Prose lane |
| `code-scout` | `flash_lite` for single lookups; `flash` for multi-hop / diagnosis | Cheap search lane |

## Tool name mapping

Claude Code tool names in `.claude/agents/*.md` correspond to Antigravity tools:

- `Read`, `Glob`, `Grep` → `read_file` (+ `run_command` for search/git)
- `Edit`, `MultiEdit` → `edit_file`
- `Write` → `write_file`
- `Bash` → `run_command`, `manage_task`
- `Agent` → `invoke_subagent`, `send_message`, `manage_subagents`
- `WebSearch`, `WebFetch` → `search_web`

## Commit trailers

Follow `.agents/shared/core-rules.md` **Commit Message Format** and
`docs/reference/commit-format.md`. Set `Co-Authored-By:` to the executing
model's own identity in the session.

## What does not carry over

- **Hooks.** `.claude/hooks/` scripts (git safety, commit format, `view_guard`,
  `target_dir_guard`, `explicit_model_guard`) run only in Claude Code unless
  explicitly wired into `.agents/plugins/swarog/hooks.json`. Enforce their
  rules manually.
- **Effort as a first-class parameter.** `invoke_subagent` has no `effort:`
  parameter; tier selection is via `Model` only.
