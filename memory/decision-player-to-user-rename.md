---
name: decision-player-to-user-rename
description: "2026-12-11 owner decided the player→user rename runs now, before tracker F1.1, further lore work and the tokio-postgres sweep; full scope, wipe OK"
metadata:
  node_type: memory
  type: project
  originSessionId: 71f2761a-d040-4690-bb88-a7a64582cfac
  modified: 2026-12-11T09:07:08.588Z
---

Owner, 2026-12-11: the `player` → `user` rename runs now — after the open lore-portal-review work closes, before tracker F1.1, further lore features and the sqlx→tokio-postgres sweep.

- Wipe is fine, Hetzner host included: "the whole lore hosting goes to the bin at live deployment anyway; now it is only tests".
- Scope is everything: fields, columns, tables, types, topics (`player.*`), subscription ids, `AuthReq::Player` / `auth = "player"`, "player ops" naming, macros, gates.
- Keep `player` only where it is the real game domain; where both words fit, prefer `user`.

**Why:** every new feature (lore, review, tracker) adds more `player` surface and durable ids; doing it before the sweep means SQL is rewritten once.
**How to apply:** new code written before the rename lands should not add fresh `player` names where avoidable; plan the sweep and the module file split after it. Related: [[hetzner-test-host]], [[owner-out-of-scope]].
