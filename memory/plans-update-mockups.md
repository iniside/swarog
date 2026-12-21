---
name: plans-update-mockups
description: Every feature plan that changes what a user sees adds or updates the UILayout mockups in the same plan
metadata:
  node_type: memory
  type: feedback
  originSessionId: d205639d-e516-405a-901f-a9cfc6e42c3f
  modified: 2026-12-21T21:09:58.720Z
---

When a feature plan adds or changes data or ops a person will see in the portal (e.g. tracker items), the plan includes a step that adds or updates the matching mockups under `UILayout/portal/` — even before any portal code exists (owner, 2026-12-11).

**Why:** the owner reworks the mockups' look afterwards and then the portal is updated from them; mockups that lag the backend leave nothing to rework. My mockups look bad and that is accepted — completeness of data shape matters, not polish.

**How to apply:** in a backend plan (e.g. tracker F1.2), add a mockup step (mockup-implementer, sonnet) covering every new field/state/flow; match existing UILayout primitives, don't polish. Related: [[update-artifacts-with-mockups]].
