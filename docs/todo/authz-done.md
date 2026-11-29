# Authz (done)

Last updated: 2026-11-29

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
