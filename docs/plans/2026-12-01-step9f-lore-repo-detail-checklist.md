# Step 9f (Repository detail, Branches tab and Protection): checklist

Extracted read-only per `.agents/skills/mockup-implementation/SKILL.md` at HEAD `39320ff9`. Mockup: `UILayout/redesign/lore-repo.html` (`P.loreRepo`, `pl:83-129`; row menu `UI.defineMenu("repo")`, `pl:14-24`; search provider `reg:43`). Scope: Step 9f of `docs/plans/2026-12-01-1545-lore-admin-pages-plan.md` plus what 9e deferred (R2, R3, R4: entity kind, `Row.entity`, name link, row menu, search provider).

Owner rulings (2026-12-01): no admindiff (no accept file, `PAGE_MAP`, `pages.rs` or crawl), never admincheck; anything an accept entry would say is a declared deviation in section 6. The clone URL is `lore://<host>/<repository name>`. Pusher and user cells show the player handle (`Name#1234`), not the principal id. The `core/controlplane` vocabulary is frozen.

Abbreviations: same as the 9e checklist (`pl`, `reg`, `adm`, `ll`, `cl`, `rec`, `lev`, `cp`), plus `lbl` = `core/admin/src/engine/labels.rs`, `acc` = `modules/accounts/src/admin.rs`, `shell` = `core/admin/src/templates/shell.html.tmpl`, `prim` = `core/admin/src/templates/primitives.html.tmpl`, `cat` = `modules/lore/src/catalog.rs`.

## 0. Facts

- **Repository key:** `lore.repositories.id` is the primary key (bytea16); `name` has no unique constraint (`ll:79-86`). The entity id is the 32-character lowercase hex id, which is also the authz resource form (`lev:5`).
- **Branches:** `lore.branch_heads(repository, branch bytea16, name, head bytea)`. `lore.locks` has a `branch` column, so locks can be counted per branch (`ll:88-99`).
- **What `actor` / `pushed_by` holds:** loreserver's `BranchPushed.user_id` (`streams.rs:115`). loreserver fills it from `token.identity()`: the `identity` claim if the token carries one, otherwise `sub` (`lore-src/lore-server/src/util/mod.rs:35-41`, `lore-server/src/auth/jwt.rs:169-180`).
  - Swarog's verifier maps `sub` to a player id or a client id (`modules/lore/src/grpc.rs:69-85`).
  - So for a player it is the Swarog player id, a canonical UUID. For a service client it is the client id.
- **Existing handle seam:** `Cell.label: Option<EntityRef>` (`cp:1192-1195`). The portal draws the label only when `value == id` (`lbl:16-22`), and walks `more` at any depth (`lbl:96-99`).
  - It asks the `Point::EntityLabel{kind}` contribution of the module that declares the kind (`lbl:105-131`).
  - accounts declares kind `player` (`acc:43`) and `EntityLabel` (`acc:800`). Its answer is `players_by_id` → `handle`, rendered as `Name#1234` (`acc:1425-1430`, `modules/accounts/src/store.rs:142-155`).
  - Non-UUID ids are filtered out before the query (`store.rs:1449-1468`). A client id therefore draws its raw value and never fails the call.
- **Split:** admin-svc already has `peer_face("accounts")` and `peer_face("lore")` (`cmd/admin-svc/src/lib.rs:29,40`), so the label pass reaches accounts' provider over `cp.*`. lore imports nothing.
- **Copy:** `Then::Copy` only copies the `PropertyList.code` block of the panel its `PanelTool` names (`cp:784-788`). Drawn anywhere without a `data-copy-source` it is a disabled "No payload to copy" button (`prim:126-129`).
- **Entity screen** (`shell:61-66`):
  - avatar with initials, then `h1`, which the `EntityHeader` slot replaces;
  - `entity-facts` from the `EntitySummary` slots, each drawn as icon plus body (`prim:435-438`);
  - `HeaderAction` buttons, plus a More menu (`menu_url`) that holds the kind's `RowAction` actions;
  - tabs with `EntityTabCount` slots;
  - a tab with `columns: 2` lays out as `grid g-2`.
