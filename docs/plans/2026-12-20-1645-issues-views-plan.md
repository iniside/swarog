# Issues list: plan filters, sort, columns and saved views
Version: 5

Priority: next
Area: tracker

## Context

Owner, 2026-12-20, on the Issues tab (screenshot of `/r/{id}/issues`): "tutaj jest za malo filtrow, teraz to widac
wszystko. A przydaloby sie moc filtrowac. Tylko taski ktore sa przypisane do planow. Przydaloby sie moc dodawac i usuwac
kolumny. W ogole przydaloby sie moc tu robic jakies customowe widoki np. z zapamietanych presetow filtrow. bo teraz
wchodzisz masz 50 issues na strone i na jednej stronie 30 to obsolete bo widac wszystko naraz. A ja bym chcial sobie
jednym kliknieciem \"pokaz tylko z planu X\", \"pokaz tylko z planu\" \"pokaz tylko te z milestone\"". Answers to the
follow-up questions: saved views both shared per project and private per user, in one table ("tak opcja 3"); the page
opened with no filter hides obsolete and duplicate items; new filters `plan:<slug>`, `has:plan`, `no:plan`, negation
`-field:value`, `has:milestone` in the milestone chip, and sorting.

Outcome: on the Issues list (`/r/{id}/issues` and `/t/{key}`, signed in and signed out) a person can, in one click,
show only the tasks of plan X, only plan tasks, only items on any milestone; exclude values (`-state:done`); sort by
newest, recently updated or priority; choose the table's columns (a new Plan column among them); save the current
filter, sort and columns as a named view, private or shared with the project, and open it from a views bar. With no
filter in the URL the list hides obsolete and duplicate items.

