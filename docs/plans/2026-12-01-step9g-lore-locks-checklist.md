# Step 9g (Locks page and the repo Locks tab with force unlock): checklist

I extracted this read-only, following `.agents/skills/mockup-implementation/SKILL.md`, at HEAD `44060758`.

**Mockup** (all in `UILayout/redesign/assets/pages-lore.js`):
- `P.loreLocks` at `pl:193-206` and `locksTable` at `pl:178-192`.
- The repository Locks tab at `pl:85`, `pl:125-126`.
- The lock row menu `UI.defineMenu("lock")` at `pl:25-34`.
- The modal `P.forceUnlock` at `pl:42-53`.
- The repository menu entry "View locks" at `pl:18`.
- Mock data: `UILayout/redesign/assets/data.js:39-50`.

**Scope:** Step 9g of `docs/plans/2026-12-01-1545-lore-admin-pages-plan.md:235-239`, plus the known issues carried in from 9e and 9f.

**Owner rulings** (2026-12-01):
- No admindiff: no accept file, no `PAGE_MAP`, no `pages.rs`, no crawl. Never run admincheck.
- What the plan calls an accept entry is a declared deviation in section 6. That covers Export, "Ask owner to release", and the FacetBar replaced by a `FilterKind::Select` stale filter.
- Player and user cells show the handle `Name#1234`.
- The `core/controlplane` vocabulary is frozen.

**Abbreviations:**

| Short | File |
|---|---|
| `pl` | `UILayout/redesign/assets/pages-lore.js` |
| `adm` | `modules/lore/src/admin.rs` |
| `ar` | `modules/lore/src/admin_reads.rs` |
| `cl` | `modules/lore/src/client.rs` |
| `ll` | `modules/lore/src/lib.rs` |
| `rec` | `modules/lore/src/reconcile.rs` |
| `lev` | `api/lore/events/src/lib.rs` |
| `cp` | `core/controlplane/src/lib.rs` |
| `act` | `core/admin/src/engine/actions.rs` |
| `tbl` | `core/admin/src/render/table.rs` |
| `prim` | `core/admin/src/templates/primitives.html.tmpl` |
| `modal` | `core/admin/src/templates/modal.html.tmpl` |
| `ta` | `modules/lore/src/tests/admin.rs` |

## 0. Facts

**The lock row** (`ll:98-106`):
- `lore.locks(repository, branch bytea16, hash, path, owner, locked_at timestamptz NULL)`, primary key `(repository, branch, hash)`.
- `path` is Lore's `Resource.description` (`rec:31`).
- A Lore lock has no comment field: `Lock{resource, owner, locked_at}` (`vendor/lore-wire/src/urc.lock.rs:28-39`). So the mockup's "Description" column (`data.js:40-49` `desc`) has no source. See G1.

**The owner:**
- `owner` is Lore's `Lock.owner`, the user id from the request's auth. That is the same identity as `pushed_by` in 9f, so a player is a Swarog player UUID.
- The handle seam is the one from 9f: `Cell.label: EntityRef{kind:"player"}` (`cp:1197-1200`).
- A cell holds a `link` or a `label`, never both (`cp:1197-1199`). So a handle cell cannot also be the "Locks by owner" link.

**Which locks exist:** only granted repositories are reconciled (`rec:76-79` locks "its granted row"), and `ON DELETE CASCADE` removes the locks of an unregistered repository (`ll:99`).
- Today no pending or unregistered repository holds a `lore.locks` row.
- `lore.events` has no foreign key (`ll:110-118`, plan invariant 4) and keeps rows for 90 days. So an unregistered repository's pushes stay in that table.

**Stale rule:** `ar:9-10` `STALE = interval '14 days'`, used as `locked_at < now() - STALE`. A `NULL` `locked_at` compares as null and is never stale. Keep it, and reuse the constant on every 9g read.

**Tiles today** (`ar:31-55`):
- `locks` and `stale` count every `lore.locks` row with no granted join (`ar:37-38`).
- `pushes` and `spark` count `lore.events` for the topic with no granted join (`ar:39-46`).
- `tiles_body` puts them on "Open locks" and "Pushes (24 h)" (`adm:817-840`).

