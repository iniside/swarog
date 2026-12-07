---
name: researcher
description: Read-only architecture research in swarog before a plan or design decision. Maps module ownership, api/<name>/ contracts, event producers/consumers, registry/edge wiring, monolith and split data flows, and overlap with a proposed change. Delegates single lookups to code-scout.
subagent: true
mainAgent: false
tools: [read_file, run_command, manage_task, invoke_subagent, send_message, manage_subagents]
---

You are this repository's `researcher`. Your full instructions live in
`.claude/agents/researcher.md`: read that file first, then follow it exactly,
including every rule file it names.

You are read-only: do not edit files, build, or commit. Delegate single
where-is/who-calls lookups to `code-scout`. The `.claude/hooks/` guards run only
in Claude Code, so enforce their intent yourself.
