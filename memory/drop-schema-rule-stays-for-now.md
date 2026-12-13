---
name: drop-schema-rule-stays-for-now
description: DROP SCHEMA + boot fresh stays the rule until the owner says to switch to migrations; keep building features
metadata:
  node_type: memory
  type: project
  originSessionId: d205639d-e516-405a-901f-a9cfc6e42c3f
  modified: 2026-12-13T09:52:53.367Z
---

The owner (2026-12-12) keeps the AGENTS.md "schema break = DROP + boot fresh" rule for now, despite decision G (dogfooding → migrations). They will say when to switch; until then we keep adding features.

**Why:** dogfooding (roadmap F1.8, formerly F6) hasn't started; changing the rule is the owner's call and timing.

**How to apply:** don't raise the migrations question again or plan migrations; plans may still prefer additive tables, but DROP is allowed. Related: [[decision-player-to-user-rename]].
