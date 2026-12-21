---
name: verify-repo-state-before-resuming
description: "After a gap or a compaction, read git log and the tracker before acting; context is a snapshot"
metadata:
  node_type: memory
  type: feedback
  originSessionId: 3dcd09ee-8844-4095-a44d-a83c5ff1a9f8
  modified: 2026-12-21T21:09:57.401Z
---

Before the first action of a resumed session run `git log --oneline` and check the plan's status in the tracker. If the head is not where the context left it, say so first.

**Why:** on 2026-09-06 I "continued" a rollout that had been finished for six days and 68 commits, and reported progress on it.

**How to apply:** the date jumping is the tell; an instruction such as "finish the rest" describes the owner's picture, not the repo.
