# Conformance

Last updated: 2026-12-14

## In progress

_None._

## Open

- [ ] **topiccheck rpc_modules() self-check compares labels only**
  `self_check_rpc_list` (`tools/topiccheck/src/golden.rs:665-666`) matches each entry's label against the
  `#[rpc(` traits, not the functions in the tuple, so a copy-paste entry labelled `resource_servers_rpc` with
  `directory_rpc` functions passes; build each tuple with a macro using `stringify!` (lore-token-exchange
  step 2 proof audit, 2026-11-28).

- [ ] **A CapCase label is not tied to the probe it runs**
  CONFORMANCE-03. A case's `writer` field (tools/conformance/src/model.rs CapCase) and the
  `CREDENTIAL_CAPS` case names (tools/conformance/src/checks.rs:118-200) are labels. Nothing ties a
  label to the function its probe calls: a case marked `mail` that runs wallet's probe stays green,
  and so does the google credential case if it runs the epic probe (both share the 65 536 cap).
  Fix: derive the cases instead of declaring them. For cp writers, one constructor takes the
  Provider, sets `writer` from `manifest().module` and drives `invoke` with an oversized value.
  For credentials, build one case per `credential_caps()` entry through
  `accounts::conformance::registry_credential_rejected` (modules/accounts/src/conformance.rs:238-252).
  Use one typed link on CapCase, not a second field.
  Source: proof-auditor review of the typed-writer-link change, admin-second-pass step 13 (2026-11-24).
- [ ] **`Validated { cap }` policy numbers not linked to `CapCase`**
  CONFORMANCE-01. tools/conformance/src/policy.rs:70-80 still carry literal caps (e.g. 320, 1024) with
  prose bases; only `checks::CREDENTIAL_CAPS` binds.
  Source: docs/plans/2026-09-10-1917-account-deletion-purge-plan.md:626 (2026-09-10),
  docs/roadmap/feature-tracker.md:324 @ fd797b3a.
- [ ] **`OPAQUE_REQUEST_TYPES` bare-name bypass**
  CONFORMANCE-02. The check compares `opaque.name == written` (tools/conformance/src/input_inventory.rs:354-356),
  so a foreign type imported under the bare name `Identity` bypasses the inventory.
  Source: docs/plans/2026-09-10-1917-account-deletion-purge-plan.md:635 (2026-09-10).

- [ ] **The writer cap gate is a hand list**
  The per-field cases are a hand list in tools/conformance/src/policy.rs, so a new form field
  without a domain cap passes. Fix: derive the
  expected set from the module manifests' form fields.
  Source: docs/plans/2026-11-24-2128-accounts-browser-login-plan.md, owner decision 11 (2026-11-26).

### Known limits (lore-portal-review step 4)

- [ ] **The payload golden does not list an enum field's values**
  `reviewevents::Updated.change` is now `enum Change`, and its doc says a new variant is a new event version, but the
  contract golden records only `payload.change:string` from one sample (`golden_samples` uses `Change::Reviewers`).
  Adding a variant under the same version leaves `contracts.txt` unchanged; in the split an older consumer then fails to
  decode the event. Fix: write enum fields as `payload.change:enum[edited,ready,reviewers]`, taken from the type, so a
  new variant changes the golden. Owner, 2026-12-10: later.
- [ ] **The conformance tool probes lengths only, so NUL refusals rest on prose**
  Every policy basis that says "or holding a NUL" (`tools/conformance/src/policy.rs`, e.g. review.edit title, review.list
  author/reviewer id) is backed by a unit test or by text, not by a `CapCase`; `conformance_edit_title_nul_rejected` is
  named only in the basis, so renaming or deleting it leaves the gate green. Fix: a NUL probe kind in the `CapCase`
  machinery that the tool runs. Owner, 2026-12-10: later.

### Known limits (lore-portal-review step 3)

