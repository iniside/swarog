---
name: no-per-step-golden-bless
description: "no per-step or per-phase golden bless/verifyctl; goldens + verifyctl once at the end of the whole feature (tracker: after F1)"
metadata:
  node_type: memory
  type: feedback
  originSessionId: d205639d-e516-405a-901f-a9cfc6e42c3f
  modified: 2026-12-12T15:32:36.752Z
---

While a plan keeps adding features, steps run only `cargo test` of the crates they touch. Generated goldens (contract golden, input-fields golden, public-api baselines of generated contracts) are regenerated once and verifyctl run once, at the end of the whole feature, with the diff hand-checked. For the agent tracker that means once after F1 is finished, not in each phase plan (F1.2 dropped it; F1.3 has no such step).

**Why:** owner, 2026-12-10 (lore-portal-review): a per-step bless only re-records the diff and costs time. Owner 2026-12-12: "nie ma sensu dopoki nie skonczymy F1".

**How to apply:** don't put a bless/verifyctl step in a tracker phase plan; a phase plan's exclusions say "goldens and verifyctl once at the end of F1". A hand-edited public-api baseline of core/controlplane still regenerates in the same commit. Related: [[check-tests-cover-every-touched-crate]], [[splitproof-only-after-code-is-final]].
