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
  - Never call `rust_analyzer_format` (format with `cargo fmt -p <package>` instead)
    or mutating MCP tools from read-only lanes.
- **`hooks.json` + `hooks/pre_run_command.py`** — Antigravity `PreToolUse`
  guard on `run_command`. Reuses the pure check logic from `.claude/hooks/`
  (`git_safety_hook.py`, `target_dir_guard.py`, `grep_sweep_guard.py`) as the
  single source of truth, adapted to Antigravity's protojson contract and
  generic `Co-Authored-By:` trailers.
- **`agents/<id>.md`** — all 9 specialized subagents (`code-scout`,
  `researcher`, `core-implementer`, `core-reviewer`, `proof-auditor`,
  `test-author`, `docs-writer`, `mockup-implementer`, `build-runner`) are
  **Antigravity-native** and self-contained (tuned for MCP `rust-analyzer`,
  batched tool calls, and `safe-verification`, without Claude-only `REPL` /
  `view_guard` / pointer-stub overhead).
- **`rules/AGENTS.md`** (`trigger: always_on`) — injects compact routing,
  batching, boundary, and commit-trailer rules automatically into every session
  and subagent.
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

## Turn & token discipline

Every extra turn re-sends the full context window, so turn count and raw tool
output are the primary token cost:

- **Batch independent tool calls in ONE turn:** emit independent `read_file`,
  `rg`, `git show`, `rust_analyzer_*`, and `edit_file` calls together in a
  single message (or combine independent `rg` queries into one `run_command`).
  Never burn 5–10 sequential turns doing one grep or one file read per turn.
- **Never poll `manage_task(Action="status")` in a loop:** background tasks
  wake you reactively when they finish. End your turn and wait for the
  notification (`hooks/pre_manage_task.py` denies polling after 2 checks).
- **Never read whole truncated `output.txt` logs:** filter verbose `cargo`,
  `git`, or test output at the source (`| Select-Object -Last 60`,
  `rg -n "error|FAILED|panicked" <output.txt>`, or a narrow `StartLine`/`EndLine`
  in `read_file`) instead of dumping megabytes of log output into context.
- **Keep subagent context lean:** delegate broad lookups to `code-scout`
  (`flash_lite`) or `run_workflow` rather than reading 100+ files inside an
  implementation or review subagent.

## Models

Antigravity's `invoke_subagent` and `run_workflow` accept `Model` tiers
(`inherit`, `pro`, `flash`, `flash_lite`) rather than Claude slugs (`opus`,
`fable`, `sonnet`, `haiku`).

**Implementation vs review rule (owner, 2026-12-14):** every implementation step
runs on `flash` by default; complexity decides the **review** tier:

| Lane / Agent | `Model` | Notes |
| --- | --- | --- |
| `core-implementer`, `test-author`, `mockup-implementer`, `docs-writer` | `flash` | Default for all implementation, tests, UI and docs; escalate only if the owner asks |
| `core-reviewer`, `proof-auditor` on `independent` steps, plan reviews, or verify gates | `inherit` | Session's top tier for complex `core/*`, cross-seam contracts/wiring, stateful logic, and plan/gate reviews |
| `core-reviewer` on `mechanical` steps | `flash` | Routine pages, mockups, renames, straightforward wiring |
| `researcher` | `flash` default (`inherit` for seam/design judgments) | Area research vs top-tier architectural calls |
| `code-scout` | `flash_lite` for single lookups; `flash` for multi-hop / diagnosis | Cheap search lane |
| `build-runner` | `flash_lite` | Runs one cargo/verifyctl/devctl command and returns compact summary |

## Planning & step tags

When writing or updating a plan in Antigravity:

- Write the plan directly in `docs/plans/YYYY-MM-DD-HHMM-<kebab-topic>-plan.md`
  (Antigravity has no `.claude/plans/` scratch directory) and verify it with
  `tracker doc check <file>` before review and before presenting.
- Never write Claude model slugs (`opus`, `sonnet`, `haiku`, `fable`) or Claude
  `effort` tags (`low`/`medium`/`high`) in Antigravity plans.
- Tag step headings using Antigravity's model tier and the complexity tier
  (validated against `.agents/shared/plan-tags.toml`):
  - `[core-implementer, flash, independent]` — implemented on `flash`, reviewed
    on `inherit` (complex backend/contract/cross-seam/stateful steps).
  - `[core-implementer, flash, mechanical]` — implemented on `flash`, reviewed
    on `flash` (routine pages, wiring, mechanical edits).
  - `[mockup-implementer, flash, mechanical]` — UI mockups / templates on
    `flash` (reviewed on `flash` when code; visual check for static HTML).
  - `[test-author, flash, independent]` (or `mechanical` when copying a
    reference) — verify gates / splitproof on `flash`, audited on `inherit`.
  - `[docs-writer, flash]` — prose-only docs step (no review per shared rules).
- Plan review before approval always runs on `core-reviewer` with
  `Model: "inherit"`.
- For broad multi-angle research during planning, prefer 3 parallel `researcher`
  subagents on `flash` (or `run_workflow` for wide N-file fan-outs).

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
`docs/reference/commit-format.md`. Add a `Co-Authored-By:` trailer with your
own executing model slug (or full model name) and email — no fixed template,
just your real runtime model (never bare `Gemini`).

Coordinators must **never** pre-fill a `Co-Authored-By:` model in a subagent
prompt — leave it to the executing subagent so it signs with its real model.

## Tracker CLI & Lore

- **Binary & sandbox:** `tracker` on PATH, else `.\target\release\tracker.exe`
  (or `.\target\debug\tracker.exe`) from the repo root; in Windows PowerShell
  5.1 `tracker` on PATH may resolve to the Git Bash `sh` shim, so invoke the
  `.exe` explicitly there (or run from Git Bash). Pass `BypassSandbox: true` in
  `run_command` for `tracker` / `lore` commands because they access
  `%APPDATA%\swarog-tracker`, slots under `G:/lore-work` (and `G:/lore-stores`),
  and the gateway/LoreHub network; keep `cargo` and `verifyctl` builds/tests
  sandboxed.
- **Session key & shared slot config:** `tracker-cli` automatically picks up
  `ANTIGRAVITY_ROOT_CONVERSATION_ID` before `ANTIGRAVITY_CONVERSATION_ID`
  (`--session <id>` or `TRACKER_SESSION_ID` overrides), so subagents share the
  root session's claims, step baselines, and slot affinity. Slot settings are
  persisted in `%APPDATA%\swarog-tracker\config.json` via `tracker slot config`
  and shared across harnesses (no `.claude/settings.local.json` needed).
- **PowerShell 5.1:** `run_command` uses Windows PowerShell 5.1, so chain with
  `;` and `Set-Location <slot>; ...` instead of bash `&&` (`step finish` runs
  from `G:/Projects/swarog`). Write `--message-file` and `--paths-file` for
  `tracker main commit` as UTF-8 **without BOM** (`write_file` or
  `[System.IO.File]::WriteAllText(..., [System.Text.UTF8Encoding]::new($false))`),
  because `tracker` reads them without stripping a BOM.

## What does not carry over from Claude Code

- **Effort as a first-class parameter:** `invoke_subagent` has no `effort:`
  parameter; tier selection is via `Model` only.
- **Claude-only soft guards:** `view_guard.py`, `scout_nav_guard.py`,
  `context_budget_guard.py`, and `explicit_model_guard.py` are intentionally
  not ported — search isolation is handled by `code-scout` (`flash_lite`) and
  `run_workflow` instead of per-read friction.
