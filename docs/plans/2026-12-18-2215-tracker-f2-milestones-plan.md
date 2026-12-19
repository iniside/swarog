# Tracker F2: milestones, Roadmap tab and weekly duplicate review
Version: 2

Priority: next
Area: tracker

## Context

Owner, 2026-12-18: "ok zaczniemy od F2" (phase F2 "Milestones, Roadmap view, dedupe job" of
`docs/plans/2026-12-10-1436-agent-tracker-roadmap-plan.md`), then, after reviewing the Claude Design mockups: Roadmap
"powinien [byc] na tym samym barze co reszta opcji"; the tracker sub-head under Issues ("Items, Docs, Roadmap..") makes
no sense next to the repository tabs; "ten modal merge confirmation podoba, da sie go zrobic?"; "ok to zaczynaj".

Outcome: a repository linked to a tracker project gets a **Roadmap** tab (milestone list with progress, a timeline view,
a milestone page, a new/edit form, a signed-out view); items carry at most one milestone (Items column, `milestone:`
filter, issue page field with a picker); a weekly job lists likely duplicate pairs per project for the project admins,
who merge a pair (behind a confirmation dialog), dismiss it or put it off. The repository pages lose the tracker
sub-head: Issues, Roadmap and Docs are repository tabs, New item is a button on the Issues list, the tracker settings are
Settings sub-tabs.

Spec: the mockups `UILayout/portal/repo-roadmap.html`, `repo-roadmap-anon.html`, `repo-milestone.html`,
`repo-milestone-new.html`, `repo-milestone-snippets.html`, `repo-tracker-duplicates.html`, `repo-issues.html`,
`repo-tracker-settings.html`, `repo-settings.html` (commits 963424d2, 01f1b4f5, 9dc1c215, 442662bb) and their
`UILayout/portal/README.md` rows. The mockup decides which elements a page has and what data they show.

Excluded: F4 (discussions, `tracker.*` events, notifications), tracker-cli milestone or duplicate commands (D6), the
`/t/{key}` pages' own layout (they keep their tabs; Roadmap is drawn under `/r/{id}` only), the C# client, Weles,
admindiff and admincheck. No new module or service; no event topic.

### Facts the plan rests on

- Links: `tracker.links` (`modules/tracker/src/link_schema.rs`) stores `from_kind`, `to_kind` as free text;
  `links_edge_idx` is unique on (from_kind, from_id, kind, to_kind, to_id), so nothing stops two milestone links on one
  item. Kinds and pairs are code lists: `LINK_KINDS`, `OBJECT_KINDS`, `LINK_PAIRS` (`api/tracker/api/src/items.rs:70-152`),
  checked in `modules/tracker/src/links.rs:101-131`. The roadmap plan's F2 says milestones are "linked through the F1 table".
- Items: `tracker.items` (`item_schema.rs:44`) has `version` and a CHECK of the eight states; `set_item_state`
  (`item_write_schema.rs:85-170`) allows `duplicate` only with an outgoing `duplicates` link and moves nothing.
  `CLOSED_STATES` = done, obsolete, duplicate (`items.rs:19-39`). History is `tracker.item_history` with
  `{"field":[old,new]}` changes.
- Duplicate detection at create: the trigram query in `create_item` (`item_schema.rs:262-275`), threshold
  `SIMILARITY_THRESHOLD` 0.3, `MAX_CANDIDATES` 5, GIN index `items_title_trgm_idx`; pg_trgm lives in schema `tracker`.
- Filter: `query::parse` (`modules/tracker/src/query.rs:82-125`), `QUERY_FIELDS`/`PRESENCE_FIELDS`/`SUMMARY_FIELDS`
  (`items.rs:~174-226`), executed by `tracker.list_items` (`list_schema.rs:12-72`, 22 positional parameters).
  Readability is `tracker.project_readable` (`item_schema.rs:~105`) and `service::readable`.
- Schema: `migrate` is `refuse_stale_tables` then `CREATE ... IF NOT EXISTS` and `CREATE OR REPLACE FUNCTION`
  (`schema.rs:199-300`); a column added to an existing table is refused at boot and needs a forward migration with the
  owner's go (`memory/live-system-no-wipe.md`). New tables and replaced functions need none.
- Lock order (`document_store.rs:115-118`, `link_schema.rs:10-12`, `purge_schema.rs:178-205`, `lib.rs:19-20`):
  `lock_users`, the project row (`FOR KEY SHARE` for item and link writers), documents by id, items `ORDER BY id FOR
  UPDATE`, links by id. `delete_project` (`schema.rs:141-170`) deletes links of item and document ends only.
