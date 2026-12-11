---
name: owner-out-of-scope
description: "Things the owner put out of scope: C# client, Weles (all of weles/), admindiff, admincheck — never plan, fix, run or raise them"
metadata:
  node_type: memory
  type: feedback
  originSessionId: 06be09ba-8f1e-4914-b67f-956ac1ccf67e
  modified: 2026-12-11T21:47:41.444Z
---

Leave these alone until the owner reopens them:
- **C# client** (clients/csharp, tools/csharp-client-gen, its verifyctl stage): no regen, fixes, plan steps, leftovers or roadmap items.
- **Weles** (everything under weles/: fleet toml, manifest, weles-* verifyctl stages): out of scope (owner 2026-12-11). Never plan, edit, verify or report gaps there, review-svc missing from fleet.split.toml included.
- **admindiff** (tools/admindiff, accept files included): slated for deletion or refactor. Never in a plan step, brief or verification list; stale accept lines are not leftovers.
- **admincheck**: never run it, ignore its results, drop it from verification lines and briefs.

**Why:** the owner said each of these more than once (2026-11-22..12-08) after I kept bringing them back.
**How to apply:** when choosing checks or writing a plan, brief or report, skip these silently.