Excluded: a tracker-cli command for views (the CLI's `--query` gets the new filters through the same op); a personal
default view; reordering columns (the column order is fixed); OR of two values of one field (`state:open state:done`
stays AND, as today); the milestone page's own item table (it keeps its raw query); the C# client, Weles, admindiff and
admincheck. No new module, service or event topic.

### Facts the plan rests on

Line numbers are from 2026-12-20; the `tracker-roadmaps` merges moved those of `tracker_items_pages.rs`.

- Query grammar: `modules/tracker/src/query.rs` `parse` (:123-170) splits tokens (quote-aware after `:`), sends a token
  whose prefix is not `[a-z_]+` to the words, so `-state:x` is a word today; values of one field are ANDed (`= ALL`).
  Caps `MAX_QUERY_BYTES` 512, `MAX_QUERY_TOKENS` 16 (`api/tracker/api/src/items.rs:142-146`). `QUERY_FIELDS` (11),
  `PRESENCE_FIELDS` (9, milestone included, so `has:milestone` works), `SUMMARY_FIELDS` (22), pinned literally by
  `api/tracker/api/src/tests.rs:122-185`; `ItemSummary` is in `api/tracker/api/src/item_types.rs:69` (portal copy
  `portal/src/gateway/tracker_types.rs:150`).
- List: `item_list.rs:71-143` resolves milestone titles and handles, then `item_store::list` (`item_store.rs:453-546`,
  23 positional parameters) calls `tracker.list_items` (`list_schema.rs`), which drops its exact previous signature first
  (:10-14), filters with `= ALL`, presence through `tracker.item_has(i, field)` (:14-30), and pages `ORDER BY i.n DESC`
  with `i.n < p_before`; the cursor is `encode_cursor(project, n)`. `encode_ts_cursor`/`decode_ts_cursor`
  (`query.rs:283-312`) already page by timestamp + uuid elsewhere. `list_items` and `public_items` share `item_list`
  (`items_service.rs:193-232`).
- Plan tasks: a step task has a `tracker.links` row (from item, kind `part-of`, to kind `document`, to the document
  uuid as text), written only by sync and plan edits (`document_store.rs:36`); a removed step
  keeps the link (erratum 2026-12-21, step 2: this fact said it loses it; `tracker.item_plan` therefore also requires the step
  to be in the plan still, except in a plan stored without structure).
  `tracker.document_steps.item_id` is UNIQUE (`document_schema.rs:64-65`), so a task belongs to at most one plan; slugs
  are unique per project (`documents_project_slug_key`). `milestone_store.rs:358` already joins part-of links to
  documents.
- Priorities: global `tracker.priorities(name, position, archived)` (`schema.rs:106-112`), seeded now=1, next=2,
  later=3; `items.priority` is nullable.
- Schema: `migrate` refuses only tables lacking a column added after their first release (`schema.rs:202-245`); a new
  table and `CREATE OR REPLACE` functions need no forward migration on the live host. Purge: `user.deleted` plants
  `tracker.purged_users`, the `user-purge` fire runs `tracker.sweep_purged_users` over `purge_entries()`
  (`purge_schema.rs:25-62`, actions such as `clear-row`, which sets the column NULL); writers take
  `tracker.lock_users` (`item_schema.rs:119-131`) and refuse a purged user.
- Ops: the `User` trait (`api/tracker/api/src/lib.rs:194`) holds project-scoped objects (areas, milestones; D11 of
  `2026-12-18-2215-tracker-f2-milestones-plan.md`); write guard as `milestones.rs:237-247` (`WRITE` else Forbidden),
  unknown or unreadable project NotFound. Hand-kept lists: `scripts/lib/tracker.sh` `SWAROG_TRACKER_API_POLICY` (must
  equal the `auth="user"` ops, `tools/apikeysctl/src/tests.rs:368-380`) and the agent-role lists (:427-477),
  `scripts/lib/portal.sh` `SWAROG_PORTAL_API_POLICY`, `tools/conformance/src/policy.rs` per input field,
  `opscatalog/src/generated.rs`, goldens `docs/reference/contract-golden/`, `public-api-baseline/trackerapi.txt`,
  `trackerrpc.txt`, `tools/conformance/input-fields.golden.tsv`.
- Portal: `portal/src/tracker_items_pages.rs` `render_items` (:665-770) serves `/t/{key}`, `/t/{key}/items` and
  `/r/{id}/issues` for signed-in and anonymous callers (`public_routes`, :56-65); `ItemsParams` is `q`, `cursor`,
  `trail`; `LIST_FIELDS` (:40-52) and `ItemRow` (:138-153) are fixed; the chip helpers `query_tokens`,
  `active_filter`, `without_filter`, `with_filter`, `milestone_chip`, `build_chips` (:267-557) match the plain
  `field:` prefix; headers and cells are hard-coded in `templates/tracker-items.html`. POST pattern: `create_item`
  (:927-985: `csrf_ok`, `banner_of`, redirect), both bases through a `NewItemPath`-style pair (:74-95).
  `data-pop` menus and the `data-open` dialog live in `UILayout/portal/assets/boot.js`; CSP `script-src 'self'`.
  The fake gateway keeps its own copy of the query rules (`portal/src/fake_gateway/tracker_ops.rs:700-740, 1087-1120`).
  No portal page has a column chooser or a stored preference.
- Mockups: `UILayout/portal/repo-issues.html`, `repo-issues-anon.html`, `tracker-items.html`,
  `tracker-items-anon.html`; precedent for a feature drawn on a snippets page: `repo-milestone-snippets.html`
  (README row). Published copy: artifact "Lore Portal mockups" (memory `update-artifacts-with-mockups`).

### Overlap: why not extend X

- **`linked:KEY-n`**: an item-to-item link filter; a plan is a document, and part-of links are not item-to-item. The
  `plan:` filter is a sibling branch in the same SQL function, not a new mechanism.
- **Milestone filter**: `plan:` copies its shape (resolve the name in Rust, Invalid naming the project's names) and
  `has:/no:` reuse `tracker.item_has`.
- **Lorehub pins** (per-user rows, cap under a lock, purge): the private-view half copies the cap-under-lock idea, but in
  tracker's own purge sweep; pins are another module and another object.
- **Browser storage** (`localStorage` in `boot.js`): rejected by the owner (views follow the account and can be shared).
- **A column list in the portal only**: the stored column names are `SUMMARY_FIELDS` names, so a view's columns are
  checked by the module (`query::selected`) and mean the same to any client.

### Decisions (proposed; approval of the plan approves them)

- **D1 `plan:`.** `plan:<slug>` keeps items with a `part-of` link to the plan document (doc type `plan`) of that slug in
  the item's project; a slug that is no plan of the project (unknown, or a research or reference document) is Invalid
  naming the slug and up to 20 of the project's plan slugs, as the milestone error does. `plan` joins `QUERY_FIELDS` and `PRESENCE_FIELDS` (`has:plan`: any
  part-of link to a document; `no:plan`: none). Two `plan:` tokens AND like every field (an item is in one plan, so they
  match nothing; documented).
- **D2 Negation.** A token `-<field>:<value>` where `<field>` is one of state, type, priority, flag, area, owner,
  delegate, claimed_for, on_behalf_of, model, milestone, plan excludes items whose field equals the value (for `flag`:
  items holding that flag; for `milestone`/`plan`: items on it). Values are checked as the positive form (`state`
  against `STATES`, milestone titles and plan slugs resolved, handles resolved). `-no:`, `-has:`, `-linked:`,
  `-sort:` and an unknown field after `-` are Invalid. A `-` token whose rest is not a field name stays a word.
  An item with no value in the field is kept by a negation (`-area:store` keeps items with no area).
- **D3 Sort.** `sort:new` (default, `n` descending, today's order), `sort:updated` (`updated_at` descending, then
  `n` descending), `sort:priority` (priority position ascending, no priority last, then `n` descending). At most one
  `sort:` token (two are Invalid); an unknown value is Invalid naming the three. The cursor carries the sort: `new`
  keeps today's cursor string, `updated` and `priority` get their own tagged cursors with the keyset values (`updated`:
  `updated_at` microseconds and `n`; `priority`: position and `n`; `encode_ts_cursor` is not reused, its last part is a
  uuid). A cursor of another sort, in either direction, is Invalid with `MALFORMED_CURSOR`, never `FOREIGN_CURSOR`: the
  decoder checks the sort tag before the project (today `decode_scoped`, `query.rs:248`, would read a tagged cursor's
  scope as a foreign project). Keyset paging on `updated_at` means an item updated after page 1 moves above the cursor
  and is skipped by later pages: never repeated, never an error. `sort` is a token in `q`, so a saved view's query carries its sort.
