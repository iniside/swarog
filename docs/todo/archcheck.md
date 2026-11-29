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

- [ ] **Nothing tests that main runs rules 5, 5b and 23**
  The tests call each rule function on made-up metadata; deleting its call in `main`
  (main.rs:422 rule 23, :495 rule 5, and the 5b call) leaves every test green.
  Source: proof-auditor of 778f385d (2026-11-29).
- [ ] **Indirect edges are not checked**
  An api crate reaching another domain's api crate through a crate outside the known folders
  passes rule 5b.
  Source: proof-auditor of 778f385d (2026-11-29).
- [ ] **A dependency listed per target is reported twice**
  Cosmetic: one violation per dependency entry, not per edge.
  Source: core-reviewer of 778f385d (2026-11-29).
- [ ] **The enforcement doc does not list rules 5, 5b and 23**
  docs/reference/architecture-enforcement.md:25-29 omits them.
  Source: core-reviewer of 778f385d (2026-11-29).

### Known limits (lore-token-exchange step 2.5)

- [ ] **Stale rule count in the module header**
  tools/archcheck/src/main.rs:38 says "currently 1–22"; rule 23 exists.
  Source: core-reviewer of ba2d5e6c (2026-11-29).
- [ ] **Rule 5's empty-set guard counts api and events crates together**
  If every events crate classified as another known kind, rule 5 would skip them and neither its
  guard nor rule 23 would fire. Count per kind.
  Source: proof-auditor of ba2d5e6c (2026-11-29).
- [ ] **classify matches the absolute manifest path**
  A checkout path containing api/, modules/, cmd/, demos/ or core/ turns every crate Unknown (loud),
  and a crate like tools/x/api/ is refused. Strip `workspace_root` (main reads it near main.rs:~803)
  before matching.
  Source: implementer, core-reviewer and proof-auditor of ba2d5e6c (2026-11-29).
