---
name: reference-checkouts-location
description: "External source checkouts (Lore etc.) live in G:\\References\\<project>, never G:\\tmp or scratchpads"
metadata:
  node_type: memory
  type: feedback
  originSessionId: 9570e57a-08e4-4e5a-b854-e693d5fd8c3d
  modified: 2026-12-08T10:26:47.268Z
---

Clone or download any external project used as a reference (Lore source, upstream libs) into `G:\References\<projectname>` (e.g. `G:\References\lore`), one folder per project. Not G:\tmp, not session scratchpads.

**Why:** owner 2026-12-08 — checkouts scattered under G:\tmp and scratchpads got lost after every session and were re-fetched.

**How to apply:** before fetching a reference, look in G:\References first; reuse and `git fetch`/checkout the needed tag there. Read-only use; never build Swarog against it. Related: [[lore-integration-decisions]].
