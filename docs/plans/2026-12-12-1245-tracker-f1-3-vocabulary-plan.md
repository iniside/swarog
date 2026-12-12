# Tracker F1.3: vocabulary admin page

Status: approved 2026-12-12

## Context

Phase F1.3 of the [agent tracker roadmap](2026-12-10-1436-agent-tracker-roadmap-plan.md), after
[F1.2](2026-12-11-2205-tracker-f1-2-items-plan.md) (done 2026-12-12). Research: three researchers
on 2026-12-12 (the vocabulary as stored and checked today, the admin provider pattern, and usages
and overlap); their anchors are cited below.

Requested outcome (roadmap, owner-approved): an operator page in Swarog admin that adds, renames,
archives and remaps the global types, flags and priorities, with hard caps; a remap rewrites the
items in one transaction and appends one history entry per item, never editing past history rows;
an archived value is refused on write and still shown on old items. Owner, 2026-12-12 ("Ok napisz
plan" to the research summary), decisions 1-7:

1. A rename changes the code: one action adds the new value, remaps every item to it (one history
   entry per item) and deletes the old row. Past history rows keep the old name. No label column.
2. A remap's history row names the operator in a new `item_history.operator` column (text, at most
   `controlplane::MAX_OPERATOR_BYTES` = 128), with `actor` NULL. Rollout: `DROP SCHEMA tracker
   CASCADE` + fresh boot.
3. Caps: at most 64 types, 64 flags and 16 priorities (archived rows count); a name matches
   `^[a-z0-9][a-z0-9-]{0,63}$`; a description is at most 512 bytes.
4. Unarchive and reordering (`position`, which orders `ready`) are in scope.
5. A remap is one transaction over all items of all projects, with no item cap.
6. A user op reading the live and archived vocabulary is added (`/tracker/vocabulary`), for the
   CLI (F1.4) and the portal (F1.7).
7. Viewer reads, Operator writes; rename and remap are `danger` actions with a confirm.
8. (Proposed after the plan review, owner approved 2026-12-12.) A Delete action removes an archived value
   no item holds: it frees a cap slot and finishes a rename cut off after its first transaction.

Exclusions: the CLI (F1.4); portal code (F1.7); per-project areas (already user ops, F1.1);
durable `tracker.*` events (F4; the portal records `admin.action` itself,
`core/admin/src/engine/actions.rs:603-617`, so the provider emits nothing); splitproof
assertions (F1.6, extended by step 9 below); admindiff and admincheck (owner: out of scope, so no
accept file and no crawl); Weles (`weles/fleet.split.toml` is not edited); demoseed.

### What exists (research, verified)

- Tables `tracker.types`, `tracker.flags`, `tracker.priorities`: `name text PRIMARY KEY`,
  `description`, `position smallint`, `archived`; no caps, no revision column
  (`modules/tracker/src/schema.rs:67-86`); seeded insert-if-absent (`schema.rs:136-160`); every
  seeded name already matches decision 3's pattern.
- `items.type` is `NOT NULL REFERENCES tracker.types(name)`, `items.priority` references
  `tracker.priorities(name)`, both with no `ON UPDATE`; `items.flags` is a sorted `text[]` of at
  most 16 with no foreign key (`modules/tracker/src/item_schema.rs:37-39`).
- The only live check is `tracker.check_vocabulary` (`item_schema.rs:132-178`): an unknown or
  archived value is refused with the live set, the matched row held `FOR SHARE`; a field write
  checks only changed fields and added flags (`item_write_schema.rs:57-67`), so an archived value
  stays on an item. Every item writer locks one item before `check_vocabulary`
  (`tracker.lock_item_write`, `link_schema.rs:102-135`; `set_item_fields` locks it itself,
  `item_write_schema.rs:37`; `create_item` locks only the project row); the purge sweep locks items
  `ORDER BY id` (`purge_schema.rs:64-90`); `tracker.delete_project` deletes its items in scan order
  (`schema.rs:110-127`).
- Every shared pgpipe client runs with `lock_timeout` 250 ms and `statement_timeout` 30 s
  (`core/app/src/config.rs:33-34, 367-368`, `core/pgpipe/src/lib.rs:43-47`); `Pipe::transaction`
  does not set them.
