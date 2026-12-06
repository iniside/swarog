---
name: latest-dependency-versions
description: Owner standing rule - use the newest versions of dependencies; upgrade ours instead of carrying two majors
metadata:
  node_type: memory
  type: feedback
  originSessionId: c7cf792c-f7aa-4c4f-a03f-8d550d3f84d7
  modified: 2026-12-06T07:10:29.593Z
---

Standing owner rule ("zasada stala, najnowsze wersje", 2026-12-06): Swarog uses the newest stable version of its dependencies. When a new dependency (e.g. Lore's `lore` crate) brings a newer major of something we use, upgrade ours to it; never keep two majors side by side. First case: Lore v0.15.0 pulls axum 0.8, so our axum 0.7 goes to 0.8 (with axum-extra and axum-server to match) instead of a second axum in the tree.

**Why:** the owner said it outright when the portal merge research listed axum 0.8 next to our 0.7 as a cost; same stance as [[postgres-latest-version]].
**How to apply:** don't list "a second major in the tree" as an option or a cost; plan the upgrade of ours. Verify the actual latest version before acting. The `dep-invariants` verify stage keeps one axum. Related: [[lore-integration-decisions]].
