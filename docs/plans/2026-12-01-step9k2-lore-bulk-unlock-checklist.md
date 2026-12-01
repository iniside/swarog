# Step 9k2 (row selection and bulk Force unlock): checklist

I extracted this read-only, following `.agents/skills/mockup-implementation/SKILL.md` §1, at HEAD `edf86f92`.

**Mockup:**
- `locksTable` at `pl:178-192`: `selectable: true` at `pl:189`, the bulk bar at `pl:190`, row `sel` at `pl:183`.
- `P.loreLocks` at `pl:193-206`.
- The repository Locks tab at `pl:126` (`hideRepo`, `point: "entity.repository.tab"`).
- The bulk modal `P.forceUnlock(null, true)` at `pl:42-53`.
- The shared table primitive at `bundle.js:154-164`: `th.cb`/`td.cb` checkboxes, `div.bulkbar` placed between the filter toolbar and `div.tbl-wrap`.
- Styles: `bundle.css:186` (`tr.sel td`) and `bundle.css:193` (`.bulkbar`).
- Catalog: `catalog.js:23` (`selectable: bool`), `catalog.js:28` ("Bulk action on selection (same ActionDef, `multi: true`)"), `catalog.js:207,214` (`multi?: bool`, point `bulk`). `DataTable/README.md:12-14`: `bulk` is "HTML of the bulk bar shown when rows are selected".

**Scope:** plan `docs/plans/2026-12-01-1545-lore-admin-pages-plan.md:265-271`. It replaces the rule-based "Force unlock stale" that 9g removed (9g checklist §8, owner notes S1/S2).

**Owner rulings in force:**
- No admindiff: no accept file, no `PAGE_MAP`, no crawl. Never run admincheck.
- Never write `docs/todo`.
- Player cells show `Name#1234`.
- The `core/controlplane` vocabulary is frozen unless the plan declares the field.

**Abbreviations:**

| Short | File |
|---|---|
| `pl` | `UILayout/redesign/assets/pages-lore.js` |
| `bundle.js` / `bundle.css` | `UILayout/design-system/components/bundle.{js,css}` |
| `cp` | `core/controlplane/src/lib.rs` |
| `rt` | `core/admin/src/routes.rs` |
| `act` | `core/admin/src/engine/actions.rs` |
| `fm` | `core/admin/src/engine/forms.rs` |
| `tbl` | `core/admin/src/render/table.rs` |
| `prim` | `core/admin/src/templates/primitives.html.tmpl` |
| `modal` | `core/admin/src/templates/modal.html.tmpl` |
| `js` | `core/admin/src/admin.js` |
| `alib` | `core/admin/src/lib.rs` |
| `adm` | `modules/lore/src/admin.rs` |
| `cl` | `modules/lore/src/client.rs` |
| `ta` | `modules/lore/src/tests/admin.rs` |

## 0. Facts

### What the mockup draws
- **Checkboxes:** `selectable: true` adds a header `th.cb > input[type=checkbox]` and a `td.cb` checkbox per row, `checked` when `r.sel` (`bundle.js:157,161`). A selected row gets `tr.sel` (`bundle.js:161`, `bundle.css:186`).
- **Bulk bar:** `div.bulkbar` holding the `o.bulk` HTML, placed after the filters and before `div.tbl-wrap` (`bundle.js:156,164`). It is drawn only when `o.bulk` is non-empty.
- **Lore's bar (`pl:190`):** the text `"<N> selected"`, a `btn sm danger` button with icon `unlock` and label `"Force unlock <N>"`, and a `btn sm ghost` "Notify owners".
- **The mock has no real selection logic.** Rows are pre-selected when the stale chip is on (`sel: sel && l.stale`, `pl:183`), and N is `stale.length`. Nothing models a click, select-all, or what happens on paging or filtering. With the stale chip on, the pager reads "1 / 1" (`pl:191`).
- **Tab vs page:** the tab passes no `selectStale` (`pl:126`), so the tab never draws a bulk bar in the mock. Its checkboxes are drawn but never checked.
- **Bulk modal (`pl:42-53`, `many = true`):**
  - title: "Force unlock N stale locks?"
  - body: mock prose ("Both locks are held by sam.o, whose account is suspended.")
  - impact: one row per lock, `[repo, "<file name> · <age>"]`
  - foot note: "The owner's local edits are kept but may conflict on push."
  - reason hint: "e.g. owner offboarded, blocking release"
  - confirm label: "Force unlock N"
  - done text: "N locks released"

