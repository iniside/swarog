# Tracker (done)

Last updated: 2026-12-14

- [x] **The portal part of F3 is in F1.10** (2026-12-14, tracker-f1-13-portal-views step 8)
  `GET /t/{key}/docs`, `GET /t/{key}/docs/{slug}`, `POST /t/{key}/docs/{slug}/decision`, and the Docs tab on `/t/{key}`
  and `/r/{id}` (`portal/src/tracker_docs_pages.rs`, `portal/src/browse_pages.rs`).
- [x] **Nothing reads `item_history.operator`** (2026-12-14, tracker-f1-13-portal-views step 1a)
  `tracker.itemHistory` and `tracker.publicItemHistory` (`modules/tracker/src/history_store.rs`) read
  `item_history.operator` and return `"operator"` when `actor` is NULL and `operator` is set, redacting the admin
  login name.
- [x] **History reads must show the deleted-user mark** (2026-12-14, tracker-f1-13-portal-views step 1a)
  `tracker.itemHistory` and `tracker.publicItemHistory` (`modules/tracker/src/history_store.rs`) render
  `on_behalf_of_deleted` via `members::UNKNOWN_USER_NAME` (`"a deleted user"`).
- [x] **The dev client key cannot call the public tracker reads** (2026-12-13, tracker-f1-5-dogfood-prep step 4)
  `DEV_CLIENT_POLICY` in `modules/apikeys/src/lib.rs` now grants every `tracker.*` op (the
  `auth = "none"` public reads and `tracker.vocabulary` included) and the six agent ops; the regenerated
  `opscatalog/src/generated.rs` makes `user_facing_catalog_ops_are_all_in_the_dev_client_policy` check them.
