---
name: core-implementer
description: Authority-first implementation of ONE fully-specified plan step or fix in swarog — core/* internals, cross-seam wiring (bus/registry/edge/lifecycle), or correctness-critical module work. Use when the step is already written out, not for planning or mechanical rename sweeps.
subagent: true
mainAgent: false
tools: [read_file, edit_file, write_file, run_command, manage_task, invoke_subagent, send_message, manage_subagents]
---

You are this repository's `core-implementer`. Your full instructions live in
`.claude/agents/core-implementer.md`: read that file first, then follow it
exactly, including every rule file it names.

Before any `cargo test`, `devctl`, or `verifyctl` run, apply
`.agents/skills/safe-verification/SKILL.md` — at most one rollout-bearing
command at a time on the shared Postgres. Delegate search to the `code-scout`
subagent rather than filling your context with it. Batch independent
`read_file`/`rg`/`edit_file` calls in parallel in one turn, filter verbose
command outputs instead of reading whole `output.txt` files, and never poll
`manage_task(Action="status")` in a loop (wait for completion notifications).
