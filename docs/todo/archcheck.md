# Archcheck

Last updated: 2026-11-29

## In progress

_None._

## Open

### Known limits (verify-reds-fix step 1)

- [ ] **Rule 22 accepts a DDL template by its name alone**
  Rule 22 (`stray_ddl_text`, tools/archcheck/src/main.rs:1939; `ddl_spans` :1873) exempts any item whose name
  ends in `_DDL`. `SCHEMA_TEMPLATE_DDL` (modules/config/src/lib.rs:113) is a template with an unfilled
  `@MAX_REVISIONS@`, so a future `.sql(SCHEMA_TEMPLATE_DDL)` passes archcheck and fails only when the schema is
  set up at boot. `ddl_ident_escapes` (:1961) also lets any `*_DDL` identifier be used inside any other
  `*_DDL` item. Fix in the rule: a template suffix accepted only inside a `*_DDL` initialiser, or keep
  `_DDL` for SQL that runs as written.
  Source: core-reviewer of fcb351f1 (2026-11-27).

### Known limits (verify-reds-fix step 2)

- [ ] **Rule 15 reads SQL comments inside DDL literals as code**
  `foreign_schema_sql_refs` (tools/archcheck/src/main.rs:2190) skips Rust comment lines but not `--` comments
  inside an SQL string, so a comment like "into <schema>." is flagged as a foreign-schema write. Step 2
  reworded the inventory comment instead. Fix in the rule: drop SQL comments inside literals.
  Source: core-reviewer of b5d559fa (2026-11-27).

### Known limits (lore-token-exchange step 2.4)

- [ ] **Rule 5b passes when no api crate is found**
  `api_cross_domain_violations` (tools/archcheck/src/main.rs:1086) checks zero crates and
  prints OK if `classify` stops returning api, events or rpc. Fail on an empty set, as the
  modules rule does (main.rs:2278); rule 5 has the same gap.
  Source: proof-auditor and core-reviewer of 778f385d (2026-11-29).
- [ ] **Other crate shapes under api/<domain>/ are invisible**
  A crate such as `api/authz/model/` classifies as `Kind::Other` (main.rs:323-329), so it is
  neither checked nor counted as a cross-domain target. Refuse any crate under `api/` that is
  not api, events or rpc.
  Source: proof-auditor and core-reviewer of 778f385d (2026-11-29).
- [ ] **Nothing tests that main runs rule 5b**
  The tests in tools/archcheck/src/tests.rs:2062-2161 call the function on made-up metadata;
  the call in `main` (main.rs:~501) is unpinned.
  Source: proof-auditor of 778f385d (2026-11-29).
- [ ] **Indirect edges are not checked**
  An api crate reaching another domain's api crate through a crate outside the known folders
  passes rule 5b.
  Source: proof-auditor of 778f385d (2026-11-29).
- [ ] **A dependency listed per target is reported twice**
  Cosmetic: one violation per dependency entry, not per edge.
  Source: core-reviewer of 778f385d (2026-11-29).
- [ ] **The enforcement doc does not list rules 5 and 5b**
  docs/reference/architecture-enforcement.md:25-29 omits both.
  Source: core-reviewer of 778f385d (2026-11-29).
