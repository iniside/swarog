# Agent tracker: roadmap

Status: approved 2026-12-10 (owner: "C. ok, B. ok, A. Tak. jeszcze nie zaczynaj implementacji"); no implementation scheduled

## Context

**Requested outcome (owner, 2026-12-10):** "mozemy zaczac robic plan i roadmape" for the
agent tracker: issues, bugs, roadmap, plans and documents that agents write and read, with
the Lore portal as the human UI ("aktualny portal frontend dla lore bedzie konsumentem
issues, tak jak github ma te swoje dyskusje, issues, roadmapy"; "na portalu bedzie tez
mozna przegladac normalnie to wszystko co agenci wypisza"). No implementation is scheduled
yet ("tracker wchodzic nie musi"): this roadmap fixes order, seams and decisions; each
phase gets its own plan with research, one review and approval before any dispatch.

**Decided, closed (owner's words in the decision records):**
- From 2026-12-06 (`docs/research/2026-12-06-1533-agent-tracker-vocabulary-summary.md`,
  `docs/research/2026-12-06-1539-agent-tracker-prior-art-summary.md` "Owner decisions"):
  independent of any repository (a repo/revision is an optional link); simple HTTP API plus
  a small gh/bd-style CLI, no complex MCP; no imposed workflow; vocabulary (types, areas,
  flags, priorities) is operator data edited in the admin portal, closed for agents,
  shipped with a default; states are a fixed list in code (open, in-progress,
  needs-decision, needs-check, blocked, done, obsolete, duplicate) with preconditions
  (duplicate needs a `duplicates` link, blocked needs a `blocks` link, needs-decision
  names its subject), no enforced transitions, every change in history; duplicate
  prevention at create plus a periodic pair list, nothing merged automatically; link kinds
  include `discovered-from` and `originates-from`; owner vs delegate in phase 1.
- 2026-12-10 ("ok z rekomendacjami"):
  1. An agent is a player account. The CLI logs in with the device grant through a public
     OIDC client and sends an apikeys key whose role (`tracker`) lists only tracker ops.
     No client principal on gateway ops.
  2. Owner and delegate are item fields with history. Permissions are authz roles on a new
     kind `tracker`; action `decide` lets only the owner close `needs-decision`.
  3. Items live in tracker projects with a key (`SWG-123`) and per-project areas. A
     project optionally links one Lore repository: then the repo page has Issues/Roadmap
     tabs; every project also shows in a top-level portal "Tracker" section.
  4. Projects are public or private like repositories; public ones are browsable in the
     portal without login.
  5. Module name `tracker`: `modules/tracker`, `cmd/tracker-svc`, schema `tracker`,
     contracts `api/tracker/{api,events,rpc}`.
  6. Duplicate check in F1 = `tsvector` + `pg_trgm` in schema `tracker`; embeddings later.
  7. Phases F1-F5 below.
- 2026-12-10, later (owner: "zebysmy sie tu nie zakopali w jakis pozniej totalny refactor"):
  documents (research, plans) link to issues and roadmap items where it makes sense; work
  that needs no plan gets none; one plan can fix several issues; commits (Lore now, git
  later) link to plans and issues the same way; the portal aggregates these links (an
  issue shows its state and the linked documents and commits; a plan shows the issues it
  covers and how many are done). Consequence: **one generic link model from F1.1**, so
  F2/F3 add object kinds, never a new link table or a link migration.
- 2026-12-10, later (owner: "nikt wlacznie z agentami nie bedzie pamietac, zeby trzeba
  uzupelnic jakies pole. Wiec co sie da zrobic automatycznie to bedzie automatycznie"):
  **links are made automatically wherever the information already exists**; manual link
  ops stay only as a fallback and for correction. Every automatic link records its source
  (which commit, comment or document text produced it) in history, and is idempotent.

**Explicit exclusions:** MCP server; a workflow engine or transition rules; hard-coded
enums for types/areas/flags/priorities; free labels; a client/service principal on gateway
ops; Lore as a runtime requirement of the tracker; embeddings; any change to loreserver.

**Shape.** Like `2026-11-24-0004-lore-integration-roadmap-plan.md`: each step is one
plan-sized phase naming what it touches, why it comes there, the non-mechanical
decisions and the default lane.

Sources: the three researcher reports of 2026-12-10 (agent access path; overlap and
placement; portal UI), the two 2026-12-06 research docs.

## What exists today (verified by the 2026-12-10 research)

- Gateway ops: every `#[http]` op needs `x-api-key` (`modules/gateway/src/admit.rs:106`);
  `auth="player"` ops need a player access token with audience `swarog`, verified into
  `Identity::player` (`admit.rs:32-55`, `core/opsapi/src/lib.rs:64-87`). An apikeys key
  references a role whose policy is `full` or a list of wire methods
  (`modules/apikeys/src/store.rs:326-334`).
- Device grant exists for public clients and redeems into a player session
  (`modules/accounts/src/web/token.rs:630-655`); a blank client audience defaults to
  `swarog` (`modules/accounts/src/clients.rs:292-296`).
- authz: `AuthzCatalog::declare_kind/declare_roles`, `AuthzWrite::grant_creator`,
  `AuthzQuery::actions` (`api/authz/api/src/lib.rs:325-623`); lore declares its kind at
  `start` (`modules/lore/src/catalog.rs:165`).
- No module can hold the tracker: `review` gates every op on authz kind `lore` and reads
  Lore branches (`modules/review/src/lib.rs:1-14`); `config` is key=value;
  `notifications`/`audit` only consume events. No module uses `tsvector`/`pg_trgm`;
  archcheck rule 22 allows `CREATE EXTENSION` inside a `*_DDL` item
  (`tools/archcheck/src/main.rs:2127-2145`).
- `#[http]` has no query parameters, so list/search ops are `POST …/list`
  (`api/review/api/src/lib.rs:200-209`).
- Portal: standalone crate, only `lore-wire` allowed (archcheck rule 24); one `Gateway`
  client posting JSON with key + bearer (`portal/src/gateway.rs:146-190`); no 422 mapping
  (`:140-142`); hand-listed routes in `portal/src/fake_gateway.rs:75-83`; op policy in
  `scripts/lib/portal.sh:128` (`SWAROG_PORTAL_API_POLICY`), tested by `tools/apikeysctl`
  against `loreapi::Player`; hard-coded nav in `portal/src/templates/shell.html:26-32` and
  repo tabs in `repo.html:24-29`.
- Reference patterns: `characters`/`inventory` (`#[http]` ops + Provider), `review`
  (comments + events in one transaction, `POST …/list`), `wallet` (operator catalog that
  refuses unknown values, `modules/wallet/src/service.rs:25`), `storage` (the only
  pgpipe module, the per-op-function style decided 2026-12-06), `config` admin page
  (`modules/config/src/admin.rs:555-590`) for vocabulary editing.

## Overlap: why not extend or depend on X

- **review:** comments/state/events are similar, but every op requires Lore. Copy its
  patterns, do not depend on it.
- **lore:** the tracker stores an optional plain `repository_id` on a project (no FK,
  never resolved on write). It never requires `loreapi`.
- **config:** a vocabulary refused at write time needs relational rows checked in the
  tracker's own transaction; a cross-module read per create is wrong.
- **audit:** item history must be queryable per item in the tracker transaction; audit is a
  raw 30-day sink. History is a tracker table.
- **notifications:** consumer of events; joins in F4 by subscribing to `tracker.*`.
- **authz:** extended, not replaced: kind `tracker`, roles, grants per project.
- **apikeys/accounts:** extended by data only (a `tracker` role, a public CLI client).

## Roadmap

Phase plans F1.x run in order; F2-F5 each get a plan after F1 lands.

### F1.0 Feasibility checks (research, no code)
- Find where lore can read the pushed revisions' messages when it emits `BranchPushed`
  (decided: the event carries them), and whether `review` events carry merge request title/description.
- Confirm `pg_trgm` is available, trusted (PG13+) and creatable by the role (needs
  `CREATE` on the database) locally and on the Hetzner Postgres, and that
  `DROP SCHEMA tracker CASCADE` + fresh boot recreates it; confirm a device-grant token for a blank-audience public client
  carries audience `swarog` (`accounts/src/web/token.rs` `mint_code_tx` from :705);
  confirm whether `opsapi` can answer 422 with a body listing allowed values, or what
  status the closed-vocabulary refusal maps to.
- Why first: each answer changes F1.1/F1.2 contracts. If `pg_trgm` is unavailable on
  Hetzner, the decision goes back to the owner; it is not silently dropped.
- Lane: researcher, sonnet.

### F1.1 Module skeleton and schema
- Touches: `api/tracker/{api,events,rpc}`, `modules/tracker` (pgpipe, function per op),
  `cmd/tracker-svc`, `cmd/server` registration, gateway-svc stub, every list in the
  add-game-module self-check (checkmodules Split profile, processctl fleet + its snapshot
  test, conformance policy + input golden, opscatalog-gen rpc list, topiccheck golden,
  contract golden, public-api baselines, weles fleet/env golden as lists only).
- Schema `tracker`: projects (key, name, visibility, optional repository_id), per-project
  areas, global vocabulary tables (types, flags, priorities) with archive instead of
  delete, items (project, number, type, state, priority, area, flags, owner, delegate,
  title, body, `tsvector` + trigram indexes), comments, history (who, when, field, from,
  to), and **one generic links table**: directed edge (from object, link kind, to object),
  many-to-many, inverse served by query. An object is `(kind, id)` where kind is a fixed
  code list that grows by phase: `item` in F1, `milestone` in F2, `document` in F3;
  plus **external references** `lore-revision` (repository id + revision, F1) and
  `git-commit` (remote + sha, when git support lands), stored as plain values, never
  resolved or FK'd on write. Link kinds are a fixed list in code with per-kind allowed
  endpoint pairs (e.g. `blocks`/`duplicates` item→item, `implemented-by` item→commit,
  `addresses` document→item, `discovered-from`, `originates-from`); a new kind or
  endpoint pair is an additive code change. Default vocabulary
  seeded in `migrate` from the 2026-12-06 research.
- authz: declare kind `tracker` (resource = project) with actions read, write, decide,
  admin and default roles at `start` like lore. `requires()` = authz and accounts
  (owner/delegate are named by handle, never typed ids, resolved through
  `accountsapi::Directory` before the transaction, as `modules/review/src/lib.rs:171-173`).
- Project create spans two modules (tracker row + authz grant), so it copies lore's
  register pattern (`modules/lore/src/store.rs:2-32`): insert the row pending, call
  `grant_creator`, mark it granted; a pending repeat by another caller is Unavailable, a
  repeat by the inserting caller finishes the grant. Delete mirrors lore's `unregister`
  (delete the row, then `drop_resource`).
- Visibility: the `visibility` column on the project row is the only record of it; authz
  holds permissions only (no anonymous/public-viewer grant).
- Player deletion: subscribe to `player.deleted` with a `player-purge` drain like the
  existing subscribers: owner/delegate/claim are cleared, comments and history keep the
  row with the author anonymised (owner decision A below). The per-project tombstone race
  is designed and unit-tested, never accepted.
- `api/tracker/events` holds no topic until F4 (decision 5 names the crate; it stays
  empty on purpose); `rpc` likewise until a sync consumer exists.
- Tracker joins `profile-lore` (`cmd/server/Cargo.toml:38`) so the Hetzner install that
  runs the portal runs it (owner decision C below).
- Why now: every later phase builds on the schema and kind.
- Lane: core-implementer, top tier.

### F1.2 Item operations
- `auth = "none"` public read ops (list public projects, list and get items in a public
  project), like `lore.publicList` (`api/lore/api/src/lib.rs:205`); the op itself
  checks the visibility column.
- `#[http]` player ops: project create/list/get/visibility, project areas (authz
  `admin` on the project, owner decision B below); item create (with duplicate
  check: above a threshold it fails with candidates unless the call carries a written
  "distinct because" reason), get by `KEY-n`, list/search (`POST …/list` with
  `field:value`, `no:`/`has:` and text), set state (preconditions; `needs-decision` close
  needs `decide`), set fields, comment, link/unlink, `ready` (open, unblocked, no
  delegate) and atomic `claim`. Unknown or archived vocabulary values are refused with
  the allowed set. Compact JSON with field selection for lists.
- Durable events: none published in F1 (no consumer until F4); the `player.deleted`
  subscription from F1.1 is the only event wiring. Claim atomicity is proven in sequential
  unit tests, not splitproof.
- Automatic links in F1.2: an item key (`SWG-12`) written in an item body or comment
  links the two items (`mentions`); an item created while the caller holds a claim gets
  `discovered-from` that claimed item without being asked.
- Link ops take any allowed endpoint pair, so `link SWG-12 lore:<repo>@<rev>` works from
  F1 as a fallback; list ops can filter by "linked to X" so aggregation needs no new op shape later.
- Why after F1.1: needs the schema; before the CLI and portal, which only call these ops.
- Lane: core-implementer, top tier; split into steps per op group in its plan.

### F1.3 Vocabulary admin page
- A `controlplane::Provider` in `modules/tracker` (pattern: `modules/config/src/admin.rs`,
  `wallet` currencies) to add, rename, archive and remap the global types, flags and
  priorities, with hard caps (per-project areas are edited by the project admin through
  F1.2 ops and the portal settings page); history of vocabulary edits. Built from existing
  primitives (look pass later, as in the Lore roadmap).
- Lane: core-implementer for backend, mockup-implementer sonnet for the view.

### F1.4 CLI and access
- A zero-sharing CLI crate (like `portal/`: plain JSON over HTTP, reqwest client modelled
  on `tools/demoseed/src/client.rs`), gh/bd style: login (device grant, refresh token
  stored locally), `ready`, `claim`, `create`, `show`, `list`, `comment`, `state`, `link`,
  `--json` everywhere. Its plan settles the crate location and the archcheck rule that
  keeps it zero-sharing.
- Installer/dev seed: apikeys role `tracker` (tracker ops only) and a public OIDC client
  with the device grant, created like the `portal` role (`lore-install.sh:365-373`); a test
  that the role policy lists exactly `trackerapi` player ops (as `apikeysctl` does for
  the portal).
- Lane: core-implementer, opus.

### F1.5 Portal views
- After the Lore review plan (`2026-12-10-1300-lore-portal-review-plan.md`) lands, since
  both touch `portal/src/session.rs`, `shell.html` and the portal policy.
- Mockups first in `UILayout/portal/`. Then `portal/src/tracker_pages.rs`: top-level
  "Tracker" nav (project list), item list with filters, item detail (fields, history,
  links grouped by kind, including linked Lore commits shown as links to the portal's
  revision page, comments), create and comment forms (CSRF), state change, project settings
  (areas, visibility); Issues tab on a repo whose project links it; anonymous browsing of
  public projects through the F1.2 `auth = "none"` ops with the portal API key alone
  (not `PORTAL_PUBLIC_CLIENT_ID`, which would be a client principal). Portal-side serde types, `fake_gateway` routes, 422
  mapping in `Gateway`, tracker ops added to `SWAROG_PORTAL_API_POLICY`.
- Lane: core-implementer for handlers, mockup-implementer sonnet for templates.

### F1.6a Automatic commit links
- The tracker subscribes to `lore.*` (`loreevents`, a contract dependency only; the
  tracker must still boot and work where lore is not deployed). A pushed revision whose
  message names item keys gets an `implemented-by` link to that revision; a closing
  keyword (`fixes SWG-12`; exact words decided in the phase plan) moves the item to
  `needs-check` or `done` (phase-plan decision). Merge requests naming keys in title or
  description link the same way through `review` events, if they carry those fields.
- Decided (owner 2026-12-10, "mozesz odrazu zapisac opcje 1"): `BranchPushed`
  (`api/lore/events/src/lib.rs:33-40`, today branch + revision number only) grows the
  pushed revisions' messages. This is an event contract change (DROP + fresh boot); the
  tracker never calls lore synchronously for commit text. F1.0 checks where lore gets the
  messages when it emits the event. Git commits follow the same rule when git support lands.
- Lane: core-implementer, top tier.

### F1.7 Agent workflow through review (Lore repositories)
- Owner 2026-12-10: an agent pushes its work to a branch and opens a merge request instead
  of committing straight to the main branch; a reviewer agent reviews as usual and leaves
  the review on the merge request (visible in the portal); the authoring agent merges
  after approval or when the round limit runs out ("to jest raczej detal workflow dla
  kazdego uzytkownika").
- The backend imposes no workflow: whether a change goes through review, the round limit
  and the merge rule are per-user settings of the CLI/agent setup, not server rules.
- Needs: CLI `mr` commands (open, review, comment, verdict, merge) over the existing
  `review` player ops; the apikeys role for agents also lists those ops; author and
  reviewer are separate player accounts (the phase plan checks that review refuses a
  self-approval); merge from the client exists (the Lore roadmap's separate merge plan
  lands first).
- Automatic: the merge request links to items named in its title/description (F1.6a);
  findings still open when the round limit runs out become tracker items linked to the
  merge request (`discovered-from`), so nothing is lost on a forced merge.
- Applies to Lore repositories; this repo (git, work on master) joins when git support
  lands.
- Lane: core-implementer, top tier.

### F1.6 Split proof
- Named `tools/splitproof` assertions through gateway-svc: create with duplicate refusal,
  state preconditions, claim through the gateway, private-project refusal, anonymous
  public read, player-deletion purge, DB-verified. Depends on F1.4 (code final), not on
  F1.5, so it does not wait for the Lore review plan.
- Lane: test-author, top tier.

### F2 Milestones, Roadmap view, dedupe job
- Milestones per project (now/next/later stays the priority axis), item→milestone link,
  portal Roadmap tab. Weekly likely-duplicate pair list driven by `scheduler`, shown to
  the owner; merge = state `duplicate` + link, moving links and comments.

### F3 Documents
- Plans, research and reference as first-class objects (object kind `document` in the F1
  link table, no new link mechanism) with types from the vocabulary; optional, never
  required for an item. One document can address many items. Portal Docs tab; a document
  page aggregates its items (state counts, done/total) and their commits; an item page
  lists its documents. CLI `doc` commands.
- Automatic: item keys named in a document's text link the document to those items
  (`addresses`), refreshed on every save; a commit message naming a document (plan slug)
  links the commit to the plan, so a plan's page lists its commits without anyone
  linking them; a plan step reference in a commit subject (`(<plan-slug> step N)`, the
  format this repo already uses) is the first such key.

### F4 Discussions and notifications
- Discussions (threads not tied to an item); `tracker.*` durable events consumed by
  `notifications` (and optionally `audit`).

### F5 Import Swarog's own tracking
- A one-shot import of `docs/todo` (and later plans) into a tracker project, so this repo
  uses the tracker. The F5 plan names which source is authoritative from the day of
  import; the markdown TODO rule changes only by owner decision.

## Risks
- Two writers for delegation: owner/delegate stay item fields only; authz holds only
  permissions.
- Portal type drift: portal cannot import `api/tracker`; F1.5 adds a test comparing the
  portal policy to `trackerapi` ops, as for lore.
- A vocabulary or schema change after release follows wipe (DROP + fresh boot).
- `pg_trgm` lives in schema `tracker`; another module wanting it later would need its own
  answer (cross-schema calls are banned).

## Not checked
- The `mint_code_tx` audience path, `pg_trgm` on Hetzner, 422 support in `opsapi` (F1.0).
- The gateway's handling of a new module's ops and the split stub (F1.1 plan research).
- Whether the demoseed client simulator must cover tracker ops ("every public op") and
  whether a gate enforces it: F1.2 plan.
- `ready` across projects (needs the caller's projects from authz) and its cost: F1.2
  plan.

## Owner decisions from the plan review (approved 2026-12-10)
- **A. Deleted player's comments/history:** keep the rows, author shown as "deleted player"
  (items stay readable).
- **B. Who edits per-project areas:** the project admin (authz `admin`) via
  player ops and the portal; the operator edits only global vocabulary.
- **C. Deployment:** `tracker` in `profile-lore` (and default features).
