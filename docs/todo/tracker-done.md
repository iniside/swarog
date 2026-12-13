# Tracker (done)

Last updated: 2026-12-13

- [x] **The dev client key cannot call the public tracker reads** (2026-12-13, tracker-f1-5-dogfood-prep step 4)
  `DEV_CLIENT_POLICY` in `modules/apikeys/src/lib.rs` now grants every `tracker.*` op (the
  `auth = "none"` public reads and `tracker.vocabulary` included) and the six agent ops; the regenerated
  `opscatalog/src/generated.rs` makes `user_facing_catalog_ops_are_all_in_the_dev_client_policy` check them.
