# Tracker roadmaps: many roadmaps per project, many milestones per roadmap
Version: 3

Priority: next
Area: tracker

## Context

Owner, 2026-12-21: "Jedna roadmapa moze miec wiele mile stones. I mozemy miec wiele roadmap na projekt. i mam wrazenie ze
ten case nie jest obsluzony"; "tak jeden projekt na repo, jest ok"; on the five recommendations: "moze byc zgodnie z
rekomendacja"; after the mockup commit: "ok claude jest ok".

Outcome: a tracker project holds many **roadmaps**; a roadmap groups many milestones; a milestone is on at most one
roadmap or on none. The repository Roadmap tab lists the project's roadmaps and the milestones on no roadmap; a roadmap
page shows its milestones as today's list and timeline; writers create, edit, archive, reopen and delete roadmaps and pick
a milestone's roadmap in the milestone form.

Decided (owner, 2026-12-21, the five recommendations):

1. A milestone is on at most one roadmap: a nullable roadmap reference on the milestone, no many-to-many.
2. A milestone may be on no roadmap; the Roadmap tab lists those under "Not on a roadmap".
3. Existing milestones on the live host stay on no roadmap: the migration only adds a nullable column, no data rewrite.
   This plan carries the owner's go for that one additive migration (`ADD COLUMN IF NOT EXISTS roadmap_id uuid`).
4. The Roadmap tab is the list of roadmaps; each roadmap has its own page with the List/Timeline view of its milestones;
   the milestone page stays and names its roadmap.
5. A roadmap is open or archived and has no due date (its dates come from its milestones).

Kept as is (owner, 2026-12-21): one repository = one project (`projects_repository` unique index).

Not in scope: a `roadmap:` filter on the Items list, roadmap events on the bus, roadmaps on the `/t/{key}` pages (the
Roadmap tab exists only under `/r/{id}`, as today), many-to-many roadmap membership.

Spec: the mockups `UILayout/portal/repo-roadmap.html` (roadmap list and "Not on a roadmap"), `repo-roadmap-view.html`
(one roadmap), `repo-roadmap-new.html` (create, edit, delete), `repo-milestone.html` and `repo-milestone-new.html`
(Roadmap fact, crumbs and select), `repo-milestone-snippets.html` (pickers grouped by roadmap), `repo-roadmap-anon.html`
(signed out), commit 3d7805e3, and the README rows of `UILayout/portal/README.md`.

Overlap, why not extend:

- **Milestones** (`tracker.milestones`, ops on the `User` trait, `api/tracker/api/src/milestones.rs`): a roadmap is a
  second project-scoped object with its own name, state and CAS, grouping milestones; folding it into milestones (a
  "parent milestone") would give milestones two meanings and break the "one milestone per item" counts. Roadmap ops
  copy the milestone op shape instead (F2 plan D11: project-scoped objects join the `User` trait, no new trait).
- **Areas** (`tracker.areas`): areas classify items by part of the repository, have no state, no CAS and no grouping of
  milestones; a roadmap is not an area.
- **Documents of type plan**: plans address items and carry steps; they do not group milestones. No overlap.

Design decisions for the implementer (not owner decisions; the review may challenge them):

- D1 Routes. `/r/{id}/roadmap` stays the Roadmap tab (now the roadmap list). A roadmap page is
  `/r/{id}/roadmaps/{roadmap}` (`?view=timeline` as today), forms `/r/{id}/roadmaps/new` and
  `/r/{id}/roadmaps/{roadmap}/edit`, posts `.../archive`, `.../reopen`, `.../delete`. The milestone routes
  (`/r/{id}/roadmap/{milestone}`, `/r/{id}/roadmap/new`, `.../edit|close|reopen|delete`) keep their paths, so no
  link breaks; plural `roadmaps` avoids the uuid clash with `/r/{id}/roadmap/{milestone}`.
- D2 A milestone's roadmap is set through `createMilestone` and `editMilestone` (a new optional `roadmap` input,
  `roadmap` added to `MILESTONE_CLEARABLE`), under the milestone's `expected_version` CAS; no separate op.
  Refusals: unknown roadmap or one of another project `UNKNOWN_ROADMAP` (NotFound), archived roadmap `ROADMAP_ARCHIVED`
  (Invalid). Keeping the same roadmap on an edit does not check its state (an archived roadmap's milestones stay
  editable).
