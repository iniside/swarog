# Tracker

Last updated: 2026-12-18

## In progress

_None._

## Open

### Known limits (tracker-f3-documents step 8)

- [ ] **Purge sweep document lock has no per-fire limit**
  The sweep (`16c77e6e`) locks every document of a purged user in one fire, with no per-fire limit.
- [ ] **Purge clear-row on links runs in ctid order against id-order lockers**
  Pre-existing (`modules/tracker/src/purge_schema.rs:119-125`): a sync that locks items in id order can abort on a deadlock.
- [ ] **Boot does not detect a changed generated column expression**
  The `search` column of `tracker.documents` is generated; changing its expression needs `DROP SCHEMA tracker CASCADE`.
- [ ] **conformancecheck runs the CapCases only after the goldens are blessed**
  `fail_phase` exits at the stale input golden before the executors run (`tools/conformance/src/main.rs:190,326`).
- [ ] **Opaque policy stances are checked only as prose**
  They are never compared against the code bounds.
- [ ] **The step count has no input-policy row of its own**
  The inventory lists text fields only (a CapCase proves `&[]`).
- [ ] **Old plans under `docs/plans` are not converted**
  `tracker doc check` refuses their headings.

### Known limits (tracker-f1-12-commit-provenance step 7)

- [ ] **Merge, cherry-pick, revert and per-link or per-layer messages are unsigned**
  `tracker lore --` signs only `commit`, `revision commit` and `revision amend` (`tools/tracker-cli/src/lore.rs`); the
  other commands that write a message pass through, so their commits carry no `Task:`, `Agent:` or `Model:`.
- [ ] **A repository relinked to another project keeps its commits under the first**
  `tracker.commits` is keyed on (repository, signature), so a commit already seen under the first project is not written
  again for the second.
- [ ] **A `Task:` item past the mention cap is locked out of order**
  `commits_tx` (`modules/tracker/src/commit_links.rs`) locks the `task_item` rows `FOR KEY SHARE` after the item rows the links
  lock, which `MAX_MENTIONS` (20) bounds; a `Task:` item cut by that cap is taken after higher item ids, so a remap,
  `delete_project` or the purge sweep can deadlock with it. Postgres aborts one side and the delivery retries.
- [ ] **`tracker.commits` has no `ADDED_COLUMNS` guard**
  `migrate` (`modules/tracker/src/schema.rs`) does not check the table's columns, so a later added column is not refused on
  an old table.
- [ ] **`tracker commits` tests miss three cases**
  `tools/tracker-cli/src/commits_tests.rs` has no test of a cursor with quotes, a bad `--limit` or a missing project.
- [ ] **Lore signing mirrors Lore's flag table by hand**
  `GLOBAL_VALUE_FLAGS` in `tools/tracker-cli/src/lore.rs` copies Lore's clap flags; a global value flag Lore adds later is
  read as the message, and an abbreviated flag is not handled.
- [ ] **`link_tx` keeps a redundant `usable` branch**
  `link_tx` (`modules/tracker/src/commit_links.rs`) checks `usable` before `is_revision_ref`, which already refuses an over-long
  signature.
- [ ] **No test of a mixed bad and good revision**
  No test pushes a revision with a malformed signature beside a good one and checks the good one is still linked.

### Known limits (tracker-f1-5-dogfood-prep step 6)

- [ ] **A global lorehub admin can link an unregistered repository**
  `tracker.setRepository` checks lorehub's `admin` or `owner` through authz (`modules/tracker/src/service.rs`
  `may_link`) and has no `requires(lorehub)`, so the tracker cannot see whether the repository is registered: a
  caller holding either action globally can link any well-formed id. Unlinking by hand fixes it.
- [ ] **An unregister racing a link can leave a stale link**
  An unregister that commits between the link's authz check and its write leaves a link that no
  `lorehub.repository_changed` event will clear. Unlinking by hand fixes it.

### Known limits (tracker-f1-3-vocabulary step 7)

- [ ] **The vocabulary panel reads values and counts in two statements**
  `vocabulary_panel` (`modules/tracker/src/admin.rs:128`) calls `vocabulary_store::values` and
  `holder_counts` separately, so a write between them can show a row with a count of another moment.

### Known limits (tracker-f1-3-vocabulary step 4)

- [ ] **Two concurrent remaps can both succeed**
  `tracker.remap_value` (`modules/tracker/src/vocabulary_schema.rs:134`) takes the source row only
  `FOR SHARE`, so two remaps of one value can both pass the checks; the second waits for the item
  locks and then moves nothing (`Remapped(0)`).
- [ ] **A remap's CASE in WHERE forces a sequential scan**
  The item selection and the lock in `tracker.remap_value` (`vocabulary_schema.rs:172-181`) switch on
  the kind with a `CASE` in `WHERE`, so the planner cannot use a plain filter on the kind's column. The cause is that `tracker.items` has no index on
  type, priority or flags (`schema.rs:247-258`), so a remap and `delete_value`'s `EXISTS` check scan every item; the `CASE`
  is only a second hurdle for a future index. The scan was not measured.