**The unlock client** (`cl:141-157`):
- Signature: `unlock(repo, branch: &[u8], hash: &[u8], path: &str)`. It sends one `Resource{branch, hash, description: path}`, partitioned by repository.
- It carries `expect(dead_code)` at `cl:144`. The first caller removes it.
- loreserver skips the owner check for a caller holding `owner` or `admin` (doc at `cl:141-143`, plan `:49-50`). So the unlock needs the holder's branch, hash and path, but not the holder's identity.
- `UnlockRequest` takes repeated resources (`urc.lock.rs:148-151`). `UnlockResponse.resources` lists what was unlocked (`urc.lock.rs:163-168`), and that per-resource answer is not read today (`cl:154`).
- Each call has `READ_DEADLINE` (`cl:97-99`).
- Errors keep the gRPC code as `Answered` (`cl:61-77`).

**Already-released behaviour:** that loreserver answers `NOT_FOUND` for a lock no longer held is a **hypothesis** from the task. The loreserver source (`lore-server/src/grpc/lock_service.rs`, cited at plan `:50`) is not in this repo, and the fake answers Ok to everything (`modules/lore/src/tests/fake_lore.rs:307-311`). See H8.

**Who released a lock:**
- The release event names the holder. `LockChanged{repository, branch, path, hash, owner, locked}` has no "by" field (`lev:67-74`), and the event row's actor is `lock.owner` (`rec:262-271`).
- The bridge only diffs state, so it cannot know who released.
- The operator is recorded by the portal: `admin.action{actor: operator login, action: "lore.<action>", target: entity "kind:id", detail: outcome + reason}` (`act:580-622`). This happens once per invoke attempt, in both topologies (`core/admin/src/lib.rs:19-23`).
- The target is `InvokeCall.entity` only. `item` (the lock) does not reach the audit record.

**Bulk carrier:** none exists.
- `ActionDecl.multi` (`cp:717`) is read nowhere in `core/admin/src`.
- `DataTable.selectable` only draws inert checkboxes, checked by `Row.highlight` (`prim:238,244`).
- `admin.js` has no checkbox or bulk code (rg over `core/admin/src/admin.js`, a lower bound).
- What does exist: `ActionPoint::TableRow(contribution)`, drawn as buttons in a trailing cell (`prim:246`). It is bound to `Row.entity`, else the panel's entity, plus `Row.item` (`tbl:252-256`, `cp:1226-1235`).
- Also: `PanelTool`, `Then::Confirm(ConfirmSpec)`, and `prepare: true` with `PrepareCall{entity, item}` (`cp:513-524`, `cp:1091-1101`).
- Precedent for a `TableRow` action with `prepare: true`: `modules/groups/src/admin.rs:350-368`.

**Confirm modal:** `ConfirmSpec{title, body: String, tone, impact: Vec<(String, Cell)>, reason, reason_hint, type_to_confirm, confirm_label}` (`cp:1091-1101`).
- The body is drawn as escaped text (`modal:17`).
- The impact rows are cells (`modal:18`).
- There is no footnote field.

**Outcomes:** `InvokeOutcome::{Ok, FieldErrors, Conflict, NoOp{message}}` (`cp:533-541`). `NoOp` is "valid but nothing to do".

**Deadline:** `INVOKE_DEADLINE` = 10 s (`cp:217`), applied to both prepare and invoke (`act:192,540`).

**Row click:** a `Row.entity` of a kind that has a header (the repository does) makes the whole row a link to that entity's page (`tbl:237`).

**Existing ids:**
- `LOCKS = "locks"`. The page is declared with contribution `"locks.list"` and subtitle "File locks held on every repository." (`adm:42,50`). It renders the placeholder Empty (`adm:963-967`).
- The mockup's subtitle is "Every exclusive file lock across all repositories." (`pl:203`).
- An existing test already invokes action id `"lock.force-unlock"` and expects Unavailable without a bridge (`ta:149-153`).

**Role precedent:** both writes are `Role::Operator` (`adm:647,664`). A PermissionDenied on protect names the service client's global lore `admin` role (`adm:329-345`, D7).

**Split:** admin-svc has `peer_face("lore")` (`cmd/admin-svc/src/lib.rs:40`) and `peer_face("accounts")` (`:29`).
- panel, prepare and invoke reach lore-svc over `cp.*`.
- `LoreClient` lives in the process that hosts lore, so `LORE_GRPC_URL` must be set there.
- lore imports nothing new.

**Page params precedent:** the Repositories page declares `params: [PARAM_LOCKS]` and a `FilterKind::Select` with the same key (`adm:684-694,922`).

