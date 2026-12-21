---
name: code-navigation
description: How to find things in this Rust workspace - when LSP beats grep, what grep misses, and where code lives when a step runs in a slot.
---

# Code navigation

## Research method

- **Callers, implementations, references:** LSP. Grep misses trait impls,
  macro-generated RPC glue, typed event wiring and shared registry keys, so a grep
  result is a lower bound and never proves absence. Take the NAME position from
  `workspaceSymbol`. Empty results while rust-analyzer still indexes (about 40-50 s
  in a fresh session) are not absence. Do not retry a call that timed out; use `rg`.
- **Text, templates, SQL, config:** `rg` scoped to a folder, never a recursive
  `grep -r` (it sweeps `target/`).
- **Print little.** Keep a file, diff, log or page in a variable or on disk and print only
  the lines you need; everything printed stays in the context until the end.
- Read what the change needs. For a long file prefer the relevant range; do not
  read again what is already in context.
- Use a search agent (`code-scout`, `Explore`) when the search would print a lot and
  only the answer matters. Verify the anchors you rely on.

## Slots

In slot mode a step's code is in its slot (`<TRACKER_SLOT_ROOT>/slot-<n>`, the path
`tracker step start` prints), not in `G:/Projects/swarog`, which stays on `main`. LSP
answers come from the main folder (the session's project dir), so they describe `main`
without the step's edits: read and edit the slot's files (same relative path) and run
searches with the slot as the directory. `.claude/hooks/slot_edit_guard.py` denies a
lane subagent holding a slot an edit under `G:/Projects/swarog`.
