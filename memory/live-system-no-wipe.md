---
name: live-system-no-wipe
description: 2026-12-15 owner - no more wipes of the live Lore/tracker on Hetzner; schema changes migrate data; plans and issues for this work live in the tracker
metadata:
  node_type: memory
  type: project
  originSessionId: f80029a2-1578-438b-b394-768fb5c7c628
  modified: 2026-12-15T09:20:18.251Z
---

2026-12-15, the owner, while we were planning the "repository = project 1:1" change: "nie bedzie wipe. bedziesz operowac na zywym organizmie. Tzn. ze ten plan, issues trafia do trackera."

This replaces the earlier rule (2026-12-12) that a schema break means DROP + boot fresh. That rule was in force until the owner said otherwise, and this is that word for the live system.

**Why:** dogfooding has started. The tracker on swarog.arcx.dev holds real data, and Lore holds the swarog history (F1.16).

**How to apply:**
- A schema change to a live module (tracker, lorehub, review, accounts and the others on the host) needs a forward migration that keeps the existing rows. Never use DROP SCHEMA on the host.
- Write the plan for such work as a tracker doc (`tracker doc sync`) and the work items as tracker items in the live project. This needs a logged-in tracker profile.
- AGENTS.md still states the DROP rule. Fix the docs as part of the first migration plan.

Related: [[lore-commits-manual-for-now]], [[hetzner-test-host]].