### Carriers in `cp` today
- `ActionDecl.multi: bool` (`cp:717`) has no doc comment. Nothing in `core/admin` reads it: every hit is a `multi: false` literal in tests or `events_provider.rs:227`.
- `DataTable.selectable: bool` (`cp:1271`) is drawn as inert checkboxes (`tbl:73,277`, `prim:238,244`). The row checkbox carries no value or name. It is `checked` only from `Row.highlight`.
- `Row.item: Option<String>` (`cp:1231`) is "the element the row's `TableRow` actions act on". `tbl:256` binds each row action to `r.item`.
- **The invoke carries exactly one item:**
  - `InvokeCall.item: Option<String>` (`cp:503-504`) and `PrepareCall.item: Option<String>` (`cp:524`) are both single values.
  - `MAX_ITEM_BYTES = 512` (`cp:209`), enforced by `act:166-167`.
  - **No field carries many items.** See G1.
- **Confirm types:** `ConfirmSpec { title, body, tone, impact: Vec<(String, Cell)>, reason, reason_hint, type_to_confirm, confirm_label }` (`cp:1091-1101`) and `ReasonReq {Required, Optional, None}` (`cp:1116`). There is no foot-note field (9g D-i precedent).
- **Outcomes:** `InvokeOutcome` is Ok, NoOp, Conflict or FieldErrors, or `Err(opsapi::Error)` (`act:545-570`). Nothing reports a per-item result.
- **Deadline:** `INVOKE_DEADLINE = 10 s` (`cp:217`) bounds both prepare and invoke (`act:192,540`). On a timeout the portal answers 504, "outcome unknown" (`rt:1335`).

### How a row action runs today (monolith and split, same code)
1. A `TableRow` button `hx-get`s `/admin/_action/{module}/{action}?item=…&entity=…` (`prim:98-101`, `render/action.rs:73-82`).
2. `action_modal` (`rt:938-1036`) validates `item`, calls `PrepareCall{item}` when `decl.prepare` is set, and **mints an `admin.forms` row storing `item`** (`rt:1012-1027`, `fm:58,68-81`).
3. The modal posts only `_csrf`, `_form` and `_reason` (`modal:9-19`).
4. `submit_form` (`rt:1165-1218`) builds `InvokeCall{item: row.item}` **from the stored form row, never from the POST body**. This server-side binding is what keeps an invoke within what the operator confirmed, and the multi carrier must keep it.
5. One `admin.action` record per invoke (`act:580-592`):
   - `target` is the entity or `""`;
   - `detail` is `"ok"`, or `"noop: <msg>"`, plus `" — reason: …"`, cut to 1024 bytes (`act:576-617`).
   - **The item is never recorded, and an Ok's message is not recorded either** (`act:599`).
6. `admin.forms.item` is `text` with no length check (`alib:203-216`).

**Topologies:**
- **Monolith:** the local provider face.
- **Split:** admin-svc reaches lore over the `cp.*` face (`peer_face("lore")`, plan Step 9l). `InvokeCall`/`PrepareCall` are serde-framed under the internal `edge::MAX_FRAME = 16 MiB` (`core/edge/src/frame.rs:12`). A page of items is far below that.
- **Payload limits:** the only per-item limit is the portal's 512 bytes. The axum `Form` body limit (default 2 MB) and the GET query length are hypotheses I did not read.

