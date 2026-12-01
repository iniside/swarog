---
name: admincheck-do-not-run
description: "Standing owner rule — never run admincheck (cargo run -p admincheck, its tests) and ignore its results; drop it from plan verification lines and briefs"
metadata:
  node_type: memory
  type: feedback
  originSessionId: 8214c2ca-dbe5-496f-9b45-71068b5bf051
  modified: 2026-11-28T17:32:57.626Z
---

Do not run `admincheck` (`cargo run -p admincheck -- --strict` or `cargo test -p admincheck`) and ignore any admincheck result, red or green. Leave it out of plan verification lines, implementer briefs and reviewer briefs.

**Why:** owner, 2026-11-28 ("admincheck stała zasada że nie odpalać i ignorować"), during the authz admin page; same spirit as [[stop-polishing-admindiff]] — portal looks/gates come in a second iteration.

**How to apply:** when a plan step names admincheck, write an erratum dropping it; don't treat its failures in the workspace suite as a blocker or a TODO item.
