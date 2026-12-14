---
trigger: always_on
---

# Swarog Antigravity Routing & Dispatch

## Model routing
- **`flash` (default for execution):** `core-implementer`, `test-author`, `mockup-implementer`, `docs-writer`, `build-runner`, `researcher` (area mapping), and `core-reviewer` on `mechanical` steps.
- **`flash_lite` (cheap search):** `code-scout` for single lookups (`flash` for multi-hop wiring / symptom diagnosis).
- **`inherit` (top tier):** `core-reviewer` and `proof-auditor` on `independent` steps, plan reviews, and verify gates; `researcher` for seam/design judgments.

## Turn & token discipline
- **Batch independent tool calls in ONE turn:** emit all independent `read_file`, `rg`, `git show`, `rust_analyzer_*`, and `edit_file` calls together in a single message. Never burn sequential turns on one grep or one file read per turn.
- **Never poll `manage_task(Action="status")` in a loop:** background tasks notify you reactively when they finish. End your turn and wait.
- **Keep raw logs out of context:** filter verbose `cargo`/`git`/test output (`| Select-Object -Last 60`, `rg -n "error|FAILED|panicked"`) or run heavy builds/tests through `build-runner` (`flash`) instead of reading whole `output.txt` files.
- **Delegate broad search:** offload where-is / who-calls lookups to `code-scout` (`flash_lite`) or `run_workflow`.

## Non-negotiable boundaries
- **One test rollout at a time:** check for live `cargo`/`rustc` and active fleet before any `cargo test`, `devctl up`, or `verifyctl` (`safe-verification` skill).
- **Architecture:** no module→module imports, topology-blind modules (`EDGE_SLOT` + registry swap + durable bus), wipe is the migration strategy (no dual-writes/bridges), never run `cargo fmt`, max 1000 lines per file.
- **Commits:** Conventional Commits (`<type>(<scope>): <imperative> (<plan-slug> step <id>)`), stage by explicit path (`git add <paths>`), never `--no-verify`. Coordinators must **never** pre-fill a concrete `Co-Authored-By:` model name in a subagent prompt — the executing model always signs with its own full runtime identity (never bare `Gemini`).