### Lore today
- **Actions:**
  - `lock_actions(page) -> [ActionDecl; 1]` (`adm:1134-1160`) declares `lock.force-unlock` on `TableRow(locks.list)` and `repo.lock.force-unlock` on `TableRow(repo.locks)` (`adm:125-126`, chained at `adm:1012-1013`).
  - Each is `multi: false`, `danger`, Operator, Ghost, `Then::Confirm`, `prepare: true`.
  - The `(table, row)` destructure and the one-element array are leftovers of the removed stale tool.
- **Test tuple:** in `ta:162-171` both entries carry `ReasonReq::Optional` as a third element compared against `spec.reason`. It is the same constant for both, so the leftover is redundant (K1).
- **Tables:** both are `selectable: false` (`ta:1021,1284`; `adm:1885`). `PAGE_SIZE = 25` (`adm:189`). `Row.item = lock_item` = `"<repo hex>.<branch hex>.<hash hex>"` (`adm:1443-1445`). Its length depends on the hash size, so whether it fits in 512 bytes is a hypothesis.
- **Single handlers:**
  - `held()` (`adm:599-608`): parses the item; Invalid when it is of another repository than the entity; reads `lore.locks` of a granted repository.
  - `prepare_unlock` (`adm:610-614`): NotFound "already released" for a missing row.
  - `force_unlock` (`adm:617-636`) maps outcomes:
    - Ok → "Unlock sent for <path>; the table updates when the bridge next reconciles."
    - missing row or `NOT_FOUND` → NoOp "already released"
    - setup error, `PermissionDenied`, `InvalidArgument` or other → Err via `unlock_refusal` (`adm:639-657`)
  - `invoke`/`prepare` dispatch at `adm:2072-2090`.
- **`cl::unlock`** (`cl:144-157`):
  - sends `UnlockRequest { resources: vec![one] }`. The wire takes **many resources per call**, but only per repository (the repository travels in the request).
  - The per-call deadline is `READ_DEADLINE = 10 s` (`reconcile.rs:21`), **equal to `INVOKE_DEADLINE`**, so N sequential unlocks can outlive the portal's bound (G4).
  - How loreserver handles a multi-resource Unlock in which one lock is already gone is a hypothesis: its source is not in the repo.
- **Spec:** `unlock_spec`/`unlock_confirm` (`adm:1981-2009`): title "Force unlock this file?", reason Optional, confirm "Force unlock".

### Other modules that could use the carrier now (name only, change nothing)
- **accounts**, players `DataTable` with `selectable: true` (`modules/accounts/src/admin.rs:1012`). The mockup players table is selectable (`pages-core.js:139`) and draws no bulk bar. It has inert checkboxes today.
- **mail**, `WorkQueue` with `selectable: true` (`modules/mail/src/admin.rs:427`, mockup `pages-platform.js:62`). It is a `QueueRow` point, not a `TableRow`; the catalog speaks of "bulk versions of each" queue action (`catalog.js:136`). Out of 9k2 unless G7 extends it.
- **core.events** (`events_provider.rs:492`): `selectable: false`.

## 1. Elements

