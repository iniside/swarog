# Step 9i (Events page and the repository Events tab): checklist

I extracted this read-only at HEAD `0a0dd3fc`, following `.agents/skills/mockup-implementation/SKILL.md` §1. Anything not settled by a read is marked **hypothesis**.

**Mockup:**
- The Events page `P.loreEvents` is at `pl:252-267`.
- The shared entry builder `loreTimelineItems` is at `pl:249-251`.
- The repository tab list is at `pl:83-88`, with Events at `pl:87`. The Events tab body is at `pl:134-135`.
- Mock data: `loreEvents` at `data:87-98`. The consumers panel's data is `D.subs` (`data:149`, filtered on `topic.startsWith("lore.")`).

**Scope:** Step 9i of `docs/plans/2026-12-01-1545-lore-admin-pages-plan.md:246-252`. Data-source rows `:116-117`, invariant 4 `:138-144`.

**Owner rulings in force:**
- No admindiff, no accept file, never run admincheck.
- What the plan calls an accept entry is a declared deviation in section 6.
- Player cells show `Name#1234` through `Cell.label: EntityRef{kind:"player"}`.
- The `core/controlplane` vocabulary is frozen, so every contract gap goes to section 7.
- No `docs/todo` writes. The plan's `admin-second-pass.md` item becomes a section 7 gap.

**Abbreviations:**

| Short | File |
|---|---|
| `pl` | `UILayout/redesign/assets/pages-lore.js` |
| `data` | `UILayout/redesign/assets/data.js` |
| `adm` | `modules/lore/src/admin.rs` |
| `ar` | `modules/lore/src/admin_reads.rs` |
| `elog` | `modules/lore/src/event_log.rs` |
| `rec` | `modules/lore/src/reconcile.rs` |
| `svc` | `modules/lore/src/service.rs` |
| `ll` | `modules/lore/src/lib.rs` |
| `lev` | `api/lore/events/src/lib.rs` |
| `cp` | `core/controlplane/src/lib.rs` |
| `cpev` | `core/controlplane/src/events.rs` |
| `evp` | `core/admin/src/events_provider.rs` |
| `routes` | `core/admin/src/routes.rs` |

## 0. Facts

**What the mockup draws on the Events page** (`pl:252-267`):
- Head "Events", subtitle "Pushes, branch changes and locks across all repositories."
- Layout `grid g-21`: Timeline on the left; a stack of "Last 24 h" and "Consumers of lore.*" on the right (`pl:266`).
- **Timeline panel** (`pl:258-261`):
  - Title "Timeline", meta "durable lore.* topics", `flush`, a tools badge `badge ok` "live".
  - Toolbar: a `seg` with All, push, branch, lock, unlock and protect (`pl:255`). Two filter chips: "Repository: all" and "User: any", each with an x.
  - Body: a timeline, or `stateBlock("empty", "No events match", "Clear a filter to see more.")`.
  - Foot: a "Load older" button and "Showing N events since yesterday 10:00".
- **Entry** (`pl:249-251`): time, day group, icon and tone, then `userCell(who)` + text + "in" + repo link + a branch `tag`, with the detail as meta.
- **"Last 24 h"** (`pl:262`) is a `PropertyList` with five rows:
  - Pushes "41 · 8.6 GB";
  - Branches created / deleted "3 / 1";
  - Locks taken / released "29 / 22";
  - Force unlocks, drawn red;
  - Protection changes.
- **"Consumers of lore.*"** (`pl:263-265`) has `module: "core.events"`, `ServiceStatus` with `bars:false` (one row per subscription: id, state, "lag N"), and a foot link "Event plane →" to `events.html`.

**Repository Events tab** (`pl:87`, `pl:134-135`):
- A Timeline panel titled "Events", `flush`, holding the same entries filtered to the repository.
- No filter, no foot, no count.

