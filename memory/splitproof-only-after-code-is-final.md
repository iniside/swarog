---
name: splitproof-only-after-code-is-final
description: "Heavy gates (goldens, verifyctl, splitproof) run once at the end of a feature, after review and the owner's live test on Hetzner"
metadata:
  node_type: memory
  type: feedback
  originSessionId: ba09ec16-ad8e-4eff-b973-d5b805fe010b
  modified: 2026-12-21T21:09:56.946Z
---

Order at the end of a feature: code merged and reviewed, deploy to the Hetzner host, the owner clicks through it, then goldens, verifyctl and one splitproof. During the feature a step runs only the tests of the crates it touches.

- A gate that is red between steps of one plan is fine; it is green when the plan ends. Not a finding, no reordering for it.
- No bless or verifyctl per step. A hand-edited public-api baseline of core/controlplane is the exception: it goes in the same commit.
- No splitproof while a review fix or an owner decision is still open.

**Why:** the owner objected to a splitproof of a tree about to change (2026-11-24) and to per-step blessing (2026-12-10, 2026-12-12). The 2026-12-11 live test found missing entry points, an API-key policy gap and raw ids that no automated test could see: "dlatego najpierw robimy live test a potem dopiero te ciezkie automatyczne testy".

**How to apply:** put the steps in this order when writing the plan. Related: [[hetzner-test-host]], [[check-tests-cover-every-touched-crate]].
