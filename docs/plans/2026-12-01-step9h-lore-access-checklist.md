# Step 9h (repository Access tab): checklist

I extracted this read-only at HEAD `4dcb7172`, following `.agents/skills/mockup-implementation/SKILL.md` §1. All anchors were read this session. Anything not settled by a read is marked **hypothesis**.

**Mockup:**
- The repository tab list `repoTabs` is at `pl:83-88`, with Access at `pl:86`.
- The Access tab body is at `pl:127-133`.
- The "Edit overrides" target is the Permissions page overrides matrix, `pl:166-173` (`#overrides` at `pl:173`).
- Mock data: users and `loreRole` at `data.js:4-17`, roles at `data.js:63-66`, actions at `data.js:67-76`, per-repository overrides at `data.js:78-85`.

**Scope:** Step 9h of `docs/plans/2026-12-01-1545-lore-admin-pages-plan.md:241-244`.

**Owner rulings in force:**
- No admindiff, no accept file, never run admincheck.
- What the plan calls an accept entry is a declared deviation in section 6.
- Player cells show the handle `Name#1234` through `Cell.label: EntityRef{kind:"player"}`.
- The `core/controlplane` vocabulary is frozen.
- Gaps go to section 7, never to `docs/todo`.

**Abbreviations:**

| Short | File |
|---|---|
| `pl` | `UILayout/redesign/assets/pages-lore.js` |
| `data` | `UILayout/redesign/assets/data.js` |
| `adm` | `modules/lore/src/admin.rs` |
| `ll` | `modules/lore/src/lib.rs` |
| `svc` | `modules/lore/src/service.rs` |
| `cat` | `modules/lore/src/catalog.rs` |
| `aapi` | `api/authz/api/src/lib.rs` |
| `arpc` | `api/authz/rpc/src/lib.rs` |
| `zadm` | `modules/authz/src/admin.rs` |
| `zst` | `modules/authz/src/store.rs` |
| `zlib` | `modules/authz/src/lib.rs` |
| `cp` | `core/controlplane/src/lib.rs` |
| `routes` | `core/admin/src/routes.rs` |

## 0. Facts

**What the mockup draws** (`pl:127-133`):
- One row per user with a global Lore role (`u.loreRole`).
- Columns: User (`userCell`), Global role (`badge(role,"",true)`), Override, Effective actions.
- Override is `badge(o, accent)`, or `badge("none", err)`, or a muted "inherit".
- Effective actions are `span.tag` chips of the effective role's actions, or red "no access".
- Mock rule: `eff = override || globalRole`. The override **replaces** the global role, and `"none"` removes all access (`data:78-85`).
- Panel: title "Who can access this repository", meta "global role + override = effective", `flush`.
- Tools: an `<a class="btn sm">Edit overrides</a>` to `lore-permissions.html#overrides`.
- `table({pager:false})`, with no filters, no search and no row menu.

**The tab:**
- Mockup order is Branches, Locks, Access, Events (`pl:83-88`).
- The Access tab has no count (`pl:86`, no `count:`).
- HEAD declares only the Branches and Locks tabs (`adm:87-108`, `adm:831-875`). No `access` constant exists yet.

**Authz semantics: additive, no negative override.**
- lore computes held actions as `global ∪ resource` (`svc:359-361` `holds`).
- `permissions()` returns that union in catalog order without `create-repo` (`svc:363-371`).
- `Actions{global, resource}` (`aapi:198-205`).
- A principal has at most one global role per kind: `authz.global_roles` primary key `(kind, principal_kind, principal_id)` (`zlib:65-70`).
- A principal has at most one grant per resource: `authz.grants` primary key `(kind, resource, principal_kind, principal_id)` (`zlib:74-80`).
- No "none" grant exists, so the mockup's replace rule and its `none` state have no source. See G1.

**The wire queries** (`AuthzQuery`, `aapi:378-429`, all `#[retry_safe]`, `limit` clamped to `MAX_PAGE_LIMIT` = 500, `aapi:42`):
- **`holders(kind, resource, cursor, limit)`** returns the grants on the resource only, ordered by principal kind then id, with deleted principals left out (`aapi:403-413`).
  - Implementation: `SELECT … FROM authz.grants` only, keyset on `(principal_kind, principal_id)` with `COLLATE "C"` (`zst:813-834`).
  - It **does not** include global holders.
- **`holders_of_kind(kind, cursor, limit)`** returns the global roles plus the **distinct** `(principal, role)` pairs of grants (`UNION`), ordered by principal kind, id, global first, then role (`zst:841-868`).
  - `Holder{principal, role, global}` has **no resource field** (`aapi:220-227`).
  - Its size scales with principals × distinct roles, not with the number of resources.
