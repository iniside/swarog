---
name: report-gaps-dont-auto-todo
description: Never write new gaps/leftovers to docs/todo on my own; report them and let the owner decide per item
metadata:
  node_type: memory
  type: feedback
  originSessionId: 8214c2ca-dbe5-496f-9b45-71068b5bf051
  modified: 2026-12-01T17:23:04.683Z
---

New gaps (mockup-checklist gaps, review notes, implementer leftovers) are reported to the owner, not written to docs/todo automatically. Only items the owner explicitly says to put in todo go there.

**Why:** owner 2026-12-01: "lepiej nie dopisuj automatycznie do todo tylko raportuj i podejmiemy decyzje" — after I proposed sending new mockup gaps to todo as deviations by default.

**How to apply:** in briefs, never tell an implementer to add todo items unless the owner decided that item; end each step report with the open gaps as a decision list. Matches the lifecycle in .claude/rules/status-docs.md. Related: [[no-inline-adhoc-fixes]].
