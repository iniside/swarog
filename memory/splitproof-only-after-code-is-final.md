---
name: splitproof-only-after-code-is-final
description: start a splitproof rollout only when every code change it covers is landed, reviewed and live-tested by the owner on Hetzner
metadata:
  node_type: memory
  type: feedback
  originSessionId: ba09ec16-ad8e-4eff-b973-d5b805fe010b
  modified: 2026-12-10T23:03:34.819Z
---

Do not start a splitproof run (or a split-proof plan step) while earlier code steps still have open review-fixes or owner-decided follow-ups. Finish and review the code first, then run splitproof once against the final tree.

**Why:** 2026-11-24 the owner objected ("po jaka cholere wlaczyles ten caly splitproof jak nie bylo skonczone") when Step 19a's splitproof ran while Step 18 review-fixes and the full-payload copy change were still pending — the run proved a tree that was about to change and blocked cargo for the remaining code work.

**How to apply:** before dispatching any splitproof step, check that every earlier step in the batch is landed, reviewed, and has no pending fix or owner decision; queue the splitproof steps after.

**Live test first (2026-12-11):** for a user-facing feature plan, deploy to the Hetzner host and let the owner click through it before the workspace suite, splitproof, goldens and verifyctl. The 2026-12-11 live test found no MR entry points, an API-key policy gap and raw account ids as authors, none of which the automated tests could see. Owner: "dlatego najpierw robimy live test a potem dopiero te ciezkie automatyczne testy". Plans should order it that way from the start. Related: [[hetzner-test-host]], [[pgrep-check-must-gate-not-decorate]], [[verify-the-at-risk-path-not-the-safe-one]].