### Known limits (tracker-f1-3-vocabulary step 2)

- [ ] **The COLLATE "C" ordering rule is written four times**
  `modules/tracker/src/item_schema.rs:149`, `:157` and `:164` and `modules/tracker/src/vocabulary_store.rs:98` each spell
  `name COLLATE "C"` for the vocabulary order; they should derive from one source.

### Known limits (tracker-f1-2-items step 9)

- [ ] **A granted project keeps a purged user's registered_by**
  Sweep entry 1 (`modules/tracker/src/purge_schema.rs:24`, condition at :51) deletes only pending
  registrations, so `projects.registered_by` (`modules/tracker/src/schema.rs:59`, NOT NULL) keeps the
  purged user's id for the project's life, though nothing uses it after the grant
  (`modules/tracker/src/service.rs:252` and `modules/tracker/src/store.rs:96-128` use it only for
  pending rows; `modules/tracker/src/item_store.rs:446` selects it into `ProjectRow` unused). `purge_columns_tests.rs` pins this. Fix: make the column nullable and clear it on
  grant or in the sweep (DROP + boot fresh).
- [ ] **Hand-built history payloads escape the purge key check**
  `purge_columns_tests.rs` derives the history user keys from `tracker.item_changes`, but create,
  links, decisions and the purge build their `changes` by hand (`item_schema.rs:293-307`,
  `link_schema.rs`, `item_write_schema.rs`, `purge_schema.rs:91-100`). None carries a user id today;
  a future hand-built key holding one (e.g. `decided_by`) would pass both the key check and the
  leftover scan. Fix: build those payloads through one helper the test can call, or plant history
  through the real writers.

### Known limits (tracker-f1-2-items step 7)

- [ ] **`set_item_fields` repeats the item lock order inline**
  `modules/tracker/src/item_write_schema.rs` (`tracker.set_item_fields`) still locks the
  users, the project and the item by hand instead of calling
  `tracker.lock_item_write(..., false)`, so a change to the lock order must be made twice.
  Move it onto `lock_item_write`. Also add a test that pins the 3-arg callers (comments,
  links, claims) to `FOR KEY SHARE` on the project, e.g. an `under_project_lock` run on
  `add_comment` that asserts the write did not wait.

### Known limits (tracker-f1-2-items step 3)

- [ ] **Stale-schema check misses old function signatures**
  `migrate`'s stale-table check (`modules/tracker/src/schema.rs`, `ADDED_COLUMNS`) looks
  only at columns. `CREATE OR REPLACE FUNCTION` with a new argument list adds an overload,
  so a database not wiped keeps the older `tracker.create_item`, `set_item_fields` and
  `set_item_state` copies (one `create_item` writes the caller's reason into
  `item_history.reason`; the old `set_item_state` always refuses `duplicate`/`blocked`). Nothing calls them today; the check should
  also refuse, or drop, a tracker function whose signature is not the current one. Step 6
  (tracker-f1-2-items) changed the `create_item` and `list_items` signatures again, and its
  review fix made the token a `uuid` parameter of `create_item`, `renew_claim` and
  `release_claim`, so a database not wiped keeps the older overloads of those too. Step 7
  added the decision arguments to `set_item_state`, so its older copy (which leaves
  `needs-decision` with no decision record) stays in such a database as well.

### Known limits (tracker-f1-2-items step 1)

- [ ] **Derive `ADDED_COLUMNS` from the DDL**
  `modules/tracker/src/schema.rs` lists the columns `migrate` must find on an old
  table by hand, copied from lorehub. A column added to the DDL but not to the list lets
  `migrate` accept a stale table. Fix: derive the list from the DDL, or test that every
  non-initial column is listed.
- [ ] **Split the conformance policy file**
  `tools/conformance/src/policy.rs` is about 4000 lines and every tracker step grows
  it; split it per domain.

### Known limits (tracker-f1-1-skeleton step 8)

- [ ] **Directory outage proof for the member ops**
  The conformance InfraOutage503 stance for tracker drives `Projects::handles`
  directly, so it proves only that helper passes the accounts directory's
  Unavailable through. Nothing proves the same for `find_by_handle` in
  `addMember` (`modules/tracker/src/members.rs`, around line 158: an `.ok().flatten()`
  there would answer Invalid `UNKNOWN_HANDLE` during an outage) or for the
  callers of `handles` (`member_list`, the member change path). Fix: a direct
  probe of the handle lookup, plus one op run over a stub whose authz allows and
  whose directory is down.

### Known limits (tracker-f1-1-skeleton step 4)

- [ ] **Area count cap**
  A project can hold any number of areas.
- [ ] **Missing tests: ROLE_NOT_HELD, pending project, authz down**
  No test drives a member change to `ROLE_NOT_HELD`, an area op on a pending
  project, or a member op with authz down.

### Known limits (tracker-f1-1-skeleton step 3)

- [ ] **No test for the update_pending 0-row race**
  `store::update_pending` matching no row (another caller finished or deleted the
  registration first) has no test.
