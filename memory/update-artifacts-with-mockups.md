---
name: update-artifacts-with-mockups
description: Any edit to a UILayout mockup also republishes the matching claude-artifacts artifact in the same task
metadata:
  node_type: memory
  type: feedback
  originSessionId: cd1cf177-82f5-4875-9ed2-d1a945d82a27
  modified: 2026-12-11T23:13:30.365Z
---

When I (or an agent I dispatch) modify mockups under `UILayout/` (e.g. `UILayout/portal/*.html`), I also update the published artifact copy in the same task (owner, 2026-12-12).

**Why:** the owner views and restyles the mockups through the published artifacts; an artifact that lags the repo mockups shows a stale spec.

**How to apply:** after a mockup commit, republish the matching artifact (list_files → read_file → publish_files mode "patch" with base_version; read the type's SKILL.md first). Known artifacts: "Lore Portal mockups" slug f2cfff55-c19b-483e-a128-62912aa2ced3 (Design type) ↔ `UILayout/portal/`; "Admin portal game backend" slug dec42c46-382f-4564-9af8-6c35a04db773 ↔ admin mockups. Put this step in plan mockup steps too. Related: [[plans-update-mockups]].
