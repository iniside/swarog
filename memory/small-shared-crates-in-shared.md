---
name: small-shared-crates-in-shared
description: "Small crates shared by several workspace members go in shared/<name>/, never under api/ or inside another crate"
metadata:
  node_type: memory
  type: feedback
  originSessionId: d205639d-e516-405a-901f-a9cfc6e42c3f
  modified: 2026-12-13T15:45:24.152Z
---

Small shared helper crates (e.g. lorefragment, the Lore fragment decoder used by portal and modules/lorehub) live in `shared/<name>/` as their own top-level crate; archcheck classifies them as Kind::Shared (rule 24: no workspace deps except other shared crates, no runtime).

**Why:** 2026-12-13 I put the shared decoder under api/<module>/fragment; the owner was angry — api/ is for module contracts, and a shared leaf crate should be plainly separate.

**How to apply:** when a plan needs code shared between members that is not a module contract, create `shared/<name>/`. Do not hide it under api/, core/ or a module. See [[plan-steps-fit-one-agent]].
