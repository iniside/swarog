---
name: check-tests-cover-every-touched-crate
description: "Before review, the test runs must cover every crate in the diff, api/* contract crates included"
metadata:
  node_type: memory
  type: feedback
  originSessionId: cd1cf177-82f5-4875-9ed2-d1a945d82a27
  modified: 2026-12-21T21:09:57.169Z
---

Before sending a merge request to review, compare the crates that were tested with the crates in the diff, `api/<module>/api` and `api/<module>/events` included. One missing goes back to the implementer, not to the reviewer.

**Why:** lore-portal-review step 4 (ca9145ed, 2026-12-10) landed with red `api/review/api` tests and a wrong `#[retry_safe]`; only the reviewer caught it.

**How to apply:** at every submit. Related: [[splitproof-only-after-code-is-final]].
