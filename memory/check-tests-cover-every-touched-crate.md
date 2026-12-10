---
name: check-tests-cover-every-touched-crate
description: "before sending an implementer's commit to review, match its test runs against every crate in git show --stat, api/* contract crates included"
metadata:
  node_type: memory
  type: feedback
  originSessionId: cd1cf177-82f5-4875-9ed2-d1a945d82a27
  modified: 2026-12-10T16:12:35.951Z
---

Before dispatching a review on an implementer's commit, compare the crates it ran `cargo test` on with every crate in `git show --stat` — especially `api/<module>/api` and `api/<module>/events` contract crates. Missing one sends the commit back to the implementer, not to review. Every brief names all crates to test, contract crates included. Retry/idempotency/purge choices are checked against `.agents/shared/gamebackend.md` in the brief, not left to review.

**Why:** lore-portal-review step 4 (ca9145ed, 2026-12-10) landed with `api/review/api` tests red and a wrong `#[retry_safe]`; only the reviewer caught it and the owner was rightly angry that a step could not land clean.

**How to apply:** every implementation dispatch and every hand-off check. Related: [[splitproof-only-after-code-is-final]].
