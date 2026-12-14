# Authz

Last updated: 2026-12-15

## In progress

_None._

## Open

### Admin UX gaps (F1.15 deploy, 2026-12-15)

- [ ] **User page in `/admin` has no authz roles management**
  Operators cannot view or change a user's `authz` global roles or grants from the **Users** entity page; they have to leave the user page and navigate to **Access control** (`/admin/p/authz/authz`) → kind → **Global** / **Grants**. Add a `modules/authz` contribution tab (e.g. **Roles**) on the `user` entity.
- [ ] **Authz `Global` tab naming and `User` / `Client` form fields have no picker or autocomplete**
  The `Global` / `+ Global role` labels are opaque for day-to-day user role management, the `User` field in `global.set` / `grant.set` (`modules/authz/src/admin.rs`) is a raw text input with no user autocomplete/search, and the `Client` field is a bare text input with no OIDC client picker or clear separation from user assignment.

### Known limits (authz-module step 2)

- [ ] **`delete_role`'s own checks are not told apart from the FK backstop**
  `delete_role_refuses_a_held_or_creator_role` and the creator race's first order still pass with
  `role_held_tx`, the `creator_role == name` check, the re-read after the role lock or the role's
  `Lock::Update` removed, because the FK answers the same `ROLE_IN_USE`. The behaviour holds; the tests
  do not pin the path their doc comments describe. Source: review of 3791b7c6 (2026-11-28).
- [ ] **Three loose asserts in the Step 2 tests**
  `grant_checks_its_principal`'s oversized id asserts only "not MALFORMED_USER_ID" (should match the
  `principal.id:` prefix); `a_deleted_user_is_refused` tries uppercase but not the 32-hex spelling;
  `delete_role_refuses_a_held_or_creator_role` does not check the `keeper` row is gone.
  Source: review of 3791b7c6 (2026-11-28).

### Known limits (authz-module step 3)

- [ ] **Holder pages sort the whole kind on every page**
  `store.rs:holders_of_kind_page` (and `holders_page`, `resources_page`) order with `COLLATE "C"`, which no
  index serves, so each page costs O(rows in the kind). Needs indexes declared with `COLLATE "C"` once a
  kind is large. Source: review of dadb02c7 (2026-11-28).
- [ ] **`NOT_PURGED` cannot use the `purged_users` key**
  It compares `p.user_id::text = h.principal_id`; comparing `p.user_id = h.principal_id::uuid` for user
  rows would let the primary key serve it. Source: review of dadb02c7 (2026-11-28).
- [ ] **The page-limit rule sits in the cursor rows' basis text**
  `tools/conformance/src/policy.rs`: "(a limit of 0 is Invalid, one over MAX_PAGE_LIMIT is clamped)" is on
  the three cursor rows, which the byte-cap gate does not check; no op-level test shows the clamp. Drop the
  clause or name the test that proves it. Source: proof audit of dadb02c7 (2026-11-28).
