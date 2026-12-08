---
name: lore-admin-access-ux-decisions
description: "2026-12-08 owner decisions for Lore repo access in the admin panel: per-repo grants only, no global role, never type an ID by hand"
metadata:
  node_type: memory
  type: project
  originSessionId: 9570e57a-08e4-4e5a-b854-e693d5fd8c3d
  modified: 2026-12-08T21:38:54.770Z
---

Owner decisions 2026-12-08 (after using the live admin on Hetzner):
- Access is per repository only. "rola globalna wlasciwie nie jest do niczego potrzebne": no global Lore role in the UI.
- Flows: repository page -> "Add User" -> pick a user from a list -> pick a role -> done. User profile -> "Repositories" tab lists their repos -> "Add Repository" adds the user to an existing repo.
- "nie powinno byc miejsc gdzie trzeba recznie ID czegos wpisywac": no typed IDs anywhere; show repo names and user/client names, not hex ids or c_... client ids.
- The authz Grants page reached via "Edit overrides" (a raw resource-hex/holder/role table) was judged useless: it doesn't say which repository, and "Resource" is meaningless to the operator.
- Order: admin access UX first, then anonymous browsing of public repos, then remaining portal work.
- Hetzner: leave as is, no cleanup.

**Why:** the first real use of the admin panel failed on usability, not function.
**How to apply:** the Lore access plan follows these; this overrides the UILayout mockup's global-role + overrides model (update the mockup with the change). Related: [[lore-integration-decisions]], [[follow-uilayout-mockup-faithfully]], [[hetzner-installer-test-host]].