**How `lore.events` is written today (invariant 4):**
- **Table** (`ll:108-118`): `id bigserial PK, at timestamptz default now(), repository bytea(16), topic text, branch bytea(16) NULL, actor text NULL, summary jsonb`.
  - Indexes: `events_at_idx (at)`, `events_repository_at_idx (repository, at)`.
  - A partial index `events_branch_dated_idx` covers the pushed and created topics only (`ar:285-290`).
  - No foreign key.
- **One helper**, `elog::record` (`elog:26-49`): it inserts the row, then calls `bus.emit_tx` on the same connection.
  - `summary` is the serialized event payload, so the summary is exactly the event struct.
  - A test fails on any bare emit outside it (`modules/lore/src/tests/event_log.rs:37`).
- **The five sites, with actor and branch per topic:**

| Topic | Site | `branch` col | `actor` col | `summary` fields (`lev`) |
|---|---|---|---|---|
| `lore.branch_created` | `rec:146-153` | branch id | **None** | repository, branch, branch_name, head (`lev:45-49`) |
| `lore.branch_pushed` | `rec:170-181` | branch id | `pushed_by` (stream hint; None from a plain sweep) | repository, branch, branch_name, previous_head, head, pushed_by?, revision_number? (`lev:31-38`) |
| `lore.branch_deleted` | `rec:192-199` | branch id | **None** | repository, branch, branch_name, last_head (`lev:56-60`) |
| `lore.lock_changed` | `rec:263-272` | branch id | **`lock.owner`, for lock and unlock alike** | repository, branch (hex), path, hash, owner, locked (`lev:67-73`) |
| `lore.repository_changed` | `svc:323-330` | None | `by` | repository, name, change (`registered`/`unregistered`), by (`lev:83-87`) |