| Element | Mockup line | Carrier | Status |
|---|---|---|---|
| Header checkbox `th.cb` | `bundle.js:157` | `DataTable.selectable` (drawn, `prim:238`) | ok (drawn); select-all behaviour is a part `a` gap (G5) |
| Row checkbox `td.cb`, `checked` | `bundle.js:161`, `pl:183` | `prim:244`, today from `Row.highlight` | contract gap: needs the row's `item` as value (G1/G5) |
| `tr.sel` on a checked row | `bundle.js:161`, `bundle.css:186` | `prim:243` from `highlight` | part `a`: toggled client-side by `js` |
| `div.bulkbar` between toolbar and `tbl-wrap` | `bundle.js:156,164` | none | part `a`: new template block, shown when ≥1 checked and the panel has a `multi` action (G6) |
| "N selected" text | `pl:190` | none (client-side count) | part `a` |
| "Force unlock N" button, `btn sm danger`, icon `unlock` | `pl:190` | `ActionDecl{multi: true}` label and icon | part `a` draws; part `b` declares; the label count is client-side (G2) |
| "Notify owners" ghost button | `pl:190` | none | declared deviation (9g D-f: nothing notifies) |
| Bulk modal title "Force unlock N … locks?" | `pl:47` | `ConfirmSpec.title` via `prepare` | part `b`; "stale" dropped, since the selection is arbitrary (D-2) |
| Bulk modal body (owner prose) | `pl:48` | `ConfirmSpec.body` | mock prose; part `b` writes a plain-text body plus the 9g note (D-i) |
| Impact row per selected lock `[repo, "file · age"]` | `pl:49` | `ConfirmSpec.impact` (`Vec<(String, Cell)>`) | ok, if `prepare` receives all items (G1) |
| Foot note "local edits kept…" | `pl:50` | none | D-i (in the body, as 9g) |
| Reason input, hint | `pl:51` | `ReasonReq`, `reason_hint` | ok; Optional or Required (G8) |
| Confirm "Force unlock N" | `pl:51` | `ConfirmSpec.confirm_label` | ok |
| Done "N locks released" | `pl:51` | `InvokeOutcome::Ok.message` | ok, but worded "sent" (bridge lag, 9g); partial results in the message (G3) |
| Row Force unlock (single) | `pl:191` row menu | existing `TableRow` decl | unchanged |
| Stale chip pre-selects stale rows | `pl:183,189` | none | deviation: selection is by hand; the 9g `FilterKind::Select` stale filter narrows (D-1) |
| Tab bulk bar | `pl:126` (none in mock) | same carrier | owner choice G9 |
| Foot "N of M locks · filtered" | `pl:191` | existing foot | unchanged |

Shell frame: unchanged (no new page, no admindiff).

## 2. States