- **`actions(principal, kind, Some(resource))`** returns that principal's global and resource actions (`aapi:380-389`).
- There is **no wire method** for the global holders alone, or for a role's action list.
  - The authz Global tab uses `Service::global_holders_page` (`zadm:140-143`), which is not on the wire.
  - Role editing is Service-only, and the domain rules say so too.
- **Hypothesis:** `principal_kind` is stored as text and ordered bytewise (`zst:822-825`), so the exact text decides whether users or clients come first.

**How lore holds `AuthzQuery`:**
- `ll:226` `registry.require::<dyn AuthzQuery>(authz_query_rpc::REGISTRY_KEY)`.
- That handle is moved into `Service::new(pool, bus, write, query)` (`ll:259`, `svc:93,97-102`).
- `LoreAdmin` does **not** hold it today: its fields are `{pool, bridge, client, health, clone_host}` (`adm:133-145`), and it is built at `ll:272`.
- 9h must pass a clone of `query` into `LoreAdmin::new`. That is a lore-internal change: `authzapi` is already imported (`ll:72`), so no new crate edge.

**Both topologies:**
- Monolith: `cmd/server/src/lib.rs:68-69` hosts authz and lore together, so the registry key resolves to the local `Service`.
- Split, lore to authz: lore-svc fills `authz` with `remote::Stub` and `authzrpc::remote_factories()` (`cmd/lore-svc/src/lib.rs:9-22`) and dials `AUTHZ_EDGE_ADDR` (`cmd/lore-svc/src/main.rs:34`).
- `remote_factories` provides `authz_query_rpc` (`arpc:22-35`), so `holders`, `holders_of_kind` and `actions` all reach authz-svc over the QUIC edge under the same registry key.
- Split, portal to providers: admin-svc has `peer_face("lore")` (`cmd/admin-svc/src/lib.rs:40`), `peer_face("authz")` (`:39`) and `peer_face("accounts")` (`:29`).
- So a split panel read is two hops: admin-svc → lore-svc (`cp.*`) → authz-svc (edge).
- The panel deadline defaults to 2000 ms (`cp:199-200`, `ContributionDecl.deadline_ms` `cp:672`). See G5.

**Holder cells:**
- A principal is `User` (a player uuid) or `Client` (a service-client id) (`aapi:181-195`).
- Precedent in authz `principal_cell` (`zadm:642-654`): a User is `CellKind::User` with a `Link::Entity(player)`; a Client is `CellKind::Mono` with the raw id.
- lore's helper `principal(kind, id)` (`adm:514-518`) labels **every** id as a player. The portal draws `value` when a label does not resolve (`cp:1197-1200`).
- The player label is answered by accounts' `EntityLabel{kind:"player"}` (`modules/accounts/src/admin.rs:43,800`).
- No `client` entity kind or label was found. **Hypothesis**: only accounts' admin was searched, so this is a lower bound.
- A client really is a holder here: lore's bridge service client holds the global lore `admin` role (the 9g D7 precedent, `adm:329-345`). Expect at least one Client row on a bridged deployment. See G6.

**The "Edit overrides" carrier:**
- `ActionDecl{point: PanelTool(contribution), then: Then::Link(link)}` (`cp:745-756`, `cp:785-793`).
- `Then::Link` never invokes (`cp:802-803`).
- The portal renders the **declared** link as is: `href: render::link_url(link)` (`routes:225`), and a modal GET redirects to it (`routes:956-957`).
- So the link is static per manifest and cannot carry the current repository's id. See G2.
- Targets that exist:
  - entity `authzkind` (`zadm:33`) with tabs `roles`, `global`, `grants` (params `resource`, `player`) and `effective` (params `player`, `resource`) (`zadm:1063-1071`, `zadm:1101-1111`);
  - `PARAM_RESOURCE = "resource"` (`zadm:43`);
  - the Grants tab filters by exact resource (`zadm:156-169`).
- A `Link::EntityTab` carries params (`cp:381-389`).

**The resource id:** the authz resource of a repository is its 32-character lowercase hex id. That is the same string as the `repository` entity id (`adm:76-78`, `repo_ref` at `adm:510-512`).

**Effective vocabulary (D4):**
- The real catalog is `read, write, owner, admin, migrate, push-protected, obliterate, presign, create-repo` (`cat:16-26`).
- `create-repo` is global-only, and `permissions()` drops it (`svc:363-371`).
- The mockup's role and action vocabulary (`data:63-76`) is replaced by the real roles and catalog.

