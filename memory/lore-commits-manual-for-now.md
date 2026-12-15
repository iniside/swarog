---
name: lore-commits-manual-for-now
description: "F1.16 decision 4 deferred — for now new swarog commits go to Lore by hand with the lore CLI, each with git-commit/git-date trailers"
metadata:
  node_type: memory
  type: project
  originSessionId: f80029a2-1578-438b-b394-768fb5c7c628
  modified: 2026-12-15T09:02:02.938Z
---

2026-12-15: the owner deferred F1.16 decision 4 (how new commits reach Lore) until after some experiments. For now: after each git commit, commit the same change to Lore directly with the lore CLI in G:/Projects/swarog (the checkout is the Lore instance): `lore stage <paths>`, `lore commit "<msg>"`, `lore push`.

**Why:** the owner wants to try manual Lore commits first before choosing between them and running lore-import after each commit.

**How to apply:** end every Lore message with `git-commit: <full sha>` and `git-date: <%aI>` lines (the import format). lore-import reads the newest revision's trailer and errors if it is missing, so a manual commit without the trailer breaks any later import. Stage only the files the git commit changed; untracked local junk (launch.json, pyc) stays out. Related: [[decision-sweep-before-lore-deploy]].