- D3 Deleting a roadmap moves each of its milestones to no roadmap in the same transaction: each moved milestone gets a
  version bump and a `milestone_history` row `{"roadmap":[{id,name},null]}`, so a CAS holder of that milestone sees the
  change. Archiving keeps the milestones on the roadmap. Items are untouched by both.
- D4 History rows name a roadmap as `{id,name}`, as F2 history names milestones `{id,title}` (owner, 2026-12-19), so they
  read after a rename or delete.
- D5 No foreign key from `milestones.roadmap_id` (the additive form forbids `REFERENCES`, `core/migrationform/src/lib.rs:47`).
  The tracker functions are the only writers: `create_milestone`/`edit_milestone` check the roadmap row under lock,
  `delete_roadmap` clears its milestones, and `delete_project` cascades roadmaps through `tracker.roadmaps.project_id
  REFERENCES tracker.projects ON DELETE CASCADE` while its milestones go with the project.
- D6 Lock order extends F2's D12: users, then the project row (`FOR KEY SHARE`; `create_roadmap` takes it `FOR NO KEY
  UPDATE` so concurrent creates queue on the cap check, as `create_milestone` does at `milestone_schema.rs:219-222`), then the
  roadmap row (`FOR SHARE` when a
  milestone write sets or keeps a roadmap, `FOR UPDATE` for roadmap edit, archive, reopen and delete), then milestones in
  id order (`FOR UPDATE`), then items. A milestone write locks only its target roadmap (the `p_roadmap` argument) before
  the milestone; the "same roadmap, skip the state check" comparison runs after `lock_milestone_write` has read the stored
  value. `delete_project` and the purge sweep (`purge_schema.rs:189-198`) lock roadmaps in id order before milestones; the
  "system order" comments at `schema.rs:150` and `purge_schema.rs:19` say so.
- D7 Counts are never stored: a roadmap's progress sums `done` and `total` over its milestones' rows from
  `tracker.milestone_rows` under the caller's `project_readable` scope; "next due" is the open milestone with the
  nearest due date. Caps: `MAX_ROADMAPS_PER_PROJECT` 50, name 1..255 bytes unique per project case-insensitively
  (`lower(name)`), description at most 4096 bytes, as for milestones.
- D8 Agent role grants: the implementer and reviewer roles get the roadmap reads as they hold the milestone reads; no role
  gets the roadmap writes (`docs/reference/tracker-cli.md` role statement at :524).
- D9 The Roadmap tab shows no count in the portal, as today (`portal/src/pages.rs:388` sets only its href); the count
  in the mockups is decorative and adds no gateway call per repository page.

## Steps

### Step 1 (SWG-558): Roadmap contract in trackerapi [core-implementer, opus, medium]

(a) New `api/tracker/api/src/roadmaps.rs` (constants `ROADMAP_OPEN`, `ROADMAP_ARCHIVED`, `ROADMAP_STATES`,
`MAX_ROADMAP_NAME_BYTES`, `MAX_ROADMAP_DESCRIPTION_BYTES`, `MAX_ROADMAPS_PER_PROJECT`, `ROADMAP_CLEARABLE`; types
`Roadmap`, `RoadmapRow` (roadmap plus milestone count open/closed, done, total, next due), `Roadmaps` (rows, the
`MilestoneRow`s on no roadmap, `unassigned_open`), `RoadmapDetail` (roadmap plus its `MilestoneRow`s)); ops on the
`User` trait in `api/tracker/api/src/lib.rs`: `listRoadmaps`, `publicRoadmaps`, `getRoadmap`, `publicRoadmap`,
`createRoadmap`, `editRoadmap`, `setRoadmapState`, `deleteRoadmap` under `/tracker/projects/{id}/roadmaps...`, with the
milestone ops' conventions (reads `#[retry_safe]`, public twins `auth = "none"`, writes take `expected_version`,
`on_behalf_of`, `model`, a non-uuid id is Invalid before any I/O). `api/tracker/api/src/milestones.rs`: `Milestone` and
`MilestoneRow` gain `roadmap: Option<RoadmapRef>` (`{id, name}`), the create and edit inputs gain `roadmap:
Option<String>`, `MILESTONE_CLEARABLE` gains `roadmap`. Nothing goes into `items.rs` (1129 lines, over the limit).
(b) First: every later step compiles against these types. (c) The module side may be `unimplemented!` stubs until steps
2 to 4; doc comments state D2, D3 and D7. Tests: the existing trackerapi type tests extended for the new id and input
validation (non-uuid id refused).

### Step 2a (SWG-559): Roadmap schema and the milestone column [core-implementer, opus, medium]