**Registered by and repository scope:** the tab resolves the repository like the other tabs: `repository_of` (`adm:497-503`), and NotFound for a repository that is not granted (`no_repository`, `adm:505-508`; `detail`, `adm:251-252`).

## 1. Elements

**Tab and panel**

| Element | Mockup | Carrier | Status |
|---|---|---|---|
| Tab "Access", no count | `pl:86` | `Point::EntityTab{kind:"repository", tab:"access", tab_label:"Access", columns:1, params:[]}`; no `EntityTabCount` | ok; order after Locks → H1 |
| Panel title "Who can access this repository" | `pl:133` | `ContributionDecl.title` | ok |
| Meta "global role + override = effective" | `pl:133` | `PanelBody.meta` (`cp:1533`) | ok, text truthful under union semantics (G1) |
| Tool "Edit overrides" (`btn sm`, no icon) | `pl:133` | `ActionDecl{PanelTool("repo.access"), Then::Link(..), Emphasis::Default, min_role: Viewer, danger:false, prepare:false, implemented:true, when_empty:true}` | link target → G2 |

**Table** (`DataTable`, `selectable: false`)

| Element | Mockup | Carrier | Status |
|---|---|---|---|
| User (avatar + handle) | `pl:131` `userCell` | User: `CellKind::User`, `value = player id`, `label: EntityRef{kind:"player"}` (as `adm:516-518`). Client: see G6 | ok for players; Client → G6 |
| Global role badge | `pl:131` | `CellKind::Label` (plain badge, `cp:1172-1173`), the role name from the principal's `global: true` holder row; "—" `Muted` when none | ok; "—" case is not in the mockup → H2 |
| Override: role badge (accent) | `pl:131` | `CellKind::Label`, `tone: Accent` (`cp:1138-1144`), the role from `holders(lore, hex)` | ok |
| Override: "none" (err) | `pl:131` | — (no negative grant in authz) | D-a (G1) |
| Override: "inherit" (muted) | `pl:131` | `CellKind::Muted` "inherit" | ok |
| Effective actions as tags | `pl:131` | first action `CellKind::Ref` (`span.tag`, skill §2), the rest in `more` with `row: true`; `permissions()` order (`svc:363-371`) | ok |
| "no access" (red) | `pl:131` | `CellKind::Text` "no access" with `tone: Err`; reachable only when the union holds no repository action | ok (rare) |
| Columns | `pl:133` | User (`User`, Left), Global role (`Label`), Override (`Label`), Effective actions (`Ref`, `wrap: true`) | ok |
| No pager | `pl:133` `pager:false` | bounded page plus pager | G4 → D-b |
| Row order | `data:4-17` (mock order) | `(principal_kind, principal_id)`, the authz order (`zst:822-825`); no sort arrow | ok, no column `sorted` |
| Item noun / foot | — | `item_noun = Noun::new("user","users")`, exact total of the merged set | ok (H3 for the noun if clients are included) |

**Permissions page anchor**

| Element | Mockup | Carrier | Status |
|---|---|---|---|
| `lore-permissions.html#overrides` | `pl:166-173` | no lore Permissions page; the target is the authz entity (plan `:243`) | G2 |

## 2. States

- **ok:** the rows above.
- **empty:** `Primitive::Empty`, the portal default (standing rule). A granted repository normally has its creator grant, so empty needs that holder purged and no global holder.
- **narrowed to zero:** not applicable. The mockup has no search or filter (`pl:133`).
- **readonly:** not applicable. The only action is `Then::Link`, which never invokes (`cp:802-803`).
- **stale:** no `cache_ttl_s`.
- **error:** every authz error passes through, as in `svc` (the domain rule "unreachable authz is Unavailable, never allow"). Cases:
  - Unreachable authz-svc in the split: Unavailable, drawn as the panel error.
  - Kind `lore` not declared yet (`UNKNOWN_KIND`, `aapi:380-382`; the kind is declared in the background, `ll:281-292`): it passes through as NotFound. **Hypothesis:** how the panel draws it was not checked.
- **Unknown or not-granted repository:** NotFound (`adm:505-508`).
- **Deadline:** N `actions` calls plus paging under 2000 ms. See G5.

## 3. Actions (`writes: true` is already set)

| id | Point | Label / icon | Emphasis | danger | min_role | then |
|---|---|---|---|---|---|---|
| `repo.access.edit-overrides` (proposed) | `PanelTool("repo.access")` | "Edit overrides" / none | Default | false | Viewer | `Then::Link(<G2 default>)`, `when_empty: true` |

