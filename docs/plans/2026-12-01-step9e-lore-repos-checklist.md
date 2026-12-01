# Step 9e (Repositories page with New repository): checklist

Extracted read-only per `.agents/skills/mockup-implementation/SKILL.md` at HEAD `cc4ba9b3`. Mockup: `UILayout/redesign/lore-repos.html` (`P.loreRepos`, `UILayout/redesign/assets/pages-lore.js:56-79`). Scope: Step 9e of `docs/plans/2026-12-01-1545-lore-admin-pages-plan.md`, with its data-sources table and invariants 1, 3, 6 and 8.

Owner rulings: no admindiff (no accept file, no `PAGE_MAP`/`pages.rs` work, no crawl), never admincheck. What an accept entry would have said is a declared deviation in section 5. The `core/controlplane` vocabulary is frozen.

Abbreviations: `pl` = `UILayout/redesign/assets/pages-lore.js`, `reg` = `UILayout/redesign/assets/registry.js`, `adm` = `modules/lore/src/admin.rs`, `ll` = `modules/lore/src/lib.rs`, `cl` = `modules/lore/src/client.rs`, `rec` = `modules/lore/src/reconcile.rs`, `evl` = `modules/lore/src/event_log.rs`, `lev` = `api/lore/events/src/lib.rs`, `cp` = `core/controlplane/src/lib.rs`.

## 0. Facts

- Tables (`ll:62-99`): `lore.repositories` (`id` bytea16, `name`, `registered_by`, `granted`, `registered_at`; no description or default-branch column); `lore.branch_heads` (`repository`, `branch`, `name`, `head`); `lore.locks` (`owner`, `locked_at` **nullable**); `lore.events` (`id`, `at`, `repository`, `topic`, `branch`, `actor`, `summary`; indexes `(at)`, `(repository, at)`). The provider writes none of them (invariant 3).
- Pushes: `branch_pushed` rows come from `evl::record` via `rec:180-181`. `actor` is the optional push-hint `pushed_by`, a principal id, absent when the sweep found the push (`rec:171-179`, `lev:24-37`). There is no byte count.
- Provider today: page `repos`, contribution `repos.list`, `writes: true`, every panel `Primitive::Empty`, `invoke` answers Unavailable without `LORE_GRPC_URL` (`adm:35-148`). `LoreAdmin::new(bridge, health)` (`adm:56`).
- Create: `create_repository(&NewRepository{id, name, description, default_branch_id: [u8;16], default_branch_name})` (`cl:82-88, 180-200`). A name clash is `Answered{code: ALREADY_EXISTS}`; `Answered.code` and `create_repository` carry `expect(dead_code)` to remove now (`cl:61-67`).
- Carriers used (`cp`): `PageDecl{tiles, params}`, `Primitive::KpiTiles`, `KpiTile{delta, series, link}`, `Delta{tone}`, `ActionPoint::PageHead`, `Then::Form(FormSpec)`, `Cell{more, row}`, `Column{sorted, align}`, `FilterKind::Select`, `DataTable.item_noun`, `InvokeOutcome::Ok/FieldErrors`, `NavEntry.counter` + `Point::NavCounter`.

## 1. Elements (decisions applied)

Page head: nav "Repositories" (exists); nav counter = granted repository count (R5); title "Repositories"; subtitle static "Hosted Lore" (R14); "New repository" Primary PageHead action with a form (R15). No Server URL button (R1).

Tiles (`PageDecl.tiles = ["repos.tiles"]`, one `KpiTiles`):
- Repositories: granted count; delta "N created this month" = `registered_at >= date_trunc('month', now())` (R6, R7).
- Open locks: `count(*)` of `lore.locks`; delta "N stale (> 14 d)" `Tone::Warn` when N > 0, stale = `locked_at < now() - interval '14 days'`, null `locked_at` never stale; link `Link::Page{lore, locks, {}}`.
- Pushes (24 h): `count(*)` of `lore.events` with topic `lore.branch_pushed` and `at > now() - interval '24 hours'`; spark = 8 three-hour buckets in SQL, `Palette::Chart1` (R7).
- No Store tile and no "GB uploaded" delta (R8, D-a, D-f).

