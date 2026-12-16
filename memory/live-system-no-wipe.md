---
name: live-system-no-wipe
description: "2026-12-15 owner - no more wipes on Hetzner; open consequence: sweep Step 23a host DROP of asyncevents must become a forward migration"
metadata:
  node_type: memory
  type: project
  originSessionId: f80029a2-1578-438b-b394-768fb5c7c628
  modified: 2026-12-16T22:12:52.243Z
---

2026-12-15, the owner, while we were planning the "repository = project 1:1" change: "nie bedzie wipe. bedziesz operowac na zywym organizmie. Tzn. ze ten plan, issues trafia do trackera."

This replaces the earlier rule (2026-12-12) that a schema break means DROP + boot fresh. That rule was in force until the owner said otherwise, and this is that word for the live system.

**Why:** dogfooding has started. The tracker on swarog.arcx.dev holds real data, and Lore holds the swarog history (F1.16).

**How to apply:**
- A schema change to a live module (tracker, lorehub, review, accounts and the others on the host) needs a forward migration that keeps the existing rows. Never use DROP SCHEMA on the host.
- Write the plan for such work as a tracker doc (`tracker doc sync`) and the work items as tracker items in the live project. This needs a logged-in tracker profile.
- The sqlx→tokio-postgres sweep plan (docs/plans/2026-12-06-1215-…) Step 23a still plans a local and host DROP of `asyncevents` for the widened `events_scan` index (decided 2026-12-13, before this rule). On the host that now needs a forward migration instead; raise it with the owner before Step 23a.

Rule text: core-rules **No Dual-Write, No Topology Branch, Wipe**. Related: [[hetzner-test-host]].