**Provider read for `repo.access`** (proposal; part `a` writes it):

1. `repository_of` and the granted check, as the other tabs.
2. Page `holders("lore", hex, cursor, 500)` to the end. This gives the override map, principal to role.
3. Page `holders_of_kind("lore", cursor, 500)` to the end and keep `global == true`. This gives the global map, principal to role.
4. Merge the keys, sort by `(principal_kind, principal_id)`, and cut a page of 25 after the keyset cursor (G4).
5. For each row on the page, call `actions(principal, "lore", Some(hex))` concurrently (G5) and render `permissions()`.
   - Reuse `svc`'s `permissions` (move it to `pub(crate)`), never a copy.

## 4. Contributions

| Contribution | Point |
|---|---|
| `repo.access` | `EntityTab{repository, tab:"access", tab_label:"Access", columns:1, params:[]}`, order 10, title "Who can access this repository" |

There is no `EntityTabCount`: the mockup draws none (`pl:86`).

## 5. Carried-in issues

- **K1, lore's `principal()` labels clients as players** (`adm:514-518`).
  - The doc says a client id "is drawn as it is", which holds only because an unresolved label falls back to `value` (`cp:1197-1200`). It still draws a User avatar.
  - The Access tab is the first lore table where Client holders are certain (the bridge client, `adm:329-345`).
  - Proposal: a `holder_cell(&Principal)` that follows `zadm:642-654` (Client = `Mono`, no label; User = `User` with a player label) is used by 9h. Whether `registered_by`/`pushed_by` switch to it is G7.
- **K2, `query` is not on `LoreAdmin`:** add `query: Arc<dyn AuthzQuery>` to `LoreAdmin::new` (`adm:147-157`) and pass a clone from `ll:226` before `Service::new` consumes it (`ll:259`, `ll:272`).

## 6. Hand checks and declared deviations

**Unit tests** (local PG plus the `FakeAuthz` double, `modules/lore/src/tests.rs:615-760`):
- Rows are the union of global holders and the repository's grant holders, in principal order.
- Global "—" for a grant-only holder.
- Override accent badge versus "inherit".
- Effective is the union in catalog order without `create-repo`.
- "no access" when the union is empty.
- A Client row draws `Mono` without a label.
- Keyset paging and the exact total.
- Unknown or ungranted repository gives NotFound.
- An authz Unavailable passes through.
- The Edit overrides decl carries the G2 link and `min_role` Viewer.
- **Hypothesis:** `FakeAuthz` implements `holders`/`holders_of_kind` meaningfully. Only its `AuthzQuery` impl location (`tests.rs:725`) was seen, so it may need extending.

**Live look later:**

| Id | Check |
|---|---|
| H1 | tab order Branches, Locks, Access |
| H2 | a grant-only holder shows "—" for Global role |
| H3 | foot noun when Client rows are present ("users" vs "holders") |
| H4 | the Edit overrides button lands on the authz entity (and tab) in monolith and split |
| H5 | player cells show `Name#1234` in both topologies |
| H6 | the split read stays under the deadline with a realistic holder count |

**Declared deviations:**

| Id | Deviation | Reason |
|---|---|---|
| D-a | no "none" override and no replace semantics; effective = global ∪ override | authz grants are additive (`svc:359-361`, `zlib:65-80`) |
| D-b | pager present (mockup `pager:false`) | the holder set is unbounded (G4) |
| D-c | Edit overrides goes to the authz entity, not a lore Permissions page | plan `:243`; no lore page exists |
| D-d | real roles and catalog replace the mockup's Viewer/Developer/Lead/Admin and `data:63-76` actions | D4 vocabulary rule |
| D-e | empty state is the portal default | standing rule |

## 7. Decisions for the owner (each with a proposed default)

- **G1 Override semantics.** The mockup's override replaces the global role and has "none". In authz it is an additive grant.
  - **Default:** draw the real union and keep the meta "global role + override = effective" (true under union).
  - Omit the "none" state as D-a. Do not add negative grants: that would be an authz contract change, not 9h.
- **G2 Edit overrides target.** A `Then::Link` is static (`routes:225,956`), so it cannot carry this repository's id.
  - **Default:** `Link::EntityTab{entity: authzkind:lore, tab:"grants", params:{}}`. That is the authz analogue of `#overrides`, and the plan's entity link, opened on its grants tab.
  - Alternative A: plain `Link::Entity(authzkind:lore)` exactly as the plan says; it opens the first tab, Roles.
  - Alternative B: additionally give each row's Override cell a `Cell.link` to `EntityTab{authzkind:lore, "grants", {resource: hex, player: id}}`. The mockup has no such links, so it would be a declared addition.