- [ ] **Unproved query details**
  The redeclare race between `action_scope` and `resources_page` (the second `$2 = ANY(k.actions)`), the
  "catalog order" of `actions` (every fixture's orders agree), `COLLATE "C"` order (no mixed-case id) and the
  empty-id / over-cap-id branches of `cursor_principal` have no test. Source: proof audit of dadb02c7 (2026-11-28).

### Known limits (authz-module step 4)

- [ ] **A live fleet sweeps the tests' fixed-id tombstones**
  A devctl fleet on the same database fires `user-purge` and can sweep the fixed-id tombstones the
  `modules/authz` purge tests plant while they run. Source: review of 3e575991 (2026-11-28).
- [ ] **A malformed `user.deleted` id pauses the tombstone subscription**
  `plant_purged_user_tx` casts the event's id with `::uuid`; a non-uuid id fails on every redelivery and
  pauses `authz.user-deleted.v1`. accounts emits only canonical uuids. Source: review of 3e575991 (2026-11-28).

### Known limits (authz-module step 5)

- [ ] **The wire parity test lists the ops by hand**
  `modules/authz/src/wire_tests.rs` calls the nine ops it knows; a tenth op on any authz trait would not
  fail it. Source: proof audit of 83f69df8 (2026-11-28).
- [ ] **No proof that the sweep keeps a client row with the user's id**
  `[DL15]` and the unit purge test seed only user principals (or a client id unlike any uuid), so a sweep
  that lost its `principal_kind` filter still passes. Seed a client whose id equals the subject's uuid text
  and require it kept. Source: proof audit of 83f69df8 (2026-11-28).

### Known limits (authz-admin-page step 1)

- [ ] **The operator pages sort and filter like the holder pages**
  `store.rs:global_holders_page` and `grants_page` order with `COLLATE "C"` and filter with
  `NOT_PURGED`, so they share the two step 3 items above (whole-kind sort, no `purged_users` key).
  Source: review of b608607b (2026-11-28).
- [ ] **Fixed test ids 0x70 and 0x71**
  The step 1 tests plant tombstones at fixed ids, the same exposure as "A live fleet sweeps the tests'
  fixed-id tombstones". Source: review of 76b83cf3 (2026-11-28).
- [ ] **The longest-cursor test does not see every minting site**
  Only the grants cursor has a minting helper; the r/h/k/g cursors are minted at their call sites, so the
  test that checks all five at their longest does not follow a change there. The 470-byte figure in the
  `encode_cursor` doc is a hand number. Source: review of 76b83cf3 (2026-11-28).
- [ ] **`explain` reads in two steps**
  It reads the answer and the purged flag separately, so a purge between them can mix states.
  Source: review of b608607b (2026-11-28).
- [ ] **A stale-layout `t` cursor is not refused as malformed**
  The grants cursor kept its tag when the layout changed, so an old-layout cursor fails decoding with a
  field error rather than MALFORMED. Source: review of 76b83cf3 (2026-11-28).

### Known limits (authz-admin-page step 2)

- [ ] **`admin_tests` cannot see the provider slot entry removed**
  Removing the PROVIDER_SLOT contribution keeps `modules/authz/src/admin_tests.rs` green; only
  admincheck catches it. Source: proof audit of 9bb46941 (2026-11-28).

### Known limits (authz-admin-page step 3)

- [ ] **Roles and Effective read the catalog and the data in two steps**
  `AuthzAdmin::roles` and `effective` read `kind_now` and then the roles or the answer; a redeclare
  between the two draws one render from two catalogs. Fixes itself on reload. Source: review of 0b22f7ab (2026-11-28).
- [ ] **A user id in the filter is not looked up**
  A mistyped uuid draws an all-dash Effective table and an empty Grants table instead of the unknown-user
  answer; that answer names a handle even for a malformed id; an undeclared kind with an unknown handle
  answers unknown-user rather than not-found. Source: review of 0b22f7ab (2026-11-28).
- [ ] **Grants and Effective disagree on a purge-pending user**
  Grants leaves the deleted user out (P3) while Effective shows its roles with the banner; the page does
  not say why. Source: review of 0b22f7ab (2026-11-28).

### Known limits (authz-admin-page step 3b)

- [ ] **The Effective hint is hidden at tablet width**
  The narrowed answers' message ("Set the user filter…", the unknown-user text) lives in the panel-head
  note, which is `hide-tablet`; on a tablet the empty Effective tab shows only "Nothing here yet".
  Source: review of the step 3b commits (2026-11-28).
- [ ] **Each Text filter is its own form**
  Enter in one input submits only that filter; an unsubmitted edit in the other Grants/Effective input is
  lost. Source: review of the step 3b commits (2026-11-28).
- [ ] **No database-free proof of the Table Text input**
  `core/admin/src/golden_tests/build.rs` `table_filter_kinds` has no Text filter, so the Table input and the
  "No matching rows" branch are proven only by the Postgres-backed route test. Add a Text filter to that case.
  Source: proof audit of the step 3b commits (2026-11-28).

### Known limits (authz-admin-page step 4)

- [ ] **`FIELD_MESSAGES` lists the `role:` key twice**
  `modules/authz/src/admin.rs` `FIELD_MESSAGES` maps the `role:` prefix in two entries; only the first is
  reached. Source: review of f2473f53 (2026-11-28).
- [ ] **`role.delete` opens its confirm without a pre-check**
  A hand-built URL for a held or `full_catalog` role opens the delete confirm; the invoke refuses it.
  Source: review of f2473f53 (2026-11-28).
- [ ] **A same-role change answers NoOp before the row is read**
  `change_global` answers "already holds" from the form alone, even when the row changed or is gone.
  Source: review of f2473f53 (2026-11-28).
- [ ] **The writer conformance probe drives only `role.delete`**
  `modules/authz/src/conformance.rs` `conformance_cp_invoke_input_rejected` proves the input refusal on one
  action of eight. Source: proof audit of f2473f53 (2026-11-28).

### Known limits (authz-admin-page step 4b)

- [ ] **No test catches the check-then-write race**
  `a_row_changed_after_prepare_keeps_the_other_operators_role` changes the role before the invoke, so the
  removed `still_shown` re-read passes it too; atomicity rests on the SQL text. Hold an uncommitted row
  update, start the invoke, wait for its lock in `pg_stat_activity`, commit, then require `ROW_CHANGED`;
  one case per write. Source: review and proof audit of de7234c8 (2026-11-28).
- [ ] **Changing a cleared global row is untested**
  Only Clear runs against a gone row; a Change that became an upsert would recreate a role another
  operator cleared and stay green. Source: proof audit of de7234c8 (2026-11-28).
- [ ] **No route test accepts an item of exactly `MAX_ITEM_BYTES`**
  `core/admin/src/tests.rs` checks only one over on the modal GET and the token-less click; the at-cap
  case is proven only by the `validate_item` unit test. Source: proof audit of de7234c8 (2026-11-28).

### Known limits (authz-admin-page step 5)

- [ ] **The monolith kind seed copies `declare_kind`'s writes**
  The splitproof `declare()` monolith branch (and `authz_checks::seed_purge`) inserts the kind and creator
  role by SQL, mirroring `insert_kind_tx` + `insert_role_tx`. A later change to what `declare_kind` writes
  leaves AZA*m drawing rows production never writes, unflagged. Get the monolith kind through the real
  `Service::declare_kind` path instead. Source: proof audit of the Step 5 checks (2026-11-28).
- [ ] **Most page writes have no split check**
  `role.delete`, `global.change`, `global.clear`, `creator.set` and the `ROW_CHANGED` conflict are driven
  only by `modules/authz/src/admin_tests.rs`; a split check for a stale `global.clear` would prove the
  conflict crossing `cp.*`. Source: proof audit of the Step 5 checks (2026-11-28).
- [ ] **The user-label pass has no break run**
  AZA4/AZA5 depend on admin-svc's `accounts` peer to label user cells, shown only positively; a break
  run without that peer would make the dependency an observed red. Source: proof audit of the Step 5
  checks (2026-11-28).
- [ ] **AZA2's `offered` match is loose**
  It accepts `value="read"` from any modal element; enough today because only the action checkboxes
  carry such values. Source: proof audit of the Step 5 checks (2026-11-28).

### Known limits (lore-token-exchange step 2.1)

The registry moves from accounts to authz (plan Revision 2); these review findings on revision 1's code
(a6c12977) apply to the port.

- [ ] **Count CapCases are not linked to the rows that cite them**
  `proves: &[]` cases (`authz declare kind action count`, and the resource server action count case
  Step 2.3 adds, `tools/conformance/src/policy.rs`) are named in a row's basis, but deleting one leaves
  every gate green; the inventory has no list-length dimension (lore-token-exchange step 2 proof audit,
  2026-11-28).

### Known limits (lore-token-exchange step 2.3)

- [ ] **The registry round-trip test cannot see swapped or Client arguments**
  `api/authz/rpc/src/tests.rs:125` declares with kind and owner both `"lorehub"`, so a swap in
  the wire glue passes; `tests.rs:79` sends only a `User` principal to `resource_access`.
  Send distinct kind/owner and assert on `seen`; add a Client case.

### Known limits (lore-token-exchange step 3.1)

- [ ] **resource_access reads servers and grants on two connections**
  `modules/authz/src/service.rs:978-993` loads the server row and the grants separately, so a
  re-declaration in between can answer from the old row with the new grants. Read both in one
  transaction or snapshot.
  Source: core-reviewer of 7741d14a (2026-11-29).
- [ ] **An unchanged re-declaration still locks and rewrites the row**
  `modules/authz/src/service.rs:814-850` takes the authz-wide lock and upserts even when the
  declaration equals the stored row. Compare first and return without the lock.
  Source: core-reviewer of 7741d14a (2026-11-29).
- [ ] **The rpc tests still carry the stub error text**
  `api/authz/rpc/src/tests.rs:167,172` uses "resource servers not served yet", which the
  service no longer returns. Use neutral test text.
  Source: core-reviewer and proof-auditor of 7741d14a (2026-11-29).
- [ ] **The audience UNIQUE compares raw strings**
  The `authz.resource_servers` DDL enforces uniqueness on the stored text; only the code
  enforces the canonical-audience rule. Store the canonical form or add a constraint on it.
  Source: core-reviewer of 7741d14a (2026-11-29).
- [ ] **Catalog order of granted actions is not pinned**
  `modules/authz/src/service.rs:999` returns grants in catalog order, but the tests
  (`modules/authz/src/resource_servers_tests.rs:18-26`, `:301-322`) declare actions already
  sorted. Add a case declaring `["write","read","admin"]`.
  Source: proof-auditor of 7741d14a (2026-11-29).
- [ ] **The transaction-local lock_timeout is untested**
  `modules/authz/src/store.rs:321` sets `lock_timeout` with `is_local = true`; no test shows
  it does not leak to the pooled connection. Tests that declare without `HOLDER_LOCK` also
  wait on the 5 s timeout and may flake under load.
  Source: proof-auditor of 7741d14a (2026-11-29).

### Known limits (lore-token-exchange step 4a.1)

- [ ] **No test pins `resource_access` answers within `MAX_RESOURCE_ANSWER_JSON_BYTES`**
  The authzapi test proves the bound for a validated server; nothing runs the production answer
  (modules/authz/src/service.rs:996-1005) at both caps against it. Source: core-reviewer and proof-auditor of
  ef862720 (2026-11-29).
- [ ] **Answers are built from stored rows without re-validation**
  `validate()` runs only at declare (modules/authz/src/service.rs:817); a cap lowered later holds only through the
  DROP-and-boot rule. accounts' mint check still refuses an oversized answer. Source: core-reviewer of ef862720
  (2026-11-29).

### Known limits (lore-token-exchange step 4c.1)

- [ ] **A mixed-case audience is stored and minted as written**
  `ResourceServer::validate` accepts `HTTPS://lore.example` (api/authz/api/src/resource_server_tests.rs:76-77) and authz
  stores it verbatim, so a resource server comparing `aud` with its lowercase config refuses every exchanged token.
  Requiring `audience == Url::parse(audience).as_str()`, as `resource_template` does (resource_server.rs:96), would
  close it. Source: proof-auditor of 17074a65 (2026-11-29).
- [ ] **The `is_web_audience` doc overstates its reach**
  api/authz/api/src/lib.rs:135 says every `ResourceServer::audience` is web; that holds only after `validate()`.
  Source: core-reviewer of 17074a65 (2026-11-29).

### Known limits (service-client-credentials step 1)

- [ ] **No test runs through the stale-shape refusal in `migrate`**
  `modules/authz/src/lib.rs:167` calls `refuse_stale_resource_servers(pool, "authz")`, but the tests call the
  function on a scratch schema only, so dropping the call from `migrate` stays green. Lore has the same gap
  (`modules/lorehub/src/lib.rs:119`, tested only at `modules/lorehub/src/tests.rs:495-505`). The root cause is that the
  DDL hard-codes the schema name. Source: proof-auditor of 1accac31 (2026-11-29).
- [ ] **The stale-shape refusal is duplicated in lorehub and authz**
  `modules/lorehub/src/lib.rs:184` and `modules/authz/src/lib.rs:256` repeat one check. It belongs in `core/lifecycle`
  as a required-columns option on `Ddl` (`core/lifecycle/src/ddl.rs`). Source: core-reviewer of 1accac31 (2026-11-29).
- [ ] **The wildcard collision check leans on two equal caps**
  `wildcard()` (`api/authz/api/src/resource_server.rs:80-81`) skips the id length because the wildcard cap equals
  `MAX_RESOURCE_ID_BYTES`; if the caps ever differ it refuses wildcards with a hex part over 64. A `const` assertion
  or an explicit `id.len() <= MAX_RESOURCE_ID_BYTES` would pin it. Source: core-reviewer of b3851cc3 (2026-11-29).
- [ ] **Only a Postgres test pins every resource-id digit**
  A missing middle digit in `authzapi::is_resource_id_digit` is caught only by `resource_servers_tests.rs:348`
  (DB-backed). A pure test over all 256 bytes would pin the set. `Language::next_bytes` now filters 256 bytes per
  id state instead of walking 16; a const digit table would drop that cost. Source: proof-auditor of edbed60b
  (2026-11-29).

### Known limits (service-client-credentials step 2)

- [ ] **The audience_access round trip cannot catch a misroute**
  The fake `Query` in `api/authz/rpc/src/tests.rs` records `resource_access` and `audience_access` in one `seen`
  vector with one answer, so a client dispatching `audience_access` to `authz.resourceAccess` passes. Record the
  method name. Source: proof-auditor of 5f647e58 (2026-11-29).
- [ ] **The wildcard assertion cannot tell the wildcard from a rendered template**
  `resource_servers_tests.rs` declares `urc-*` with `urc-{id}`, so rendering the template with `*` passes too.
  Declare one audience-test server with a wildcard like `urc-all`. Source: proof-auditor of 5f647e58 (2026-11-29).

### Known limits (service-client-credentials step 4a)

- [ ] **An empty or odd client id reads as unknown, not malformed**
  `write_principal` (`modules/authz/src/service.rs:96-101`) takes any `Client` id up to the cap, `""` and
  control characters included: grant and global set answer NotFound `UNKNOWN_CLIENT`, revoke and clear are an Ok
  no-op. Nothing wrong is stored. Fix: refuse such ids up front with Invalid. Source: review of 7ca0147d (2026-11-30).
- [ ] **A client-directory Invalid would surface as Unavailable**
  `Service::find_client` (`modules/authz/src/service.rs:398`), which `require_client` and the admin page
  share, maps every directory error to Unavailable; only the length cap is pinned equal by the `const _` assert
  (`service.rs:129`). A future format check in `find_client` would reach
  callers as a retryable 503. Fix: pass Invalid through, as `find_user_by_handle` does. Source: review of
  7ca0147d (2026-11-30).
- [ ] **Client write tests do not pin the id as given, the check order, or the lock key space**
  `client_writes_bind_the_client_principal` uses lowercase `svc-` ids (`modules/authz/src/tests.rs:97`), so a
  lowercasing branch passes; no test grants an unknown `Client` on an undeclared kind (the doc says
  `UNKNOWN_CLIENT` wins); `a_client_write_waits_on_the_client_lock` gates with the production `client_lock_key`,
  so reusing the user prefix passes. Fix: a mixed-case id, an undeclared-kind case, and
  `client_lock_key(x) != user_lock_key(x)`. Source: proof-auditor of 7ca0147d (2026-11-30).
- [ ] **Conformance directory stand-ins accept any id length**
  `EveryClient` and `EveryUser` (`modules/authz/src/conformance.rs`) answer for an id over the cap, so moving
  the cap check after the directory call keeps the probes green. Low impact while the caps are equal. Fix: have the
  stand-ins return a distinct error over the cap. Source: proof-auditor of 7ca0147d (2026-11-30); `EveryUser`
  part predates the step.

### Known limits (service-client-credentials step 4b)

- [ ] **A deleted and reseeded `dev-game` client is refused every authz write**
  With `ACCOUNTS_DEV_SEED` on, accounts' `migrate` re-inserts the fixed `dev-game` id after its deletion
  (`seed_dev_client`, `modules/accounts/src/clients.rs:181-194`), but authz's `purged_clients` tombstone is
  permanent (the sweep only stamps `swept_at`), so every grant or global role write for it is Conflict
  `CLIENT_DELETED`. Dev-only: every other client id is store-assigned and never
  reissued. Workaround: delete its `authz.purged_clients` row. Source: plan D11 (2026-11-29).
- [ ] **The purge-race tests do not prove the tombstone check runs after the lock**
  `a_client_grant_behind_an_open_sweep_is_client_deleted` (and the user twin
  `a_grant_behind_an_open_sweep_is_user_deleted`) commit the tombstone before the write starts, so a
  `refuse_purged` moved before `lock_tx` still passes. Fix: hold the principal lock in a gate, wait until the
  write is blocked, then plant and commit the tombstone, release, expect the Conflict and no row. Source:
  proof-auditor of a7a467dd (2026-11-30).
- [ ] **The bytewise client sweep order is proven only on a locale-collated database**
  `one_fire_sweeps_at_most_64_clients_in_bytewise_order` passes without `COLLATE "C"` on a database whose default
  collation is C. Fix: assert `authz.purged_clients.client_id` has collation `C` (or the locale precondition).
  Source: proof-auditor of a7a467dd (2026-11-30).
- [ ] **The Effective preview never marks a deleted client**
  `explain` reads the tombstone only for users (`modules/authz/src/service.rs:822-828`), so a tombstoned,
  unswept client shows `purged: false`. Unreachable while the Effective tab takes only a user
  (`modules/authz/src/admin.rs:161-169`). Source: review of a7a467dd (2026-11-30).
- [ ] **No test drives the real `client.deleted` handler or the shared sweep budget**
  The redelivery test calls `plant_purged_client_tx` directly, and every sweep test passes `Duration::MAX`, so the
  budget cut-off (`modules/authz/src/projection.rs:112-122`) and a client backlog delaying users are untested.
  Source: review and proof-auditor of a7a467dd (2026-11-30).
- [ ] **Holder-query comments still say "deleted users"**
  `modules/authz/src/store.rs:800, 828, 902, 927` ("without deleted users") and `:607-608` ("the purge
  sweep's user order") understate the client purge. Source: review of a7a467dd (2026-11-30).


### Known limits (service-client-credentials step 5)

- [ ] **The admin user and client fields are not trimmed**
  A user field holding only a space beside a filled client field gets "Set a user or a client, not both." on
  both fields. The user field was untrimmed before the step too. Source: review of 1f15d997 (2026-11-30).
- [ ] **The Grants tab cannot filter by client**
  Its filters take a user handle or id and a resource only (`modules/authz/src/admin.rs:750`), so an operator
  cannot narrow the grants to one client. Fix: a `client` filter beside `user`, with a test. Source: implementer
  of 1f15d997; owner chose to defer (2026-11-30).

- [ ] **The empty-holder texts are not asserted**
  No test checks `NO_GLOBAL_DETAIL` or `NO_GRANTS_DETAIL` (modules/authz/src/admin.rs), so their wording can drift.
  Source: core-reviewer of eac489c9 (2026-11-30).
- [ ] **The mockup's hand-written holder counts are wrong**
  UILayout/redesign/assets/data.js:301-302 counts holders by hand and no longer matches its own rows. Source:
  core-reviewer of eac489c9 (2026-11-30).
- [ ] **authz still strips whitespace from an audience for other callers**
  accounts refuses a padded audience before asking, but `canonical_audience` in modules/authz/src/service.rs still trims
  it for any other caller of `audience_access`. Source: implementer of 9e5cfa23 (2026-11-30).

### Known limits (lore-user-service step 2a)

- [ ] **A single-label root domain is accepted**
  `authzapi::root_domain_refusal` (api/authz/api/src/lib.rs) takes a name such as `localhost`, as the accounts copy
  did; a resource server's domains now scope where a Lore client sends its token. Tightening it must also change the
  fleet value `PROOF_LORE_ROOT_DOMAINS` (tools/processctl, weles/fleet.*.toml) if that stops passing. Source:
  core-reviewer of b7ee299d (2026-11-30).
- [ ] **The shorter-list loop in the answer-bound test proves little**
  The `for fewer in 1..MAX_RESOURCE_ROOT_DOMAINS` loop in api/authz/api/src/resource_server_tests.rs builds lists
  `validate` would refuse and never validates them. Fix: drop it or validate each list. Source: proof-auditor of
  b7ee299d (2026-11-30).
- [ ] **The stale-table refusal checks only the root_domains column name**
  `refuse_stale_resource_servers` (modules/authz/src/lib.rs) passes a `root_domains text` column that fails later
  on read. Source: proof-auditor of b7ee299d (2026-11-30).
- [ ] **The root-domain conformance probe takes any Invalid**
  `conformance_declare_resource_server_root_domain_rejected` (modules/authz/src/conformance.rs) counts any Invalid as
  the per-entry refusal, so a later refusal at 254 bytes would hide a lost cap; its doc says labels of "at most 32
  bytes" where the code builds 31. Fix: pin the "over 253 bytes" message, as `cursor_rejected` does. Source:
  proof-auditor of c53e07db (2026-11-30).

### Deferred

- [ ] **Kind ownership is self-declared**
  `declare_kind(kind, owner, actions)` makes the first declarer the owner and refuses another owner
  name. The internal network carries no caller-module identity (core/edge/src/server.rs:97-161), so
  this catches a name clash between modules, not a hostile process. Revisit when a better scheme
  exists, e.g. the module identity in the internal-network certificate.
  Source: owner answer 1 on the authz research (2026-11-28): option A for now.

- [ ] **Durable events for grant and role changes**
  The first authz plan ships no `api/authz/events` crate and no topics. When a consumer needs to react to a
  grant or role change (an audit trail, a cache in another module), add the topics with a durable
  subscriber (`ALLOW_UNSUBSCRIBED` is empty), the audit sink and the contract-golden entries.
  Source: owner answer 4 on the authz research (2026-11-28); roadmap
  docs/plans/2026-11-24-0004-lore-integration-roadmap-plan.md Step 5a lists the events crate.

- [ ] **Teams for repository access**
  Future feature (owner, 2026-12-12): studio teams as authz principals, so a repository member can be a team and the
  portal's Profile "Groups" row (`UILayout/portal/profile.html:111`) lists the user's teams. Today authz grants
  per user and `modules/groups` is game-side social groups (guilds, chat; `api/groups/api/src/lib.rs:136,144`).