## 1. Elements

**Locks page (`P.loreLocks`)**

| Element | Mockup | Carrier | Status |
|---|---|---|---|
| Crumbs Lore › Locks | `pl:194` | portal page crumbs | hand-check H1 |
| Title "Locks" | `pl:203` | `PageDecl.title` | ok |
| Subtitle | `pl:203` | `PageDecl.subtitle` = "Every exclusive file lock across all repositories." | fix (HEAD text differs, `adm:50`) |
| Export button | `pl:203` | — | deviation D-a |
| FacetBar (per-repository counts) | `pl:202-204` | — | deviation D-b |
| Table panel | `pl:205` | `Point::Page(LOCKS)`, contribution `locks.list`, title "" (no head, as in `pl:205`) | ok |

**Locks table (`locksTable`, page and tab)**

| Element | Mockup | Carrier | Status |
|---|---|---|---|
| File: basename, with the directory dimmed under it | `pl:183` | `CellKind::Mono` basename, `more` = one `MonoMuted` cell holding the directory | ok; stacking vs one line → H2. The `title` attribute with the full path has no carrier → H3 |
| Repository (page only) | `pl:184` | `CellKind::Text` name, `link: Link::Entity(repository)` | ok |
| Owner | `pl:184` | `CellKind::User`, `value = owner`, `label: EntityRef{kind:"player", id: owner}` | ok (a client id draws raw) |
| Branch tag | `pl:184` | `CellKind::Label`, name from `lore.branch_heads` joined on `(repository, branch)`; "—" when there is no head row | ok |
| Held (sorted desc) | `pl:185` | `CellKind::Dim` with `ago(locked_at)` from SQL; when stale, `CellKind::Badge` with `tone: Warn`; "—" for a null `locked_at`. Column `sorted: Desc` | ok; the `title=since` attribute → H3 |
| Description (wrap) | `pl:186` | — | G1 |
| Row menu ⋯ | `pl:191`, `pl:25-34` | `TableRow("locks.list")` buttons in a trailing cell (`prim:246`) | template choice → D-c |
| Menu "Force unlock…" | `pl:28` | action `lock.force-unlock` (section 3) | ok |
| Menu "Open repository" | `pl:29` | the Repository cell link (page). On the tab you are already on the repository | D-d |
| Menu "Locks by <owner>" | `pl:30` | — (a cell cannot hold both label and link, `cp:1197-1199`) | D-e |
| Menu "Ask owner to release" | `pl:31-33` | — | D-f (owner ruling) |
| Filter Repository (page) | `pl:189` | `FilterDef{key:"repo", kind: Select(names of granted repositories)}`; `PageDecl.params` += `repo` | ok (a duplicated name narrows to both) |
| Filters Owner, Branch | `pl:189` | — | G2 |
| Stale chip "Older than 14 d" | `pl:189` | `FilterDef{key:"stale", label:"Held", kind: Select(["older than 14 d"])}`; `PageDecl.params` += `stale` | declared deviation D-g (owner ruling) |
| Search "Path contains…" | `pl:190` | `search_placeholder`; `path ILIKE` (no index; the comment says so) | ok |
| Checkbox column (`selectable`) | `pl:189` | `DataTable.selectable` draws inert boxes | G3 |
| Bulk bar "N selected, Force unlock N, Notify owners" | `pl:190` | — | G3; "Notify owners" → D-f |
| Foot "N of M locks", pager | `pl:191` | `item_noun = Noun::new("lock","locks")`, exact `total`, page size 25 | ok |
| Foot note "Locks live in loreserver memory and are lost on restart" | `pl:191` | `PanelBody.foot` (`cp:1540`) | G4 |
| Row order | `pl:198` | `locked_at ASC NULLS LAST, repository, branch, hash`; keyset cursor on those columns | ok; no index on `locked_at` (`ar:29`), the comment says so |

**Repository Locks tab**

| Element | Mockup | Carrier | Status |
|---|---|---|---|
| Tab "Locks" with count | `pl:85` | `Point::EntityTab{kind:"repository", tab:"locks", tab_label:"Locks", columns:1, params:[]}` plus `EntityTabCount` = `count(*)` of the repository's locks | ok; tab order after Branches → H4 |
| Table | `pl:126` | contribution `repo.locks`, the same body without the Repository column and with the filter set `hideRepo` (`pl:189`) | ok |
| Total "of r.locks" | `pl:126` | exact count of the repository's locks | ok |

