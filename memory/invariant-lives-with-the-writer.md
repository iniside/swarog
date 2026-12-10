---
name: invariant-lives-with-the-writer
description: A rule guarding a write lives in the module that does the write; plan review checks no invariant is split across two modules
metadata:
  node_type: memory
  type: feedback
  originSessionId: 9570e57a-08e4-4e5a-b854-e693d5fd8c3d
  modified: 2026-12-09T22:53:18.199Z
---

A rule that must hold across a write (e.g. "the last owner cannot be removed") is enforced inside the transaction of the module that performs the write, not by a lock in a calling module around a remote call. When the rule is the caller's domain, the writer exposes a generic guard parameter (authz `keep: Option<action>` on its checked grant/revoke, 2026-12-09) and the caller passes its policy.

**Why:** lore-my-repositories Step 4 (2026-12-09) put the last-owner rule in lore with a lore advisory lock held while calling authz; in the monolith both share one pool, so ~10 concurrent member writes starve every module. Found only after two review rounds; the owner called Step 4 "rozjechany" (7+ commits for one step).
**How to apply:** at plan review, for every invariant ask "which module writes the state it protects?" — if it differs from the module checking it, redesign before dispatch. Also cut plan steps so one step is a few ops, and settle every decision's precise wording with the owner before the step starts, never in mid-step errata. Related: [[plans-specify-invariants-not-prose-code]], [[core-failure-taxonomy]], [[split-implementer-tasks-small]].
