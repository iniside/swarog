# Tracker F1.13: portal views and docs

Status: in progress

## Context

**Requested outcome (owner, 2026-12-10 / 2026-12-13 / 2026-12-14):** build the portal UI for the agent tracker
(`F1.13`, formerly `F1.10`) together with the portal part of F3 Documents (decision K): project list and settings,
item list with filters and pagination, "My active agents" (`claimed_for = me`), item detail with provenance,
decisions, history, links, Lore commits, comments and write forms, repository **Issues** and **Docs** tabs,
document list and document detail (aggregating step state counts `done/total`, addressed items, decisions, commits
and revisions), and anonymous browsing of public projects through `auth = "none"` ops using only the portal API key.

**Decided, closed (inherited from the roadmap):**
- Zero-sharing portal (`tools/archcheck/src/isolation.rs` Rule 24): `portal/` depends only on `vendor/lore-wire`
  and `shared/*`, never on `api/tracker` or `modules/tracker`. Portal DTOs and route tables are local copies pinned
  by text-parser tests in `tools/apikeysctl/src/tests.rs`.
- No tracker database schema changes: every view reads existing tables (`projects`, `areas`, `items`,
  `item_history`, `comments`, `links`, `decisions`, `commits`, `documents`, `document_revisions`, `document_steps`,
  vocabulary).
- No goldens bless, `public-api-baseline` bless, conformance input golden bless, or full `verifyctl` run in this
  plan: those run once at the end of F1 in **F1.14** (roadmap decision F). Each step runs crate-level tests and
  policy/conformance checks that do not require blessing goldens.
- Document authoring stays file-first (`tracker doc sync`); the portal renders documents read-only plus recording
  decisions (`tracker.documentDecision`).
- Anonymous browsing of public projects uses `auth = "none"` ops with the portal's `x-api-key` alone (never
  `PORTAL_PUBLIC_CLIENT_ID`), mounted unconditionally with `optional_session` + `anonymous_limiter`, and returning
  identical `Not found` pages for private and missing projects.
- Existing known limits (`docs/todo/tracker.md:157-165`: public reads failing while `accountsapi::Directory` is
  down, and anonymous handle-existence probing on `owner:`/`delegate:`/`claimed_for:`/`on_behalf_of:`/`decided_by:`
  filters) stay as documented; F1.13 does not change them.

**Explicit exclusions:**
- Split proof (`F1.14`), Deploy (`F1.15`), Swarog in Lore (`F1.16`), Milestones/Roadmap (`F2`),
  Discussions/Notifications (`F4`), `docs/todo` import (`F5`).
- Weles, `clients/csharp`, `tools/admindiff`, `core/admin`.
- Editing or creating documents from the portal.

### What exists today (verified 2026-12-14)

- **Tracker HTTP ops (`api/tracker/api/`):** 40 `POST` `#[http]` ops across `User` (17) and `Items` (23), wired in
  monolith and split (`opscatalog/src/generated.rs:93-132`). Only 4 have `auth = "none"` public variants
  (`publicProjects`, `publicProject`, `publicItem`, `publicItems`).
- **Backend gaps for F1.13:**
  1. No read op for `tracker.item_history` (`modules/tracker/src/item_schema.rs:70-84`), which records changes,
     `operator` (admin login on vocabulary remaps, `docs/todo/tracker.md:99-102`) and `on_behalf_of_deleted`
     (`docs/todo/tracker.md:194-197`).
  2. `getItem` / `publicItem` cap `comments`, `links`, and `decisions` at `MAX_SHOWN = 200` with `more_*` flags
     (`api/tracker/api/src/items.rs:65, 428-443`); only `decisions` has a paged op (`Items::decisions`, `auth = "user"`).
  3. No `auth = "none"` public variants for `areas`, `vocabulary`, `decisions`, `commits`, `listDocuments`,
     `getDocument`, `documentRevisions`, or the new history/comment/link/project-by-repository reads.
  4. No lookup from Lore `repository` id to its linked tracker project (`tracker.projects_repository` unique index
     exists at `modules/tracker/src/schema.rs:337-339`; `publicProject`/`publicProjects` clear `Project.repository`
     at `modules/tracker/src/service.rs:129-134`), and project-scoped ops (`get`, `publicProject`, `areas`,
     `members`, `listItems`, `publicItems`, `decisions`, `createItem`, etc.) accept only project UUIDs
     (`modules/tracker/src/service.rs:157-159`), whereas portal URLs use `/t/{key}`.
  5. `DocumentSummary` (`api/tracker/api/src/documents.rs:93-100`) lacks step state counts (`steps_total`,
     `steps_done`), `DocumentDetail` (`:81-89`) omits `addresses` (`doc -> item`) links and `decisions` (and
     `Items::decisions` accepts only `item:KEY-n` and `decided_by:handle`, `modules/tracker/src/decisions.rs:51`),
     `Vocabulary` (`api/tracker/api/src/lib.rs:334`) omits `doc_types`, and `Items::commits(plan = slug)` matches
     only `c.plan = slug` (`modules/tracker/src/commits.rs:88`) rather than unioning step-task commits like
     `getDocument`.