- **What no summary carries:**
  - commit count, commit message or byte size (the mockup's "3 commits", "c41f9e2 Frostreach…", "412 MB", "8.6 GB");
  - a branch name on `lock_changed`, which has the branch id only;
  - who released a lock;
  - any protection change. No `lore.*` topic exists for protect (`lev:93-110`).
- **The 90-day prune is not present.**
  - No `DELETE FROM lore.events` and no `billing-snapshot` was found in non-test `modules/lore/src`. That grep is a lower bound.
  - Per the plan it lands with the `lore-billing-snapshot` fire (Step 9k). 9i must not depend on it.
- **Granted scope:** every existing events read uses `GRANTED_EVENT`, which keeps events of granted repositories only (`ar:11-13`).
  - An `unregistered` event's repository row is already deleted (`svc` unregister), so under that predicate it never shows.

**Can `core.events` place a panel on a lore page? No carrier exists.**
- **Pages:**
  - `routes:425-475`: a page resolves from **the owning module's** manifest (`snapshot.route(&module)`, then `manifest.pages.find`).
  - Each layout id resolves through `manifest.contributions.iter().find(...)` **of that same module**. The slot URL is `panel_url(module, …)` (`routes:173`).
  - `Point::Page(String)` names no module (`cp:681-683`), and nothing gathers `Point::Page` contributions across manifests.
  - So a `core.events` contribution `Point::Page("events")` would never be drawn on `lore/events`.
- **Entity tabs do merge across modules:**
  - `routes:549-565` collects `Point::EntityTab{kind}` contributions from every manifest, merged by tab id.
  - So `core.events` *could* contribute a panel to `EntityTab{repository, events}`. The mockup does not place the consumers panel there (`pl:135`), though.
  - That would also hard-code lore's entity kind into `core/admin`.
- **The events provider** (`evp:1-2,20-21`):
  - Module `controlplane::EVENT_LOG_PAGE_MODULE`, page `EVENT_LOG_PAGE`. It reads `asyncevents::admin` (`evp:7`).
  - Its page layout is `Stack[poison, subscriptions]` with page param `sub_state` only (`evp:285-286`).
  - No topic filter param was found. **Hypothesis:** whether its Subscriptions panel honours the search `q` (`PAGE_PARAM_SEARCH`, `cp:394`) was not checked.
- **lore must not read asyncevents** (archcheck):
  - a normal `asyncevents` dependency is a violation (`tools/archcheck/src/tests.rs:379-394`);
  - schema-qualified `asyncevents.` SQL is banned, rule 14b (`tests.rs:608-625`).
- **The consumers panel therefore has no carrier.** It is gap G1.

**Timeline carrier** (`cp:1348-1378`):
- `Timeline{entries, cursor_before, live, days, date_only}`.
- `TimelineEntry{at (RFC 3339 UTC), actor: Option<Cell>, title, verb, target: Option<EntityRef>, summary, badges: Vec<Cell>, detail, icon, tone}`.
- "Load older" is `cursor_before`. The portal builds `older_url` with the `before` key (`core/admin/src/render/tiles.rs:184`, `QUERY_BEFORE` at `render/url.rs:63`). Non-pager URLs strip `cursor` and `before` (`render/panel.rs:144`).
- **The Timeline has no `filters`, and `PanelBody` has none either** (`cp:1530-1544`).
  - `FilterKind` (`cp:1246-1255`) and `FilterDef` live on `DataTable` only.
  - So the type `seg`, the Repository chip and the User chip have no in-panel carrier. That is gap G2.
- **Hypothesis:** `Timeline.live` draws the "live" badge. Its rendering was not found in `core/admin/src/render`.
- Goldens with a timeline: `timeline_two_days_older`, `timeline_one_run`, `timeline_date_only`, `timeline_empty` (`core/admin/src/golden_tests/cases.rs:535-603`).

**Force unlock trail (carried from 9g):**
- Every invoke attempt emits durable `admin.action{actor, action: "{module}.{action}", target, detail}` (`cpev:19-41`, `core/admin/src/lib.rs:19-23`).
  - It is emitted in the portal's transaction, in both topologies.
  - For a force unlock, `action` is `lore.lock.force-unlock` (page) or `lore.repo.lock.force-unlock` (tab). The ids are at `adm:115-116`.
- The page action's target is empty (9g G7, decided: left as it is). `detail` states the outcome first (`ok`, `failed: …`).
- The topic contract lives in `core/controlplane`, which lore already depends on.
- `lore.events` gets no force-unlock row. The bridge later emits `lock_changed{locked:false}` with `actor = lock.owner` (`rec:271`), so a forced release reads as the owner releasing.
- Lore's own data therefore has no source for "Force unlocks" (G4).

**Actors:**
- `principal(kind, id)` labels every id as a player (`adm:594-596`). A client id falls back to its raw value, still drawn as a User cell.
- `holder_cell` (`adm:585-590`, 9h G6) draws a client as `Mono`, but it needs a `Principal` kind.
- **`lore.events.actor` stores no kind** (`elog:15-22`), so a row cannot tell a client from a player.
- Client actors are certain on `repository_changed`: `by` is the registering caller. Per plan invariant 8, a portal create calls `RepositoryCreate` with the bridge's service token.
  - **Hypothesis:** the registry callback therefore records the client id. Not traced.
- `pushed_by` and the lock `owner` are loreserver user ids.
  - **Hypothesis:** these are Swarog player uuids (Swarog is the IdP). Not verified.

**Current lore state for this step:**
- `EVENTS` page `(events, "Events", "activity", 50, "Events", "Pushes, branches and locks as the bridge saw them.", "events.timeline")` (`adm:48,57`), laid out as `Stack["events.timeline"]` with no params (`adm:877-891`).
- `events.timeline` answers the placeholder `Primitive::Empty "Nothing to show"` (`adm:1493-1498`).
- The repository entity has no `events` tab yet (`adm:910-965`).

**Both topologies:**
- Lore panels read only lore's own schema on lore's pool:
  - monolith: in-process provider;
  - split: admin-svc `peer_face("lore")`, `cmd/admin-svc/src/lib.rs:40` (read in 9h, not re-read here).
- The 2000 ms default deadline is enough for one SQL statement per panel.
- **Hypothesis:** the `core.events` provider runs inside admin-svc in the split, next to its durable-plane DB. That matches the domain rules; its registration in `cmd/admin-svc` was not re-read.

## 1. Elements

**Page frame**

| Element | Mockup | Carrier | Status |
|---|---|---|---|
| Head "Events" | `pl:266` | `PageDecl.title` | ok |
| Subtitle "Pushes, branch changes and locks across all repositories." | `pl:266` | `PageDecl.subtitle` | change from `adm:57` text |
| `grid g-21`, with a right-hand stack | `pl:266` | `Layout::Grid21([events.timeline], [events.counts, <G1>])` | ok |
| Nav "Events", icon `activity`, crumbs Lore › Events | `pl:253` | `NavEntry` (`adm:57`) | ok (crumb: H1) |

**Timeline panel (`events.timeline`)**

| Element | Mockup | Carrier | Status |
|---|---|---|---|
| Title "Timeline" | `pl:258` | `ContributionDecl.title` | change from "Events" |
| Meta "durable lore.* topics" | `pl:258` | `PanelBody.meta` | ok |
| "live" badge (ok tone) | `pl:259` | `Timeline.live`, **hypothesis**; the page is not live-updating | G6 |
| `seg` All/push/branch/lock/unlock/protect | `pl:255,260` | no filter on Timeline | contract gap → G2 |
| "protect" option | `pl:255` | no source (no protect topic) | D-c |
| Chip "Repository: all" | `pl:260` | no carrier | G2 |
| Chip "User: any" | `pl:260` | no carrier | G2 |
| Entry time / day groups | `pl:250` | `TimelineEntry.at` (RFC 3339 from SQL), `Timeline.days: true` | ok |
| Entry actor (`userCell`) | `pl:250` | `actor: Some(principal(CellKind::User, actor))`; None when the column is null | ok for players; client → G5 |
| Entry text ("pushed 3 commits", "locked <path>", …) | `data:88-97` | `verb` + `summary` from topic and summary jsonb (section 3) | commit counts have no source → D-d |
| "in <repo link>" | `pl:250` | `target: Some(repo_ref(repository))` | ok (H3: text "in") |
| Branch `tag` | `pl:250` | `badges: [Label branch_name]`; for `lock_changed`, the name via `lore.branch_heads`, else a short hex in `Mono` | ok |
| Detail (meta line) | `pl:250` | `detail`: push `previous_head[..7] → head[..7]`; delete `head <last_head[..7]>`; created `at <head[..7]>`; none for locks | message and size have no source → D-d |
| Icon and tone per type | `data:88-97` | push `up`/Accent; created `branch`/Info; deleted `branch`/Err; lock `lock`/Warn; unlock `unlock`/no tone (G3); repository `repo`/none | ok |
| Empty (filtered) "No events match" | `pl:260` | `Primitive::Empty{"No events match","Clear a filter to see more."}` when a filter is set and no rows match | ok |
| Foot "Load older" | `pl:261` | `Timeline.cursor_before` → portal older link | ok |
| Foot "Showing N events since yesterday 10:00" | `pl:261` | `PanelBody.foot` | G7 |

**"Last 24 h" panel (`events.counts`, new)**

| Element | Mockup | Carrier | Status |
|---|---|---|---|
| Title "Last 24 h" | `pl:262` | `ContributionDecl.title` | ok |
| Pushes "41 · 8.6 GB" | `pl:262` | `PropertyList` item, `Num` count of `branch_pushed` | size → D-d |
| Branches created / deleted "3 / 1" | `pl:262` | `Text` "c / d" | ok |
| Locks taken / released "29 / 22" | `pl:262` | `Text` "t / r" from `(summary->>'locked')::bool` | ok |
| Force unlocks (red) | `pl:262` | none in lore data | G4 |
| Protection changes | `pl:262` | none | D-c |

**Consumers panel**

| Element | Mockup | Carrier | Status |
|---|---|---|---|
| "Consumers of lore.*" ServiceStatus (`core.events`) | `pl:263-264` | no cross-module page point (`routes:446-475`) | contract gap → G1 |
| Foot link "Event plane →" | `pl:265` | `ActionDecl{PanelTool(..), Then::Link(Link::Page{EVENT_LOG_PAGE_MODULE, EVENT_LOG_PAGE, {}}), trailing_icon: true}` | ok under G1 default |

**Repository Events tab (`repo.events`)**

| Element | Mockup | Carrier | Status |
|---|---|---|---|
| Tab "Events", no count, last | `pl:87` | `Point::EntityTab{repository, "events", "Events", columns:1, params:[]}`, no `EntityTabCount` | ok; order → H2 |
| Panel title "Events", `flush` | `pl:135` | `ContributionDecl.title` | ok |
| Timeline of this repository | `pl:135` | same entry builder, `WHERE repository = $id` on `events_repository_at_idx` | ok |
| Load older | (mockup has none) | `cursor_before` | D-e |

## 2. States

**Timeline (page):**
- ok: entries.
- empty: no event at all gives the portal default `Primitive::Empty` (standing rule). Leaving `cursor_before` unset drops the older link.
- narrowed to zero: the type filter leaves nothing, so the panel answers `Empty "No events match"`.
  - Under the G2 default the filter links are `PanelTool` actions with `when_empty: true`, so they stay.
  - Golden: `timeline_empty` covers the body only. Whether a filter toolbar survives on empty is a gap for part `a` (H5).
- readonly: none. Link actions never invoke.
- stale: no `cache_ttl_s`.
- error: an SQL error is `db_error` (`adm:561`).

**Counts:**
- ok: all-zero counts still draw (no empty state).
- error: as above.

**Repository tab:**
- ok and empty as the page, with no filter.
- An unknown or ungranted repository gives NotFound (`repository_of` / `no_repository`, `adm:567-578`).

**Without a loreserver:** every panel here is table-backed and renders (invariant 1).

## 3. Actions and provider reads

**Actions** (proposed; `writes: true` is already set):

| id | Point | Label / icon | Emphasis | danger | min_role | then |
|---|---|---|---|---|---|---|
| `events.type.all`, `.push`, `.branch`, `.lock`, `.unlock` (G2 default) | `PanelTool("events.timeline")` | "All", "push", … / none | Ghost | false | Viewer | `Then::Link(Link::Page{lore, events, {type: <t>}})` ("All" with no `type`), `when_empty: true` |
| `events.plane` | `PanelTool(<G1 host panel>)` | "Event plane" / `right`, `trailing_icon: true` | Ghost | false | Viewer | `Then::Link(Link::Page{EVENT_LOG_PAGE_MODULE, EVENT_LOG_PAGE, {}})` |

The `events` `PageDecl.params` gains `type`. **Hypothesis:** the portal also carries `before` to the panel route (`routes:680`).

**Page read (`events.timeline`)**, one statement:
- `SELECT … FROM lore.events e WHERE GRANTED_EVENT AND <type predicate> AND (e.at, e.id) < ($before_at, $before_id) ORDER BY e.at DESC, e.id DESC LIMIT 51`.
  - The cursor is `"<at_us>.<id>"`, keyset like 9f and 9g.
  - `at` is returned as RFC 3339 and as epoch microseconds from SQL. Times are in SQL.
- The type map:
  - `push` = `branch_pushed`;
  - `branch` = `branch_created` + `branch_deleted`;
  - `lock` = `lock_changed AND (summary->>'locked')::bool`;
  - `unlock` = `lock_changed AND NOT …`.
  - `repository_changed` shows under All only.
- A `LEFT JOIN lore.branch_heads` names the branch of `lock_changed`. The repository name comes by join or by `ar::names`, and `target` is `repo_ref(id)`.

**Counts read (`events.counts`):** one statement.
- `count(*) FILTER (WHERE topic = … [AND locked])` per row over `e.at > now() - interval '24 hours' AND GRANTED_EVENT`, using `events_at_idx`.

**Tab read (`repo.events`):** the page read with `repository = $1`, no type, on `events_repository_at_idx`.

## 4. Contributions

| Contribution | Point | Order / title |
|---|---|---|
| `events.timeline` (exists) | `Page("events")` | 10, "Timeline" |
| `events.counts` (new) | `Page("events")` | 20, "Last 24 h" |
| `repo.events` (new) | `EntityTab{repository, "events", "Events", 1, []}` | 10, "Events" |
| consumers | none in lore (G1) | — |

## 5. Carried-in issues

- **K1 (9g G7, carried): the page force unlock's audit target is empty.** It does not block 9i under the G4 default. It blocks any per-repository force-unlock entry under G4's alternative.
- **K2: an unlock entry names the lock owner as actor** (`rec:271`), so a forced release reads as the owner releasing it. See G3.
- **K3: actors have no kind** (`elog:15-22`). See G5.
- **K4: the retention prune is not landed** (Step 9k). 9i draws no retention text, so nothing depends on it.

## 6. Hand checks, declared deviations and files

**Unit tests** (local PG, `modules/lore/src/tests/admin.rs`; the `event()` row seeder is at `:403-420`):
- the type map;
- a lock row's branch name, and a short hex when the branch is gone;
- an ungranted repository's events are hidden;
- keyset paging and `cursor_before`;
- the 24 h counts, including locked true/false and a 25 h-old row left out;
- the narrowed-to-zero Empty;
- the tab's repository scope and NotFound;
- the filter Link decls carry `type`;
- `Link::Page` targets the event-plane constants.

**Live look later:**

| Id | Check |
|---|---|
| H1 | crumbs Lore › Events |
| H2 | tab order Branches, Locks, Access, Events |
| H3 | entry reads "actor verb summary in <repo> [branch]" |
| H4 | player actors show `Name#1234` in both topologies |
| H5 | filter links stay on a narrowed-to-zero timeline; type survives "Load older" |
| H6 | "Event plane" lands on the event-plane page in monolith and split |

**Declared deviations:**

| Id | Deviation | Reason |
|---|---|---|
| D-a | no "Consumers of lore.*" panel (G1 default) | no cross-module page point; lore cannot read asyncevents |
| D-b | type filter as link buttons; no Repository or User chips (G2 default) | Timeline has no filters |
| D-c | no "protect" filter and no "Protection changes" row | no protection topic or row |
| D-d | no commit count, message or bytes; pushes are counted, not sized | not in any summary (`lev:31-73`) |
| D-e | Load older on the repository tab | unbounded history |
| D-f | no "Force unlocks" row (G4 default) | not in `lore.events` |
| D-g | `repository_changed` entries in All | real topic, not in the mockup |
| D-h | no live badge (G6 default) | the page does not stream |

**Files for part `a`:**
- `adm`: constants, `PAGES` subtitle and layout, page params, contributions, actions, panel dispatch and body builders.
- `ar`: the timeline, counts and tab reads.
- `modules/lore/src/tests/admin.rs`.

**No change to:** `core/controlplane`, `core/admin`, `api/lore`, the public-api baselines and `tools/admindiff`, under the defaults.

## 7. Decisions for the owner (each with a proposed default)

- **G1 Consumers panel (contract gap).** No `core/controlplane` point lets `core.events` place a panel on a lore page: pages resolve only their own module's contributions (`routes:446-475`). Entity tabs do merge across modules (`routes:549-565`), but the mockup puts the panel on the page.
  - **Default:** omit it (D-a). Put the "Event plane →" link as a trailing-icon `PanelTool` on the "Last 24 h" panel.
  - Alternative A: a new cross-module page point (a `Point` or `Layout` addition). That changes the frozen vocabulary.
  - Alternative B: the link carries `q=lore.` if the Subscriptions panel honours search (**hypothesis**, unchecked).
- **G2 Type filter and chips (contract gap).** Timeline and PanelBody carry no filters (`cp:1348-1378,1530-1544`).
  - **Default:** page param `type` plus five `PanelTool` `Then::Link` buttons with Emphasis Ghost. There is no "on" state. Drop the Repository and User chips (D-b).
  - Alternative: a filters field on Timeline, a contract change.
- **G3 Unlock entry wording.** The row's actor is the former owner, whoever released the lock (`rec:271`).
  - **Default:** actor None, verb "released", summary "<path> (held by <owner label>)".
  - Alternative: keep the owner as actor (misleading after a force unlock).
- **G4 Force unlocks.** `lore.events` has no row for it. The trail is `admin.action` (`cpev:29-41`); `ok` means "sent" (invariant 3), and the page invoke has an empty target (9g G7).
  - **Default:** omit the row (D-f). The Events page shows no `admin.action` entries; the trail stays on the Audit log.
  - Alternative: a lore subscription to durable `admin.action` (contract already in `core/controlplane`, both topologies over the shared plane). It would count `detail` starting `ok` for **both** `lore.lock.force-unlock` and `lore.repo.lock.force-unlock` into a lore-owned table, not `lore.events`, because invariant 4 pairs every row with an emit. That is new schema and a new subscription.
- **G5 Client actors.** The `actor` column stores no kind, so a client id is drawn as a User cell with its raw id. `repository_changed.by` is a client for portal creates (**hypothesis**).
  - **Default:** keep `principal()` as 9h G7 did for `registered_by`.
  - Alternative: match 9h G6 (`Mono` for a client), which needs a kind. Either an actor-kind column, a schema change (DROP + boot fresh), or a lookup per row.
- **G6 "live" badge.** **Default:** `live: false`, no badge (D-h).
- **G7 Foot text.** **Default:** "Showing N events" with no "since" time. Alternative: the oldest shown time, formatted in SQL.
- **G8 Granted scope.** **Default:** only events of granted repositories, matching `GRANTED_EVENT`. Unregistered repositories' events, including their `unregistered` row, are hidden. Alternative: show every row, with a name from the summary.
- **G9 Plan item.** The plan's "item in `docs/todo/admin-second-pass.md`" for G1 and G2 is not written. The owner decides whether either becomes a tracked contract change.

**Not checked:**
- How `Timeline.live` and `Timeline.days` render.
- Whether a `PanelTool` Link with `when_empty` draws on a Timeline panel.
- Whether `before` reaches a page panel and an entity-tab panel.
- Whether the Subscriptions panel honours `q`.
- Where admin-svc registers the `core.events` provider.
- Whether `pushed_by` and `owner` are player uuids.
- That `repository_changed.by` is the bridge client for a portal create.
- The mockup's nav order for Events.
- Whether `Tone::Accent` is valid on a TimelineEntry.
- Every grep count above is a lower bound.

## 8. Owner decisions (2026-12-01)

- G1 to G8: the defaults are accepted. The declared deviations D-a to D-h stand.
- G9: the owner asked for the missing pieces to go into `docs/todo` as deferred items ("dopisz do todo, czego brakuje, później zobaczymy"). Part a writes them, following `.claude/rules/status-docs.md`, under `### Known limits (lore-admin-pages step 9i)` in `## Open`.
  - In `docs/todo/admin-second-pass.md`:
    - G1: no cross-module page point, so core.events cannot place the "Consumers of lore.*" panel on a module page.
    - G2: Timeline/PanelBody carry no filters, so there is no seg and no Repository or User chips.
  - In `docs/todo/lore.md`:
    - no protection topic (the protect filter and the "Protection changes" row);
    - no commit count, message or size in the push summary;
    - no Force unlocks count (the G4 alternative is an `admin.action` subscription);
    - an unlock entry carries the former owner, not the releaser (G3);
    - the actor column has no principal kind (G5);
    - no "live" badge and no "since" foot.
