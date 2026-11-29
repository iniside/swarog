# Archcheck

Last updated: 2026-11-29

- [x] **Nothing tests that main runs rules 5, 5b and 23** (2026-11-29, lore-token-exchange step 2.7)
  `main` now runs every rule through `workspace_violations`, and
  `workspace_violations_runs_every_rule` breaks each rule once on one fixture workspace, so
  deleting any rule call fails it.
  Source: proof-auditor of 778f385d (2026-11-29).
- [x] **classify matches the absolute manifest path** (2026-11-29, lore-token-exchange step 2.7)
  `classify` matches the manifest path relative to the metadata's `workspace_root`; a member
  outside the five folders is `Kind::Other` only at an `OTHER_PLACES` place (`tools/*`,
  `weles`, `weles/*`, `opscatalog`), and rule 23 refuses any other member and a place
  with no member.
  Source: implementer, core-reviewer and proof-auditor of ba2d5e6c (2026-11-29).
- [x] **Stale rule count in the module header** (2026-11-29, lore-token-exchange step 2.7)
  The header names `workspace_violations` as the full rule set instead of a count.
  Source: core-reviewer of ba2d5e6c (2026-11-29).
- [x] **Rule 5b passes when no api crate is found** (2026-11-29, lore-token-exchange step 2.5)
  Rules 5 (`api_transport_violations`) and 5b (`api_cross_domain_violations`) now report a
  violation when the metadata yields no api crate.
  Source: proof-auditor and core-reviewer of 778f385d (2026-11-29).
- [x] **Other crate shapes under api/<domain>/ are invisible** (2026-11-29, lore-token-exchange step 2.5)
  `classify` returns `Kind::Unknown` for a member under api/, modules/, cmd/, demos/ or core/
  that is not a known shape, and rule 23 (`unknown_shape_violations`) refuses it by path.
  Source: proof-auditor and core-reviewer of 778f385d (2026-11-29).
