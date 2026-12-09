---
name: lore-admin-access-ux-decisions
description: "2026-12-08 owner decisions for Lore repo access in the admin panel: per-repo grants only, no global role, never type an ID by hand"
metadata:
  node_type: memory
  type: project
  originSessionId: 9570e57a-08e4-4e5a-b854-e693d5fd8c3d
  modified: 2026-12-09T16:52:58.895Z
---

Owner decisions 2026-12-08 (after using the live admin on Hetzner):
- Access is per repository only. "rola globalna wlasciwie nie jest do niczego potrzebne": no global Lore role in the UI.
- Flows: repository page -> "Add User" -> pick a user from a list -> pick a role -> done. User profile -> "Repositories" tab lists their repos -> "Add Repository" adds the user to an existing repo.
- "nie powinno byc miejsc gdzie trzeba recznie ID czegos wpisywac": no typed IDs anywhere; show repo names and user/client names, not hex ids or c_... client ids.
- The authz Grants page reached via "Edit overrides" (a raw resource-hex/holder/role table) was judged useless: it doesn't say which repository, and "Resource" is meaningless to the operator.
- Order: admin access UX first, then anonymous browsing of public repos, then remaining portal work.
- Hetzner: leave as is, no cleanup.
- 2026-12-09 plan docs/plans/2026-12-08-2245-lore-admin-access-plan.md approved with Q1–Q5 as recommended: preset roles viewer/developer/lead/admin (+creator), declared only when absent; skip auto-detect of repos Swarog never saw; public/private toggle deferred to the anonymous-browsing plan; "Can create repositories" switch = global role repo-creator.
- 2026-12-09: a deleted declared role (e.g. viewer) comes back on the next lore boot; owner: "zostaw tak jak jest" — accept and document, no deleted-role memory in authz.

**Why:** the first real use of the admin panel failed on usability, not function.
**How to apply:** the Lore access plan follows these; this overrides the UILayout mockup's global-role + overrides model (update the mockup with the change). Related: [[lore-integration-decisions]], [[follow-uilayout-mockup-faithfully]], [[hetzner-installer-test-host]].

2026-12-09 (Step 5 review): Change role / Remove act only while the holder still has the role the operator saw (checked grant/revoke added to `AuthzWrite`); Add User refuses a principal who already holds a role on the repository (points to Change role…), never silently replaces it. Applies to the player Repositories tab too.

2026-12-09 (Step 5c review): owner chose 1c — `grant_checked`/`revoke_checked` drop `#[retry_safe]` and refuse strictly (Add with the same role is refused too; a lost reply surfaces as Unavailable and the operator reloads). Owner chose 2A — the "Can create repositories" switch gets a checked global-role grant/revoke and a global-role read on the authz wire (plan Steps 5d, 6b, 6c).
