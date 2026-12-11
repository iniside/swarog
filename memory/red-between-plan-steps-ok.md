---
name: red-between-plan-steps-ok
description: "A self-check or test that is red between steps of one plan is fine until the plan ends; not a finding, no reordering"
metadata:
  node_type: memory
  type: feedback
  originSessionId: d205639d-e516-405a-901f-a9cfc6e42c3f
  modified: 2026-12-11T21:47:41.581Z
---

A gate that is red between steps of one plan is fine: for example, cmd/<name>-svc existing before its checkmodules or fleet entry. It only has to be green when the plan ends.

**Why:** the owner said 2026-12-11 (tracker F1.1): "bez znaczenia dopoki nie skonczymy moga byc czerwone".
**How to apply:** don't raise it to the owner as a structural finding, and don't propose step reorders for it. Still check the gate is green at the plan's end. Related: [[no-per-step-golden-bless]].
