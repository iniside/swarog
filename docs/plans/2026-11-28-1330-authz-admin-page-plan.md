# authz module, part 2: the admin page (roadmap B 5a)

Date: 2026-11-28
Parent: docs/plans/2026-11-24-0004-lore-integration-roadmap-plan.md, Phase B, Step 5a; follows
docs/plans/2026-11-28-1015-authz-module-plan.md (part 1: module, contract, split proof).
Status: approved by the owner 2026-11-28; Steps 1-5 and 7 done, 6 open

## Context

**Requested outcome (owner, 2026-11-28):** the admin page part 1 deferred: "macierz ról per kind, globalne
przypisania, nadpisania per zasób, podgląd efektywny" (roadmap 5a "Admin Provider"). Owner decisions on the
research (2026-11-28, "reszta ok"):
1. The page shows authz's model as it is: global role ∪ resource role, no deny, no "none" override. The Lore
   mockup's semantics do not bind it.
2. A kinds list, and each kind an entity with fixed tabs: Roles, Global, Grants, Effective.
3. Operators may write roles, global roles and per-resource grants from the portal.
4. Empty states are accepted until a consumer (lore, 5b) declares a kind; no dev seeder (demoseed stays the
   one seeder).
5. Portal operator roles (`controlplane::Role`, `admin.users.role`) stay separate from authz.
6. Built from the portal's existing elements; no mockup first. **No admindiff crawl, no accept file, no
   look iteration** (roadmap rule, owner 2026-11-28: "iteracje wygladu zrobimy jako druga iteracje, kiedy juz
   calosc bedzie dzialac"). The page is drawn into the mockup set afterwards so the set stays consistent.

**Excluded:** any change to the authz wire contract (`api/authz`), operator auth through authz, a matrix
primitive or staged Apply/Discard (both would change the frozen `core/controlplane` vocabulary), Client
principals in writes (still `CLIENT_PRINCIPALS_NOT_YET` until 5d), durable events for operator edits (TODO
"Durable events for grant and role changes" stays deferred; the portal's `admin.action` audit row is the
only history).

**Overlap:**
- `modules/apikeys/src/admin.rs` Roles panel (role table, `role_form` with `FieldKind::Multi` and revision
  CAS, delete confirm, `PanelTool` with `when_empty`): copied in shape, not shared (different domain, no
  module→module imports).
- `core/admin/src/events_provider.rs` (`subscription` kind: `EntityHeader` + `EntityTab` + row actions +
  list page): the shape for a module-owned kind with its own tabs. Why not extend: it is core's own page.
- Player handles: the portal's label pass (`core/admin/src/engine/labels.rs` `pass`) resolves
  `EntityRef{player, uuid}` through accounts' `EntityLabel{player}` in both topologies (friends FA1). authz
  emits uuids only; no handle lookup for display.
- `AuthzQuery::holders` / `holders_of_kind`: on the wire for consumers; the page uses in-process Store
  reads instead, because the Global tab is not `holders_of_kind`'s union order and the Grants tab spans
  resources.

## Decisions

- **P1 Placement.** `AuthzAdmin` lives in `modules/authz/src/admin.rs`, contributed to
  `controlplane::PROVIDER_SLOT` in `init` with no topology condition (apikeys `lib.rs` `init`). It calls
  `Service`/`Store` in-process. authz-svc already serves the `cp.*` face (`core/app` registers it on every
  edge process).
- **P2 Page shape.** Nav entry in section `platform` (`order::platform_nav::AUTHZ`); page `authz` with one
  panel, the kinds table (kind, owner, action count, creator role, role count), rows carrying
  `EntityRef{authzkind, <kind>}`. Entity kind `authzkind` declared as an `EntityKindDecl` in
  `Manifest.entity_kinds` (events_provider.rs `subscription` shape), with an `EntityHeader` (kind, owner,
  catalog, creator role, revision) and four `EntityTab`s with explicit ascending contribution orders: Roles,
  Global, Grants, Effective.
  - Roles is the role matrix: one row per role, one `CellKind::Toggle` column per catalog action (read-only
    cells), plus holder count; edits go through the `role.edit` form. If `EntityTab.columns` turns out to be
    fixed by the manifest rather than the panel body, the actions show as one list column and the toggle
    matrix moves to the look pass (Step 3 reads this first and says which).
- **P3 Reads (new, module-internal, not on the wire):**
  - `kinds()`: all rows of `authz.kinds` (one per declared kind; unpaged).
  - `roles_of_kind(kind)`: name, the catalog-filtered actions (`ROLE_ANSWER` semantics: what holders get),
    `full_catalog`, revision, holder count over every global and grant row, purge-pending ones included, so
    it agrees with `delete_role`'s `ROLE_IN_USE` (`role_held_tx` counts every row).
  - `global_holders_page(kind, cursor, limit)`: `global_roles` of the kind, `NOT_PURGED`, keyset on
    `(principal_kind, principal_id) COLLATE "C"`.
  - `grants_page(kind, resource: Option, principal: Option, cursor, limit)`: `grants` of the kind,
    `NOT_PURGED`, keyset on `(resource, principal_kind, principal_id) COLLATE "C"`.
  - Effective preview: `Store::actions` itself is extended to return the global and the resource role names
    beside the two action lists (one statement, one authority); `AuthzQuery::actions` drops the names, so the
    wire answer is unchanged. The preview therefore shows exactly what consumers are answered, including a
    tombstoned player's rows until the sweep (`actions` does not filter purged players); the panel marks
    such a player "deleted, purge pending" from `is_player_purged`.
  - Paging reuses `page_limit`, `cut_page`, `encode_cursor` with new tags (`g`, `t`); decoders refuse any
    other tag (`MALFORMED_CURSOR`).
- **P4 Writes.** Actions and the Service method each calls:
  - Roles tab: `role.create` (PanelTool, `when_empty`) → `create_role`; `role.edit` (RowAction, prepare,
    revision) → `update_role`; `role.delete` (RowAction, Danger confirm) → `delete_role`; `creator.set`
    (PanelTool on the Roles tab, kind revision) → `set_creator_role`. A `full_catalog` role row has no edit or
    delete action.
  - The handle lookup is a new `pub(crate) Service::find_player_by_handle` wrapping the resolved
    `Directory::find_by_handle` (the directory is private to `Service`).
  - Global tab: `global.set` (PanelTool: handle + role) → `find_player_by_handle` → `set_global_role`;
    `global.change` (RowAction: role) → `set_global_role`; `global.clear` (RowAction, confirm) →
    `clear_global_role`.
  - Grants tab: filters `resource` (exact) and `player` (a handle, resolved by `find_player_by_handle`; an
    unknown handle shows an empty page with that message); `grant.set` (PanelTool: resource + handle + role)
    → `find_player_by_handle` → `AuthzWrite::grant`; `grant.revoke` (RowAction, confirm) →
    `AuthzWrite::revoke`.
  - Global and grant rows have no revision. `global.change`, `global.clear` and `grant.revoke` carry the role
    the row showed; the provider re-reads the row and answers `Error::conflict` ("changed since you opened
    it") when it differs, so a stale form cannot clear or replace a role it never showed.
  - Effective tab: read-only (filters `player` handle, `resource`).
- **P5 Outcomes.** `STALE_REVISION` → re-read the row: moved → `Conflict{current_revision}`, unchanged →
  `Error::conflict` (apikeys). `ROLE_EXISTS`, `UNKNOWN_ACTION`, `UNKNOWN_ROLE` (on a form field),
  `UNKNOWN_PLAYER` / an unknown handle, `PLAYER_DELETED`, `RESOURCE_DROPPED`, `MALFORMED_PLAYER_ID` →
  `FieldErrors` on the field (wallet `admin.rs` precedent). `ROLE_IN_USE`, `FULL_CATALOG_ROLE` on a row
  action → `Err` Conflict/Invalid with the message. A Directory outage → `Unavailable`. Every `input` value
  over `controlplane::MAX_INPUT_VALUE_BYTES` is refused before any other work (apikeys `invoke`).
- **P6 Labels.** Every principal cell is `CellKind::User` with `Link::Entity(EntityRef{player, uuid})`
  (friends `user_cell`); a Client principal (none exist yet) shows its raw id.

## Steps

Each step adds every gate-backed hand list for what it creates, so no gate is red between steps.

### Step 1 [core-implementer, opus, high]: the reads
(a) `modules/authz/src/{store.rs,service.rs,tests.rs}`: P3.
(b) Steps 3 and 4 draw their panels from these reads; the `Store::actions` change must land with its parity test before any panel shows it.
(c) Tests (local Postgres): kinds lists every declared kind; roles show filtered actions after a redeclare
drops one, `full_catalog` shows the whole catalog, holder counts leave out a tombstoned user; global and
grants pages page across two pages and an exactly full last page has no cursor, the resource and principal
filters, a foreign-tag cursor is `MALFORMED_CURSOR`; explain names the global and the resource role per
action, a parity test that for every fixture the role-named answer's action sets equal `AuthzQuery::actions`'
global ∪ resource answer (reverting either half turns it red), a tombstoned player still answered until the
sweep and flagged purged; the role holder count includes a purge-pending row.
(d) Erratum (Step 1, 2026-11-28): (c)'s "holder counts leave out a tombstoned user" contradicts P3 and (c)'s
last clause; the count follows P3 (every grant and global row, purge-pending ones included, as `ROLE_IN_USE`
sees them) and drops a deleted player's rows once the sweep deletes them. `kinds()` also returns each kind's
role count, which Step 2's kinds panel shows. `lib.rs` carries `#[cfg_attr(not(test), expect(dead_code))]`
on `mod service` and `mod store` so clippy stays green until a caller exists; Step 2 deletes both (an
unfulfilled `expect` fails clippy once the provider calls the reads).

### Step 2 [core-implementer, opus, high]: the provider, the kinds page and every registration
(a) `modules/authz/{Cargo.toml (controlplane),src/admin.rs,src/admin_tests.rs,src/lib.rs}`: P1, P2's nav,
page, kinds panel, `EntityKindDecl` and `EntityHeader` (`writes: false`); `core/controlplane/src/order.rs`
`platform_nav::AUTHZ` and `docs/reference/public-api-baseline/controlplane.txt` (re-bless);
`tools/admincheck/src/testdata/drawn_orders.txt`; admin-svc dialling authz: `cmd/admin-svc/src/{lib.rs,main.rs}`
(`peer_face("authz", …)`, `AUTHZ_EDGE_ADDR`, default 127.0.0.1:9018), `tools/processctl/src/fleet.rs` admin-svc
peer list and env plus `fleet_tests.rs`, `weles/fleet.split.toml` admin-svc peer entry and
`weles/master/src/manifest_tests.rs` env golden.
(b) admincheck `dialled_peers` fails when authz-svc hosts a provider admin-svc does not dial, and when
admin-svc dials a peer with no provider, so the provider and the dial land together.
(c) Tests: manifest assertions (nav, page, kind, header, `writes: false`); the kinds panel and header against
a real pool (data and empty state); then `cargo test -p authz -p admincheck -p processctl`,
`cargo run -p admincheck -- --strict`, the weles manifest tests. Review: core-reviewer plus a proof-auditor
for the re-blessed baseline and goldens.

### Step 3 [core-implementer, opus, high]: the four read-only tabs
(a) `modules/authz/src/{admin.rs,admin_tests.rs}`, `tools/admincheck/src/testdata/drawn_orders.txt`: the
Roles, Global, Grants and Effective `EntityTab`s (P2, P6), read side only.
(b) Needs the provider and the reads; the writes sit on these panels.
(c) Tests: tab order; each panel against a real pool (data and empty state, paging across two pages, the
Grants filters, principal cells as player entity links, the Effective preview's role names and the purge-
pending flag); `cargo test -p authz -p admincheck`, `cargo run -p admincheck -- --strict`.

Step 3 erratum (2026-11-28): the Grants and Effective `player` filter accepts a player id as well as a handle (a deleted player's handle no longer resolves, so the purge-pending flag is reachable only by id); `find_player_by_handle` landed in Step 3, not Step 4.

### Step 3b [core-implementer, opus, high]: an editable text filter (owner decision 2026-11-28, option 1)

Review of Step 3 found the Grants and Effective filters cannot be set from the portal: `core/admin/src/render/table.rs` `filter_views` gives `FilterKind::Text` no control and `table_toolbar` in `core/admin/src/templates/primitives.html.tmpl` draws it as an inert chip; a tab panel gets only `entity` from the page. Mail's Text filter (`modules/mail/src/admin.rs`) has the same defect.
- (a) `core/admin`: a Text filter renders as an input in the table toolbar that submits by htmx to the panel URL with its key set (like the Select, the `q` search form), keeping the other params and dropping the cursor; the current value is the input's value; an empty submit clears the key. The `controlplane` vocabulary does not change.
- (b) `modules/authz/src/admin.rs`: the no-player, unknown-player and no-match answers of Grants and Effective become an empty `DataTable` that carries its filters (with the empty message), not `Primitive::Empty`, so the control survives an empty result.
- (c) Tests: a core/admin render test that a Text filter draws an input bound to the panel URL with the value; authz admin tests that the empty answers carry the filters. Goldens re-blessed per docs/reference/testing.md, diffed before and after.
- Verification: `cargo test -p admin -p authz -p admincheck`, `cargo run -p admincheck -- --strict`.

Step 3b erratum (2026-11-28): a `DataTable` has no empty-message field, so the narrowed answers carry their message in `PanelBody.note` (hidden at tablet width); the unfiltered "No grants" stays `Primitive::Empty`; an empty table whose filters hold a value says "No matching rows".

### Step 4 [core-implementer, opus, high]: the writes
(a) `modules/authz/src/{admin.rs,admin_tests.rs,conformance.rs}`, `tools/conformance/src/policy.rs` (a writer
`CapCase` with `writer: Some("authz")` in `fn authz()`, its probe), `tools/admincheck/src/testdata/drawn_orders.txt`
(the new actions): P4, P5, `writes: true`.
(b) Needs the panels the actions sit on; `writes: true` and the writer cap case land together or conformance
is red. Starts after the conformancecheck review-fix series (the `CapCase::proves` field and its check) is
committed; the writer case carries `proves: &[]` like the apikeys writer case.
(c) Tests: `prepare` builds each form/confirm with the right revision and defaults; each action against a
real pool reaches its Service method; a stale revision answers `Conflict{current_revision}` and an unchanged
one `Error::conflict`; a row action whose shown role no longer matches answers `Error::conflict`; each P5 field mapping; the over-cap input refused before the store (dead pool); a
`full_catalog` row has no edit/delete; then `cargo test -p authz -p admincheck -p conformancecheck`,
`cargo run -p conformancecheck`, `cargo run -p admincheck -- --strict`.

Step 4 erratum (2026-11-28): the row actions are `ActionPoint::TableRow` and the forms panel tools, which have no drawn order, so `tools/admincheck/src/testdata/drawn_orders.txt` is not touched; admincheck is not run (standing owner rule 2026-11-28: never run admincheck, ignore its results).

### Step 4b [core-implementer, opus, high]: a revocable long grant and atomic row writes (owner decision 2026-11-28)

Review of Step 4 found two defects. (1) A grant row's item `<role> <player id> <resource>` reaches 64 + 1 + 36 + 1 + 256 = 358 bytes, over the portal's private `ITEM_MAX` (256, `core/admin/src/engine/actions.rs` `validate_item`), so Revoke on a resource over about 212 bytes answers 400 and nothing else in the portal removes the grant. (2) `AuthzAdmin::still_shown` re-reads the row and the write follows in another statement, so `change_global`, `clear_global` and `revoke_grant` can overwrite a role the operator never saw (P4's intent).
- (a) `core/controlplane`: a public item cap constant of 512 bytes, documented as the longest bound item the portal forwards; `core/admin/src/engine/actions.rs` `validate_item` uses it and the private `ITEM_MAX` goes (its tests follow); the baseline `docs/reference/public-api-baseline/controlplane.txt` re-blessed with `cargo run -p verifyctl -- --bless-public-api` and diffed before and after (only the new constant).
- (b) `modules/authz/src/{store.rs,service.rs,admin.rs}`: the three row writes become conditional on the shown role in the writing statement (`... AND role = <shown>`): change keeps `set_global_role`'s checks (player lock, kind, held role, purge refusal) in the same transaction; a write that touches no row answers Conflict `ROW_CHANGED`; `still_shown` goes. The `AuthzWrite` wire contract and the plain `set_global_role`/`clear_global_role`/`revoke` do not change.
- (c) Tests: an authz test that the longest row item (`MAX_NAME_BYTES` role, `MAX_PRINCIPAL_ID_BYTES` id, `MAX_RESOURCE_BYTES` resource) fits the controlplane cap; a core/admin test of the cap at the constant and one over; per row write, against a real pool, a row changed after prepare answers `ROW_CHANGED` and keeps the other operator's role, and the unchanged row writes.
- Verification: `cargo test -p controlplane -p admin -p authz`; the public-api baseline diff. No admincheck.

### Step 5 [test-author, opus, high]: the split proof of the page
(a) `tools/splitproof/src/authz_admin_checks.rs` and its `mod` line and two calls in `main.rs` (monolith
`"m"`, split).
(b) Proves the at-risk topology: the page through admin-svc → authz-svc, and the handle labels through
accounts-svc.
(c) Declare a kind over authz-svc's edge (as `[AZ1e]`), seed a player; open the kinds page and the kind's
tabs; create a role, set a global role by handle and a grant through the portal forms; read the rows back from
`authz` and the `admin.action` audit rows (`apikeys_admin_checks.rs` shape); a stale-revision edit answers
the conflict. Prove red by removing the admin-svc authz peer (the page is gone in the split only) and by
breaking one write mapping, then green. This is the plan's only splitproof run. Then a proof-auditor (opus,
high) review.

### Step 6 [mockup-implementer, sonnet, medium]: draw the page into the mockup set
(a) `UILayout/redesign/<page>.html` (the 19-line stub form), a `P.<key>` builder in
`UILayout/redesign/assets/pages-platform.js`, the Platform nav entry in `assets/registry.js`, rows in
`assets/data.js`, drawn from the built page (what it shows, not a redesign). No admindiff `PAGE_MAP` entry,
accept file or crawl (roadmap rule).
(b) Keeps the mockup set consistent with the portal (owner).
(c) The stub boots in a browser without console errors (open it once).

### Step 7 [docs-writer, sonnet, medium]: docs
(a) `.claude/rules/domain-modules.md` authz entry (the admin page), `docs/roadmap/feature-tracker.md` authz
row, `modules/authz` module doc; mark roadmap 5a's admin bullet done in the tracker, not in the dated
roadmap.
(b) The next consumer finds what operators can do.

## Plan-end verification
The workspace suite only (owner rule 2026-11-28: the Step 5 test-author run is the plan's splitproof; no
second splitproof and no full verifyctl).

## Not checked
- How the portal renders `FieldErrors` and `Conflict` for a tab panel tool (Step 4 reads
  `core/admin` before mapping).
- Tab ordering field on `EntityTab` contributions (Step 3 reads `core/admin/src/routes.rs` entity page; P2 gives explicit orders).