- Scheduler: schedules are rows `(name, interval_seconds, last_fired)` seeded in `modules/scheduler/src/lib.rs:165-200`
  with a `schedule_names` constant (`api/scheduler/events/src/lib.rs:54-87`; `seeded_schedule_names_are_contract`
  pins the pair). Tracker already consumes `scheduler.fired` (`PURGE_SWEEP_SUB`, `lib.rs:283-288`); a handler runs in
  the delivery transaction under the plane's 10 s timeout (lorehub bounds itself at 5 s, `prune.rs:50-60`). A new seed row
  is due at first boot.
- Portal: repository tabs in `portal/src/templates/repo.html:40-55` (Issues/Docs when `repo.tracker_issues`/`tracker_docs`,
  set at `browse_pages.rs:580-584`); the tracker sub-head is `repo-tracker.html:15-38` built from `ProjectChrome`
  (`tracker_pages.rs:167-230`), asserted by `tracker_chrome_tests.rs:137`. Tracker gateway routes
  `portal/src/gateway/tracker.rs:14-75`, policy `SWAROG_PORTAL_API_POLICY` (`scripts/lib/portal.sh:147-152`) checked by
  `policy_tests.rs` and `tools/apikeysctl/src/tests.rs:266-375` (which also checks `SWAROG_TRACKER_API_POLICY` in
  `scripts/lib/tracker.sh` holds every `auth="user"` op). CSP `script-src 'self'` (`portal/src/main.rs:353-368`);
  `boot.js` (`UILayout/portal/assets/boot.js`) has popovers and copy buttons, no dialog; `bundle.css:317-326` has the
  `.modal` styles the mockup uses.
- No module consumes tracker events (`api/tracker/events` is empty until F4); demoseed has no tracker coverage.

### Overlap: why not extend X

- **Item fields** (`set_fields`, tracker-item-fields plan): a milestone column on `items` would be a forward migration
  on the live host and contradicts the roadmap plan's "linked through the F1 table". Rejected for the link edge (D1).
- **Areas** (`tracker.areas`, `areas.rs`): per-project named objects, but no due date, state, description or CAS
  version, and an item holds an area as a field. The milestone table copies the areas op shape and adds the vocabulary's
  `version` CAS; it is not an area.
- **Documents** (plans): have steps and status, but are synced from files. Milestones are edited in the portal. The
  milestone page reads plans that address its items; it does not store plans.
- **Create-time duplicate check**: the weekly scan reuses its trigram query and threshold (one similarity rule), applied
  across a project's open items instead of one new title.
- **`set_item_state` duplicate**: the merge ends in the same state and `duplicates` link; it adds the move of links and
  comments in one transaction, which no op does today.

### Decisions (proposed; approval of the plan approves them)

- **D1 Milestone link.** An item is on a milestone through a `tracker.links` row (from item, kind `milestone`, to kind
  `milestone`, to the milestone id). At most one per item, enforced inside the write function under the item lock.
  Written only by the milestone ops (`link`/`unlink` refuse the kind, as for `part-of`).
- **D2 Merge direction.** A pair row shows "Merge into ASH-n" for the older (lower number) item; the dialog has a
  "Merge the other way" link that reopens it for the other direction. The merged item becomes `duplicate` with a
  `duplicates` link to the survivor. What moves: the item-to-item links a user writes with `link` (both directions,
  re-pointed to the survivor, deduplicated, no self-link), its comments, and its milestone link when the survivor has
  none. What stays on the merged item: links written by sync, commits or reviews (`part-of`, `addresses`,
  `implemented-by` and any row whose `source` is not a user), and its history. A plan step task (an item with a
  `part-of` link) cannot be the merged item (Invalid, with its own reason); it can be the survivor.
- **D3 Cadence.** Schedule `tracker-dedupe` fires hourly; each fire scans at most a bounded number of projects whose
  last scan is older than 7 days (`tracker.dedupe_runs`), within a 5 s budget. The page shows each project's last and
  next scan.