- **D4 Plan column.** `SUMMARY_FIELDS` gains `plan` (not in the default set): the slug and title of the document the
  item is a step of, or none. The portal links it to the plan's Docs page.
- **D5 Default filter.** The portal, not the module: when the Issues URL has no `q` parameter at all, the page lists with
  `-state:obsolete -state:duplicate` and shows that text in the filter box; `?q=` (present, empty) lists everything.
  The Clear link goes to `?q=`. Every link the page builds (`items_href`: pager, chips, Sort menu, columns form, the All
  view) writes `q=` whenever `q` is present, empty included; today `items_href` (`tracker_items_pages.rs:226-234`) leaves an
  empty `q` out, so page 2 of All would fall back to the default filter. The CLI, the milestone page and the module are
  unchanged.
- **D6 Columns.** Choosable: Type, Priority, Flags, Area, State, Milestone, Plan, Owner, Delegate, Claimed for, Created,
  Updated; Key and Title always show; the order is fixed (this list). Default set: today's columns (Type, Priority,
  Flags, Area, State, Milestone, Owner, Delegate, Updated). The URL carries `cols` as summary field names, either
  comma-separated in one value or repeated (`cols=a&cols=b`, what the checkbox form sends); the portal reads it from the raw
  query string, so a repeated `cols` never fails the `ItemsParams` parse and drops `q`, `cursor` and `trail`
  (`tracker_items_pages.rs:672`). The chooser is a `data-pop` menu holding a GET form of checkboxes plus a hidden empty
  `cols` field, so a form with every box unchecked sends `cols=` and shows Key and Title only, while no `cols` at all is the
  default set (works without JS). A name outside the D6 list (unknown, or a summary field such as `body`) is dropped by
  the portal, also when it comes from a stored view. The portal asks `list_items` for the fields of the shown columns plus
  `title` and `state` (the row's tone), which every row needs. It also always asks for
  `owner` and `claimed_for`, whose filter chips take their options from the page's items (added 2026-12-22, step 9).
- **D7 Saved view.** One table `tracker.saved_views`: id, project (FK, `ON DELETE CASCADE`), `owner_user_id` (NULL is
  a shared project view, set is that user's private view), name (1 to `MAX_VIEW_NAME_BYTES` = 64, no control
  characters), query (a valid query: `query::parse` syntax only, so a later-deleted milestone or plan surfaces as the
  list's Invalid banner), columns (`SUMMARY_FIELDS` names, checked by `query::selected`, at most 16), `created_by`,
  `version`, timestamps. Name unique ignoring case among one user's private views of a project and among a project's
  shared views. Caps: `MAX_PRIVATE_VIEWS` = 50 per user per project, `MAX_SHARED_VIEWS` = 50 per project.
- **D8 Rights.** Reading a project's shared views needs `read` (a public project's through `publicViews`, anonymous);
  creating, editing, deleting a shared view and sharing a private one need `write`. A private view is read, edited,
  deleted and shared only by its owner, who must still read the project; another user's private view is NotFound, never
  Forbidden. Sharing turns a private view into a shared one (owner cleared, `created_by` kept); a shared name already
  taken is Invalid. There is no unshare (copy it with Save view). An agent's private views are its own (`owner_user_id` is the agent's user
  id), not its parent's. On a public project any signed-in reader may keep private views (read is enough), bounded by
  `MAX_PRIVATE_VIEWS` per user and project.
