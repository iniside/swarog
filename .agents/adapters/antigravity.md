# Antigravity Adapter

Read after `AGENTS.md`. This maps Swarog's agent lanes, path-scoped rules,
LSP MCP server, and safety hooks onto Antigravity, which discovers workspace
plugins under `.agents/plugins/` and skills under `.agents/skills/` — it does
not automatically load `.claude/agents/`, `.claude/rules/`, or `.claude/hooks/`.

## The workspace plugin (`.agents/plugins/swarog/`)

Tracked in git and auto-discovered by Antigravity:

- **`mcp_config.json`** — attaches `rust-analyzer-mcp` (`rust-analyzer` over
  MCP stdio) so agents get semantic Rust navigation (`rust_analyzer_definition`,
  `rust_analyzer_references`, `rust_analyzer_hover`, `rust_analyzer_symbols`,
  `rust_analyzer_diagnostics`).
  - Prerequisite on the machine: `rustup component add rust-analyzer` and
    `cargo install rust-analyzer-mcp`.
  - Never call `rust_analyzer_format` (Swarog forbids `cargo fmt` / auto-format)
    or mutating MCP tools from read-only lanes.
- **`hooks.json` + `hooks/pre_run_command.py`** — Antigravity `PreToolUse`
  guard on `run_command`. Reuses the pure check logic from `.claude/hooks/`
  (`git_safety_hook.py`, `target_dir_guard.py`, `grep_sweep_guard.py`) as the
  single source of truth, adapted to Antigravity's protojson contract and
  generic `Co-Authored-By:` trailers.
- **`agents/<id>.md`** — specialized subagents:
  - `code-scout` and `researcher` are **Antigravity-native** (tuned for MCP
    `rust-analyzer`, `rg`, and parallel tool batching without Claude-only
    `REPL` / `view_guard` boilerplate).
  - The remaining agents (`core-implementer`, `core-reviewer`, `proof-auditor`,
    `test-author`, `docs-writer`, `mockup-implementer`) carry Antigravity
    frontmatter plus a pointer body to `.claude/agents/<id>.md`.
- **`rules/<area>.md`** — mirrors `.claude/rules/<area>.md` via `trigger: glob`.
- **Skills** — discovered natively from `.agents/skills/*/SKILL.md`.

## Cheap, high-scale code search

Keep raw search noise out of the main session and implementation lanes:

1. **Single lookup or symptom diagnosis** → `invoke_subagent` on `code-scout`
   with `Model: "flash_lite"` (or `"flash"` for multi-hop wiring / diagnosis).
   Returns `path:line` anchors (`confirmed` via `rust-analyzer` MCP, or
   `grep-only` lower bound) without code dumps.
2. **Wide multi-module / multi-file research** → use Antigravity's
   **`run_workflow`** tool (Python `parallel(items, lambda x: agent(..., model="flash_lite", schema=...))`)
   so N cheap workers fan out concurrently with strict JSON schemas and only
   the aggregated anchor map enters the main context.
3. **Target files for implementation** — once `code-scout` / `researcher`
   returns the exact anchors, the implementer can read those target files
   cleanly without artificial 300-line slicing.

## Models

Antigravity's `invoke_subagent` and `run_workflow` accept `Model` tiers
(`inherit`, `pro`, `flash`, `flash_lite`) rather than Claude slugs (`opus`,
`fable`, `sonnet`, `haiku`):

| Lane / Agent | `Model` | Notes |
| --- | --- | --- |
| `core-reviewer`, `proof-auditor` | `pro` (or `inherit` if session is already top tier) | Review/audit stays on top tier (≥ author's tier) |
| `core-implementer`, `test-author` | `flash` default; `pro` / `inherit` only for complex `core/*` or cross-seam work | Fast tier for routine implementation and tests |
| `mockup-implementer` | `flash` | UI / portal fidelity work |
| `researcher` | `flash` default (`pro` / `inherit` for design judgments) | Area research vs top-tier architectural calls |
| `docs-writer` | `flash` default (`pro` only for seam-judgment docs) | Prose lane |
| `code-scout` | `flash_lite` for single lookups; `flash` for multi-hop / diagnosis | Cheap search lane |

## Tool name mapping

Claude Code tool names in `.claude/agents/*.md` correspond to Antigravity tools:

- `Read` → `read_file`
- `Grep`, `Glob` → `run_command` with scoped `rg` (or `code-scout` / `run_workflow`)
- `LSP` → `rust-analyzer` MCP tools (`rust_analyzer_*`)
- `Edit`, `MultiEdit` → `edit_file`
- `Write` → `write_file`
- `Bash` → `run_command`, `manage_task`
- `Agent` → `invoke_subagent`, `send_message`, `manage_subagents` (and `run_workflow` for fan-out)
- `WebSearch`, `WebFetch` → `search_web`

## Commit trailers

Follow `.agents/shared/core-rules.md` **Commit Message Format** and
`docs/reference/commit-format.md`. Set `Co-Authored-By:` to the executing
model's own identity in the session (e.g.
`Co-Authored-By: Gemini <noreply@google.com>`).

## What does not carry over from Claude Code

- **Effort as a first-class parameter:** `invoke_subagent` has no `effort:`
  parameter; tier selection is via `Model` only.
- **Claude-only soft guards:** `view_guard.py`, `scout_nav_guard.py`,
  `context_budget_guard.py`, and `explicit_model_guard.py` are intentionally
  not ported — search isolation is handled by `code-scout` (`flash_lite`) and
  `run_workflow` instead of per-read friction.