- **No branch-select link:** `Link` is `Page{module,page,params}` or `Entity(EntityRef)` (`cp:380-385`). `entity_url` takes no query (`core/admin/src/render/url.rs:21-23`). There is no link to an entity tab with a param, so a row click cannot select a branch.
- **Form fields:** `FieldKind` includes `Enum(Vec<String>)` and `Bool` (`cp:852-869`). The `PanelForm(contribution)` Save precedent is `modules/config/src/admin.rs:590`.
- **Writes:** `LoreClient::protect(repo, branch: &[u8], on)` (`cl:160-176`). With no `LORE_GRPC_URL` it answers `NO_LORESERVER` (`adm:78`). Invariant 3: the provider writes no lore table.
- **Clone host sources:**
  - `LORE_ROOT_DOMAINS` is a comma list, valid only with `LORE_AUDIENCE` and `LORE_RESOURCE_TEMPLATE` (`cat:42,85-113`).
  - The docs say "The CLI dials loreserver by a host in `root_domains`: `lore clone lore://<host>/<repo>`", and the installer derives it from `<host>` (`docs/reference/lore.md:91-95`).
  - `server` is already in scope at `ll:203`, and the provider is built at `ll:264`.
  - `LORE_GRPC_URL` is the bridge's internal address and is not a public host.
  - The CLI's default port, 41337, is left out of the URL (`lore-src/.../resolve_auth_endpoint_tests.rs:101`).

## 1. Elements (proposals; owner decides the gaps in section 7)

**Entity kind and routing**

| Element | Mockup | Carrier | Status |
|---|---|---|---|
| Entity kind `repository` | `pl:89`, `reg:43` | `Manifest.entity_kinds: EntityKindDecl{kind:"repository", label:"Repository", icon:"repo"}` | ok |
| Page URL | `lore-repo.html?r=<name>` | `/admin/e/repository/<32-hex id>` | ok (id, not name: names are not unique) |
| Crumbs Lore › Repositories › name | `pl:94` | portal entity crumbs + `EntityHeader.crumb = name` | hand-check H1 |

**Header**

| Element | Mockup | Carrier | Status |
|---|---|---|---|
| Icon tile (repo icon, accent) | `pl:96` | portal avatar with initials (`shell:61`) | template choice → deviation D-k |
| `h1` name | `pl:96` | `Point::EntityHeader("repository")` → `EntityHeader{title: name, crumb: Some(name)}` | ok |
| Badge "healthy" ok | `pl:96` | `EntityHeader.status` | no source → G5 |
| Fact: description | `pl:96` | `EntitySummary` | no RPC → deviation D-b (as in 9e) |
| Fact: default branch tag | `pl:96` | `EntitySummary`, `CellKind::Ref` | not bridged → deviation D-c |
| Fact: "last push X by Y" | `pl:96` | `EntitySummary` "last-push", icon `clock`. `Primitive::Cell` Text `"last push {ago}"` (ago from SQL), `row: true`, `more` = one Text cell `"by"` + one Text cell `value = actor, label: Some(EntityRef{kind:"player", id: actor})`. With no push: Muted "—" | ok; user is plain text as in the mockup (not `user-cell`) |
| Fact: clone URL (mono) | `pl:96` | `EntitySummary` "clone", `CellKind::Mono` `lore://<host>/<name>`; "—" when no host | ok, host per G2 |
| "Clone URL" button (copy) | `pl:96` | `HeaderAction` + `Then::Copy` draws disabled (`prim:128`) | contract gap → G3 |
| More menu | `pl:96` | `menu_url` ← `RowAction("repository")` actions (section 3) | ok |
| Tab Branches + count | `pl:86` | `Point::EntityTab{kind:"repository", tab:"branches", tab_label:"Branches", columns:2, params:[]}` + `EntityTabCount` = `count(*)` of `branch_heads` | ok |
| Tabs Locks / Access / Events | `pl:87-89` | added by 9g / 9h / 9i | deviation D-l (tabs arrive with their steps) |

**Branches panel**

| Element | Mockup | Carrier | Status |
|---|---|---|---|
| Title "Branches" | `pl:110` | `ContributionDecl.title` | ok |
| Meta "N of M" | `pl:110` | `PanelBody.meta` = `"{rows on page} of {total}"` | ok |
| Search "Branch name" | `pl:111` | `search_placeholder` → `name ILIKE` (unindexed; the comment says so) | ok |
| Filter "Protected: any" | `pl:111` | no source (D2) | deviation D-d2 |
| Branch column: name | `pl:104` | `CellKind::Text` | the select-on-click link is gap G1 |
| Branch column: "default" badge | `pl:104` | none | not bridged → D-c |
| Head | `pl:105` | `CellKind::Mono`, full hex of `head` | ok; the mockup's 7-char cut is overruled by "ids in full" → D-m |
| Updated | `pl:105` | Dim `ago(secs)` from SQL over the latest `lore.events` row of topic `branch_pushed`/`branch_created` for `(repository, branch)`, `row: true`, `more` = Text actor cell with `label: player` (push only); "—" when none | ok (topic filter: G7) |
| vs default (ahead/behind) | `pl:106` | Muted "—" | D4 dropped → D-n |
| Protected | `pl:107` | Muted "—" | D2 → D-d |
| Locks (num) | `pl:108` | `CellKind::Number`, `Align::Right`; `count(*)` of `lore.locks` per `(repository, branch)` | ok |
| Row menu ⋯ | `pl:111` | `TableRow` actions (items undrawn in the mockup) | G1 option b |
| Row order / sort arrow | — | `name, branch` asc; no `sorted` (the mockup draws no arrow) | H12 |
| Pager / foot | `pl:111` | page size 25, keyset on `(name, branch)`, `item_noun` branch/branches | ok |
| `tr.sel` | `pl:102` | `Row.highlight` on the selected branch | depends on G1 |