- **D9 Ops.** In the `User` trait (no new trait, as milestones D11): `listViews` (the project's shared views, then the
  caller's private ones, each by name ignoring case), `publicViews` (`auth = "none"`, shared views of a public
  project), `createView` (name, query, columns, shared flag), `editView` (id, `expected_version`, name, query,
  columns), `deleteView` (id, `expected_version`), `shareView` (id, `expected_version`). Writes are CAS on
  `version` (Conflict on a stale one), not `#[retry_safe]`; reads are. A view id that is not a uuid is Invalid before any
  I/O.
- **D10 Locks and purge.** `tracker.lock_users` (the caller; refuses a purged user), the project row `FOR NO KEY
  UPDATE` for a shared-view create or share (serializes the shared cap, as milestone create), `FOR KEY SHARE` otherwise,
  then the view row. The private cap is counted under the user lock. Purge: a new purge action `delete-row` deletes the
  purged user's private views (`owner_user_id`); `created_by` on shared views is nulled with `clear-row`. `clear-row`
  is never used on `owner_user_id` (it would turn a private view into a shared one). In the module's lock order saved views
  come last, with `milestone_history` and `duplicate_pairs` rows (after milestones, documents, items and links): view writes
  lock no item, and the purge sweep and `delete_project` reach view rows after every item lock; `clear-row` on
  `created_by` relies on the user locks, as on every other table.
- **D11 Views bar.** Above the table: the built-ins Default (`-state:obsolete -state:duplicate`) and All (empty query),
  then the shared views, then "My views". A view's link expands it into the URL (`?q=...&cols=...&view=<id>`), so the
  pager and chips keep working; `view` only marks it active, and the bar shows "modified" with Save changes when `q` or
  `cols` differ from the stored view. Signed-in readers get Save view (name, and "Share with project" for writers);
  the active view's owner (or a writer, for a shared one) gets Rename, Save changes, Share and Delete (the `data-open`
  confirmation dialog). Signed out: built-ins and a public project's shared views, no forms.
- **D12 Chips.** A plan chip: Any plan (`has:plan`), No plan (`no:plan`), then the project's plan documents (the first 20
  by slug from `listDocuments` of type plan, or `publicDocuments` for a signed-out reader; the op orders by slug,
  `document_reads.rs:256`; any other plan through the query). The milestone chip gains Any
  milestone (`has:milestone`). A negated token shows as an active chip "not state: obsolete ×". The static "Newest
  first" becomes a Sort menu (Newest, Recently updated, Priority) that sets the `sort:` token.
- **D13 Verification.** Each step runs its crates' tests and gets one review. The owner tries the feature on the live host
  (step 14) before the goldens, baselines and conformance are blessed once, `verifyctl` runs once and one split proof runs
  (step 11).
- **D14 Steps.** Seven steps, one merge request each (recut from fifteen on 2026-12-21; D1-D12 and the test lists are unchanged).
  A surviving step keeps its id and task, so the ids have gaps and step 14 comes before step 11. If step 2 or step 5 grows far
  past 600 changed lines, its implementer splits the merge request at the parts named in the step and says so.

