---
name: lore-commits-plain-no-trailer
description: "Lore commits in swarog are ordinary commits, no git-commit/git-date trailer; Lore may come first (agent steps)"
metadata:
  node_type: memory
  type: feedback
  originSessionId: f80029a2-1578-438b-b394-768fb5c7c628
  modified: 2026-12-15T10:34:31.770Z
---

2026-12-15, owner (angry correction): "nie masz robic git-commit: line, masz po prostu commitowac do lore. lore moze byc pierwsze ... ten git-commit: byl tylko przy pierwszym sync."

**Why:** the trailer existed only for the one-time history copy by lore-import. I kept carrying it forward and then designed extra machinery (lore-revision trailers, lore-import changes) around it.

**How to apply:** after a git commit: lore stage <exact paths>, lore commit "<git message>", lore push. In Lore agent steps the implementer merges in Lore first, then the main session git-commits the same paths. Do not use lore-import as a sync check. Do not invent sync bookkeeping between git and Lore. Rule: core-rules **Lore commits**; skill lore-commit. Related: [[live-system-no-wipe]].