- **ok with no selection:** checkboxes drawn, bulk bar hidden.
- **ok with a selection:** bulk bar shown, count live.
- **empty:** `Primitive::Empty`. There are no checkboxes, so no bulk bar.
- **narrowed to zero:** the toolbar stays (`table_empty_search`). Any selection is gone with the swap (G5).
- **readonly** (`writes: false`, not lore's case) or **Viewer:** checkboxes drawn; the bulk button drawn disabled with the refusal hint, as `row_button` does (`prim:141`). Hypothesis: whether checkboxes should hide is G6.
- **No `LORE_GRPC_URL`:** prepare answers Unavailable `NO_LORESERVER` (`adm:2083-2085`) and the portal shows a toast.
- **Paging, filter, search:** the slot is swapped by htmx `outerHTML` (`prim:228,235`), so client-side checkbox state is lost. Selection is per rendered page (G5).
- **Stale panel:** no `cache_ttl_s`.
- **After Ok:** rows stay until the bridge reconciles (9g invariant 3); the message says so.

## 3. Actions and provider reads

| id | Point | Label / icon | Emphasis | danger | multi | min_role | then |
|---|---|---|---|---|---|---|---|
| `lock.force-unlock` | `TableRow("locks.list")` | "Force unlock…" / `unlock` | Ghost | true | **G2** | Operator | Confirm, `prepare: true` |
| `repo.lock.force-unlock` | `TableRow("repo.locks")` | same | Ghost | true | **G2/G9** | Operator | same |
| bulk (if G2 = separate decl) | same points | "Force unlock" / `unlock` | — | true | true | Operator | Confirm, `prepare: true` |

**Part `a` invariants (portal), whichever carrier G1 picks:**
- **I1, bound to what was confirmed:** the items reach `prepare` once when the modal opens. The minted `admin.forms` row stores the exact item set. `submit_form` builds the invoke from the stored set, never from the POST body. A POST cannot add an item.
- **I2, validated:** each item passes `validate_item`. The set is de-duplicated and non-empty, with at most `MAX_SELECTED` items (G4). An empty or over-cap set is a 400 toast before any provider call.
- **I3, admitted:** a multi submission is accepted only for a decl with `multi: true`, otherwise 400. `admit()` runs as today.
- **I4, one invoke:** one invoke and one `admin.action` per confirmed submit (G3 decides what the record holds).
- **I5, manifest check:** `multi: true` is valid only on a `TableRow` whose contribution body is a `DataTable` with `selectable: true`, with `Then::Confirm` or `Then::Form`. Hypothesis: there is no manifest-check site for `multi` today; I did not read the checks file.

**Part `b` (lore), proposed:**
- **`prepare` (multi):**
  - Parse every item. Any malformed item, or one of another repository than the tab's entity, makes the whole set Invalid.
  - Read the rows by key from `lore.locks` joined to granted repositories, in one query.
  - Return a `ConfirmSpec`:
    - title "Force unlock N locks?";
    - body "Releases the locks listed. {UNLOCK_NOTE}";
    - impact one row per **still-held** lock, `[repo name, Cell "file · age" (+ "stale" badge)]`, in selection order;
    - confirm_label "Force unlock N".
  - Items whose row is gone are left out of the listing, and the body names the count ("2 already released"). If none is held: NotFound "These locks were already released."
  - Hypothesis: the "already released" ones are not re-listed, so the confirmed set equals the listed set. That needs the portal to store only what `prepare` listed, which is G1(b).
- **`invoke` (multi):**
  - Re-parse and re-check the repository on the tab.
  - For each item, read the row; a missing row counts as "already released". Then `unlock`.
  - Map each result as the single path does (`adm:617-657`). Only items in the confirmed set are touched; the invoke never reads the current table.
- **Outcome (G3):**
  - `Ok{"Unlock sent for S of N; K already released; F failed: <paths…>. The table updates when the bridge next reconciles."}`;
  - NoOp when S = 0 and F = 0;
  - when every send failed: the first refusal as `Err`, so `PermissionDenied` still surfaces the role hint.

## 4. Contributions

- `locks.list` and `repo.locks`: `selectable: true` (today `false`, `adm:1885`; tests `ta:1021,1284` flip).
- No new contribution, point, param or filter.

## 5. Carried-in issues

- **K1:** `ta:162-171`: drop the redundant `ReasonReq` element from the tuple, or keep it if G8 makes bulk Required (then it is no longer constant). `lock_actions` returns `[ActionDecl; 1]` with a `(table, row)` pair: reshape to fit G2.
- **K2:** `admin.action` records neither the item nor an Ok message (`act:588-599`). Bulk makes this visible (G3).
- **K3:** `cl:144-157` sends one resource per Unlock while the wire takes many; per-call deadline 10 s = `INVOKE_DEADLINE` (G4).

## 6. Hand checks, declared deviations and files

**Hand checks** (golden assertion, or look at the live page):
- **H1:** a selectable table's row checkbox carries the row's `item` (attribute); a non-`multi` selectable table (accounts players) is unchanged or per G6. Golden: `build.rs:448` case plus a new multi case.
- **H2:** the bulk bar is absent in the server HTML (or hidden), appears on the first check, and its count and label update. Live look (JS only).
- **H3:** the modal lists exactly the checked rows. Live look plus an `rt` unit test that a POST carrying an extra `_item` key is refused (`check_form_keys`) and the invoke receives only the stored set.
- **H4:** an over-cap or empty set gives a 400 toast and no provider call (unit test).
- **H5:** a `multi` submit to a non-`multi` decl gives a 400 (unit test).
- **H6:** lore multi prepare/invoke with a mixed set (held, released, NOT_FOUND, foreign-repo on the tab). Unit tests against FakeLore, as `ta:1166,1229`.
- **H7, split:** a bulk invoke through admin-svc's `peer_face("lore")` reaches FakeLore with all items. Extends Step 9l's proof, not this step's.
- **H8:** after paging or filtering, no stale selection remains and the bar is hidden.

**Declared deviations:**

| id | What | Why |
|---|---|---|
| D-1 | Selection is by hand, not pre-set by the stale chip | The mock's chip→selection is fake; 9g made stale a `FilterKind::Select` |
| D-2 | Modal title "Force unlock N locks?" (no "stale") | Arbitrary selection |
| D-3 | "Notify owners" omitted | 9g D-f |
| D-i | Foot note in the body | `ConfirmSpec` has no foot note (9g) |
| D-4 | Done text says "sent", with partial counts | The bridge lags (9g); per-item results have no carrier |

**Gate files:**
- **If G1 adds a field:**
  - `docs/reference/public-api-baseline/controlplane.txt` regenerated in the same commit.
  - Every `InvokeCall {`/`PrepareCall {` literal must gain the field. A repo-wide grep, a lower bound, finds 32 files for `InvokeCall` and 14 for `PrepareCall`, across `core/admin`, `core/controlplane(-rpc)`, and every module's `admin_tests.rs`/`conformance.rs`.
- **core/admin goldens:** `core/admin/src/testdata/*.html` for selectable tables (the `build.rs:448,864` cases) change with a checkbox value attribute. New cases: multi table, bulk bar.
- **lore tests:** `ta` asserts on `multi`/`selectable`/reason.
- Not touched: `tools/admindiff`, accept files, `api/lore/events`.

**Files:**
- **Part a:**
  - `cp` (only per G1, plus docs on `multi`/`selectable`);
  - `rt` (`action_modal`/`submit_form` multi path);
  - `act` (validation, cap, audit detail per G3);
  - `fm` (store the set, per G1);
  - `tbl`, `prim` (checkbox value, bulk bar);
  - `js` (selection, count, select-all, modal URL);
  - `portal.css` only if `.bulkbar` is not already in the bundle it loads (hypothesis).
- **Part b:** `adm` (`lock_actions`, `selectable: true`, multi prepare/invoke), `ta`, `fake_lore.rs` (a mixed-outcome mode), `cl` only per G4.

## 7. Decisions for the owner (each with a proposed default)

**G1, carrier for many items.** `InvokeCall.item`/`PrepareCall.item` are single and capped at 512 bytes. The plan does not declare a list field.
- (a) **Default:** add `items: Vec<String>` to `InvokeCall` and `PrepareCall` (`cp`), documented as "the elements a `multi` action was confirmed on; empty otherwise; `item` is `None` when non-empty".
  - Regenerate the baseline.
  - `admin.forms.item` stores the set newline-joined. Items have no control characters (`act:166`), so the join is unambiguous, and there is no DDL change.
  - Both topologies get it through serde with no other change.
- (b) Store in the form row only what `prepare` listed. That needs `prepare` to return the listed items, a second contract field, so I do not propose it. Instead lore's invoke skips released ones anyway.
- (c) No contract change: the portal runs N single invokes with one form. That gives N audit rows, but needs N prepares to build one modal, and contradicts the plan's "one invoke".
- (d) Encode the set in `item` or `input`: rejected, because of the 512-byte cap and stringly typing.

**G2, one decl or two.** The catalog says "same ActionDef, `multi: true`".
- Default: set `multi: true` on the existing two row decls. The row button stays single-item; the bulk bar uses the same id. Lore's handlers branch on `items.is_empty()`.

**G3, partial failure and audit.**
- Default: one invoke and one `admin.action` per confirmed submit.
  - `detail` gains the item count and, for a multi invoke, the outcome message, whether Ok or NoOp (today an Ok records only "ok", `act:599`).
  - Cut to 1024 bytes as now.
  - Per-item lock identity is in that message (paths), not in `target`.
- Alternative: one `admin.action` per item. That is a portal-side fan-out over the outcome, with no per-item outcome carrier.

**G4, cap and time budget.** With `INVOKE_DEADLINE` and Lore's per-call deadline both 10 s, two slow unlocks in sequence already give a 504 "outcome unknown".
- Default: `MAX_SELECTED = PAGE_SIZE` (25), enforced by the portal (I2) and again by lore (Invalid beyond 25).
- Lore sends unlocks concurrently (bounded, e.g. 8) under one shared budget of about 8 s. An item not finished by then counts as "not sent, run again".
- Alternative: one `Unlock` per repository with all its resources (`cl:150`, the wire allows it). Its partial semantics in loreserver are unverified, so this is not the default.

**G5, selection across paging and filtering.** The mock does not say.
- Default: selection is per rendered page. Any slot swap (page, filter, search) clears it. The header checkbox selects all rows on the page; there is no "select all N across pages". The cap then equals the page size.

**G6, selectable tables without a `multi` action** (accounts players, mail queue).
- Default: checkboxes are drawn only when `selectable` is set **and** the panel has a `multi` action. Accounts and mail stop drawing inert checkboxes until they declare one. Their `selectable: true` stays as declared intent.
- Alternative: keep them drawn inert, as today.

**G7, `QueueRow` multi** (mail queue bulk retry/cancel).
- Default: out of 9k2. `multi` is honoured only on `TableRow`, and I5 refuses it elsewhere.

**G8, reason for bulk.**
- Default: Optional, the same as single (mockup hint identical).
- Alternative: Required for N > 1, as 9g's G3 had.

**G9, bulk on the repository Locks tab.** The mock draws none there (`pl:126`); the plan says both.
- Default: both, with the tab's set checked against the tab's repository (`adm:603-605`).

**G10, viewer.**
- Default: checkboxes drawn, bulk button disabled with the Operator hint, the same as the row button.

## 8. Owner decisions

Owner, 2026-12-01: "ok moesz tak zrobic". Every section 7 default is accepted:

- G1 (a): `items: Vec<String>` on `InvokeCall` and `PrepareCall`; the form row stores the set; the invoke is built from the stored set only.
- G2: one decl per point, `multi: true` on the existing two Force unlock decls.
- G3: one invoke and one `admin.action` per confirmed submit; detail gains the item count and the outcome message.
- G4: `MAX_SELECTED` = 25, enforced by the portal and by lore; lore unlocks concurrently (bound 8) under one budget of about 8 s.
- G5: selection is per rendered page; any slot swap clears it; the header checkbox selects the page.
- G6: checkboxes drawn only when `selectable` and the panel has a `multi` action.
- G7: `QueueRow` multi is out of 9k2.
- G8: reason Optional.
- G9: bulk on both the Locks page and the repository Locks tab.
- G10: Viewer sees checkboxes; the bulk button is disabled with the Operator hint.

Declared deviations D-1 to D-4 and D-i stand as listed in section 6.

**Not checked:**
- The axum `Form` body limit and the maximum GET query length for N items in the modal URL; G1(a) keeps them in the form row, so only the modal-open request carries them.
- Whether `portal.css` or the served `bundle.css` already ships `.bulkbar` (only `UILayout/design-system/components/bundle.css:193` was read).
- The real hash length in `lock_item`, and so whether every item fits in 512 bytes.
- loreserver's behaviour on a multi-resource Unlock with a missing lock.
- Where manifest checks live (for I5), and whether `controlplane-rpc` uses serde JSON (assumed from `Serialize`/`Deserialize` on the types).
- How `js` builds modal URLs today for row buttons with `hx-get` (`prim:98-101` read; `js` handlers not traced).
- `data.js` lock rows (not needed for structure).
- The splitproof harness (`tools/splitproof`) for H7.
