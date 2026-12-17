# Authz (done)

Last updated: 2026-12-17

- [x] **Grants and Effective disagree on a purge-pending user** (2026-12-17, security-hardening step 3)
  `Store::actions` now leaves out a user or client recorded as deleted, so Effective answers no role for a
  purge-pending user, as Grants leaves it out; the banner says so. `a_purge_pending_user_is_answered_flagged_and_counted_until_the_sweep`
  and `the_effective_tab_flags_a_user_whose_purge_is_pending` pin it.

- [x] **audience_access matches an audience with stray whitespace** (2026-11-30, service-client-credentials step 6)
  accounts takes the raw `audience` exactly: one with leading or trailing whitespace or a control character is
  `invalid_target` before authz is asked (`exact_audience`, `modules/accounts/src/web/token.rs`), so only the
  declared spelling mints; `a_malformed_request_is_refused_before_authz` pins it. authz's `canonical_audience`
  still strips them for any other caller.
- [x] **The change-role form title names a client by its bare id** (2026-11-30, service-client-credentials step 5)
  The change form title names the row's principal through `holder` ("Change the global role of Client c_xyz"),
  as the clear and revoke confirms do; `a_client_is_set_granted_and_acted_on_by_its_id` pins it.
- [x] **AUTHZ_PRINCIPAL_KIND_RATIONALE says only "user" is stored** (2026-11-30, service-client-credentials step 4a)
  The rationale (`tools/conformance/src/policy.rs:119`) now names both stored literals, `"user"` and
  `"client"`: authz writes bind `"client"` for a `Client` principal since Step 4a.
- [x] **Registry keys are hand-written strings** (2026-11-30, 396f217e)
  The `#[rpc]` macro emits `pub const REGISTRY_KEY` in each `<snake>_rpc` module and its `provide_remote` uses
  it; every consumer of an rpc capability, authz's three included, resolves it by that constant, and
  `AUTHZ_QUERY_KEY` is gone (fb186c89, 396f217e).
- [x] **The resource_access doc says a Client is always Denied** (2026-11-29, service-client-credentials step 2)
  The `AuthzQuery::resource_access` doc (`api/authz/api/src/lib.rs:386-395`) now states the real order: the
  principal checks first, then NotAResource for any resource no template admits, empty or with a control
  character included; the Client gate is gone.
- [x] **The grant-size test restates lore's actions by hand** (2026-11-29, lore-token-exchange step 5)
  lore builds its declaration from `catalog::ACTIONS` without `create-repo`, validates it at `init`, and
  `modules/lore/src/tests.rs` `the_declaration_lore_builds_passes_validate` runs `ResourceServer::validate` on
  that declaration as `init` builds it, so lore's own catalog, not a copy, must fit the grant bound. The
  authzapi test keeps its copy as a fixture of the field rules only.
- [x] **Resource server audiences are compared as raw strings** (2026-11-29, lore-token-exchange step 3.1)
  `declare_resource_server` compares `canonical_audience` (the form the URL parser writes: lowercase host,
  default port dropped, `/` path) of the declared and the stored audience, so another kind's audience in any
  spelling is Conflict `AUDIENCE_TAKEN`
  (`modules/authz/src/resource_servers_tests.rs` `another_kinds_audience_in_any_spelling_is_audience_taken`).
- [x] **The concurrent-declaration test can count other tests' sessions** (2026-11-29, lore-token-exchange step 3.1)
  The authz port runs the two declarations on a pool whose sessions carry the test's own
  `application_name` and counts only those waiting on a lock
  (`two_concurrent_overlapping_declarations_store_exactly_one`); taking the lock after the row read turns it red.
- [x] **`resource_access` bounds only the length of `resource`** (2026-11-29, lore-token-exchange step 3.1)
  Decided: past the `MAX_RESOURCE_URL_BYTES` cap, a resource no template admits (empty, a control character, a
  bad id) answers NotAResource, as the `resource_access` doc says
  (`a_resource_no_template_admits_is_not_a_resource`).
- [x] **The registry method docs miss their Invalid rules** (2026-11-29, lore-token-exchange step 3.1)
  The `declare_resource_server` doc says a `kind` or `owner` failing `check_name`, then a `validate`
  failure, is Invalid first; the `resource_access` doc says a malformed or over-long principal id is Invalid
  before a `Client` is Denied (`api/authz/api/src/lib.rs`).
- [x] **The declare CapCase probe does not check the at-cap answer** (2026-11-29, lore-token-exchange step 2.3)
  The `authz.declareResourceServer` and `authz.resourceAccess` rows' bases say "at the cap it is not Invalid
  and over it Invalid", which is what their CapCases execute: each drives the op itself on
  `authz::Service` against a pool that cannot connect and counts only Invalid.
- [x] **Resource template URL check uses one sample id** (2026-11-29, lore-token-exchange step 2.2)
  `authzapi::ResourceServer::validate` requires `{id}` in the path or query, not right after a `%`, and
  the template with the shortest and the longest id to parse as an `http`/`https` URL with no fragment
  that serializes back unchanged, which holds for every hex id; the authority, a percent escape, a
  fragment and a non-canonical template are refused (`resource_server_tests.rs`).
- [x] **`AuthzAdmin::header` repeats `Service::kind_now`'s error mapping** (2026-11-28, authz-admin-page step 3)
  The header now goes through `kind_row` → `Service::kind_now`.