- **D4 Pair states.** `pending`, `dismissed` ("Not duplicates": never listed again for that pair), `later` (hidden until
  the project's next scan, then pending again), `merged`. A pair is unique per (project, lower item, higher item).
- **D5 Rights.** Milestone create/edit/close/reopen/delete and setting an item's milestone need the project `write`
  action; reading needs `read` (public projects through `public*` twins); the duplicates list, dismiss, later and merge
  need project `admin`.
- **D6 No CLI command.** Agents set milestones through the portal for now; a `--milestone` flag is a later issue. The
  CLI key policy still names every new `auth="user"` op, as `apikeysctl` requires of all user ops (step 8).
- **D11 No new trait.** Milestone ops join the `User` trait (beside areas, project-scoped objects) and
  `setItemMilestone`, the pair ops and `mergeItems` join the `Items` trait, so the module's two-trait wiring
  (`modules/tracker/src/lib.rs:259-277`, gateway-svc `describe_peer`, `opscatalog-gen`, `topiccheck`, `apikeysctl`
  lists) needs no new site.
- **D12 Lock order with milestones.** `lock_users`, the project row (`FOR KEY SHARE`; `FOR NO KEY UPDATE` for
  milestone create, which serializes the cap without blocking item writers), the milestone row (`FOR SHARE` to set it on
  an item or move it in a merge, `FOR UPDATE` to edit, close or delete), documents by id, items `ORDER BY id FOR
  UPDATE`, links by id, then `milestone_history` and `duplicate_pairs` rows by id, after every item and link lock (the
  dedupe scan locks both items of a pair before the pair row, also when it turns a `later` pair pending). The dedupe scan takes its project row `FOR KEY SHARE` before inserting pairs, so
  `delete_project` waits on the row instead of deadlocking on the items.
- **D7 Layout.** The repository-layout change of 442662bb is built in this plan (step 10).
- **D8 Dialog.** A `<dialog class="modal">` opened by a `data-open` handler in `boot.js`; the trigger is a link
  `?confirm=<pair>` that, without JS, renders the page with the dialog open, so tests see it server-side.
- **D9 Milestone URLs** use the milestone id (`/r/{id}/roadmap/{milestone-id}`), not a title slug; titles are unique per
  project (case-insensitive) and the filter uses the title (`milestone:"Ashfall Alpha"`).
- **D10 Verification.** Each step runs its crates' tests; goldens, baselines and conformance are blessed once (step 16);
  `verifyctl` runs once at the end (step 16) and one split proof covers the new ops through gateway-svc (step 17).

## Steps

### Step 1 (SWG-342): Tracker contract for milestones and duplicate pairs [core-implementer, opus, medium]

(a) `api/tracker/api/src/items.rs` (`LINK_MILESTONE`, `OBJECT_MILESTONE`, the (item, milestone, milestone) pair in
`LINK_PAIRS`, `milestone` in `QUERY_FIELDS`, `PRESENCE_FIELDS` and `SUMMARY_FIELDS`), a new
`api/tracker/api/src/milestones.rs` (types `Milestone` with id, project, title, description, due date, state open/closed,
version, created_by and times; `MilestoneRow` with readable counts by state; `MilestoneDetail` with the milestone, linked
plans (slug, title, status, done/total steps, addressed keys) and recent activity; `DuplicatePair`; caps
`MAX_MILESTONE_TITLE_BYTES`, `MAX_MILESTONE_DESCRIPTION_BYTES`, `MAX_MILESTONES_PER_PROJECT`), `ItemSummary` and `Item`
gain an optional `milestone` (id and title); `api/tracker/api/src/lib.rs` `User` trait (D11): `listMilestones`,
`publicMilestones`, `getMilestone`, `publicMilestone`, `createMilestone`, `editMilestone`, `setMilestoneState`,
`deleteMilestone`; `api/tracker/api/src/items.rs` `Items` trait: `setItemMilestone`, `duplicatePairs`, `resolvePair`
(action dismiss|later), `mergeItems`. `api/tracker/rpc` regenerates from the two existing meta macros; no new trait.
(b) First: every later step compiles against it. (c) Writes take `expected_version` (Conflict on a stale one, as
`set_fields`); `setItemMilestone` takes the item's `expected_version` and an optional milestone id; `mergeItems` takes
`from`, `into` and both expected versions. Public twins are `auth = "none"`, like `public_items`. No new event types. `modules/tracker/src/links.rs`
`check_link` refuses the milestone kind for `link` and `unlink` (Invalid, D1) in this step, so no manual milestone
link can be written once the pair is in `LINK_PAIRS` (moved from step 5a after the step 1 review, owner 2026-12-18).
`MilestoneActivity` carries `on_behalf_of` and `model` as `ItemHistoryEntry` does; the merge answer carries the moved
link and comment counts (the mockup's merged banner); a milestone or pair id that is not a uuid is Invalid before any
I/O.
Tests: serde round trips, caps, the new pair in `LINK_PAIRS`, and `link`/`unlink` refusing the milestone kind. Verification: `cargo test -p trackerapi`.

### Step 2 (SWG-343): Tracker schema for milestones and duplicate pairs [core-implementer, opus, medium]

(a) `modules/tracker/src/milestone_schema.rs` (new: `tracker.milestones` with project FK `ON DELETE CASCADE`, unique
lower(title) per project, `version`; `tracker.milestone_history` with `milestone_id` `ON DELETE CASCADE`;
`tracker.duplicate_pairs` with both item FKs `ON DELETE CASCADE`, the ordered pair unique, state and `resolved_by`;
`tracker.dedupe_runs` with `project_id` `ON DELETE CASCADE`), `schema.rs` (DDL chain; `delete_project` already
removes milestone links through its item-end clause, `schema.rs:158-163`, and the rest goes by cascade),
`purge_schema.rs` (entries for `milestones.created_by`, `milestone_history` actor and operator,
`duplicate_pairs.resolved_by`, nulled as items' are), `purge_columns_tests.rs` (`NOT_A_USER` gains `milestone_id`
and the pair's two item columns), `modules/tracker/src/milestone_schema_tests.rs`.
(b) Before the ops (steps 3 to 7) that use the tables. (c) Only new tables and `CREATE OR REPLACE` functions: no column
or CHECK change on an existing table, so the live host boots without a forward migration (state it in the commit).
`duplicate_pairs` references both items with `ON DELETE CASCADE`. Tests: `delete_project` on a project with
milestones, milestone links and pairs leaves none; the user purge clears `created_by` on milestones and their history.
Verification: `cargo test -p tracker` (schema tests).

### Step 3 (SWG-344): Milestone writes [core-implementer, opus, medium]

(a) `modules/tracker/src/milestones.rs` (new, the op bodies), `milestone_store.rs` (new), `service.rs`/`lib.rs`
(serve the `Milestones` trait writes), tests. (b) After step 2. (c) create, edit (title, description, due date), close,
reopen and delete, each with `write` on the project (D5), CAS on `version`, one `milestone_history` row per change
(`{"field":[old,new]}`), `MAX_MILESTONES_PER_PROJECT` counted under the project row `FOR NO KEY UPDATE` (D12). Delete removes the milestone's
links in the same transaction (the items stay and their history gets a "milestone cleared" row). A title already used in
the project is Invalid with its own reason. Tests: CAS Conflict, duplicate title, cap, delete clears links and writes item
history, a reader is Forbidden, an unknown project NotFound, two concurrent creates at the cap leave one. Also, from the step 2 review: the size probes in `milestone_schema_tests.rs` use `MAX_MILESTONE_TITLE_BYTES + 1`
and `MAX_MILESTONE_DESCRIPTION_BYTES + 1` from `trackerapi` (the description limit gets its own probe), and
`tracker.duplicate_pairs` gets a CHECK that the lower item id comes first (`DuplicatePair{lower, higher}`), with a test
that a reversed insert is refused. Verification:
`cargo test -p tracker`.

### Step 4 (SWG-345): Milestone reads and public twins [core-implementer, opus, medium]

(a) `milestones.rs`, `milestone_store.rs`, a read SQL function in `milestone_schema.rs`, tests. (b) After step 3.
(c) `listMilestones` answers every milestone with done/total and the not-done breakdown by state counted only over items
the caller reads (`project_readable`), total excluding `obsolete` and `duplicate`, plus the top three not-done items by
priority, and the count of open items on no milestone; open first by due date (none last), closed after.
`getMilestone` adds the plans (documents of type plan with `addresses` links to the milestone's items, with done/total
steps from their `part-of` tasks) and the last 10 activity rows (milestone history and the history of its items,
newest first). `publicMilestones`/`publicMilestone` read a public project only, as `public_items`. Tests: counts exclude
an item the caller cannot read and obsolete/duplicate items; ordering; a private project via the public twin is NotFound.
Verification: `cargo test -p tracker`.

### Step 5a (SWG-346): Set an item's milestone [core-implementer, opus, medium]

(a) `modules/tracker/src/milestones.rs` (`setItemMilestone`), `milestone_schema.rs` (the write function
`tracker.set_item_milestone`), `item_store.rs` and `items.rs` (`Item.milestone`), the link readers (`item_links`, `items_linked_to` and their public twins) leaving out milestone
edges, which the item's own field shows, `modules/tracker/src/milestone_items_tests.rs`. (b) After step 3 (milestones
exist). (c) In the D12 order: the milestone `FOR SHARE`, then the item; checks `expected_version`; the milestone must be
in the item's project (NotFound otherwise) and open (Invalid); replaces the item's milestone link (D1), bumps the item
version and writes `{"milestone":[old,new]}` history. Tests: one milestone per item under two concurrent sets, a
milestone of another project is NotFound, a closed one Invalid, delete of a milestone concurrent with a set on one of
its items ends without deadlock, history row, `item_links` not listing the edge.
Verification: `cargo test -p tracker`.
Owner, 2026-12-19: an item's milestone history keeps the title as well as the id, so it still reads after the milestone is deleted. Every item history row this plan writes for a milestone change carries both (one shape for set, move, clear and the `milestone-deleted` row of step 3's `tracker.delete_milestone`, which this step updates); the history reader shows the title. Test: delete a milestone, then the item's history still shows its title.
Also, from the step 4 review (merge request !133): (1) `modules/tracker/src/milestones.rs` milestone activity renders area changes of items from other readable projects with the milestone project's area names, so they show a raw uuid; resolve each row's areas from its own project, and pass the read scope `milestone_detail` already holds instead of calling `read_scope_to` again; (2) a test for `unassigned_open` in `milestone_store.rs` with an in-progress or blocked item and an obsolete item on no milestone (the count is every state except done, obsolete and duplicate); (3) the `trackerapi` milestones doc on top items says "then by key number", the SQL orders by project key, then number: make the doc say so.

### Step 5b (SWG-347): Milestone filter and column on the Items list [core-implementer, sonnet, medium]

(a) `modules/tracker/src/query.rs` (`milestone:<title>`, `no:milestone`, `has:milestone`), `list_schema.rs`
(filter parameter and the summary column), `item_store.rs` (`ItemSummary.milestone`), `modules/tracker/src/query_tests.rs`
and the list tests. (b) After step 5a. (c) `tracker.list_items` gains a parameter, so the DDL drops the previous
signature before creating the new one (precedent `claim_schema.rs:12`). An unknown milestone title is Invalid naming the
project's milestones (the mockup's filter error); the title match is case-insensitive. Tests: filter, presence fields,
unknown title, the summary field present only when asked. Verification: `cargo test -p tracker`.
Also, from the step 5a review (merge request !134): (1) `modules/tracker/src/milestone_items_tests.rs` `a_delete_racing_a_move_off_its_milestone_ends_without_deadlock` failed once in two full-crate runs because the delete did not reach its lock wait within `lock_waiter`'s 5 s budget (`vocabulary_tests.rs`); give this test a longer wait so the crate run stays green under load; (2) `api/tracker/api/src/items.rs` still documents the milestone history entry as `{"milestone": [old id, new id]}`: each side is `{"id","title"}` or null, and `item_types.rs` should say the milestone side shows as its title.

