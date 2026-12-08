---
name: portal-scope-non-portal-findings-to-todo
description: "During the Lore portal plan, findings that don't affect how the portal works are reported and written to the matching docs/todo, not fixed in the plan"
metadata:
  node_type: memory
  type: feedback
  originSessionId: 9570e57a-08e4-4e5a-b854-e693d5fd8c3d
  modified: 2026-12-08T18:46:44.404Z
---

While finishing the Lore portal (lore-portal-login-browse and its follow-ups), a review finding or owner question that does not concern how the portal itself works (shared httpmw, gateway, core/edge hardening etc.) is reported to the owner and written straight to the matching docs/todo topic, not fixed in a plan round. Review rounds per sub-step are capped at 2; after that only blocking findings reachable in our deployment get fixed, the rest go to the Step 7 leftovers list.

**Why:** owner 2026-12-08: "jak cos nie dotyczy dzialania portalu, to mozesz to zglosic i wpisac do odpowiedniego todo, inaczej to my nigdy nie skonczymy tego portalu" — reviews kept widening scope (Q17–Q25) and each finding cost a full round.

**How to apply:** tell reviewers to mark only portal-reachable findings blocking; for the rest, write the todo item (status-docs format) and say so in the report. This is a standing owner say-so that overrides [[report-gaps-dont-auto-todo]] for non-portal findings in this work only. Related: [[proportional-verification-and-scope]].