- [ ] **The contract golden does not record response shapes**
  `docs/reference/contract-golden/contracts.txt` (written by `topiccheck contract-golden`) has `rpc-arg`, `rpc-body`,
  `rpc` and `wire` lines only, so renaming or removing a field of an op's `Ok` type (for example
  `reviewapi::MergeRequestPage.counts` or `StateCounts`, which the portal reads) passes every golden; only the
  advisory public-api baseline shows it. Fix: emit `rpc-ret` lines (field paths and types of each `#[http]`
  method's `Ok` type) from the same trait data the `rpc-body` lines use, for every module. Owner, 2026-12-10:
  deferred to later tooling work.

### Known limits (authz-admin-page step 4b)

- [ ] **The control-plane item stance quotes 256 bytes**
  `tools/conformance/src/policy.rs` `control_plane_item_bound!` says "at most 256 bytes" for the
  `cp.invoke`/`cp.prepare` `req.item` Opaque stances; the cap is now `controlplane::MAX_ITEM_BYTES` (512).
  Name the constant instead of a number. Source: proof audit of de7234c8 (2026-11-28).

### Known limits (authz-module step 3)

- [ ] **The credential carve-out check has no fixture test**
  `credential_cap_findings` (tools/conformance/src/checks.rs) reads `CREDENTIAL_METHODS` and
  `PROVEN_ELSEWHERE` as globals, so its two carve-out agreement branches have no fixture test, and
  `credential_methods_and_their_carve_outs_agree` repeats the rule instead of driving it. Fix: pass both
  lists in as parameters, add one fixture test per branch, delete the mirror test.
  Source: proof audit of 703fe2d4 (2026-11-28); owner chose TODO.
- [ ] **`CapCase::credential` can be set by hand**
  Any case literal can set `credential: Some((method, provider))`; only `credential_case` builds the
  binding and the probe from the same values. Make the field settable only through `credential_case`.
  Source: proof audit of 703fe2d4 (2026-11-28).
- [ ] **`CREDENTIAL_METHODS` is a hand list**
  It is not derived from the callers of `verify_credential`, so a third credential op is not caught.
  The carve-out pairing also matches by reason text (the "credential_cap_findings" prefix), and the
  `CredentialOp` mapping panics on an unknown op instead of reporting a finding.
  Source: proof audit of 703fe2d4 (2026-11-28).
- [ ] **`proves` is a declaration nothing observes**
  `CapCase::proves` names the input rows a case proves, but nothing checks the probe reaches that op.
  Partial fix: require the case's module to match the row's method prefix.
  Source: proof audit of 3e9f9349 (2026-11-28).
- [ ] **Two rows are proven only through their helper**
  `match.report` Winner/Loser: participants are checked after the replay lookup reads the store, so
  the probe proves the helper, not the op path. The wallet probes prove `apply`'s check, not
  `apply_on`'s. Source: proof audit of 3e9f9349 (2026-11-28).

### Known limits (admin-control-plane-redesign step 25)

- [ ] **The writer check passes with zero writers**
  The conformance check over admin writers (`tools/conformance/src/main.rs` ~296) is green
  when it finds no writer at all; a floor that fails the phase on zero would catch a scan that
  silently stopped matching (proof audit of 38a51fdf).

### Known limits (admin-control-plane-redesign step 15)

- [ ] **Admin form CapCase rows are listed by hand**
  The wallet create-currency rows (`tools/conformance/src/policy.rs:1249-1263`) name each
  capped field of `create_form()` by hand, so a new text field added to the form gets no probe
  and no gate notices. Building the cases from the form's String fields ends it.

### Known limits (lore-token-exchange step 5)

- [ ] **An EnvCase holds one UTF-8 variable**
  `EnvCase` sets one variable with a `&'static str` value (tools/conformance/src/main.rs:138), so a both-or-neither pair
  or a non-UTF-8 value can never be a case; lorehub's `validate()` and UTF-8 branches are covered only by its own init
  tests, and the note sits as a comment at tools/conformance/src/policy.rs:1607-1612 instead of a `COVERAGE_BOUNDARIES`
  entry (tools/conformance/src/checks.rs:513). Let a case carry several `(var, value)` pairs or an `OsString`, or at
  least record lorehub under `COVERAGE_BOUNDARIES`. Source: core-reviewer and proof-auditor of a8acab72 (2026-11-29).
- [ ] **An env case removes the variable instead of restoring it**
  `run_env_case` (tools/conformance/src/main.rs:149) calls `remove_var`; with an inherited `LORE_*` the lorehub cases
  and every later case go falsely red. Save and restore the old value. Source: proof-auditor of a8acab72 (2026-11-29).

### Known limits (review-module step 10d1c)

- [ ] **Count caps cannot be bound through `proves`**
  A `CapCase::proves` pair must run at its row's single cap (tools/conformance/src/checks.rs:476-481), and a
  `Validated` row holds one byte cap. A count case (review create label and reviewer counts, authz "authz declare
  kind action count" at policy.rs:900-906, lorehub "lorehub merged heads candidate count" at policy.rs:1891-1897) runs at the
  count cap, so it keeps `proves: &[]` and deleting it trips no binding. Needs a second, count cap on a row that a
  count case can prove. Source: core-implementer of 66c8580e; owner deferred (2026-12-02).