### Step 6 (SWG-348): Weekly duplicate scan and pair ops [core-implementer, opus, medium]

(a) `api/scheduler/events/src/lib.rs` (`schedule_names::TRACKER_DEDUPE`), `modules/scheduler/src/lib.rs` (seed row,
3600 s), `modules/tracker/src/dedupe.rs` (new: subscription `tracker.dedupe-on-scheduler.v1` on `scheduler.fired`,
handler ignoring other names), `lib.rs` (registration), `modules/tracker/src/dedupe_schema.rs` (new: scan function),
`modules/tracker/src/dedupe_pairs.rs` (new: `duplicatePairs`, `resolvePair`), `dedupe_tests.rs` (the existing
`duplicates_tests.rs` covers the create-time check and stays). (b) After step 2. (c) Per fire, within 5 s, scan the
projects whose `dedupe_runs` is older than 7 days (D3), one project per transaction with its row `FOR KEY SHARE` (D12):
one self-join of the project's open items (`a.id < b.id AND a.title % b.title`, the create-time threshold set the same
way) gives candidate pairs, inserted `ON CONFLICT DO NOTHING` on the ordered pair, then the project's `dedupe_runs`
row is stamped; pairs are written lower id first (the CHECK of step 3); locks per D12, pair rows after both items
(also when a `later` pair turns pending); `later` pairs of a scanned project turn pending; a `dismissed` pair is never re-inserted. `duplicatePairs` lists
pending pairs with both items' summaries, the similarity and the project's last/next scan; it needs `admin` (D5).
Tests: a re-fire inside 7 days changes nothing; dismissed stays dismissed; later returns after the next scan; the budget
stops between projects; a non-admin is Forbidden; a project deleted
while a scan of it waits ends without deadlock. Verification: `cargo test -p scheduler -p schedulerevents -p tracker`.
Owner, 2026-12-19 (step 6 review, merge request !136): a resolved pair records who it was for, as every other tracker write does. `tracker.duplicate_pairs` gains `on_behalf_of uuid`, `on_behalf_of_deleted boolean NOT NULL DEFAULT false` and `model text` in its `CREATE TABLE` (the table never reached the live host: no migration; local databases are wiped), with purge entries for `on_behalf_of` (and its deleted mark) as `milestone_history` has; `resolvePair` resolves `on_behalf_of` through `effective_member` (an agent acts only for its owner, `AGENT_FOR_OWNER`) and stores all three; a later pair turned pending clears them with `resolved_by`.

