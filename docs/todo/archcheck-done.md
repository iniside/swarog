# Archcheck

Last updated: 2026-11-29

- [x] **Rule 5b passes when no api crate is found** (2026-11-29, lore-token-exchange step 2.5)
  Rules 5 (`api_transport_violations`) and 5b (`api_cross_domain_violations`) now report a
  violation when the metadata yields no api crate.
  Source: proof-auditor and core-reviewer of 778f385d (2026-11-29).
- [x] **Other crate shapes under api/<domain>/ are invisible** (2026-11-29, lore-token-exchange step 2.5)
  `classify` returns `Kind::Unknown` for a member under api/, modules/, cmd/, demos/ or core/
  that is not a known shape, and rule 23 (`unknown_shape_violations`) refuses it by path.
  Source: proof-auditor and core-reviewer of 778f385d (2026-11-29).