- History: `tracker.item_history (item_id, version)` with `actor uuid NULL`, `reason`, `changes
  jsonb {"field": [old, new]}` (`item_schema.rs:69-81`), built by `tracker.item_changes`
  (`item_schema.rs:180-199`). The purge sweep already appends one row per changed item with a
  NULL actor (`purge_schema.rs:47-65`): the shape a remap copies.
- `ready` orders by `priorities.position NULLS LAST` (`claim_store.rs:95-99`).
- No vocabulary read op exists; tracker contributes no `controlplane::PROVIDER_SLOT`
  (`modules/tracker/src/lib.rs:146-189`) and has no `controlplane` dependency.
- Split: every edge process serves `cp.*` (`core/app/src/boot.rs:396-400`), so `cmd/tracker-svc`
  needs nothing; `admin-svc` dials a hand-written peer list without tracker
  (`cmd/admin-svc/src/lib.rs:21-41`, `main.rs:29-44`, processctl `tools/processctl/src/fleet.rs`
  admin-svc dependencies and peer ports, mirror `fleet_tests.rs:223`); tracker's edge port is 9021.

### Overlap (why not extend)

- **wallet currencies** (`modules/wallet/src/admin.rs:278-295, 381-425, 506-519`): create-only
  with byte caps; no rename, archive or remap. Copied for the "New value" form and FieldErrors.
- **config settings** (`modules/config/src/admin.rs:159-246, 519-593`): revision compare-and-swap
  and the Operator/Viewer split. Copied for the stale-form check. Its storage is not reused: the
  vocabulary must be checked inside tracker's own write transaction (roadmap).
- **authz roles** (`modules/authz/src/admin.rs:245-285`): stale-revision handling; grants, not
  tracker data.
- **tracker areas** (`modules/tracker/src/areas.rs`, `area_store.rs:46-60`): per-project user ops
  checked against project `admin`; the global vocabulary is operator-only (roadmap decision B), so
  it is a provider, not new `trackerapi` write ops.
- No remap or bulk rewrite exists anywhere (lower bound: wallet, authz, config, accounts searched).

## Shared rules for every step

- One SQL function per write in a new `modules/tracker/src/vocabulary_schema.rs` (pgpipe, as
  `item_write_schema.rs`), called from a Rust store in `modules/tracker/src/vocabulary_store.rs`;
  the provider (`modules/tracker/src/admin.rs`) only decodes forms and maps outcomes. A kind is one
  of `type`, `flag`, `priority` (a Rust enum mapping to its table; never a table name from input).
