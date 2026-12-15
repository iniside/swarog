---
name: update-artifacts-with-mockups
description: Any edit to a UILayout mockup also republishes the matching claude-artifacts artifact in the same task
metadata:
  node_type: memory
  type: feedback
  originSessionId: cd1cf177-82f5-4875-9ed2-d1a945d82a27
  modified: 2026-12-15T13:05:30.233Z
---

When I (or an agent I dispatch) modify mockups under `UILayout/` (e.g. `UILayout/portal/*.html`), I also update the published artifact copy in the same task (owner, 2026-12-12).

**Why:** the owner views and restyles the mockups through the published artifacts; an artifact that lags the repo mockups shows a stale spec.

**How to apply:** after a mockup commit, republish the matching artifact (list_files → read_file → publish_files mode "patch" with base_version; read the type's SKILL.md first). Known artifacts: "Lore Portal mockups" slug f2cfff55-c19b-483e-a128-62912aa2ced3 (Design type) ↔ `UILayout/portal/`; "Admin portal game backend" slug dec42c46-382f-4564-9af8-6c35a04db773 (Design type) ↔ admin mockups; "Swarog Admin mockups (redesign)" slug 781346ed-0170-4004-9301-19e5590c9d7f ↔ `UILayout/redesign/` raw files (served as redesign/*, design-system/*; claude:search meta added only in the published copies; created 2026-12-12); "Swarog Admin" slug 9d0d656c-33b2-4b2d-8074-5839285b1d1f (Design System type) ↔ `UILayout/design-system/` under `project/` (no tokens.css/build script; `project/design-system.json` written last with a new lastChange; synced 2026-12-15). On 2026-12-15 the owner restyles both products through that design-system artifact in Claude Design; after their pass, pull it into `UILayout/design-system/` and republish the two mockup artifacts. Put this step in plan mockup steps too. Related: [[plans-update-mockups]].