- **G3 Which principals are rows.** The mockup lists global-role holders only.
  - **Default:** the union of global holders and this repository's grant holders, so that a creator-only holder is visible. Global is "—" for those (H2).
- **G4 Paging.** The mockup has no pager, but the set grows with every global holder.
  - **Default:** 25 per page, keyset `(principal_kind, principal_id)`, exact total (D-b).
  - Both authz lists are still fully paged per read, because the merge needs them. Their cost is bounded by principals × roles (`zst:841-868`), not by resources.
- **G5 Effective-actions cost and deadline.** There is no wire query for role definitions, so effective needs one `actions` call per row. In the split that is two hops each, under the 2000 ms panel default (`cp:199-200`).
  - **Default:** concurrent `actions` for the ≤ 25 page rows, with `deadline_ms` raised on `repo.access` to 5000.
  - Alternative: keep 2000 and accept an error panel under load.
  - Adding a wire method (role definitions, or global holders only) is an `api/authz` addition and a separate owner decision. It is not proposed for 9h.
- **G6 Client holder cell.**
  - **Default:** the authz precedent: `CellKind::Mono` raw client id, no label, no link (`zadm:642-654`). Do not label it as a player.
  - Alternative: a Client cell with a `more` muted "client" `Label` to tell it apart. That would be a declared addition.
- **G7 Reuse of the holder cell elsewhere in lore.** `registered_by` and `pushed_by` use `principal()` (`adm:514-546`), which labels clients as players.
  - **Default:** leave those as they are in 9h. They are only touched if the owner wants consistency.
- **G8 Edit overrides role.**
  - **Default:** `min_role: Viewer`, because it only navigates. The authz writes behind it already require Operator (`modules/authz` domain rule).

## 8. Files

- **Part a:**
  - `adm`: `TAB_ACCESS`, `REPO_ACCESS` and the action id constants; a `repository_contributions` entry; the PanelTool decl; the provider read; `access_body`; `holder_cell`; `LoreAdmin` field and constructor.
  - `ll:259,272`: pass a clone of `query`.
  - `svc:363-371`: make `permissions` `pub(crate)` for reuse.
  - `modules/lore/src/tests.rs` `FakeAuthz`: `holders`/`holders_of_kind` answers, if they are missing.
  - The unit tests in section 6.
- **Part b:** templates or goldens only if a carrier draws wrong. The Label with Accent tone and the `Ref` chips with `more` are the likely spots.
- **No change to:** `core/controlplane`, `api/authz`, `modules/authz`, public-api baselines, `tools/admindiff`.

**Not checked:**
- The exact stored text of `principal_kind`, which decides whether users or clients sort first.
- Whether `FakeAuthz` already answers `holders`/`holders_of_kind`.
- How the portal draws a provider NotFound (`UNKNOWN_KIND`) on an entity tab.
- Whether any module declares a `client` entity kind or label (only accounts' admin was searched; lower bound).
- The mockup's `UI.badge` third argument: its definition was not found in `assets/*.js`, so the `Label` mapping rests on the skill §2 table.
- Whether `Ref` with `more` renders as space-separated chips.
- The live latency of the split two-hop read.

## 8. Owner decisions (2026-12-01)

- G1: default. Effective is global ∪ override. No "none" state (D-a). No negative grants.
- G2: **Alternative B.**
  - The tool "Edit overrides" is `Then::Link(Link::EntityTab{authzkind:lore, tab:"grants", params:{}})`.
  - Every row's Override cell also carries `Cell.link` to `Link::EntityTab{authzkind:lore, tab:"grants", params:{resource: <repo hex>, player: <player id>}}`.
  - A Client row has no `player` param, so its link carries only `resource`. It is the same for every Override state (badge or "inherit").
  - This is a declared addition; the mockup has no row links.
- G3: default. Rows are the union of global holders and this repository's grant holders. Global role is "—" for a grant-only holder.
- G4: default. 25 per page, keyset on `(principal_kind, principal_id)`, exact total, pager (D-b).
- G5: default. Concurrent `actions` calls for the page rows, with `deadline_ms` 5000 on `repo.access`.
- G6: default. A Client cell is `Mono` with the raw id, no label and no link.
- G7: default. `registered_by` and `pushed_by` stay as they are.
- G8: default. `min_role` is Viewer.
