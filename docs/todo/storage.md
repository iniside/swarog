# Storage

Last updated: 2026-12-05

## In progress

_None._

## Open

- [ ] **Admin download carrier for cloud saves**
  `Then` is Invoke/Form/Confirm/Link and nothing serves bytes. The Download all, per-row
  download and row-menu "Download cloud saves" buttons were removed from portal and mockup
  (admin-second-pass step 8b, ADMIN2-53..55 in `docs/todo/admin-second-pass-done.md`); they
  return with a download carrier (owner, 2026-11-24, D1; O-1..O-9 in
  `docs/research/2026-11-20-2230-admin-ports-contract-gaps.md`).
- [ ] **Misleading 409 at the object cap for put(expected_version = 0)**
  STORAGE-09. At 10,000 objects a create-style `put` to an address the owner
  already holds returns the "maximum of N objects" 409 instead of the
  address-taken one; same status, wrong remedy. The cap check runs before the
  insert (`storage.create_object` in `modules/storage/src/store.rs` `SCHEMA_DDL`; `Service::create` in
  `modules/storage/src/service.rs` states it);
  positive-version updates stay available
  (docs/roadmap/feature-tracker.md:320 @ fd797b3a, 2026-09-17; read at HEAD).

### Known limits (tokio-postgres-storage-trial step 2)

- [ ] **Storage repeats pgpipe's "is this a database error" match**
  `pipe_db_error` (`modules/storage/src/store.rs:144-149` @ d88aab84) repeats the match inside
  `pgpipe::Error::code()` (`core/pgpipe/src/lib.rs:97-103`). A new pgpipe variant that carries a `DbError`
  would be missed by storage. Fix: pgpipe exposes one `db_error()`, derives `code()` from it, and storage
  calls it; natural to do with the full migration if the owner chooses it.
  Source: core-reviewer of d88aab84; owner, 2026-12-05.
- [ ] **Reads can answer "storage: object busy" on a table lock**
  `lock_timeout` (250 ms) is set for the whole pipe session (Owner decision 1), so get and list, which used to
  wait, answer 503 "storage: object busy" while a table-level lock is held (e.g. DDL). The wording fits a row
  lock. Not observed in practice; data correctness unaffected.
  Source: core-reviewer of d88aab84; owner, 2026-12-05.
- [ ] **The owner-lock ordering tests assume their owner is in the sweep's first batch**
  `create_behind_the_sweeps_owner_lock_reads_the_tombstone_and_inserts_nothing` and
  `sweep_behind_a_creates_owner_lock_deletes_the_created_row` (`modules/storage/src/store_tests.rs`) need the test
  owner among the first `STORAGE_OWNERS_PER_FIRE` unswept tombstones ordered by `player_id`. Tombstones left by an
  aborted run of another test can push it out; the sweep then never blocks and the test fails on its 10 s guard.
  Source: core-reviewer of b0deb1e4; owner, 2026-12-05.

### Known limits (admin-control-plane-redesign step 19)

- [ ] **The Cloud saves tab meta re-sums the owner's objects on every open**
  `Store::admin_owner_totals` (`modules/storage/src/store.rs:533`) counts and sums
  `octet_length(value::text)` over every object the owner holds, up to
  `storageapi::MAX_OBJECTS_PER_OWNER` (10,000), detoasting each value, on each tab load
  (`modules/storage/src/admin.rs:62`); nothing caches it and no counter holds a per-owner
  total. Owner 2026-11-22: deferred.
