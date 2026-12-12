---
name: decision-portal-acts-as-lore-client
description: "2026-12-12 owner — the Lore portal may call Lore write RPCs (Lock/Unlock now, other CLI ops when needed) with the user's exchanged token"
metadata:
  node_type: memory
  type: project
  originSessionId: cd1cf177-82f5-4875-9ed2-d1a945d82a27
  modified: 2026-12-12T08:40:29.773Z
---

Owner decision 2026-12-12: the portal should be able to lock and release files through Lore's LockService with the user's own repository token, and to do any other Lore CLI operation that a thin client can do, each one added when we decide it is needed. This replaces the 2026-12-10 ruling "locks are read-only in the portal".

**Why:** the portal already exchanges the user's login token for the same per-repository token the CLI gets (accounts RFC 8693 exchange, authz asked for the user); loreserver checks only iss/aud/typ/resources, not client_id, so the portal has the user's exact rights. The read-only limit was scope, not a technical one.

**How to apply:** treat portal → loreserver write calls as allowed (no new seam question). Each new op still needs: the same Resource/hash the CLI builds (locks), awareness that Swarog's copy (lore.locks, review events) lags until the bridge stream/reconcile, and one chosen path where Swarog already has an op (e.g. branch protection via lore.protect). Workspace ops (commit, real merge) need revision building — see the Merge todo. Related: [[hetzner-test-host]].
