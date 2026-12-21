---
trigger: always_on
---

# Swarog Antigravity Routing & Dispatch

## Model routing
- **`flash` (default for execution):** `core-implementer`, `test-author`, `mockup-implementer`, `docs-writer`, `researcher` (area mapping), and `core-reviewer` on `mechanical` steps.
- **`flash_lite` (cheap search & build runner):** `code-scout` for single lookups (`flash` for multi-hop wiring / symptom diagnosis) and `build-runner`.
- **`inherit` (top tier):** `core-reviewer` and `proof-auditor` on `independent` steps, plan reviews, and verify gates; `researcher` for seam/design judgments.

## Turn & token discipline
- **Batch independent tool calls in ONE turn:** emit all independent `read_file`, `rg`, `git show`, `rust_analyzer_*`, and `edit_file` calls together in a single message. Never burn sequential turns on one grep or one file read per turn.
- **Never poll `manage_task(Action="status")` in a loop:** background tasks notify you reactively when they finish. End your turn and wait.
- **Always run builds, tests, clippy, and verify via `build-runner` (`flash_lite`):** never run `cargo build`/`check`/`clippy`/`test`, `verifyctl`, or `devctl` directly in the main session or an implementer — delegate to `build-runner` so raw logs never bloat context or create `output.txt` dumps. Coordinators must **never** forbid `core-implementer`, `test-author`, or `docs-writer` from spawning `build-runner` or `code-scout` (no "Do NOT spawn child subagents" on implementation lanes) and must not take over their builds/tests/commits.
- **Delegate broad search & cap direct reads:** never explore the codebase with dozens of `read_file` calls in the main session or an implementer — offload open where-is / who-calls / survey lookups to `code-scout` (`flash_lite`) or `run_workflow`, and pass `StartLine`/`EndLine` (≤ 300 lines) on long files (`hooks/pre_read_file.py` enforces both).

## Non-negotiable boundaries
- **One test rollout at a time:** at most one Postgres-touching rollout (`devctl up`, `verifyctl`, `splitproof`, ad-hoc tests as `verifyctl test -- <args>`) on the machine, held by the machine rollout lock; no bare `cargo test`; builds may run in parallel in different slots; check for an active fleet before another rollout (`safe-verification` skill). To wipe a stale local dev schema, use `powershell -NoProfile -File scripts/db-wipe-schema.ps1 <schema>` (never inline `$env:PGPASSWORD=...; & psql.exe ... DROP SCHEMA`).
- **Architecture:** no module→module imports, topology-blind modules (`EDGE_SLOT` + registry swap + durable bus), no DROP on the live host: a schema break is an owner-approved forward migration, a new column an `ADD COLUMN IF NOT EXISTS` through `lifecycle::Ddl::migration` (no dual-writes/bridges), format only with `cargo fmt -p <package>` (never `--all`), max 1000 lines per file.
- **Commits:** Conventional Commits (`<type>(<scope>): <imperative> (<plan-slug> step <id>)`), stage by explicit path (`git add <paths>`), never `--no-verify`. Subagents commit their own work (coordinators do not take over commits), running `git add <paths>` and `git commit -m ... -m ...` as **two separate plain commands** (no `;` or `$LASTEXITCODE`, so `Always Allow` prefix matching works). Coordinators must **never** pre-fill `Co-Authored-By:` in a subagent prompt — the executing model adds its own model slug (never bare `Gemini`).
- **Tracker CLI & Lore:** binary is `tracker` on PATH, else `.\target\release\tracker.exe` (or `.\target\debug\tracker.exe`; in PowerShell 5.1 prefer the `.exe` over the `sh` shim). Antigravity sets `ANTIGRAVITY_ROOT_CONVERSATION_ID` automatically so subagents share the root session's claims/slots; slot settings live in `config.json` (`tracker slot config`). Commands touching `%APPDATA%\swarog-tracker`, `G:\lore-work`, or the gateway/Lore network need `BypassSandbox: true` in `run_command`; keep builds/tests sandboxed. Main-session commits use `tracker main commit` (`lore-commit` skill); synced plan steps use `lore-merge-request`.
