# Archcheck

Last updated: 2026-11-29

## In progress

_None._

## Open

### Known limits (verify-reds-fix step 1)

- [ ] **Rule 22 accepts a DDL template by its name alone**
  Rule 22 (`stray_ddl_text`, tools/archcheck/src/main.rs:2088; `ddl_spans` :2024) exempts any item whose name
  ends in `_DDL`. `SCHEMA_TEMPLATE_DDL` (modules/config/src/lib.rs:113) is a template with an unfilled
  `@MAX_REVISIONS@`, so a future `.sql(SCHEMA_TEMPLATE_DDL)` passes archcheck and fails only when the schema is
  set up at boot. `ddl_ident_escapes` (:2110) also lets any `*_DDL` identifier be used inside any other
  `*_DDL` item. Fix in the rule: a template suffix accepted only inside a `*_DDL` initialiser, or keep
  `_DDL` for SQL that runs as written.
  Source: core-reviewer of fcb351f1 (2026-11-27).

### Known limits (verify-reds-fix step 2)

- [ ] **Rule 15 reads SQL comments inside DDL literals as code**
  `foreign_schema_sql_refs` (tools/archcheck/src/main.rs:2339) skips Rust comment lines but not `--` comments
  inside an SQL string, so a comment like "into <schema>." is flagged as a foreign-schema write. Step 2
  reworded the inventory comment instead. Fix in the rule: drop SQL comments inside literals.
  Source: core-reviewer of b5d559fa (2026-11-27).

### Known limits (lore-token-exchange step 2.4)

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

- [ ] **Rule 5's empty-set guard counts api and events crates together**
  If every events crate classified as another known kind, rule 5 would skip them and neither its
  guard nor rule 23 would fire. Count per kind.
  Source: proof-auditor of ba2d5e6c (2026-11-29).

### Known limits (lore-token-exchange step 2.7)

- [ ] **Two fail-closed scan error lines are outside the sequence test**
  The `Err(e)` arm of `served_domains` (tools/archcheck/src/main.rs:671, rule 12) and
  `violations.extend(http_scan_errors)` (main.rs:824, rule 17) are never hit by the fixture; deleting
  either leaves the tests green and a scan error would pass quietly. Add a fixture that makes each scan fail.
  Source: core-reviewer and proof-auditor of 01680b78 (2026-11-29).
- [ ] **The sequence test fixture copies OTHER_PLACES by hand**
  `place_members` hard-codes the four places in order; build them from `OTHER_PLACES`.
  Source: proof-auditor of 01680b78 (2026-11-29).
- [ ] **The sequence test does not see a new rule without a fixture break**
  A rule added to `workspace_violations` with no fixture break leaves the test green, and so does
  deleting it later; violations are plain strings tied to rules only by `// --- N:` comments. Make the
  sequence a table of `(rule id, fn)` whose violations carry the id, and test that every id fires.
  Source: proof-auditor of 01680b78 (2026-11-29); owner deferred 2026-11-29.
- [ ] **Stale comment above the rule 23 call**
  main.rs:489 still says "every member under api/, modules/, cmd/, demos/ or core/".
  Source: core-reviewer of 01680b78 (2026-11-29).