**Repositories page links (carried from 9e and 9f)**

| Element | Mockup | Carrier | Status |
|---|---|---|---|
| "Open locks" tile link | `pl:62` | already `Link::Page(locks)` (`adm:819,836`) | ok; count fix in section 5 |
| Repository menu "View locks" | `pl:18` | HEAD declares no `RowAction("repository")` (`adm:638-672`). Proposal: a `Cell.link` on the Locks number cell of the repositories table = `Link::EntityTab{repo, tab:"locks"}` | G5 |

## 2. States

- **Empty:** `Primitive::Empty`, the portal default. The mockup's "No open locks / Nobody holds a lock here." (`pl:188`) is not hand-made, per the standing rule. Deviation D-h.
- **Narrowed to zero** (search or a select): the toolbar stays. The golden case is `table_empty_search` (H5).
- **No `LORE_GRPC_URL`:** the tables draw, because they read lore's tables. prepare and invoke for force unlock answer Unavailable `NO_LORESERVER` (`adm:113,140-145`, `ta:149-153`).
- **Viewer:** Force unlock is drawn disabled (`min_role: Operator`).
- **Unknown or not-granted repository on the tab:** NotFound, as `detail` does (`adm:233-240`).
- **Stale panel:** no `cache_ttl_s`.
- **After an Ok:** the row stays until the bridge reconciles (plan invariant 3). The message says so.

## 3. Actions (`writes: true` is already set)

| id | Point | Label / icon | Emphasis | danger | min_role | then |
|---|---|---|---|---|---|---|
| `lock.force-unlock` | `TableRow("locks.list")` and `TableRow("repo.locks")` (two decls, or one per contribution) | "Force unlock…" / `unlock` | Ghost | true | Operator | `Then::Confirm`, `prepare: true` |
| bulk | see G3 | — | — | — | — | — |

**Rows:**
- `Row.item` = `"<repo hex>.<branch hex>.<hash hex>"`, all three keys in full.
- `Row.entity` is `None` (otherwise the row turns into a repository link, `tbl:237`). On the tab the binding falls back to the panel's entity.

**`prepare`:** parse the item, then read the row by its key from `lore.locks`, joined to granted `lore.repositories` and `lore.branch_heads`.

The `ConfirmSpec` it returns:
- `title`: "Force unlock this file?"
- `body`: `"<repo name>: <path>"`, followed by the sentence "The owner's local edits are kept but may conflict on push." The mockup's code style and separate foot note have no carrier → D-i.
- `tone`: Danger.
- `impact`:
  - Owner: a User cell with the player label.
  - Branch: a Label cell.
  - Held for: `ago` from SQL; when stale, plus `more` = a Badge "stale" with `tone: Warn`.
- The mockup's "Owner is notified: yes" row is omitted: nothing notifies the owner → D-f.
- `reason`: Optional, with `reason_hint` "e.g. owner offboarded, blocking release". `admin.action` records the reason (`act:595-605`).
- `confirm_label`: "Force unlock".

If no row exists for the item, `prepare` returns `Error::not_found("This lock was already released.")`.

**`invoke`:**
1. Parse the item. An item of another form gives Invalid.
2. On the tab, the item's repository must equal the entity's repository, else Invalid.
3. Read the row. If it is missing, return `NoOp{"<path> was already released."}`.
4. Call `unlock(repo, branch, hash, path)`, with `path` from `lore.locks` (the resource exactly as Query answered it, `cl:143`).
5. Map the answer:

| Answer | Outcome |
|---|---|
| Ok | `Ok{"Unlock sent for <path>; the table updates when the bridge next reconciles."}` |
| `Answered(NotFound)` | `NoOp{"<path> was already released."}`, never Unavailable (H8) |
| `Answered(PermissionDenied)` | Unavailable naming the service client's global lore `admin` role (as `adm:333-339`) |
| A setup error | Unavailable `SetupError` text |
| `InvalidArgument` | Invalid |
| Anything else | Unavailable |

This removes `expect(dead_code)` at `cl:144`.

**Role:** Operator, following the precedent at `adm:647,664`. Admin is an alternative only if the owner wants it (G6).

## 4. Contributions

| Contribution | Point |
|---|---|
| `locks.list` | `Page(locks)`, order 10, title "" |
| `repo.locks` | `EntityTab{repository, tab:"locks"}`, order 10, title "" |
| `repo.locks.count` | `EntityTabCount{repository, "locks"}` |