(a) New `modules/tracker/src/roadmap_schema.rs` with `ROADMAP_DDL` (`tracker.roadmaps` with project FK `ON DELETE
CASCADE`, `tracker.roadmap_history` shaped like `milestone_history`, indexes incl. unique `(project_id, lower(name))`);
`milestone_schema.rs` gains `MILESTONE_MIGRATIONS` = `ALTER TABLE tracker.milestones ADD COLUMN IF NOT EXISTS roadmap_id
uuid` (the first `*_MIGRATIONS` in tracker, archcheck rule 22, `tools/archcheck/src/migrations.rs`); in the
`modules/tracker/src/schema.rs` builder chain: `.sql(MILESTONE_DDL)`, then `.migration(MILESTONE_MIGRATIONS)`, then the
`roadmap_id` index, then `ROADMAP_DDL`, all before `MILESTONE_ITEM_DDL`. **`roadmap_id` does not go into `ADDED_COLUMNS`**:
`refuse_stale_tables` runs before any DDL (`schema.rs:327-328`) and would stop the live boot with its "DROP SCHEMA"
remedy (`schema.rs:246-263`); the `ADDED_COLUMNS` doc comment says a column added by `Ddl::migration` never goes there.
`delete_project` and `purge_schema.rs` take the D6 order (roadmaps before milestones); purge covers roadmap `created_by`
and the history actor columns, and the purge test's `NOT_A_USER` list.
(b) First of the module steps: the write functions (2b) and the milestone field (3) need the tables and the column.
(c) Tests against the local Postgres (`verifyctl test -- -p tracker`): boot over a `tracker.milestones` created by the
current DDL without `roadmap_id`, with rows, adds the column and keeps every row on no roadmap; a second boot is a no-op;
delete of a project with roadmaps; purge of a roadmap creator.

### Step 2b (SWG-560): Roadmap writes [core-implementer, opus, medium]

(a) `roadmap_schema.rs`: the write functions `create_roadmap`, `edit_roadmap`, `set_roadmap_state`, `delete_roadmap` (D3,
D4, D6, D7); Rust side `modules/tracker/src/roadmaps.rs` and `roadmap_store.rs` (status string to `Error`, as
`milestones.rs:211-232`) and the four write impls in `service.rs` (874 lines: if the impls would take it past 1000, they
go in a new `service_roadmaps.rs`). (b) After 2a, before step 3 (`delete_roadmap` and the milestone edit share the D6
order). (c) Status strings and error mapping copy the milestone writes (`stale` Conflict, `unchanged` Invalid
`NOTHING_TO_CHANGE`, `cap`, name taken from the unique violation). Tests: create, rename, CAS conflict, the cap under
two concurrent creates at 49, name taken case-insensitively, archive/reopen (`already`), delete moving milestones to none
with a version bump and a `{"roadmap":[{id,name},null]}` history row each; a malformed (non-uuid) roadmap id is Invalid before
any I/O. Roadmap writes record `tracker.roadmap_history` rows as milestone writes record theirs (review of !218).

### Step 3 (SWG-561): A milestone's roadmap [core-implementer, opus, medium]

(a) `modules/tracker/src/milestone_schema.rs`: `milestone_columns` returns `roadmap_id`, so the five functions whose
return type follows it change shape: `milestone_columns`, `create_milestone`, `edit_milestone`, `set_milestone_state` and
`milestone_rows` (`:155`, `:206`, `:245`, `:285`, `:367`; `milestone_rows` also returns the roadmap name).
`CREATE OR REPLACE` refuses a changed return type and a new `p_roadmap` argument makes an overload, so the DDL first runs
`DROP FUNCTION IF EXISTS` with each old signature, as `claim_schema.rs:12` does, and no old signature survives.
`milestone_changes` stays `IMMUTABLE` over the row ids; the `{id,name}` history entries (D4) are built in
`create_milestone`/`edit_milestone` after the roadmap lock, which reads the name. The D6 order: lock the target roadmap,
then the milestone, then compare with the stored value; `milestones.rs` and
`milestone_store.rs` map `UNKNOWN_ROADMAP` and `ROADMAP_ARCHIVED` and fill `Milestone.roadmap` (a `MilestoneRow` reaches it as `row.milestone.roadmap`); the refusal texts follow the style of
`milestones.rs:24-27`, and the `createMilestone`/`editMilestone` doc comments at `api/tracker/api/src/lib.rs:548` name only
the error kinds (review of !218).
(b) After step 2 (needs the roadmap rows), before step 4 (roadmap reads aggregate these rows). (c) Tests: a boot over the previous function set leaves exactly one signature of each; set, change and
clear a milestone's roadmap with history rows; an edit racing an archive of its target roadmap (no deadlock); unknown, other-project, malformed (non-uuid) and archived roadmap refused; an edit that keeps an
archived roadmap passes; `listMilestones` and `getMilestone` carry the roadmap.

