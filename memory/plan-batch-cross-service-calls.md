---
name: plan-batch-cross-service-calls
description: "when planning, a per-row or per-item call to another service is a defect; plan one batch op"
metadata:
  node_type: memory
  type: feedback
  originSessionId: cd1cf177-82f5-4875-9ed2-d1a945d82a27
  modified: 2026-12-10T18:15:48.762Z
---

The "Fewest round trips per request" rule (.agents/shared/gamebackend.md) is about the
database, but the owner applies it to service calls too: never plan one op call per listed
row or item, plan a batch op that takes the set.

**Why:** lore-portal-review Step 8b planned one review.list per repository row (up to 1000)
and so drained gateway-svc's shared per-IP rate limit in the split; the owner had to point at
the rule (2026-12-10) and a batch op became Step 8c.

**How to apply:** when a plan step fans out over a list, check the real list size (caps,
paging) and design one batch op per page; review plans for this.