## Steps

### Step 1 (SWG-503): Mockups of the Issues list with views, columns and the new filters [mockup-implementer, sonnet, medium]

(a) `UILayout/portal/repo-issues.html` and `repo-issues-anon.html` (views bar, plan chip, Any milestone, negated
chip, Sort menu, column chooser, Plan column, default filter text in the box), a new `UILayout/portal/repo-issues-views-snippets.html`
(Save view form with and without "Share with project", the active view's menu with Rename, Save changes, Share,
Delete, the delete confirmation, "modified" state, errors: name taken, cap reached, Conflict, an Invalid query banner of
a view whose plan was deleted), the same bar and chips in `tracker-items.html` and `tracker-items-anon.html`, and their
`UILayout/portal/README.md` rows. (b) First: the spec of steps 8 and 9; the owner restyles it afterwards (memory
`plans-update-mockups`). (c) Existing UILayout primitives only (`filter-chip`, `data-pop` menu, `modal` dialog);
polish not required. After the commit the main session republishes the "Lore Portal mockups" artifact copy (memory
`update-artifacts-with-mockups`). Verification: the pages open from `python -m http.server` with no console error.

### Step 2 (SWG-504): Plan filter, negation, sort and the plan field in the list [core-implementer, opus, medium]

Three parts, in this order, in one merge request.

**Contract.** (a) `api/tracker/api/src/items.rs` (`plan` in `QUERY_FIELDS`, `PRESENCE_FIELDS`, `SUMMARY_FIELDS`; `NEGATABLE_FIELDS`
and `SORTS` constants; the `list_items` doc for `plan:`, negation and `sort:` per D1-D3), `item_types.rs`
(`ItemSummary.plan` as an optional `{slug, title}`), `api/tracker/api/src/tests.rs` (the pinned arrays), and the `ItemSummary` literals in
`modules/tracker/src/item_list.rs`, `dedupe_pairs.rs:39` and `list_tests.rs:487,499`. (b) First code step. Tests: serde round trips, the pinned field lists, `NEGATABLE_FIELDS` ⊂ `QUERY_FIELDS`.

**Plan filter and negation.** (a) `modules/tracker/src/query.rs` (`plan`, `-field:value` per D2), `item_list.rs` (resolve plan slugs and negated
milestone titles and handles), `item_store.rs` (`ListFilter`, the `plan` summary column), `list_schema.rs` (new
parameters, drop the exact previous signature first, an `item_has` branch for `plan`), `query_tests.rs` and the list
tests. (b) Negated values reach SQL as their own arrays (an item is kept when its field is NULL or not
among them). The new signature also carries the sort and its keyset parameters, so `tracker.list_items`
changes its signature once in this plan. Tests: `plan:` of a slug, an unknown slug Invalid naming it, `has:plan`/`no:plan`, a removed step's task
not matched, every negatable field excluding (flag, milestone and plan included), a NULL field kept by a negation,
`-state:bogus` and `-linked:` Invalid, `-word` still a word, the `plan` summary field only when asked, through
`public_items` too; a research document's slug is Invalid.

**Sort.** (a) `query.rs` (`sort:` per D3, tagged cursors), `item_list.rs` (cursor per sort), `item_store.rs` and
`list_schema.rs` (the order and keyset per sort), tests. (b) `sort:updated` pages on (`updated_at` microseconds, `n`), `sort:priority` on (priority
position or a value after every position, `n`); `sort:new` keeps today's cursor string. Tests: three pages of each
sort with ties on `updated_at` and priority lose and repeat no item; an item updated between pages 1 and 2 is skipped,
not repeated, and the page answers; a cursor of another sort in either direction is Invalid with `MALFORMED_CURSOR`; two
`sort:` tokens are Invalid; an archived priority keeps its position.

Verification: `cargo test -p trackerapi -p tracker`.

### Step 5 (SWG-507): Saved views: table, purge, ops and policies [core-implementer, opus, medium]

Three parts, in this order, in one merge request, after step 2.

