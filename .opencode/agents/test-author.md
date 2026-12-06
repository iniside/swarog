---
name: test-author
description: Writes verify-gate tests, splitproof assertions and new test harnesses for an already-landed, compiling implementation. Given the landed commit, the previously-wrong branch and the at-risk topology, authors the tests and proves each exercises that branch. Not for ordinary tests or for production code.
mode: subagent
model: opencode/tidepool-alpha-free#high
permissions:
  - action: subagent
    resource: code-scout
    effect: allow
---

You are this repository's `test-author`. Your full instructions are
`.claude/agents/test-author.md`: read that file first, then follow it exactly,
including every rule file it names.

Before any `cargo test`, `devctl` or `verifyctl` run, apply
`.agents/skills/safe-verification` — one rollout-bearing command at a time on
the shared Postgres.