- **Portal BFF (`portal/`):** standalone `axum` + `minijinja` binary (`portal/Cargo.toml:12-36`), strict
  `script-src 'self'` CSP (`portal/src/main.rs:204-207`), `Gateway` preserving up to 200 chars of `400`/`403`/`409`
  bodies (`portal/src/gateway.rs:279-296`), `FakeGateway` (`portal/src/fake_gateway.rs`), `csrf_ok` constant-time
  check (`portal/src/manage_pages.rs:219`), `shell::counting` under 1 s `COUNT_BUDGET` (`portal/src/shell.rs:24-100`),
  `cursor_trail` (`portal/src/cursor_trail.rs`), and `pulldown-cmark` markdown renderer (`portal/src/markdown.rs:17-100`).
- **Policy:** `SWAROG_PORTAL_API_POLICY` (`scripts/lib/portal.sh:130, 144-160`) grants zero `tracker.*` ops today
  and is verified by `tools/apikeysctl/src/tests.rs:184-224` (plus `ROUTES` contract test at `:453-478`). Gateway
  enforces API key policy on both `AuthReq::User` and `AuthReq::None` (`modules/gateway/src/admit.rs:32-60`).
- **Mockups:** 8 static tracker mockups already exist in `UILayout/portal/` (`tracker-projects.html`,
  `tracker-project-new.html`, `tracker-project-settings.html`, `tracker-items.html`, `tracker-items-anon.html`,
  `tracker-item.html`, `tracker-item-new.html`, `tracker-my-agents.html`). **No** F3 Docs mockups exist yet.

### Overlap: why not extend or depend on X

| Need | Candidate | Difference / Decision |
| --- | --- | --- |
| Markdown rendering for items, comments, docs | `portal/src/markdown.rs` | **Extend.** Add a non-repo mode (`repo_href = None`) that keeps HTML escaping and safe URI schemes without rewriting relative links to `/blob/...`. |
| Portal DTOs / route drift guard | `portal/src/gateway/accounts.rs` + `tools/apikeysctl/src/tests.rs:453-478` | **Reuse pattern.** Keep a `ROUTES` table in `portal/src/gateway/tracker.rs` and pin it in `tools/apikeysctl` instead of violating archcheck Rule 24. |
| "My active agents" (`claimed_for = me`) | `portal/src/agents_pages.rs` (`/agents`) | **Keep separate, cross-link.** `/agents` manages owned agent accounts (`accounts.*Agent`); `/tracker/my-agents` shows active item claim leases (`tracker.myClaims`, mockup `UILayout/portal/tracker-my-agents.html`). |
| Tracker `auth = "none"` read paths | `modules/tracker` `Option<&Principal>` helpers | **Extend.** Generalize `area_list`, `decisions`, `commits`, `document_*` onto `Option<&Principal>` (as `item_get`/`item_list` already do) rather than duplicating SQL/hydration. |
| Step counts on Docs list | Calling `getDocument` per row from portal | **Rejected (N+1).** Aggregate `steps_total` / `steps_done` in `document_reads::document_list` SQL. |

## Owner questions (resolved 2026-12-14: Q1–Q6 accepted with recommended defaults)

- **Q1 — Repository → project lookup on anonymous `/r/{id}` pages:** add `tracker.projectByRepository` (signed-in)
  and `tracker.publicProjectByRepository` (anonymous, returning only `granted AND public` projects, `NotFound`
  otherwise) so public Lore repo pages show their **Issues** and **Docs** tabs anonymously too, or show those tabs
  only when signed in?
  - *Recommendation:* add both. The anonymous caller already holds the public repo id from `/r/{id}`, and private
    tracker projects still answer `NotFound`.
