# Tracker (done)

Last updated: 2026-12-18

- [x] **The archived-type test resets `tracker.types` only on its success path** (2026-12-18, 8ae0f705)
  The test captures the result, resets `archived = false`, then asserts (`modules/tracker/src/documents_tests.rs:570-580`).
- [x] **Area add race on a deleted project** (2026-12-18, 1628d7cd)
  The area insert is `INSERT … SELECT … FROM projects WHERE id AND granted` (`area_store.rs:35-43`); a missing project answers NotFound `UNKNOWN_PROJECT` (`areas.rs:58-72`). Closed by the 2026-12-18 TODO triage.
- [x] **Swarog commit links wait for F1.6** (2026-12-18, tracker-f1-16-swarog-in-lore step 2)
  Obsolete: the swarog repository is on Lore since 2026-12-15, so step commits link through the push.
- [x] **cargo fmt drift in server tests** (2026-12-18, no ref)
  Obsolete: `cmd/server/tests/feature_tests.rs` no longer exists.
- [x] **Tracker F1.14 split proof (`[TR1]`–`[TR8]` and `[TA1]`–`[TA3]`)** (2026-12-14, c8489b4a)
  Added split and monolith-parity proof coverage in `tools/splitproof` (`tracker_checks.rs`, `tracker_bridge_checks.rs`,
  `tracker_admin_checks.rs`, and `FakeLore` metadata/default-branch/push-notification extensions in
  `lorehub_bridge_checks.rs`), landing in `d0edc18a`, `61d4f87f`, `c8489b4a`, `3e585401`, and `0a656f2c`.
- [x] **The conformance input golden and the trackerapi public-api baseline need the bless at F1.11** (2026-12-14, tracker-f1-14-split-proof step 4)
  `docs/reference/public-api-baseline/trackerapi.txt`, `docs/reference/contract-golden/contracts.txt`,
  `tools/conformance/input-fields.golden.tsv`, and `tools/admincheck/src/testdata/drawn_orders.txt` (`0a656f2c`) match
  F1 at HEAD (`public*` ops and `syncDocument` included).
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