### Step 7 (SWG-349): Merge two items [core-implementer, opus, medium]

(a) `modules/tracker/src/dedupe_pairs.rs` (`mergeItems`), `dedupe_schema.rs` (`tracker.merge_items`),
`modules/tracker/src/merge_tests.rs`. (b) After step 6. (c) One transaction in the D12 order: `lock_users`, project
`FOR KEY SHARE`, the survivor's milestone `FOR SHARE` when one moves, both items `ORDER BY id FOR UPDATE` (never
source first), then links by id, then the pair row and `milestone_history` last. Both items in the same project, both expected versions current, the source not closed
and not a plan step task (D2), else Conflict or Invalid. Moves per D2, then inserts the `duplicates` link and calls
`tracker.set_item_state` for the source, so the duplicate rule, a needs-decision source's refusal and the claim release
on leaving in-progress are the existing ones; both items get history rows naming the merge, and the pair (if any)
becomes `merged`. Needs project `admin`. Tests: user links in both directions re-pointed, deduplicated, no self-link;
sync/commit links and `part-of` left in place; a plan step task as source Invalid; comments moved; milestone rule; a
claimed in-progress source has its claim released; a needs-decision source refused; stale version Conflict;
cross-project Invalid; a concurrent merge in the opposite direction does not deadlock (one wins, the other gets
Conflict). Verification: `cargo test -p tracker`.
Owner, 2026-12-19: the pair a merge marks `merged` records `resolved_by`, `on_behalf_of` (through `effective_member`) and `model`, as `resolvePair` does (step 6).
Also, from the step 6 review: the `resolve_pair` doc in `api/tracker/api/src/items.rs` (and `merge_items`'s) should say "The named users are as at `Self::set_fields`" (an agent acts only for its owner; a purged actor or on_behalf_of is refused).
Owner, 2026-12-19 (step 7 review, merge request !137): a closed milestone stays on the merged item (the survivor gets only an open one, as `set_item_milestone` refuses a closed one); a third item's link re-pointed by a merge gets no history row or version bump on that item (D12 locks only the two merged items); a re-point that meets a concurrent identical link is dropped as a duplicate, not an Internal error.

### Step 8 (SWG-350): Policies, catalogs and conformance entries [core-implementer, sonnet, medium]

(a) `scripts/lib/portal.sh` (`SWAROG_PORTAL_API_POLICY`: every new op, public twins included), `scripts/lib/tracker.sh`
(`SWAROG_TRACKER_API_POLICY`: every new `auth="user"` op, which `tools/apikeysctl/src/tests.rs:368-380` requires to equal
the user ops of `User` and `Items`), `tools/conformance/src/policy.rs` (an entry per new input field, caps from step 1),
`opscatalog/src/generated.rs` (regenerated). The apikeysctl agent-role deny lists (`the_agent_role_policies_name_only_the_ops_each_role_may_call`) gain the new user ops: it reads the two traits (D11).
(b) After steps 1 to 7 (the op set is final). (c) No golden is blessed here (step 16). Verification: `cargo test -p
apikeysctl -p conformance -p opscatalog` (the input golden stays red until step 16, as planned).

### Step 9 (SWG-351): Portal gateway, wire types and fakes [core-implementer, sonnet, medium]

(a) `portal/src/gateway/tracker.rs` (`ROUTES` and client methods for every new op), `gateway/tracker_types.rs`
(milestone and pair types, `milestone` on items), `portal/src/fake_gateway/tracker.rs` and a new
`fake_gateway/tracker_milestone_ops.rs` (handlers with the server's refusals), `portal/src/gateway/tracker_tests.rs`.
`policy_tests.rs` checks `tracker::ROUTES` (`:194`), so ROUTES entries are enough. (b) After step 8 (policy names). (c) The fake keeps milestones, links and pairs in memory and answers the
same Conflict/Forbidden/NotFound as the module. Verification: `cargo test -p portal` (gateway and policy tests).
Also, from the step 5b review (merge request !135): the portal fake keeps its own copy of the Items query rules (`portal/src/fake_gateway/tracker_ops.rs`, the query parse and the field match); teach it `milestone:` (title, case-insensitive), `has:milestone`/`no:milestone` and double-quoted values after a `:`, as `modules/tracker/src/query.rs` `split_tokens` now does.
Also, from the step 8 review (merge request !138): the 12 `ROUTES` entries in `portal/src/gateway/tracker.rs` already exist (step 8 needed them); do not add them again: update `gateway::tracker::tests::every_route_in_table_is_called_with_expected_auth_and_headers` (`portal/src/gateway/tracker_tests.rs`, 59 routes become 71) and call all 12 new routes there. And fix the wording in `tools/conformance/src/policy.rs`: the `milestone` rows of getMilestone, publicMilestone and setItemMilestone cite `check_target` but those ops check the uuid inline; the createMilestone title row says "at most" but the check is 1 to 255 bytes.

### Step 10 (SWG-352): Repository layout without the tracker sub-head [mockup-implementer, sonnet, medium]

(a) `portal/src/templates/repo.html` (Roadmap tab after Issues when the repository has a project; Settings sub-tabs
General / Issues & Docs / Duplicates), `repo-tracker.html` (no project head, no sub-head tabs), `portal/src/pages.rs`
and `browse_pages.rs` (`tracker_roadmap` beside `tracker_issues`), `portal/src/tracker_pages.rs` (`ProjectChrome`: the
New item button on the Issues list, the active repository tab per page), `repo-settings.html` and the tracker settings
template (sub-tabs, crumbs `Settings / Issues & Docs`), `tracker_chrome_tests.rs` and the settings tests. (b) Before
the new pages (steps 11 to 15) that render inside this layout. (c) The `/t/{key}` layout (`tracker-project.html`) keeps
its tabs. Mockups: `repo-issues.html`, `repo-tracker-settings.html`, `repo-settings.html`. Tests: a repository page has
one tab bar with Roadmap; the issue list has New item for writers only; the Duplicates sub-tab shows for project admins
only. Verification: `cargo test -p portal`.

### Step 11 (SWG-353): Roadmap tab [mockup-implementer, sonnet, medium]

(a) `portal/src/tracker_roadmap_pages.rs` (new; `GET /r/{id}/roadmap`, `?view=timeline`), `templates/repo-roadmap.html`
(new), `portal/src/main.rs` (routers, public and signed-in), tests. (b) After steps 9 and 10. (c) List and timeline from
one `listMilestones` answer; the timeline places milestones by due date over the months they span, with today marked and
undated ones listed below; the states (empty for writers and readers, partial, error with request id, no project).
Signed-out uses `publicMilestones` with no write controls (`repo-roadmap-anon.html`). Mockups: `repo-roadmap.html`,
`repo-roadmap-anon.html`. Verification: `cargo test -p portal`.

### Step 12 (SWG-354): Milestone page and form [mockup-implementer, sonnet, medium]

(a) `portal/src/tracker_milestone_pages.rs` (new; `GET /r/{id}/roadmap/{milestone}`, `/roadmap/new`,
`/roadmap/{milestone}/edit`, POSTs for create, edit, close, reopen, delete), `templates/repo-milestone.html` and
`repo-milestone-form.html` (new), tests. (b) After step 11. (c) The items table is `listItems` with the milestone
filter, grouped by state as the mockup; linked plans and activity from `getMilestone`; the form's errors (empty title,
title taken, Conflict banner). Delete is a plain POST form, as the mockup (`repo-milestone.html:167`).
Mockups: `repo-milestone.html`, `repo-milestone-new.html`. Verification: `cargo test -p portal`.
Also, from the step 9 review (merge request !139): in `portal/src/fake_gateway/tracker_milestone_ops.rs`, `milestone_rows` checks item readability with `readable_item(key, false)` while `get_milestone`'s item list passes `public`; pass `public` through so the public twin's activity and plans use one scope, as the module does.
Also, from the step 11 review (merge request !141): (1) the Roadmap's "closed <date>" note (`portal/src/tracker_roadmap_view.rs`) uses `updated_at`, which an edit of a closed milestone moves (`tracker.edit_milestone` accepts edits to a closed milestone); the contract has no close time, so show "closed" without a date on the Roadmap and on the milestone page; (2) `days_from_civil` in `tracker_roadmap_view.rs` repeats the calendar maths inline in `rfc3339_ms` (`portal/src/pages.rs`): keep one `pub(crate)` function next to `civil` in `portal/src/pages_history.rs` and use it in both.

### Step 13 (SWG-355): Milestone on the Items list and the issue page [mockup-implementer, sonnet, medium]

(a) `portal/src/tracker_items_pages.rs` (Milestone column after State, the `milestone:` chip), `tracker_item_detail.rs`
and `tracker_item_view.rs` (Milestone field, writer picker as `<details class="pop-anchor">` with one POST button per open
milestone plus No milestone, `expected_version`), the history line, templates, tests. (b) After step 10. (c) The picker
posts to `setItemMilestone`; a Conflict shows the item's usual Conflict banner. Mockup: `repo-milestone-snippets.html`.
Verification: `cargo test -p portal`.

### Step 14 (SWG-356): Confirmation dialog primitive [core-implementer, sonnet, medium]

(a) `UILayout/portal/assets/boot.js` (a delegated click handler: `[data-open]` calls `showModal()` on the named
`dialog` and prevents the link's navigation), `UILayout/design-system/components/bundle.css` (`dialog.modal` border,
padding and `::backdrop`), a shared template partial `portal/src/templates/confirm-dialog.html`, registered by
`include_str!` where the duplicates page registers its template. (b) Before step 15. (c) The trigger is an `<a href="?confirm=...">` with `data-open`; the
server renders the dialog `open` when `confirm` names it, so the page works without JS (D8). Cancel is
`<form method="dialog">` with a link fallback. No inline script (CSP). Tests: a page rendered with `?confirm=` contains the
open dialog with its POST form and CSRF field. Verification: `cargo test -p portal`; the click path is an owner check.

### Step 15 (SWG-357): Duplicates page [mockup-implementer, sonnet, medium]

(a) `portal/src/tracker_settings_pages.rs` (`GET /r/{id}/settings/tracker/duplicates`, POSTs for merge, dismiss,
later), `templates/repo-tracker-duplicates.html` (new), tests. (b) After steps 10 and 14. (c) Pairs side by side with
similarity; "Merge into ASH-n" opens the dialog (D2: older item first, "Merge the other way" inside); states empty,
merged banner and Conflict. Project admins only; others NotFound as the other admin pages. Mockup:
`repo-tracker-duplicates.html`. Verification: `cargo test -p portal`.

### Step 16 (SWG-358): Goldens, baselines, conformance and verify [core-implementer, sonnet, medium]

(a) `docs/reference/contract-golden/`, `docs/reference/public-api-baseline/trackerapi.txt`, `trackerrpc.txt` and `schedulerevents.txt`,
`tools/conformance/input-fields.golden.tsv`. (b) After every code step. (c) Regenerate, diff and accept only rows of
the new ops and fields; then one `verifyctl` run per the `safe-verification` skill. Verification: the regenerated files
are clean on re-run and `verifyctl` is green (failures unrelated to F2 listed, not fixed).
Also: `cargo fmt -p tracker` reformats files landed by steps 1-7; run it and commit the result so the crate is fmt-clean.
Also, from the step 13 review (merge request !143): `milestone_chip` in `portal/src/tracker_items_pages.rs` does not treat `no:milestone` as its active state: with `no:milestone` in the query the chip offers it again and offers `milestone:X` beside it; treat it as active (a clear-link like the others) and add a test.

### Step 17 (SWG-359): Split proof of milestones through gateway-svc [test-author, opus, medium]

(a) `tools/splitproof/src/tracker_checks.rs` (new assertions). (b) After step 16 (code final, per
`memory/splitproof-only-after-code-is-final.md`). (c) In the split fleet: create a milestone, set it on an item, list
milestones as a reader and through `publicMilestones` on a public project, and check a reader who cannot see an item does
not count it; a merge through gateway-svc moves a link. Each assertion must fail on the previously wrong branch (for
example counting an unreadable item). Verification: one splitproof run.

### Step 18 (SWG-360): Docs [docs-writer, sonnet, medium]

(a) `docs/reference/tracker-cli.md` (filter fields, the duplicate states), `.claude/rules/domain-modules.md` (tracker:
milestones, the dedupe job, merge), `docs/reference/lore-portal.md` (Roadmap tab, layout), the roadmap plan's F2 status line. (b) After the code. Verification: none (prose).

### Step 19 (SWG-361): Deploy and live check [main, opus, medium]

(a) The Hetzner host (`memory/hetzner-test-host.md`). (b) Last. (c) Redeploy with the host profile; check boot (no
refused table), the Roadmap tab on the swarog repository, a milestone created and set on an item, the duplicates page
after the first scan. Owner checks: the dialog click path in a browser.
