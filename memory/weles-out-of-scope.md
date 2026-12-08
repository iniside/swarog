---
name: weles-out-of-scope
description: "Weles (and its verifyctl stages) is out of scope — don't raise or offer fixes for weles gate failures"
metadata:
  node_type: memory
  type: feedback
  originSessionId: 9570e57a-08e4-4e5a-b854-e693d5fd8c3d
  modified: 2026-12-08T14:21:29.845Z
---

Weles is out of scope for current work: don't report its red verifyctl stages (e.g. weles-managed-gateway) as decisions or offer to fix them.

**Why:** owner 2026-12-08: "Weles jest poza zakresem. Juz mowilem." — they had said it before and I raised it again.

**How to apply:** when a verify run fails only in weles-* stages, note it in one line at most and move on; never put it on a decision list. Related: [[mini-orchestrator-native-no-containers]], [[csharp-client-after-contract-is-final]].