### Step 4 (SWG-562): Roadmap reads and public twins [core-implementer, opus, medium]

(a) `modules/tracker/src/roadmaps.rs` / `roadmap_store.rs`: `listRoadmaps` and `getRoadmap` (open first by
`lower(name)`, archived last; D7 counts from `milestone_rows` under the caller's readable scope; `Roadmaps` also carries
the milestone rows on no roadmap and `unassigned_open` from `milestone_store::unassigned_open`), the public twins with the
public-project rule of `public_milestones` (a private project answers not found); `service.rs` impls. (b) After step 3.
(c) Tests: counts over a private project's items only for a reader of them, an archived roadmap listed last, a roadmap
with no milestones, the public twins refusing a private project, next due ignoring closed and undated milestones and meaning the earliest due date among the open milestones (an overdue
one first), as the doc comment at `api/tracker/api/src/roadmaps.rs:53` then says; a malformed roadmap id on `getRoadmap`
and `publicRoadmap` is Invalid before any I/O.

### Step 5 (SWG-563): Policies, catalog and conformance entries [core-implementer, sonnet, medium]

(a) `tools/conformance/src/policy.rs` rows for every new op input and the new `roadmap` input of the milestone ops
(`Validated` with a CapCase for name and description, `Opaque` with rationale for ids), `modules/tracker/src/conformance_roadmaps.rs`
probes wired in `conformance.rs`, `opscatalog/src/generated.rs` regenerated with `tools/opscatalog-gen`,
`scripts/lib/portal.sh` (`SWAROG_PORTAL_API_POLICY`), `scripts/lib/tracker.sh` and the role grants of D8, the
`tools/apikeysctl` tests that require every user op in the policy. (b) After the op set is final (steps 1 to 4), as F2
step 8. (c) `policy.rs` is 6371 lines: add rows only, in a new sibling file if the module allows it. Verify:
`conformancecheck` and `archcheck` (one rollout, `safe-verification` skill).

### Step 6 (SWG-564): Portal gateway client and fakes [core-implementer, sonnet, medium]

(a) New `portal/src/gateway/tracker_roadmap.rs` (the `Route` rows and client methods for the eight ops; the milestone
methods gain the `roadmap` input), roadmap wire types in a new `portal/src/gateway/tracker_roadmap_types.rs` (`tracker_types.rs`
is 772 lines; it only gains `roadmap` on the milestone types), the route-table test count; new
`portal/src/fake_gateway/tracker_roadmap_ops.rs` mounted beside `tracker_milestone_ops.rs` with the server's refusals
(D2, D3, caps, public twins), fake state for roadmaps kept outside `fake_gateway/tracker.rs` (970 lines).
(b) Before the pages (steps 7 to 9). (c) Tests: gateway route and client tests, fake refusals matching step 2 to 4.

### Step 7 (SWG-565): Roadmap tab and roadmap page [mockup-implementer, sonnet, medium]

(a) `portal/src/tracker_roadmap_pages.rs`: `GET /r/{id}/roadmap` renders the roadmap list and the "Not on a roadmap"
panel from one `listRoadmaps` call (spec `repo-roadmap.html`); new `portal/src/tracker_roadmap_detail.rs` serves
`GET /r/{id}/roadmaps/{roadmap}` with the existing List/Timeline view code of `tracker_roadmap_view.rs` fed from
`getRoadmap` (spec `repo-roadmap-view.html`, states included); templates `repo-roadmap.html` (rewritten) and a new
`repo-roadmap-detail.html` registered in `portal/src/views.rs`; the Roadmap tab keeps no count (D9); signed-out rendering through the public twins (spec `repo-roadmap-anon.html`).
Routes in `portal/src/main.rs`. (b) After step 6. (c) Tests in `tracker_roadmap_pages_tests.rs` and a new detail test file:
list grouping, Not on a roadmap hidden when empty, counts text, unknown roadmap not found, signed-out private project not
found.

### Step 8 (SWG-566): Roadmap forms and the milestone's roadmap [mockup-implementer, sonnet, medium]