**Table and purge.** (a) A new `api/tracker/api/src/saved_views.rs` (`SavedView` with id, project, name, query, columns, `shared`,
`mine`, `created_by` handle, version, times; caps of D7; re-exported from `lib.rs`; tests: serde round trips, caps),
`modules/tracker/src/saved_view_schema.rs` (new: the table of D7 with named constraints and the unique name
indexes; write functions for create, edit, delete and share with the D10 locks and caps), `schema.rs` (DDL chain),
`purge_schema.rs` (action `delete-row`, entries for `saved_views.owner_user_id` and `created_by`),
`purge_columns_tests.rs`, `saved_view_schema_tests.rs`. (b) Only a new table and
`CREATE OR REPLACE` functions: no forward migration on the live host (say so in the commit). Tests: `delete_project`
removes the views; the purge deletes a user's private views and keeps a shared view they created with `created_by`
NULL; a create by a purged user is refused; two concurrent shared creates at the cap leave one; duplicate names per
scope; a private and a shared view may share a name.

**Ops.** (a) `api/tracker/api/src/lib.rs` (the `User` ops of D9; `publicViews` `auth = "none"` like `public_items`; writes take
`expected_version`), `modules/tracker/src/saved_views.rs` (new, the op bodies and guards), `saved_view_store.rs` (new), `service.rs`
(`impl User` delegations), `lib.rs` (`mod` lines), `saved_views_tests.rs`. (b) D8 rights, D9
answers; `createView`/`editView` validate the query with `query::parse` and the columns with `query::selected`;
`created_by` answered as a handle (deleted user as the module shows elsewhere). Tests: another user's private view is
NotFound for read, edit, delete and share; a reader may create a private view but a shared one is Forbidden; share by a
non-writer owner Forbidden; an agent lists its own private views, not its parent's; stale `expected_version` Conflict; `publicViews` of a private project NotFound and of a
public one lists only shared views; an invalid query or column Invalid naming it.

**Policies, dev key, conformance and catalog.** (a) `scripts/lib/tracker.sh` (`SWAROG_TRACKER_API_POLICY`; agent-role lists deny the view writes),
`scripts/lib/portal.sh` (`SWAROG_PORTAL_API_POLICY`, `publicViews` included), `tools/apikeysctl/src/tests.rs` (deny
lists), `modules/apikeys/src/lib.rs` (`DEV_CLIENT_POLICY`, :110-150, which `modules/apikeys/src/tests.rs:101-126` requires to
name every user-facing op and the split proof's `dev-key-client` uses), `tools/conformance/src/policy.rs` (an entry per
new input field, with `CapCase` drivers in `modules/tracker/src/conformance*.rs` for name, query and columns),
`opscatalog/src/generated.rs` (regenerated). (b) No golden blessed here (step 11).

Verification: `cargo test -p trackerapi -p tracker -p apikeys -p apikeysctl -p conformance -p opscatalog` (the input golden stays red
until step 11).

### Step 8 (SWG-511): Issues list filters, chips, sort and default filter [core-implementer, sonnet, medium]

Two parts, in this order, in one merge request, after step 5.

**Gateway client and fake.** (a) `portal/src/gateway/tracker.rs` (`ROUTES` and client methods for the view ops), `gateway/tracker_types.rs`
(`SavedView`, `plan` on items), `portal/src/fake_gateway/tracker.rs` and a new `fake_gateway/tracker_view_ops.rs` (views
in memory with the module's refusals of D8), `fake_gateway/tracker_ops.rs` (its query rules learn `plan:` of plan
documents, `has:/no:plan`, negation and `sort:`, and answer the `plan` field), `portal/src/gateway/tracker_tests.rs`
(every new route called). (b) The fake answers the same Invalid, Conflict and NotFound as
the module.

