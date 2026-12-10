---
name: no-per-step-golden-bless
description: "during a feature plan, no per-step golden/baseline re-bless or verifyctl stages; regenerate goldens and run verifyctl once at the end"
metadata:
  node_type: memory
  type: feedback
  originSessionId: cd1cf177-82f5-4875-9ed2-d1a945d82a27
  modified: 2026-12-10T16:29:08.446Z
---

While a plan keeps adding features, steps run only `cargo test` of the crates they touch. Generated goldens (contract golden, input-fields golden, public-api baselines) are regenerated once and verifyctl run once, in the plan's last code/docs step, with the diff hand-checked.

**Why:** owner, 2026-12-10 (lore-portal-review): a per-step bless only re-records the diff, proves nothing about the new feature and costs time; the step-4 bug was caught by a plain cargo test, not by any verifyctl stage.

**How to apply:** when writing plans and step briefs, don't list per-step bless/verifyctl; put one regenerate-and-verify item in the closing step. Related: [[check-tests-cover-every-touched-crate]], [[splitproof-only-after-code-is-final]].