(a) New `portal/src/tracker_roadmap_forms.rs`: `GET/POST /r/{id}/roadmaps/new`, `/r/{id}/roadmaps/{roadmap}/edit`, posts
`archive`, `reopen`, `delete` (spec `repo-roadmap-new.html`, error states, Conflict text); template
`repo-roadmap-form.html`; `tracker_milestone_forms.rs` and `repo-milestone-form.html` gain the Roadmap select (open
roadmaps and "Not on a roadmap", preset from `?roadmap=`, the `UNKNOWN_ROADMAP`/`ROADMAP_ARCHIVED` errors);
`tracker_milestone_pages.rs` and `repo-milestone.html`: the Roadmap fact and the crumbs Roadmap / roadmap / milestone
(spec `repo-milestone.html`). (b) After step 7 (forms redirect to the roadmap page). (c) Tests for each form, its
refusals and the redirect targets.

### Step 9 (SWG-567): Milestone pickers grouped by roadmap [mockup-implementer, sonnet, medium]

(a) The milestone chip menu of the Items list and the issue page's milestone picker group open milestones by roadmap,
"Not on a roadmap" last (spec `repo-milestone-snippets.html`), from `row.milestone.roadmap`; the grouping
logic in a new `portal/src/tracker_milestone_groups.rs` used by `tracker_items_pages.rs` (995 lines) and
`tracker_item_view.rs` (848 lines), which only call it. (b) After step 6; independent of steps 7 and 8. (c) Tests: group
order, a milestone on an archived roadmap still offered to items under its roadmap's name, the no-roadmap group last.

### Step 10 (SWG-568): Tracker CLI roadmap commands [core-implementer, sonnet, medium]

(a) New `tools/tracker-cli/src/roadmaps.rs`: `roadmap list|show|create|edit|archive|reopen|delete` (name or id,
`--expected-version` as `milestone` does), wiring in `main.rs` help and dispatch, `routes.rs` rows, `args.rs` value
flags; `milestones.rs`: `milestone create|edit --roadmap <name|id>`, `--clear roadmap`, `milestone list` and `show` print
the roadmap; the help line that calls `milestone list` "the roadmap" says "the project's milestones". (b) After step 4.
(c) Tests in a new `roadmaps_tests.rs` and `milestones_tests.rs`, `routes_tests.rs` count.

### Step 11 (SWG-569): Goldens, baselines and verify [core-implementer, sonnet, medium]

(a) One bless of `docs/reference/contract-golden/contracts.txt`, `docs/reference/public-api-baseline/trackerapi.txt`,
`tools/conformance/input-fields.golden.tsv` (core-rules **Git Safety** bless rules), `cargo fmt -p` per touched package.
Then only the checks of these files: the `conformancecheck` binary (it runs the 12 roadmap cap probes for the first time),
the `conformancecheck` tests and `archcheck`. No full `verifyctl` rollout (owner, 2026-12-21). (b) Once the code is final
(memory: no per-step golden bless). (c) Every added golden line is traced to this plan's ops; a removed or changed line is
a stop-and-report. Review with `proof-auditor`.

### Step 13 (SWG-571): Docs [docs-writer, sonnet, medium]

(a) `docs/reference/lore-portal.md` (routes :33-41, Roadmap section :107-115), `docs/reference/tracker-cli.md` (roadmap
commands, `--roadmap`, the role statement at :524 per D8), `.claude/rules/domain-modules.md` tracker entry. The mockup README route and the signed-out page's path label are fixed
to D1 with this plan's commit, not here. (b) Last, against the landed code.

### Step 14 (SWG-572): Deploy and live check [main, opus, medium]

(a) Redeploy the Hetzner host with the host profile; check that boot adds `tracker.milestones.roadmap_id` and keeps every
SWG milestone on no roadmap; create one roadmap in SWG and put a milestone on it through the portal. (b) Last. (c) A
failed check stops the work and goes to the owner.

## Errata

- D2, steps 3 and 8: the refusal for an archived roadmap is `ROADMAP_IS_ARCHIVED` in `modules/tracker/src/milestones.rs`; `ROADMAP_ARCHIVED` in trackerapi is the state value.
- D7: "next due" is the earliest due date among the roadmap's open milestones, so an overdue one comes first.
- Step 2a: `MILESTONE_MIGRATIONS` is in `modules/tracker/src/schema.rs`, because archcheck rule 22 accepts the constant only in the file that passes it to `.migration(`.
- Order: the deploy and the owner's live test (step 14) ran before the goldens and the docs (steps 11 and 13). The split topology was not proved (step 12 dropped, owner 2026-12-21).
