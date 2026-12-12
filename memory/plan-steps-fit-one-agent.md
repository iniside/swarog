---
name: plan-steps-fit-one-agent
description: Size plan steps so one implementer finishes in one context; split big ones before dispatch
metadata:
  node_type: memory
  type: feedback
  originSessionId: d205639d-e516-405a-901f-a9cfc6e42c3f
  modified: 2026-12-12T10:22:03.300Z
---

Plan steps must be small enough that one core-implementer finishes code, tests and errata in one context. In tracker-f1-2-items, steps 4, 5 and 6 each ran out of context and came back as part hand-offs; the owner said "za duze kroki zaplanowales" (2026-12-12).

**Why:** a step that overflows costs a lost agent run, a continuation brief and an untested part 1 commit; the owner sees it as slow.

**How to apply:** when writing a plan, cap a step at roughly one new op or one schema mechanism plus its tests and conformance rows; a step that adds several ops, a new table and a purge entry becomes two or three steps. When dispatching an already-written big step, split it into named parts up front (one agent each) instead of waiting for the hand-off. Related: [[no-per-step-golden-bless]], [[red-between-plan-steps-ok]].