**Issues list.** (a) `portal/src/tracker_items_pages.rs` (`ItemsParams.q` distinguishes absent from empty for D5; chip helpers treat
`-field:` as its own active chip; plan chip and Any milestone of D12, reading plan documents with `listDocuments` in the
same `join!`; Sort menu), `templates/tracker-items.html` (and the repository layout's use of it), the filter syntax
help text, `tracker_items_pages_tests.rs`. (b) `items_href` writes `q=` when `q` is present and empty
(D5); the plan chip reads `publicDocuments` for a signed-out reader. Mockups: `repo-issues.html`, `tracker-items.html`
(step 1). Tests: no `q` lists with the default filter and shows it in the box, `?q=` lists obsolete items and Next from `?q=` keeps `q=` and still lists them; a plan chip
option's link; a negated chip clears only its token; the Sort menu replaces an existing `sort:` token; signed-out pages
too.

Verification: `cargo test -p portal`.

### Step 9 (SWG-512): Column chooser, Plan column and views bar [core-implementer, sonnet, medium]

Two parts, in this order, in one merge request, after step 8 (same helpers).

**Columns.** (a) `tracker_items_pages.rs` (`cols` parameter per D6, `ItemRow` cells per column, the fields requested from the
shown columns, `items_href` keeping `cols` in pager and chip links), `templates/tracker-items.html` (headers and cells
from the column list, the chooser form), tests. (b) The Plan cell links to the plan's
Docs page under the same base (`/r/{id}/docs/{slug}` or `/t/{key}/docs/{slug}`). Tests: default columns without `cols`;
a chosen set renders only those headers and asks only those fields; an unknown name and `body` dropped; a repeated `cols` (the form's shape)
keeps `q`; `cols=` alone shows Key and Title; `cols` survives Next and a chip click; the request still carries `title`
and `state`.

**Views bar and forms.** (a) `tracker_items_pages.rs` or a new `portal/src/tracker_views_pages.rs` (POST create, edit, delete, share for both
bases, in the signed-in `routes()`; the bar built from `listViews`/`publicViews` in `render_items`'s `join!`),
templates (bar, Save view menu, the active view's menu, the confirmation dialog), tests. (b) D11. Each POST checks `csrf_ok`, maps errors with `banner_of` and redirects to the list with the view's
expanded URL. A failed `listViews` read leaves the bar with the built-ins and a stale note, never fails the list.
Mockup: `repo-issues-views-snippets.html`. Tests: a view link expands to its `q` and `cols`; "modified" when they
differ; Save view by a reader has no share box; a writer's shared save; delete through the dialog; Conflict and name
taken banners; anonymous on a public project sees shared views and no forms; anonymous POST redirects to sign-in.

Verification: `cargo test -p portal`.

### Step 14 (SWG-517): Deploy and the owner's live test [main, opus, medium]

(a) The Hetzner host (memory `hetzner-test-host`). (b) After step 9, before the heavy gates of step 11 (D13). (c) Redeploy with the host profile; check boot (no refused
table), the swarog Issues tab: the default hides obsolete, `plan:` of a live plan, a shared and a private view, the
column chooser. Owner checks: the whole feature in a browser; what the owner
wants changed is fixed and deployed again before step 11.

### Step 11 (SWG-514): Goldens, verify, split proof and docs [core-implementer, opus, medium]

Three parts, after the owner accepted the live version (step 14).

**Goldens and verify.** (a) `docs/reference/contract-golden/`, `docs/reference/public-api-baseline/trackerapi.txt` and `trackerrpc.txt`,
`tools/conformance/input-fields.golden.tsv`. (b) Regenerate, diff and accept only rows of the
new ops and fields; `cargo fmt -p tracker -p trackerapi -p portal`; then one `verifyctl` run per the `safe-verification`
skill. Verification: the regenerated files are clean on re-run and `verifyctl` is green (failures unrelated to this
plan listed, not fixed).

**Split proof.** (a) A new `tools/splitproof/src/tracker_view_checks.rs` and its call in `tracker_checks.rs`. (b) After the goldens
(memory `splitproof-only-after-code-is-final`). In the split fleet: sync a plan, list with `plan:<slug>` and
`-state:obsolete` and `sort:priority` across two pages; create a private and a shared view; a second user lists only
the shared one and gets NotFound for the private one; `publicViews` on a public project. Each assertion must fail on the
previously wrong branch (for example a private view visible to another user). Verification: one splitproof run.

**Docs.** (a) `docs/reference/tracker-cli.md` (the query grammar: `plan:`, negation, `sort:`, the `plan` field; `-has:`/`-no:`
are now Invalid, not words),
`.claude/rules/modules/tracker.md` (saved views, rights, purge), `docs/reference/lore-portal.md` (Issues list
views, columns, default filter).