**Protection panel**

| Element | Mockup | Carrier | Status |
|---|---|---|---|
| Title "Protection · branch" | `pl:112` | title "Protection" + `PanelBody.heading` = branch name (mono, ": " separator) | template choice → D-o |
| Meta "protected / not protected" | `pl:112` | no RPC reports it (D2) | deviation D-d |
| Branch field (disabled, mono) | `pl:114` | per G1 | G1 |
| Protected bool + help text | `pl:115` | `FieldKind::Bool`; default unknown (D2) | ok; whether the field carries help text is in Not verified |
| Note "Calls BranchProtect / BranchUnprotect on loreserver." | `pl:113` | form note or `PanelBody.note` | H13 |
| Save | `pl:113` | `ActionPoint::PanelForm("repo.protection")`, `Then::Invoke`, Default | ok |

**Repositories list (9e, done retroactively here)**

| Element | Carrier | Status |
|---|---|---|
| Row clickable | `Row.entity = repository:<hex>` | ok (R4) |
| Name link | `Cell.link = Link::Entity(repository)` | ok (R4) |
| Last push pusher | `adm:421`: add `label: Some(EntityRef{kind:"player", id: p})` to the `CellKind::User` cell | ok (R10b closed) |
| Row menu | `RowAction("repository")` (section 3) | ok |

**Search provider**

| Element | Carrier | Status |
|---|---|---|
| "Lore repositories" (`reg:43`) | `SearchDecl{kind:"repository", label:"Lore repositories", icon:"repo"}` | ok |
| Hits | granted repos, `name ILIKE`, limit 4, name order; `SearchHit{link: Entity, title: name, subtitle: "{n} branches", badge: "{n} locks"}` | ok; "· default X" omitted → D-c |

## 2. States

- **Unknown or not-granted id:** `EntityHeader` answers NotFound (H14).
- **No branches:** portal `Primitive::Empty` default. A search narrowed to zero keeps the toolbar (golden `table_empty_search`, H9).
- **No `LORE_GRPC_URL`:** header, facts and the Branches table draw (table-backed). Save answers Unavailable `NO_LORESERVER` (invariant 1).
- **Viewer:** Save and the protect actions are disabled (`min_role: Operator`).
- **Split:** the provider is served from lore-svc via `peer_face("lore")`; labels come from accounts-svc via `peer_face("accounts")`.
- **Stale:** no `cache_ttl_s`.

## 3. Actions (`writes: true`, already set)

| id | Point | Label / icon | Emphasis | min_role | then |
|---|---|---|---|---|---|
| `repo.open` | `RowAction(repository)` | Open / `external` | Default | Viewer | `Link(Entity)` |
| `repo.branches` | `RowAction(repository)` | Protected branches / `shield` | Default | Viewer | `Link(Entity)` (Branches is the first tab) |
| `repo.locks` | `RowAction(repository)` | View locks / `lock` | — | — | 9g |
| Copy clone URL | `RowAction(repository)` | — | — | — | G3 |
| Obliterate | — | — | — | — | D-e omitted (D4) |
| `repo.protection.save` | `PanelForm(repo.protection)` | Save | Default | Operator | `Invoke` |

**`invoke` for Save:**
- Look up the branch id by `(repository, name)` in `branch_heads`. Zero or several rows → `FieldErrors{branch}`.
- Call `protect(repo, id, on)`.
- Return `Ok{"Sent BranchProtect|BranchUnprotect for <name>; loreserver does not report the state back."}`.
- PERMISSION_DENIED → an error naming the service client's global lore `admin` role (D7).
- No client → Unavailable. A refused token → `SetupError` text.

## 4. Contributions

| Contribution | Point |
|---|---|
| `repo.header` | `EntityHeader(repository)` |
| `repo.fact.last_push`, `repo.fact.clone` | `EntitySummary(repository)` |
| `repo.branches` | `EntityTab(branches)`, order 10, columns 2 |
| `repo.protection` | `EntityTab(branches)`, order 20 |
| `repo.branches.count` | `EntityTabCount(branches)` |
| `repo.label` (optional, G8) | `EntityLabel(repository)`; names by id, for 9g/9i |