- Compare-and-set: each vocabulary row gets `version integer NOT NULL DEFAULT 1`, bumped by every
  edit of that row; a write carrying a stale version is `InvokeOutcome::Conflict { current_revision }`
  (config's shape, `config/src/admin.rs:226-245`).
- Caps (decision 3) are constants in `vocabulary_store.rs`; the count cap is checked in SQL after
  `LOCK TABLE <table> IN SHARE ROW EXCLUSIVE MODE` (blocks a concurrent insert, not the `FOR SHARE`
  readers of `check_vocabulary`), the name pattern and description length both in Rust (as
  FieldErrors) and as table `CHECK`s.
- Lock order of a remap (and the remap part of a rename): the source value is already archived in
  a committed transaction (archive takes the row `FOR UPDATE`, waiting out in-flight writers that
  hold it `FOR SHARE`; later writers see it archived and are refused). The remap transaction then
  takes the target row `FOR SHARE` (an archive of the target waits; writers setting the target
  share it), then the items holding the source `ORDER BY id FOR UPDATE`, as the purge sweep does,
  and never the project row. Item writers lock one item at a time and the purge sweep locks every
  item its item entries may change in a fire (each entry's `p_per_fire` lowest ids under its own
  predicate) up front in one `ORDER BY id FOR UPDATE`, and an entry changes only items so locked
  (review fix: locking per entry restarted the id order at each entry and could deadlock with a
  remap; locking every matching item ignored the per-fire bound), so the id order cannot deadlock against them; `delete_project` is changed in step 4 to lock
  its items `ORDER BY id FOR UPDATE` before its `DELETE`. Never hold a vocabulary row
  `FOR UPDATE` while waiting for an item.
- Timeouts of a remap: it runs in a `Pipe::transaction` (no session `lock_timeout`) within one 8 s
  budget from its start, the wait for a pool connection included, 2 s below the portal's
  `controlplane::INVOKE_DEADLINE` (10 s) for the round trips; once the connection is held it sets
  `SET LOCAL lock_timeout` min(2 s, remaining) and `SET LOCAL statement_timeout` the remaining time;
  running out rolls everything back (one transaction) and answers Unavailable ("items busy, retry").
  A rename's three transactions share one 8 s budget the same way: a timeout before the first
  commits answers Busy, after it RenameUnfinished. While it runs, an
  item write touching a locked item waits its own 250 ms and answers Unavailable, as under any held
  item lock today; the page says a remap briefly blocks writes to the items it rewrites.
- Every function that checks the count cap and writes takes `LOCK TABLE` first, before any row
  write, so two of them cannot each hold `ROW EXCLUSIVE` and wait for the other.
- A remap writes, per item: `version + 1`, `updated_at = now()`, the new value (flags: replace,
  dedupe, sort, so the next write records no fake change), and one `item_history` row with
  `actor` NULL, `operator` = the operator login, `reason` `remap` or `rename`, `changes` from
  `tracker.item_changes(old, new)`. Past history rows are never updated.
- Tests in the same step, to the bar "revert the change and the test fails"; `cargo test` only for
  the crates the step touches (safe-verification, one rollout at a time); gates may be red between
  steps (roadmap decision E). Conformance entries land with the op or action that needs them.

## Steps

### Step 1: schema additions and caps [core-implementer, opus]
- (a) `modules/tracker/src/schema.rs` (vocabulary tables: `version` column, name pattern and
  description `CHECK`s; `ADDED_COLUMNS` gains `types.version`, `flags.version`,
  `priorities.version`), `modules/tracker/src/item_schema.rs` (`item_history.operator text NULL`,
  `CHECK (octet_length(operator) <= 128)`; `ADDED_COLUMNS` gains `item_history.operator`), a new
  `modules/tracker/src/vocabulary_store.rs` with the caps constants and the `Kind` enum, schema tests.
- (b) Every later step reads or writes these columns.
- (c) `ADDED_COLUMNS` array length grows from 11 to 15. The header comment of `item_history`
  (`item_schema.rs:4-5`) says NULL actor with an operator means an operator remap. The purge
  coverage test (`purge_columns_tests.rs`) lists uuid columns only, so `operator` (text) needs no
  entry; confirm it stays green. Tests: an over-long description, a bad name and a 129-byte operator
  are refused by the `CHECK`s; a pre-F1.3 table without `version` fails `migrate`.

### Step 2: the vocabulary read op [core-implementer, opus]
- (a) `api/tracker/api/src/lib.rs` (`User` trait: `vocabulary()`, path `/tracker/vocabulary`,
  `#[retry_safe]`, any signed-in caller, no project check), new types `Vocabulary { types, flags,
  priorities: Vec<VocabularyValue> }` and `VocabularyValue { name, description, position, archived }`
  in `api/tracker/api` (the rpc glue is generated from `tracker_user_meta!`,
  `api/tracker/rpc/src/lib.rs:16-17`, no edit); `modules/tracker/src/vocabulary_store.rs` (read),
  a new `modules/tracker/src/vocabulary.rs` (the op); no input-field policy row (the op has no
  inputs); tests.
- (b) The provider's panels (step 6) and F1.4/F1.7 read the same query.
- (c) One query per table ordered by `position, name`; archived values included and marked. Wired
  as the other `User` ops (`modules/tracker/src/lib.rs:164-187`). Tests: order, archived marked,
  an anonymous call refused by the gateway grammar (no `auth = "none"`).

### Step 3: add, edit, archive and unarchive [core-implementer, opus]
- (a) A new `modules/tracker/src/vocabulary_schema.rs` (`tracker.add_value`, `tracker.edit_value`
  (description and position), `tracker.set_value_archived`, `tracker.delete_value`), registered
  as `.sql(VOCABULARY_DDL)` in the migrate chain (`modules/tracker/src/schema.rs:203-211`);
  `vocabulary_store.rs` (calls and outcome enum: `Ok`, `Taken`, `CapReached`, `Stale(current)`,
  `Gone`, `NoOp`); a new `modules/tracker/src/vocabulary_tests.rs`.
- (b) The provider (step 7) dispatches to these; remap (step 4) needs archive.
- (c) Add: count cap under the table lock, `ON CONFLICT (name) DO NOTHING RETURNING` to tell
  `Taken`. Delete (decision 8): only an archived value no item holds (types and priorities: the
  foreign key; flags: `NOT EXISTS (… flags @> ARRAY[name])`, safe without item locks because no
  writer can add an archived flag), else `InUse`. Edit and archive: `UPDATE … WHERE name = $1 AND version = $2`, on 0 rows re-read to tell
  `Gone` from `Stale`; archiving an archived value (or unarchiving a live one) is `NoOp`. Tests:
  each outcome; the cap counts archived rows and a delete frees a slot; after archive `create_item` with that type is
  `Invalid` while an item already holding it reads back unchanged and a `set_fields` on another
  field of it still succeeds; unarchive makes it writable again; a priority reorder changes
  `ready` order.

### Step 4: remap [core-implementer, opus]
- (a) `vocabulary_schema.rs` (`tracker.remap_value(p_kind, p_from, p_to, p_from_version, p_operator,
  p_reason)`), `vocabulary_store.rs`, `vocabulary_tests.rs`.
  `modules/tracker/src/schema.rs` (`tracker.delete_project` locks its items `ORDER BY id FOR UPDATE`
  before the `DELETE`).
- (b) Rename (step 5) is built on it.
- (c) Runs as the shared rules' timeouts say. Refuses a live source (`NotArchived`), an unknown or archived target, `from = to`, and a
  stale source version. Target empty: for a priority it clears the field, for a flag it removes it;
  for a type it is refused (`NOT NULL`). Lock order and per-item writes as in the shared rules.
  Returns the count of rewritten items. Tests: one history row per item with `operator` set and
  `actor` NULL; earlier history rows byte-identical before and after; versions bumped and a
  `set_fields` with the old `expected_version` gets `Conflict`; flags deduped and sorted when the
  target was already present; items in two projects, one private, both rewritten; a remap with no
  items is `Ok(0)` with no history row; a second connection archiving the target while a remap
  holds it waits for the remap's commit (the test sets its own `lock_timeout`); a remap blocked by
  a held item past its `lock_timeout` answers Unavailable and writes nothing; `delete_project` and
  a remap over the same items both finish.

### Step 5: rename [core-implementer, opus]
- (a) `vocabulary_schema.rs` (`tracker.begin_rename`), `vocabulary_store.rs` (`rename`),
  `vocabulary_tests.rs`.
- (b) Decision 1; the provider's rename action (step 7) calls it.
- (c) Three transactions, in order: (1) `begin_rename`: `LOCK TABLE` first, then insert the new
  name copying description and position and archive the old row (on its shown version);
  (2) `remap_value(old, new, reason 'rename')`; (3) `delete_value(old)` (step 3). A failure after
  (1) leaves the old archived and the new live; the outcome says so, and the operator finishes with
  Remap (old → new) then Delete, both on the page (step 8). Rename to a taken name is `Taken` before (1); the count cap
  applies to (1) (the old row still exists, so a full table refuses a rename: noted in the
  provider's error text). Tests: items and history after rename; the old name gone and free; a
  forced failure between (1) and (2) leaves the resumable state.

### Step 6: mockup of the vocabulary page [mockup-implementer, sonnet]
- (a) `UILayout/redesign/assets/pages-platform.js` (new `P.trackerVocabulary`),
  `UILayout/redesign/assets/registry.js` (platform nav entry, as `config` at `:33`), a new
  `UILayout/redesign/tracker-vocabulary.html` shell (as `config.html`), fake rows in
  `UILayout/redesign/assets/data.js`, `UILayout/redesign/README.md` index line.
- (b) The mockup is the spec for steps 7 and 8.
- (c) Three panels (Types, Flags, Priorities), each a table: name (mono), description, position,
  items holding it (count), state badge (live / archived); a panel tool "New value"; row actions
  Edit, Archive / Unarchive, Rename (danger), Remap (danger, archived rows only, a select of the
  live values plus "none" for flags and priorities), Delete (danger, archived rows only). Plans update mockups (owner); the owner
  restyles later. After the commit the lead republishes the admin portal mockup artifact.

### Step 7: provider, read side [core-implementer, sonnet]
- (a) `modules/tracker/Cargo.toml` (`controlplane`), a new `modules/tracker/src/admin.rs`
  (`Provider`: manifest, `panel`, empty `search`), `modules/tracker/src/lib.rs` (`init`
  contributes `PROVIDER_SLOT`, as `modules/wallet/src/lib.rs:381-382`),
  `core/controlplane/src/order.rs` (`platform_nav::TRACKER` = 45), `modules/tracker/src/admin_tests.rs`.
- (b) Step 8 adds the actions to this manifest.
- (c) A platform nav entry "Tracker vocabulary", one page (`Layout::Stack`), three
  `ContributionDecl`s (`min_role` Viewer) whose `panel` returns a `DataTable` per the mockup,
  rows in `position, name` order, the item count an exact `count(*)` per value (no index; comment
  says so), a count always a `Cell`, `item_noun` a `controlplane::Noun`. `Manifest.writes` true.
  No template change is expected (generic macros); if one is needed, stop and report. A
  `core/controlplane` pub change regenerates its public-API baseline in the same commit
  (`cargo +nightly public-api -p controlplane -s --color=never` into
  `docs/reference/public-api-baseline/controlplane.txt`). Tests: panels list seeded values in order
  with counts.

### Step 8: provider, actions [core-implementer, opus]
- (a) `modules/tracker/src/admin.rs` (`ActionDecl`s, `invoke`, `prepare` for the forms),
  `modules/tracker/src/admin_tests.rs`, `modules/tracker/src/conformance.rs`
  (`conformance_cp_invoke_input_rejected`, as `modules/config/src/conformance.rs:13`),
  `tools/conformance/src/policy.rs` (its case, as `:1803`).
- (b) Needs steps 3-5 and 7.
- (c) Actions: `vocabulary.add` (PanelTool form: name, description, position), `vocabulary.edit`,
  `vocabulary.archive` / `vocabulary.unarchive` (Confirm), `vocabulary.rename`,
  `vocabulary.remap` (`danger` Forms whose title is the question, with a warning note, since a
  `ConfirmSpec` carries no fields) and `vocabulary.delete` (`danger`, `ConfirmSpec`); remap and
  delete shown on archived rows only; all `min_role` Operator. The form carries the row
  version as `revision`; `expected_revision` is compared in SQL. Outcome mapping: `Taken`,
  `CapReached`, `InUse` and bad input → `FieldErrors`; `Stale` → `Conflict`; `NoOp` → `NoOp`; remap
  reports the rewritten count in its success note. `InvokeCall.operator` goes to remap and rename.
  Input caps checked before dispatch (wallet `invoke`, `wallet/src/admin.rs:1026-1054`). Tests:
  each action's outcome mapping, a Viewer refused, a stale revision → Conflict, the operator login
  written to history.

### Step 9: split wiring [core-implementer, sonnet]
- (a) `cmd/admin-svc/src/lib.rs` (`peer_face("tracker", wiring, "127.0.0.1:9021")`),
  `cmd/admin-svc/src/main.rs` (`TRACKER_EDGE_ADDR`, header "fifteen" → sixteen and the list),
  `tools/processctl/src/fleet.rs` (admin-svc dependency `tracker-svc`, peer `("TRACKER", 9021)`),
  `tools/processctl/src/fleet_tests.rs:223` mirror; roadmap F1.6 bullet gains "the vocabulary page
  through admin-svc (`tools/splitproof`, as `apikeys_admin_checks.rs`)".
- (b) Without it the page exists only in the monolith (proven split).
- (c) Tests: `cargo test -p processctl`, `cargo test -p checkmodules` (admin-svc's module set
  builds); no fleet is started.

### Step 10: docs [docs-writer, sonnet]
- (a) `modules/tracker/src/lib.rs` header (the provider, the read op), `.claude/rules/domain-modules.md`
  (a `tracker` bullet: vocabulary page, remap rules, `operator` history column),
  `docs/todo/tracker.md` (leftovers from the steps; the dev-key-client item gains
  `tracker.vocabulary`; a Known limits item: nothing reads `item_history.operator` until a history
  read op, F1.4/F1.7), roadmap F1.3 marked done, this plan's Status.
- (b) Last, against landed code.

No goldens bless or verifyctl step: owner 2026-12-12, they run once after F1 is finished,
not per phase plan.