- **Q2 — Comment and link paging past `MAX_SHOWN` (200):** add cursor-paged `tracker.itemComments` and
  `tracker.itemLinks` (plus `public*` variants) in Step 1a/1b, or show the first 200 with a truncation note?
  - *Recommendation:* add both cursor-paged ops (matches the roadmap's F1.13 scope).
- **Q3 — `item_history` public visibility & `operator` redaction:** expose `publicItemHistory` on public projects,
  and redact `item_history.operator` (admin portal login on vocabulary remaps) to `"operator"` for all non-admin
  reads?
  - *Recommendation:* expose `publicItemHistory` on public projects and return generic `"operator"` on both
    `itemHistory` and `publicItemHistory` (admin login names belong to `core/admin`, not project users), render
    `on_behalf_of_deleted` as `members::UNKNOWN_USER_NAME` (`"a deleted user"`, `docs/todo/tracker.md:194-197`),
    and render `reason = 'purge'` rows (where both `actor` and `operator` are NULL) as `"system"`.
- **Q4 — F3 Docs mockups first:** draw `UILayout/portal/tracker-docs.html` and `UILayout/portal/tracker-doc.html`
  in Step 3 for owner sign-off before Step 8, or build Docs templates directly from existing tracker primitives?
  - *Recommendation:* draw the 2 mockups in Step 3 so the visual contract is reviewed first.
- **Q5 — Additive fields on `DocumentSummary`, `DocumentDetail`, `ItemDetail`, `CommitSummary` and `Vocabulary`:**
  add `#[serde(default)]` `steps_total`/`steps_done` to `DocumentSummary`; `addresses`, `decisions` and
  `more_decisions` to `DocumentDetail`; `next_comments`/`next_links` cursors to `ItemDetail`; `pushed_by_handle`
  to `CommitSummary`; and `doc_types` to `Vocabulary`?
  - *Recommendation:* yes — all additive, zero schema change, avoids N+1 reads and gives clean cursor handoff.
- **Q6 — Deliberate mockup deviations (Claim/Renew & sidebar count badge):** `UILayout/portal/tracker-item.html`
  and `tracker-my-agents.html` draw **Claim** / **Renew** buttons, and `tracker-projects.html` draws per-project
  sidebar links and a live `My active agents` count badge. Keep `claim`/`renew` CLI-only (Release-only in the
  portal, per roadmap F1.13) and omit the extra `ShellCounts` query + project sub-links from the sidebar?
  - *Recommendation:* yes — keeps `COUNT_BUDGET` at 3 calls and keeps agent lease acquisition in the CLI.

## Invariants

- **I1 (No schema change):** `modules/tracker` adds no table, column, or index; `migrate` stays unchanged.
- **I2 (Authority in tracker):** every visibility, authz, OCC (`expected_version`, `shown_*`), and link-visibility
  rule is enforced in `modules/tracker`'s own transaction; the portal only renders and forwards `expected_version`.
- **I3 (Zero-sharing portal):** `archcheck` Rule 24 stays green; `portal/Cargo.toml` adds no workspace crate.
- **I4 (Policy parity):** `SWAROG_PORTAL_API_POLICY` in `scripts/lib/portal.sh` matches the exact set of tracker ops
  the portal calls (signed-in and `auth = "none"`), pinned by `tools/apikeysctl/src/tests.rs`.
- **I5 (Anonymous isolation):** public routes use `optional_session` + `anonymous_limiter` and the portal API key
  alone (never `PORTAL_PUBLIC_CLIENT_ID`); private and unknown projects/items/documents render identical `Not found`
  pages.
- **I6 (Surface real refusals):** every portal mutation checks `csrf_ok` first and renders the server's `400`/`409`
  message text (via `OpError::Invalid`/`Conflict`) in an inline `Banner` while preserving user form inputs.
- **I7 (Safe markdown under CSP):** `| safe` output comes exclusively from `portal/src/markdown.rs` with raw HTML
  escaped and unsafe URI schemes neutralised; no inline `<script>` or `on*=` attributes.

## Steps

### Step 1a: Tracker read ops for history, paging, repository lookup and docs [core-implementer, flash, independent]
(a) `api/tracker/api/src/{lib.rs, items.rs, documents.rs}`, `modules/tracker/src/{service.rs, items.rs, history_store.rs, link_store.rs, commits.rs, decisions.rs, decision_store.rs, document_reads.rs, vocabulary_store.rs, conformance.rs}`, `scripts/lib/tracker.sh`, `tools/apikeysctl/src/tests.rs`, `tools/conformance/src/policy.rs`, `opscatalog/src/generated.rs`.
(b) First: the portal client and views need these read surfaces before any UI step can call them, and `scripts/lib/tracker.sh` / `apikeysctl` policy tests must stay green on every new `auth = "user"` op.
(c) Add signed-in `#[http(..., auth = "user")]` `#[retry_safe]` ops and contract extensions:
- Accept project **UUID or key** across project-scoped ops (`visible_to` / `administered` reusing
  `project_by_id_or_key` generalized onto `Option<&Principal>`) so portal `/t/{key}` routes resolve directly without
  scanning `tracker.list`.
- `Items::item_history` (`tracker.itemHistory`, `POST /tracker/items/{key}/history`) returning `ItemHistoryPage`
  (`entries: Vec<ItemHistoryEntry>`, `next: String`): cursor-paged reads of `tracker.item_history`, hydrating user
  handles (`actor`, `on_behalf_of`, and user UUIDs in `changes`), hydrating `area` UUIDs to area names and
  `"links"` target item/document UUIDs to `KEY-n` / `slug`, **filtering `"links"` entries through
  `tracker.project_readable`** so private/unreadable targets never leak, returning `members::UNKNOWN_USER_NAME`
  (`"a deleted user"`) when `on_behalf_of_deleted` is true, `"operator"` when `actor` is NULL and `operator` is set,
  and `"system"` on `reason = 'purge'` rows where both are NULL (Q3; closes `docs/todo/tracker.md:99-102, 194-197`).
- `Items::item_comments` (`tracker.itemComments`, `POST /tracker/items/{key}/comments/list`) and
  `Items::item_links` (`tracker.itemLinks`, `POST /tracker/items/{key}/links/list`), cursor-paged past `MAX_SHOWN`
  in the same stable order as `ItemDetail` (`itemLinks` covering bidirectional links with `tracker.project_readable`
  filtering, Q2); add `#[serde(default)] next_comments: String` and `next_links: String` to `ItemDetail` (populated
  when `more_*` is true) so the portal has the exact next-page cursor on initial load.
- `User::project_by_repository` (`tracker.projectByRepository`, `POST /tracker/projects/by-repository`), validating
  the 32-lowercase-hex `repository` format pre-I/O and querying `tracker.projects_repository`, returning `NotFound`
  when unlinked or unreadable (Q1).
- Additive `#[serde(default)]` fields (Q5): `steps_total`/`steps_done` on `DocumentSummary` (aggregated in SQL in
  `document_reads::document_list`), `addresses: Vec<DocumentAddress>` (`{ key, title, state }`, filtered through
  `tracker.project_readable`), `decisions: Vec<Decision>` and `more_decisions: bool` on `DocumentDetail`,
  `pushed_by_handle: String` on `CommitSummary` (hydrated via `Directory::users_by_id`), and `doc_types` on
  `Vocabulary`. Extend `Items::decisions` query grammar with `doc:<slug>` (in `decisions.rs` + `decision_store.rs`)
  and extend `Items::commits(plan = slug)` to match `c.plan = slug OR c.task_item IN (document_steps)` (matching
  `getDocument`).
- Add the 4 new `auth = "user"` ops (`tracker.itemHistory`, `tracker.itemComments`, `tracker.itemLinks`,
  `tracker.projectByRepository`) to `SWAROG_TRACKER_API_POLICY`, `SWAROG_AGENT_IMPLEMENTER_API_POLICY`, and
  `SWAROG_AGENT_REVIEWER_API_POLICY` in `scripts/lib/tracker.sh` (all four are read-only) and verify
  `tools/apikeysctl/src/tests.rs`.
- Register all new string args in `tools/conformance/src/policy.rs`, add pre-I/O cap/format probes in
  `modules/tracker/src/conformance.rs`, and regenerate `opscatalog/src/generated.rs` (`cargo run -p opscatalog-gen`).
  Do NOT bless goldens or `public-api-baseline` (deferred to F1.14).
(d) `[core-implementer, flash, independent]` (impl `flash`, review `inherit`). Tests: `cargo test -p trackerapi -p trackerrpc -p tracker -p opscatalog -p conformance -p apikeysctl`
(unit tests proving key-or-UUID lookup, history pagination + `"a deleted user"`/`"operator"`/`"system"` + area/link
hydration + private link filtering in history and `DocumentDetail.addresses`, `ItemDetail` cursor handoff,
comment/link paging, `project_by_repository` pre-I/O format refusal + readable/unreadable, `DocumentSummary`
counts, `DocumentDetail.decisions`, `decisions` `doc:<slug>` filter, and `commits(plan)` step-task union).

### Step 1b: Tracker public auth-none read variants [core-implementer, flash, independent]
(a) `api/tracker/api/src/{lib.rs, items.rs}`, `modules/tracker/src/{service.rs, items.rs, history_store.rs, link_store.rs, commits.rs, decisions.rs, document_reads.rs, conformance.rs}`, `tools/conformance/src/policy.rs`, `opscatalog/src/generated.rs`.
(b) Immediately after Step 1a so all new and existing read helpers share one `Option<&Principal>` implementation
before the portal client is written.
(c) Generalize `area_list`, `decisions`, `commits`, `item_history`, `item_comments`, `item_links`,
`project_by_repository`, `list_documents`, `get_document`, and `document_revisions` onto `Option<&Principal>` and
expose `#[http(..., auth = "none")]` `#[retry_safe]` ops under `/tracker/public/...`:
`publicAreas`, `publicVocabulary`, `publicDecisions`, `publicCommits`, `publicItemHistory`, `publicItemComments`,
`publicItemLinks`, `publicProjectByRepository` (Q1), `publicDocuments`, `publicDocument`, `publicDocumentRevisions`.
Enforce `row.granted && row.public` in SQL (`tracker.project_readable`) and return `NotFound` for private/pending
projects; validate 32-hex `repository` pre-I/O on `publicProjectByRepository`; keep `Project.repository` cleared on
`publicProject`/`publicProjects` while `publicProjectByRepository` answers only for a `public` project matching the
caller-supplied `repository` id. Update conformance policy/probes and regenerate `opscatalog/src/generated.rs`.
(d) `[core-implementer, flash, independent]` (impl `flash`, review `inherit`). Tests: `cargo test -p trackerapi -p trackerrpc -p tracker -p opscatalog -p conformance`
(every public op tested on both a public project and a private project, asserting `NotFound` and private link
redaction on the private case).

### Step 2: Portal tracker gateway client, fake gateway and API policy [core-implementer, flash, independent]
(a) `portal/src/gateway.rs`, `portal/src/gateway/tracker.rs` (new), `portal/src/fake_gateway.rs`,
`portal/src/fake_gateway/tracker.rs` (new), `portal/src/markdown.rs`, `scripts/lib/portal.sh`,
`tools/apikeysctl/src/tests.rs`.
(b) Before any portal page step: every page handler depends on the typed gateway client, `FakeGateway` test harness,
and updated portal API policy.
(c) Add `portal/src/gateway/tracker.rs` with local serde DTOs and a `ROUTES` constant covering every tracker op the
portal calls — both signed-in (`auth = "user"`) and `public*` (`auth = "none"`), excluding only the CLI-only ops
(`tracker.claim`, `tracker.renew`, `tracker.ready`, `tracker.syncDocument`) — preserving `400`/`403`/`409` error
text via `OpError`. Add in-memory `portal/src/fake_gateway/tracker.rs` backing all routes (with refusal/delay
injection for tests). Extend `portal/src/markdown.rs` with a non-repo render function (or `Option<&str>` `repo_href`)
that keeps HTML escaping and safe URI filtering while leaving relative links untouched instead of rewriting them to
`/blob/...`. Add all portal tracker ops (both `auth = "user"` and `auth = "none"` `public*`, matching
`lorehub.publicList`/`lorehub.publicLocks`) to `SWAROG_PORTAL_API_POLICY` in `scripts/lib/portal.sh` and extend
`tools/apikeysctl/src/tests.rs` to assert both `SWAROG_PORTAL_API_POLICY` parity with `trackerapi` (minus the 4
explicitly excluded CLI-only ops) and `portal/src/gateway/tracker.rs` `ROUTES` parity.
(d) `[core-implementer, flash, independent]` (impl `flash`, review `inherit`). Tests: `cargo test -p portal` (gateway + markdown non-repo link tests),
`cargo test -p apikeysctl`, `cargo run -p archcheck`.

### Step 3: F3 Docs mockups in UILayout [mockup-implementer, flash, mechanical]
(a) `UILayout/portal/tracker-docs.html` (new), `UILayout/portal/tracker-doc.html` (new), `UILayout/portal/README.md`.
(b) Before Step 8 so the owner can inspect the Docs layout before templates are written; independent of Steps 4–7.
(c) Build two static mockups using the existing `UILayout/design-system/tokens.css`, `bundle.css`, and
`UILayout/portal/assets/boot.js` primitives (matching `tracker-items.html` and `tracker-item.html`):
- `tracker-docs.html`: project header/tabs (Items, Docs, Settings), type filter chips + search query, table of
  documents (title, type badge, status badge, `done/total` step count, version, updated time), cursor pager.
- `tracker-doc.html`: document header (title, slug, type/status/version badges, provenance), rendered markdown body,
  Steps table (step id, task key link, state badge, claimer/model), Addressed items list, Decisions panel with
  record-decision form, Recent commits table (linking to Lore revisions), and Revision history link/panel.
(d) `[mockup-implementer, flash, mechanical]` (impl `flash`, owner visual check). Tests: none (static HTML mockups; owner visual check).

### Step 4: Shell tracker nav, Projects list, New project and My active agents [core-implementer, flash, mechanical]
(a) `portal/src/main.rs`, `portal/src/views.rs`, `portal/src/tracker_pages.rs` (new),
`portal/src/tracker_pages_tests.rs` (new), `portal/src/templates/shell.html`,
`portal/src/templates/{tracker-projects.html, tracker-project-new.html, tracker-my-agents.html}` (new).
(b) First UI slice: establishes the top-level **Tracker** sidebar nav and project entry points used by Steps 5–8.
(c) Match `UILayout/portal/tracker-projects.html`, `tracker-project-new.html`, and `tracker-my-agents.html` with
these deliberate deviations (Q6): omit the sidebar per-project sub-links and live `My active agents` count badge
(so `shell::counting` stays at 3 calls under `COUNT_BUDGET`), and omit the **Renew** button on `tracker-my-agents.html`
(Release-only, matching CLI-only `claim`/`renew`).
- In `portal/src/main.rs`, mount public tracker read routes (`GET /tracker`, and in Steps 5/6/8 `/t/{key}/*` GETs)
  with `optional_session` + `anonymous_limiter` **unconditionally** (decoupled from `portal.config.public_client` /
  `PORTAL_PUBLIC_CLIENT_ID`, since `tracker.public*` uses `x-api-key` alone), and mount `/tracker/new`,
  `/tracker/my-agents`, and all tracker `POST` routes behind `require_session`.
- Add **Tracker** nav section to `shell.html` (`Projects` at `/tracker` unconditionally for both signed-in and
  anonymous visitors; `My active agents` at `/tracker/my-agents` when signed in, cross-linked with `/agents`).
- `GET /tracker` lists readable projects (`tracker.list` signed-in, `tracker.publicProjects` anonymous);
  `GET`/`POST /tracker/new` creates a project (CSRF-checked, `303` to `/t/{key}`, inline `Banner` on
  `400`/`403`/`409`).
- `GET /tracker/my-agents` reads `tracker.myClaims` (paginated via `cursor_trail`), displays item key, title,
  project, agent handle, `claim_model`, lease expiry/lapsed badge, and a one-click Release `POST` form
  (`tracker.unclaim`, CSRF-checked, `303` back with confirmation/error banner).
(d) `[core-implementer, flash, mechanical]` (impl `flash`, review `flash`). Tests: `cargo test -p portal` (`tracker_pages_tests.rs` covering signed-in
and anonymous `/tracker` even when `public_client` is `None`, private project absence, create refusal banner,
`/tracker/my-agents` list and release).

### Step 5: Project items list, New item and repository Issues/Docs tabs [core-implementer, flash, mechanical]
(a) `portal/src/main.rs`, `portal/src/pages.rs`, `portal/src/browse_pages.rs`,
`portal/src/tracker_items_pages.rs` (new), `portal/src/tracker_items_pages_tests.rs` (new),
`portal/src/templates/repo.html`,
`portal/src/templates/{tracker-project.html, tracker-items.html, tracker-item-new.html}` (new).
(b) After Step 4: introduces the shared project chrome (`tracker-project.html`, tabs: Items, Docs, conditional
Settings — Docs tab added per decision K) and connects Lore repository pages (`/r/{id}`) to their linked tracker
project.
(c) Match `UILayout/portal/tracker-items.html`, `tracker-items-anon.html`, and `tracker-item-new.html`:
- `GET /t/{key}` (and `/t/{key}/items`) loads project, areas, vocabulary, and `listItems`/`publicItems` in parallel
  (using Step 1a's key-or-UUID lookup) under `read_budget`; renders query input, filter chips (state, type,
  priority, flag, area, owner, `claimed_for`), and bidirectional `cursor_trail` pagination; anonymous callers never
  see private projects (`Not found`).
- `GET`/`POST /t/{key}/items/new` creates an item (CSRF-checked). When `createItem` returns
  `DuplicatesFound { candidates }`, re-renders the form with candidate links, preserved inputs, and the
  `distinct_because` override input; `Created` redirects `303` to `/t/{key}/i/{item_key}`.
- In `browse_pages.rs` / `pages.rs` / `repo.html`, look up the linked project via `projectByRepository` /
  `publicProjectByRepository` (Q1) under `COUNT_BUDGET` and render conditional **Issues** (`/t/{key}`) and **Docs**
  (`/t/{key}/docs`) tabs on `/r/{id}` when a readable project is linked. Any `NotFound`, timeout, or `5xx` from the
  lookup hides the tabs gracefully and never fails `/r/{id}` repository browsing.
(d) `[core-implementer, flash, mechanical]` (impl `flash`, review `flash`). Tests: `cargo test -p portal` (`tracker_items_pages_tests.rs` covering
signed-in + anonymous filtering/paging, private project 404 parity, `DuplicatesFound` override flow, repo
Issues/Docs tab presence/absence, and graceful degradation when tracker returns `503`).

### Step 6: Item detail, mutations and paged history/comments/links [core-implementer, flash, independent]
(a) `portal/src/main.rs`, `portal/src/tracker_item_detail.rs` (new), `portal/src/tracker_item_detail_tests.rs` (new),
`portal/src/templates/tracker-item.html` (new).
(b) After Step 5: reuses `tracker-project.html` chrome and completes the core item workflow before settings/docs.
(c) Match `UILayout/portal/tracker-item.html` with one deliberate deviation (Q6): omit the **Claim** and
**Renew lease** forms (CLI-only `claim`/`renew`; keep **Release**).
- `GET /t/{key}/i/{item}` loads `getItem`/`publicItem`, `areas`, `vocabulary`, and `itemHistory`/`publicItemHistory`
  (plus `itemComments`/`itemLinks` when `?comments_cursor=` / `?links_cursor=` is present — seeded from `ItemDetail`'s
  `next_comments`/`next_links` when `more_*` is true — and `decisions`/`publicDecisions` with `query = "item:KEY-n"`
  when `?decisions_all=1` / `?decisions_cursor=` is present). Renders title, key, state, fields, provenance
  (`model`, `on_behalf_of` as "on behalf of"), active claim + Release button, decisions list, grouped links:
  item links -> `/t/{proj}/i/{k}`, document links (`part-of`/`addresses`) -> `/t/{key}/docs/{slug}`,
  `lore-revision` (`<repo>:<sig>`) -> `/r/{repo}/rev/{sig}`, and `lore-review` (bare MR UUID) ->
  `/r/{project.repository}/mr/{id}` when signed in and `project.repository` is non-empty, else plain-text MR badge
  (matching `portal/src/merge_request_pages.rs:45`). Renders history timeline (showing `"a deleted user"`,
  `"operator"`, and `"system"` on purge) and markdown-rendered body/comments via `markdown::render` non-repo mode.
- Signed-in `POST` handlers (all `require_session` + `csrf_ok`, forwarding `expected_version` where required):
  edit fields (`setFields`), change state (`setState`, including `subject` for `needs-decision` and decision fields
  when closing `needs-decision`), add comment (`comment`), record decision (`recordDecision`), link/unlink (`link`,
  `unlink`), and release claim (`unclaim`). On `400`/`403`/`409`, re-render with the server's message in an inline
  `Banner` and preserved inputs (I6).
(d) `[core-implementer, flash, independent]` (impl `flash`, review `inherit`). Tests: `cargo test -p portal` (`tracker_item_detail_tests.rs` covering
signed-in + anonymous detail, provenance & `"a deleted user"`/`"operator"` history rendering, commit/doc/`/r/{repo}/mr/{id}`
link hrefs and anonymous plain-text `lore-review` fallback, comment/link/decision paging, CSRF refusal, `409` stale
`expected_version` banner with kept form inputs, and `400` refusal text).

### Step 7: Project settings page [core-implementer, flash, mechanical]
(a) `portal/src/main.rs`, `portal/src/tracker_settings_pages.rs` (new),
`portal/src/tracker_settings_pages_tests.rs` (new), `portal/src/templates/tracker-project-settings.html` (new).
(b) After Step 5: uses `tracker-project.html` Settings tab (gated on project `admin` action).
(c) Match `UILayout/portal/tracker-project-settings.html` plus one intentional addition: the **Repository**
link/unlink panel (required by F1.5/roadmap, absent from the older mockup).
- `GET /t/{key}/settings` (`require_session`) loads project, `members`, and `areas`; returns `403` for non-admins.
- `POST` handlers (all `csrf_ok`, `303` on success, inline `Banner` on `400`/`403`/`409`):
  - Visibility toggle (`setVisibility` with `shown_public` CAS),
  - Linked Lore repository set/unlink (`setRepository` with `shown_repository` CAS),
  - Members: add by handle (`addMember`), change role (`changeMember` with `shown_role` CAS), remove (`removeMember`
    with `shown_role` CAS; surfaces last-admin refusal),
  - Areas: add (`addArea`), rename (`renameArea`), archive (`archiveArea`),
  - Danger zone: delete project (`delete` with `confirm_key`, `303` to `/tracker`).
(d) `[core-implementer, flash, mechanical]` (impl `flash`, review `flash`). Tests: `cargo test -p portal` (`tracker_settings_pages_tests.rs` covering
non-admin refusal, CAS conflict banner, last-admin refusal, area add/rename/archive, repository link/unlink, delete).

### Step 8: F3 Docs views in the portal [core-implementer, flash, mechanical]
(a) `portal/src/main.rs`, `portal/src/tracker_docs_pages.rs` (new), `portal/src/tracker_docs_pages_tests.rs` (new),
`portal/src/templates/{tracker-docs.html, tracker-doc.html}` (new).
(b) After Steps 3 and 5: follows the approved Docs mockups and shares `tracker-project.html` chrome.
(c) Match `UILayout/portal/tracker-docs.html` and `tracker-doc.html`:
- `GET /t/{key}/docs` (`optional_session` + `anonymous_limiter`) calls `listDocuments`/`publicDocuments` +
  `vocabulary`/`publicVocabulary`, rendering type filter chips, query input, document rows with `steps_done` /
  `steps_total`, status/type badges, version, and `cursor_trail` pager.
- `GET /t/{key}/docs/{slug}` calls `getDocument`/`publicDocument` (plus `documentRevisions`/`publicDocumentRevisions`
  when `?revisions=` is requested, `commits`/`publicCommits` with `plan = slug` when `?commits_cursor=` is present
  after `more_commits`, and `decisions`/`publicDecisions` with `query = "doc:<slug>"` when `?decisions_all=1` is
  requested after `more_decisions`), rendering markdown body (`markdown::render` non-repo mode), aggregated step
  state counts (`done/total` + per-state breakdown), Steps table linking each task key to `/t/{key}/i/{task_key}`,
  Addressed items list, Decisions panel, Recent commits table (using `pushed_by_handle`, linking `<repo>:<sig>` to
  `/r/{repo}/rev/{sig}`), and revision history pager.
- `POST /t/{key}/docs/{slug}/decision` (`require_session` + `csrf_ok`) calls `documentDecision`, redirecting `303`
  on success or re-rendering with inline `Banner` on refusal.
(d) `[core-implementer, flash, mechanical]` (impl `flash`, review `flash`). Tests: `cargo test -p portal` (`tracker_docs_pages_tests.rs` covering
signed-in + anonymous Docs list & detail, private project 404 parity, step counts & links, addressed items,
decisions & `decisions` paging, commit hrefs & `commits` paging, decision POST + refusal banner, revision paging).

### Step 9: Reference and tracker docs update [docs-writer, flash]
(a) `docs/reference/lore-portal.md`, `docs/reference/tracker-cli.md`, `docs/todo/tracker.md`,
`docs/roadmap/feature-tracker.md`.
(b) Last: documents the landed portal routes, new tracker read ops, and closes resolved TODO items.
(c) Document `/tracker`, `/tracker/my-agents`, `/t/{key}/*` (items, settings, docs), anonymous public tracker
browsing, and the new read ops; move resolved `docs/todo/tracker.md` items (`item_history.operator`,
`on_behalf_of_deleted`, F3 portal part) to `docs/todo/tracker-done.md` and update the roadmap row.
(d) `[docs-writer, flash]` (impl `flash`, no review). Tests: none (prose-only).