Table `repos.list` (untitled panel, empty `ContributionDecl.title` as `modules/audit/src/admin.rs:329`, R13):
- Search "Repository name" → `name ILIKE`, unindexed (comment says so).
- Filter `locks`: `FilterKind::Select` "with locks" / "without locks" (R11); `PageDecl.params` includes `locks`.
- Columns: Repository (name, plain text; no link, no description — R4, D-b); Default branch ("—", D-c); Last push (sorted Desc; relative time from SQL, "—" when none, pusher as `CellKind::User` raw principal id in `more`, `row: true`, nothing when null — R10, R16); Branches (right, count of `branch_heads`); Protected (right, "—", D-d); Locks (right; count, and when stale > 0 a `Badge` "{n} stale" `Tone::Warn` with the count in `more`, `row: true` — R12).
- Rows: granted only; order `last_push DESC NULLS LAST, name, id`, keyset cursor on it, page size 25; foot via `item_noun` repository/repositories.
- No `Row.entity`, no row menu, no entity kind, no search provider in 9e (R4, D-i).

## 2. States

- Empty: a fresh fleet has no repositories → portal `Primitive::Empty` default; tiles show zeros, never absent.
- Without `LORE_GRPC_URL`: both panels still draw (table-backed); "New repository" submit answers Unavailable `NO_LORESERVER` (invariant 1).
- Viewer: "New repository" disabled (`min_role: Operator`).
- Split: admin-svc reaches the provider via `peer_face("lore")` (9a, 13de31ab).

## 3. Action

| id | Point | Label / icon | Emphasis | min_role | then |
|---|---|---|---|---|---|
| `repos.create` | `PageHead(repos)` | "New repository" / `plus` | Primary | Operator | `Form` |

Form (R15): `name` (String, required, mono), `description` (Text, optional), `default_branch` (String, required, default "main"); title "New repository", submit "Create", no reason. `invoke`: validate; random 16-byte id and random 16-byte default-branch id; `create_repository`; `Ok{message}` names the id as 32 lowercase hex and says the repository appears once the bridge registers it. Errors: ALREADY_EXISTS → `FieldErrors{name: "A repository with this name exists."}`; PERMISSION_DENIED → an error naming the `create-repo` global role on the service client (D7); no client → Unavailable; a refused token → the existing `SetupError` text.

## 4. Contributions

`repos.tiles` (Page repos, order 10, Viewer, no cache), `repos.list` (existing), `repos.count` (NavCounter, Viewer).

## 5. Hand checks and declared deviations

Unit tests (local PG + `fake_lore`): form fields and errors incl. ALREADY_EXISTS on name (H2); Unavailable without `LORE_GRPC_URL` while the page draws (H3); stale boundary and null `locked_at` (H4); pushes 24 h, last push and pusher, "—" without push (H5); sort arrow on Last push only (H12). Live look later: crumbs (H1), filter narrowed to zero keeps the toolbar (H9), split create path (H11).

Declared deviations: D-a Store tile omitted (D4); D-b description not shown (no RPC); D-c Default branch "—" (not bridged); D-d Protected "—" (D2); D-e Obliterate omitted (D4); D-f "GB uploaded" omitted (no source); D-g subtitle static; D-h Server URL omitted; D-i row links and row menu deferred to 9f/9g; D-j the form is a plan element the mockup does not draw; H6 bold name/11.5px description, H7 muted 0, H8 foot wording, R11 "Has locks: all" vs "any".

## 6. Decisions (orchestrator, 2026-12-01)

All recommendations R1-R16 adopted. Deferred: R2/R3 (Copy clone URL and what the clone URL is) go to Step 9f, where the owner confirms whether the filled `LORE_RESOURCE_TEMPLATE` URL is what a client clones; R4 row links/menu/search to 9f (View locks to 9g); R10(b) handle resolution is an open owner question.

## 7. Files

Part a: `modules/lore/src/admin.rs` (manifest, tiles, panels, invoke), a store-reader module for the SQL, tests against local PG and `fake_lore`, removal of the two `expect(dead_code)`. Part b: templates/goldens only if a carrier draws wrong. No `core/controlplane` change, no `tools/admindiff` change.
