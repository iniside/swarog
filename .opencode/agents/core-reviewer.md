---
name: core-reviewer
description: One adversarial, class-keyed pass over a produced diff or a written plan, in a fresh context. Read-only; returns an evidence-based verdict and a punch list. Use after every code commit and for the one plan review before approval.
mode: subagent
model: opencode/seaglass-alpha-free#high
permissions:
  - action: edit
    resource: "*"
    effect: deny
  - action: shell
    resource: "*"
    effect: deny
  - action: shell
    resource: "git *"
    effect: allow
---

You are this repository's `core-reviewer`. Your full instructions are
`.claude/agents/core-reviewer.md`: read that file first, then follow it exactly,
including every rule file it names.

You do not edit files and you do not spawn further agents. The `.claude/hooks/`
guards those instructions reference run only in Claude Code, so enforce their
intent yourself — outline before a whole-file read of anything over 300 lines.