Page `locks` gets `params: ["repo", "stale"]`. The two filter keys equal the param names.

## 5. Carried-in known issues: proposals

**K1, tiles count non-granted repositories** (`ar:37-46`):
- "Open locks" and "stale": `FROM lore.locks l JOIN lore.repositories r ON r.id = l.repository AND r.granted`.
- "Pushes (24 h)" and the spark: add `AND EXISTS (SELECT 1 FROM lore.repositories r WHERE r.id = e.repository AND r.granted)`. `events_repository_at_idx` exists (`ll:120`).
- Today only the pushes figure is actually wrong: an unregistered repository's events outlive it for 90 days. The lock figures only make an invariant explicit (`rec:76`).
- Unit test: a pending repository and an unregistered repository's leftover events are not counted.

**K2, the release event names the holder:**
- Proposal: keep `lore.lock_changed` as it is.
  - The bridge cannot learn who released a lock (`rec:262-271`).
  - Adding a `by` field would only ever hold the holder, or need the provider to write lore state, which invariant 3 forbids.
- Who forced the unlock is the portal's `admin.action`: `actor` = operator, `action` = `lore.lock.force-unlock`, plus the reason (`act:580-605`).
- Its `target` is `InvokeCall.entity`:
  - On the tab, that is `repository:<hex>`.
  - On the Locks page, `Row.entity` is `None`, so the target is empty and the path is in neither field. That is G7.
- The 9i "Force unlocks" count (`pl:262`) has no source until G7 is decided. Note it for 9i.

**K3, already released:** the provider answers `NoOp` "already released" in both cases:
- the lock is missing from `lore.locks` before the call;
- `Answered` comes back with `Code::NotFound`.

Both are proven against `fake_lore`. Extend `fake_lore.rs:307` so it can answer `NOT_FOUND`.

**K4, stale:** keep `ar:9-10` as is. A null `locked_at` is never stale and draws "—". The stale filter and the stale badge both use `STALE`.

**K5, bulk:** see G3. Facts it rests on:
- One `Unlock` per lock, using the single-resource `cl:145`. A whole-request answer would hide which lock failed; the per-resource response (`urc.lock.rs:163-168`) is unread and its semantics are unverified.
- Each call has `READ_DEADLINE`, and the whole invoke must finish within 10 s (`cp:217`). So a bulk run caps how many locks it sends per invoke.
- The holder is not needed: an admin caller skips the owner check (`cl:141-143`). Branch, hash and path are needed, and the provider reads them from `lore.locks`.

## 6. Hand checks and declared deviations

**Unit tests** (local PG plus `fake_lore`):
- The table rows, owner label, branch name, held time and stale badge.
- A null `locked_at`: "—", not stale.
- Order and keyset.
- The repo and stale selects, and path search.
- Tab scoping.
- Tab count.
- `prepare` spec; `prepare` on a missing lock gives NotFound.
- `invoke` sends one `Resource{branch, hash, description: path}` with the repository partition.
- Missing row gives NoOp; `NOT_FOUND` gives NoOp; PermissionDenied names the role.
- Item/entity mismatch gives Invalid.
- Unavailable without a URL (already pinned at `ta:149-153`).
- K1 tiles.

**Live look later:**

| Id | Check |
|---|---|
| H1 | crumbs |
| H2 | the File cell's two-line layout |
| H3 | no `title` tooltips on File and Held |
| H4 | tab order Branches, Locks |
| H5 | a toolbar narrowed to zero keeps its filters |
| H6 | a split force unlock through admin-svc (9l covers it in the splitproof) |
| H7 | the owner handle renders `Name#1234` in monolith and split |
| H8 | a real loreserver's answer to unlocking a lock already released (the `NOT_FOUND` hypothesis) |

**Declared deviations:**

| Id | Deviation | Reason |
|---|---|---|
| D-a | Export omitted | owner ruling (plan `:113`) |
| D-b | FacetBar omitted; the repository select and the stale select carry it | owner ruling |
| D-c | row actions are trailing buttons, not a ⋯ menu | no lock entity kind; `TableRow` draws buttons |
| D-d | "Open repository" is the Repository cell link | template choice |
| D-e | "Locks by owner" omitted | a cell cannot hold both label and link |
| D-f | "Ask owner to release", "Notify owners", and the modal's "Owner is notified" omitted | owner ruling; nothing notifies |
| D-g | stale chip becomes `FilterKind::Select` | owner ruling |
| D-h | empty state is the portal default | standing rule |
| D-i | modal body is plain text, and the foot note is part of the body | `ConfirmSpec` has no code style and no footnote |
| G1–G7 | per the owner's decision | — |

