# Tracker

Last updated: 2026-12-15

## In progress

_None._

## Open

### UX and GitHub-model gaps (F1.15 deploy, 2026-12-15)

- [ ] **New repositories have no linked tracker project (Issues/Docs tabs missing out of the box)**
  Creating a repository via `/new` or `lore create` leaves `/r/{id}` without **Issues** or **Docs** tabs until the user manually creates a project under `/tracker/new` and links the repository in `/t/{key}/settings`. New repositories should get their tracker project automatically on creation, and existing repositories without a project should still expose an **Issues** tab with a one-click **Enable Issues & Docs** action for repository admins/owners.
- [ ] **No `TRACKER_DEFAULT_GLOBAL_ROLE` matching `LOREHUB_DEFAULT_GLOBAL_ROLE`**
  `lorehub` grants `repo-creator` to every new user automatically (`modules/lorehub/src/default_role.rs`), while `tracker` has no equivalent (`TRACKER_DEFAULT_GLOBAL_ROLE=project-creator` in `modules/tracker` and `scripts/lore-install.sh`). Users who can create repositories cannot create tracker projects until an operator manually grants `project-creator` in `/admin`.
- [ ] **Repository members (`lorehub`) and linked project members (`tracker`) are separate**
  In the GitHub model, repository membership and its Issues/Docs permissions move together; today adding a user or agent to a repository in `lorehub` does not grant them access to the linked tracker project.
- [ ] **Repository created from `/admin` assigns no human owner**
  `modules/lorehub/src/admin.rs:424` creates repositories as the `bridge` service client, so no user gets `owner` automatically unless an operator adds them manually on the repository's Members tab.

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
- [ ] **The archived-type test resets `tracker.types` only on its success path**
  A failure leaves the type archived for the next run.
- [ ] **Swarog commit links wait for F1.6**
  Until the swarog repo is on Lore, a step task is closed by hand and `commits --plan` shows nothing for swarog plans.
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
- [ ] **`tracker commits` has no `--repo` and `--by` takes a user id**
  The op filters by `repository` and the CLI sends none (`tools/tracker-cli/src/commits.rs`); `--by` is the pusher's uuid,
  not a handle.
- [ ] **The `more:` line of `tracker commits` omits `--profile`**
  Also `tools/tracker-cli/src/items.rs` (lines 177 and 362) and `claims.rs` (line 307): the printed command runs against the
  default profile.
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

### Known limits (tracker-f1-5-dogfood-prep step 8)

- [ ] **Genesis replay can clear a relinked repository**
  On first registration `tracker.repository-changed.v1` replays up to 30 days of `lorehub.repository_changed`. An
  `unregistered` event for an id that was later registered again and relinked during the replay clears the valid link.
  Unlinking and relinking by hand fixes it.

### Known limits (tracker-f1-5-dogfood-prep step 6)

- [ ] **A global lorehub admin can link an unregistered repository**
  `tracker.setRepository` checks lorehub's `admin` or `owner` through authz (`modules/tracker/src/service.rs`
  `may_link`) and has no `requires(lorehub)`, so the tracker cannot see whether the repository is registered: a
  caller holding either action globally can link any well-formed id. Unlinking by hand fixes it.
- [ ] **An unregister racing a link can leave a stale link**
  An unregister that commits between the link's authz check and its write leaves a link that no
  `lorehub.repository_changed` event will clear. Unlinking by hand fixes it.

### Known limits (tracker-f1-4-cli step 8)

- [ ] **Antigravity has no session variable**
  The CLI's session key comes from `TRACKER_SESSION_ID`, `CODEX_THREAD_ID` or `CLAUDE_CODE_SESSION_ID`
  (`tools/tracker-cli/src/session.rs`); Antigravity sets none, so `claim` there is refused until the user sets
  `TRACKER_SESSION_ID`.
- [ ] **Subagents share a claim file**
  Subagents of one harness session have the same session key and so one claim file
  (`tools/tracker-cli/src/claims.rs`), so `unclaim` and `renew` with several live claims need `--claim`.
- [ ] **A 30-day refresh needs a new `agent session`**
  An agent's refresh token family lives at most 30 days (`REFRESH_TTL_DAYS`, `modules/accounts/src/store.rs`); then its
  parent must run `tracker agent session` again.

### Known limits (tracker-f1-3-vocabulary step 8)

- [ ] **A Remap with no live type left answers Invalid**
  `remap_target` (`modules/tracker/src/admin.rs:676`) refuses `(none)` for a type, and the store
  refuses an archived target, so with every type archived a type Remap has no valid target; the
  operator must unarchive or add a type first.
- [ ] **Forms show no items-moved count**
  The Remap and Rename forms do not say how many items they will move; the count appears only in the
  answer (`moved`, `modules/tracker/src/admin.rs:494`).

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

### Known limits (tracker-f1-2-items step 8)

- [ ] **Public reads fail while the accounts directory is down**
  `public_project`, `public_projects`, `public_item` and `public_items` resolve handles through
  `accountsapi::Directory`, so they answer Unavailable while accounts is down. F1.10 may want to show
  no handles instead.
- [ ] **Anonymous handle filters reveal whether a handle exists**
  Anonymous `public_items` with `owner:`, `delegate:`, `claimed_for:` or `on_behalf_of:` and an
  unknown handle answers Invalid "no user has the handle", a handle-existence check open to any API-key
  holder. Not new (a guest token already allows it); decide whether an anonymous unknown handle should
  match nothing instead.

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

- [ ] **Member change answers Unavailable after a landed write**
  `member_change` looks up the holder's handle after the grant commits, so an
  accounts outage answers Unavailable for a change that landed. Lore has the same
  shape (`modules/lorehub/src/members.rs`); fix both modules together.
- [ ] **Area add race on a deleted project**
  A project deleted between the admin check and the area insert surfaces as a raw
  23503 foreign-key error instead of NotFound.
- [ ] **Unarchive an area**
  Areas can be archived but not restored; no op exists.
- [ ] **Area count cap**
  A project can hold any number of areas.
- [ ] **Missing tests: ROLE_NOT_HELD, pending project, authz down**
  No test drives a member change to `ROLE_NOT_HELD`, an area op on a pending
  project, or a member op with authz down.

### Known limits (tracker-f1-1-skeleton step 3)

- [ ] **No test for the update_pending 0-row race**
  `store::update_pending` matching no row (another caller finished or deleted the
  registration first) has no test.

### Known limits (tracker-f1-1-skeleton step 6)

- [ ] **cargo fmt drift in server tests**
  `cmd/server/tests/feature_tests.rs` and `tls_front.rs` differ from `cargo fmt`.
