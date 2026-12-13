---
name: decision-sweep-before-lore-deploy
description: "2026-12-13 owner: tokio-postgres sweep runs before the lore deploy; dropping asyncevents is fine, no index-rename workaround"
metadata:
  node_type: memory
  type: project
  originSessionId: 71f2761a-d040-4690-bb88-a7a64582cfac
  modified: 2026-12-13T12:31:58.968Z
---

Owner, 2026-12-13: the sqlx → tokio-postgres sweep (docs/plans/2026-12-06-1215-sqlx-to-tokio-postgres-and-function-sweep-plan.md) is done before the lore deployment. The widened `events_scan` index in Step 23a is handled by dropping the asyncevents schema and booting fresh, not by a renamed index or a column-probing DO block.

**Why:** pre-deploy data is test-only, so a wipe costs nothing; this is the existing DROP + boot fresh rule ([[drop-schema-rule-stays-for-now]]).

**How to apply:** order is player→user rename ([[decision-player-to-user-rename]]), then the sweep, then the lore deploy. Do not propose live-data-safe index migrations for the sweep; at Step 23a plan a local and host drop of `asyncevents` (existing DBs keep the old index because the DO block only creates it when missing, `core/asyncevents/src/store.rs:115`).