## 5. Clone URL plumbing (G2)

1. `ll:203` → pass the first entry of `server.root_domains` into `LoreAdmin::new` (`ll:264`) as `clone_host: Option<String>`.
2. URL = `format!("lore://{host}/{name}")`; "—" when there is no server or no root domains.
3. Both topologies: the env is read by whichever process hosts lore (monolith or lore-svc), the same process that serves the provider.

## 6. Hand checks and declared deviations

**Unit tests** (local PG + `fake_lore`):
- Save sends Protect / Unprotect for the branch it names; an unknown name gives `FieldErrors`; Unavailable without a URL.
- Updated time and actor: "—" with no event; lock events don't count.
- Per-branch lock count.
- Clone URL with root domains, and "—" without.
- Header NotFound for an unknown or not-granted id (H14).
- The pusher cell carries `label: player` (9e row and 9f fact).

**Live look later:**
- H1 crumbs
- H9 narrowed to zero keeps the toolbar
- H11 split Save
- H12 no sort arrow
- H13 where the note draws
- H15 label resolves to `Name#1234` in monolith and split

**Declared deviations:**

| Id | Deviation | Reason |
|---|---|---|
| D-b | description omitted | no RPC |
| D-c | default branch, "default" badge and "· default" omitted | not bridged |
| D-d | protected column "—", meta omitted | D2 |
| D-d2 | "Protected" filter omitted | D2 |
| D-e | Obliterate omitted | D4 |
| D-k | avatar initials instead of the repo icon tile | template choice |
| D-l | only the Branches tab until 9g–9i | tabs arrive with their steps |
| D-m | head shown in full | ids in full |
| D-n | vs default "—" | D4 |
| D-o | ": " instead of " · " in the Protection title | template choice |
| D-p | `grid g-2` instead of `g-21` | `columns` is 2 or 1 |
| G3 / G5 | per the owner's decision | — |

## 7. Decisions (owner, 2026-12-01)

- **G1:** both. The Protection form's Branch field is `FieldKind::Enum(branch names)`, AND a click on a branch row selects it: the row gets `Row.highlight` and the form preselects that branch (mockup `pl:102`, `tr.sel`). The missing carrier is a link to an entity tab with a query param (`Link` has no such variant, `entity_url` takes no query: `cp:380-385`, `core/admin/src/render/url.rs:21-23`). The owner approved adding the smallest `core/controlplane` + `core/admin` change that carries it (e.g. params on an entity link, read back through the tab's declared `params`); keep it generic, not lore-specific, and update the public-api baseline if one pins it.
- **G2:** a separate typed setting `LORE_CLONE_HOST` (optional; the clone fact shows "—" when unset). Not derived from `LORE_ROOT_DOMAINS`. Read it where lore reads its other env (the process hosting lore, both topologies) and document it in `docs/reference/lore.md` env list.
- **G3:** declared deviation (no copy buttons; the URL is a mono fact), plus a `- [ ]` item in `docs/todo/lore.md` under `### Known limits (lore-admin-pages step 9f)`: header "Clone URL" and row-menu "Copy clone URL" need a copy carrier that is not tied to a panel's `PropertyList.code`.
- **G4:** closed: `Cell.label` `EntityRef{kind:"player"}`, accounts resolves it; also on the 9e Last push cell (`adm` Last push).
- **G5:** omit the "healthy" badge (no source).
- **G6:** show the plan's header facts: id (32 hex, mono), registered at (time), registered by (player label cell, raw when not a player). Update the mockup to match: add these three facts to the repo header in `UILayout/redesign/assets/pages-lore.js` (`P.loreRepo`, `pl:96`) in the existing `entity-facts` style, so the mockup stays the spec.
- **G7:** "Updated" counts `branch_pushed` / `branch_created` only; the actor comes from the push only.
- **G8:** add `EntityLabel(repository)` (names by id) now, for 9g/9i.
- **Search provider, Row.entity, name link, row menu Open / Protected branches:** as in sections 1 and 3.

## 8. Files

- **Part a:**
  - `modules/lore/src/admin.rs`: kind, header, facts, tab, count, form, actions, search, Row.entity / link, 9e pusher label.
  - `modules/lore/src/admin_reads.rs`: branches, branch count, last push, search SQL.
  - `modules/lore/src/lib.rs`: clone host plumbing.
  - Tests.
  - Remove `expect(dead_code)` on `cl` `protect` if it carries one (not checked).
- **Part b:** templates and goldens only if a carrier draws wrong.
- **No change to:** `core/controlplane`, public-api baselines, `tools/admindiff`.
- **Plan erratum:** the data table row "lore-repos | clone URL | `LORE_RESOURCE_TEMPLATE`" is superseded by the owner's `lore://` ruling.