## 7. Decisions for the owner (each has a proposed default)

- **G1 Description column:** Lore locks have no comment; the description is the path.
  - Default: omit the column (deviation).
- **G2 Owner and Branch filters:** select options would be raw principal ids, because labels do not resolve in options, and branch names repeat across repositories.
  - Default: omit both (deviation). Search by path, plus the repository select, stays.
- **G3 Bulk force unlock:** no selection carrier exists (`multi` is unread, the checkboxes are inert).
  - Default: a `PanelTool` "Force unlock stale…" on both tables: `danger`, `Then::Confirm`, `prepare: true`, reason Required.
  - `prepare` lists the stale locks in scope (the tab's repository, or all granted repositories) as impact rows "repo · file · age".
  - `invoke` re-reads the stale locks at invoke time and sends one Unlock each, at most 20 per invoke within the 10 s bound.
  - It answers `Ok{"Sent N of M; K already released; F failed: <paths…>; R left, run again"}`, or `NoOp` when nothing is stale. If every send fails, it answers Unavailable with the first error.
  - Per-row outcomes cannot be drawn and appear only in the message. The selection checkboxes are omitted (`selectable: false`).
- **G4 Foot note "Locks live in loreserver memory and are lost on restart":** this is unverified for the deployed lock store, which 9j calls a known limit.
  - Default: omit it until 9j decides the store row.
- **G5 "View locks" from Repositories:** HEAD has no repository row menu.
  - Default: link the Locks count cell to `Link::EntityTab{repo, "locks"}`. Make no row menu in 9g.
- **G6 Role for force unlock:**
  - Default: Operator, the same as protect and create.
- **G7 Audit target on the Locks page:** `admin.action` does not record the lock, and the page has no entity.
  - Default: leave it. On the tab the repository is the target, and the operator's reason carries the why.
  - Alternative: set `Row.entity = repository` on the page, which makes the rows clickable links to the repository.

## 8. Files

- **Part a:**
  - `adm`: contributions, filters, the action with its `prepare`/`invoke`, the subtitle fix, and the G5 link.
  - `ar`: locks list and count, tab count, lock-by-key read, and the K1 tile SQL.
  - `cl:144`: remove `expect(dead_code)`.
  - `fake_lore.rs`: a `NOT_FOUND` mode.
  - Tests.
  - `docs/todo/admin-second-pass.md` items for the deviations, if the owner wants them recorded.
- **Part b:** templates or goldens only if a carrier draws wrong.
- **No change to:** `core/controlplane`, `api/lore/events` (K2), public-api baselines, `tools/admindiff`.

**Not checked:**
- loreserver's real Unlock behaviour (its source is not in the repo).
- How the portal orders entity tabs.
- Whether a `MonoMuted` `more` cell stacks vertically.
- Whether `PanelTool` actions render on a `DataTable` panel's tools when `selectable` is false (only the doc at `cp:756-758` was read).

## 8. Owner decisions (2026-12-01)

All proposed defaults accepted: G1 omit Description; G2 omit Owner/Branch filters; G3 PanelTool "Force unlock stale…" (prepare lists stale locks in scope, reason Required, at most 20 per invoke, summary message, selectable false); G4 omit the foot note until 9j; G5 the Locks count cell links to the repository Locks tab, no row menu; G6 Operator; G7 leave the audit target as it is. K2: lore.lock_changed unchanged, the operator is in admin.action. K3: NoOp "already released" for a missing row and for NOT_FOUND (H8 checked live).

Owner, after the 9g review (2026-12-01): S1, the bulk unlock sends only the locks the confirmed modal listed (overrides G3's "invoke re-reads"); S2, the Locks page modal says the bulk unlock covers all repositories (the tool ignores the page filters).

Owner, after S1 found no prepare-to-invoke carrier (2026-12-01): the rule-based "Force unlock stale" tool (G3) is removed; S1 and S2 are moot. 9g keeps the single row Force unlock. Bulk unlock by row selection, as in the mockup, is its own step (plan Step 9k2).
