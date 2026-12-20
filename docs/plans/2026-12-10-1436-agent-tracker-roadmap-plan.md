# Agent tracker: roadmap

Status: approved (revision 6, 2026-12-14: Deploy before Swarog in Lore and open F1 phases renumbered sequentially, decision L; revision 5 approved 2026-12-13, owner: "ok mozesz zaczynac", decisions H, I, J, K; revision 1 approved 2026-12-10; revision 4 additions agreed 2026-12-11); F1.0-F1.5, agent accounts, portal My agents, F1.8, F1.9, F1.12, F3, F1.13 and F1.14 done

Erratum (2026-12-11, before implementation): the player → user rename landed first; the body was updated to the new vocabulary (cited line ranges re-checked at dc90354b, unchanged). Every id, topic and subscription id in this roadmap uses `user` (`user_id`, `user.registered`/`user.promoted`/`user.deleted`, `<mod>.user-*.v1`, the `user-purge` sweep) and the QUIC plane is `client` (`CLIENT_*`, `ClientPlane*`, `tools/clientcli`); see [the rename plan](2026-12-11-0930-player-to-user-rename-plan.md).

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
  1. An agent is a user account. The CLI logs in with the device grant through a public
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
- 2026-12-11 (owner review of revision 3):
  1. **First-class `decision` records:** owner decisions (when, what, optional verbatim
     quote, target item/document) are structured records, not plain comments, so agents
     can query decisions directly. Owner 2026-12-11: a record keeps "recorded by" (the
     JWT `actor`) apart from "decided by" (asserted, a project member), and the portal
     shows both. Permissions (2026-12-11): recording a decision record on an item needs
     `write` (an agent documents a decision taken in chat: recorded by = agent, decided
     by = the human); closing `needs-decision` still needs `decide` on the JWT `actor`.
     Requiring `decide` for both would make recorded by != decided by almost never occur.
  2. **Write provenance (`on_behalf_of`, `model`):** items, comments, history entries,
     decisions and claims record optional `on_behalf_of` (resolved user handle of the
     human the agent acts for) and optional `model` (short free-text string, never a
     closed vocabulary). `on_behalf_of` is attribution, filtering and default `owner`
     only — authz always checks the JWT `actor`, never `on_behalf_of`. Owner 2026-12-11:
     `on_behalf_of` is a client assertion, so it must name a member of the project
     (refused otherwise), and the portal shows it as "on behalf of", next to the actor.
     Transitional model (owner 2026-12-11): once the feature-tracker row "Agent accounts
     (parent → agent)" lands, `on_behalf_of` comes from the server-known relation instead
     of the client; the fields (`claimed_for`, "on behalf of" in the portal) stay, only
     their source changes. Work is not assumed to be solo.
  3. **Claims as TTL leases (parallel-agent safe):** a claim stores `claimed_by`,
     `claimed_for` (`on_behalf_of`, default `actor`), `claim_model`, `claim_token` and
     `claim_expires_at` (renewed on activity/heartbeat). Expired claims re-enter `ready`
     and can be taken over; `claimed_for` can release their agent's claim (it only gives
     the human power over the agent). Owner 2026-12-11: the CLI remembers the current
     claim itself in a claim file keyed by the agent session (no shared global "current
     claim" file), so agents never export anything; `TRACKER_CLAIM` / `--claim` only
     override. When the session key is missing or the session holds several active
     claims, the CLI never guesses and asks for `--claim`. Owner 2026-12-11: the session
     key is the harness session id, found through a chain: `TRACKER_SESSION_ID` first,
     then `CLAUDE_CODE_SESSION_ID`, then other harnesses' variables (Antigravity, Codex;
     the F1.4 plan verifies their names, none is guessed), so the CLI is not tied to one
     harness. In Claude Code subagents
     inherit it (checked 2026-12-11: same id and PID as the parent), so accepted limit:
     parallel agent work on claims needs one open harness session per agent; subagents
     of one session share its claim file. This is a harness limit, not a tracker one.
  4. **Structured duplicate response on `create`:** when candidates exceed the threshold,
     `create` returns a structured result (`Created` vs `DuplicatesFound { candidates }`)
     rather than a plain-text `400`, so `--json` CLI callers never parse error text.
  5. **OCC + pagination:** items and documents carry a `version` (`expected_version` on
     edits, `Conflict` on stale writes); `POST …/list` enforces a bounded default page
     size with cursor pagination.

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
  `auth = "user"` ops need a user access token with audience `swarog`, verified into
  `Identity::user` (`admit.rs:32-55`, `core/opsapi/src/lib.rs:64-87`). An apikeys key
  references a role whose policy is `full` or a list of wire methods
  (`modules/apikeys/src/store.rs:326-334`).
- Device grant exists for public clients and redeems into a user session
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
  against `loreapi::User`; hard-coded nav in `portal/src/templates/shell.html:26-32` and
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

Revision 6 (2026-12-14, decision L): Deploy moves before Swarog in Lore (nothing to commit to
before the deploy), and the four open F1 phases are renumbered sequentially after done F1.12
(done phases keep their historical numbers). Revision 5 (2026-12-13, decision H) previously
rewrote priorities for dogfooding.
Each phase lists its expected steps (one mechanism per step, about 60 implementer tool
calls or 8 files), the invariants its tests must pin, and its order. Each phase still gets
its own plan (research, one review, approval); that plan may split or merge the listed
steps with a reason. Implementers write the tests in their own step to the bar "revert the
change and the test fails"; `[test-author]` appears only for splitproof.

Phases are numbered in the order they run. Done phases keep their numbers (`F1.0`–`F1.5`,
`F1.8`, `F1.9`, `F1.12`, `F3`, `F1.13`, `F1.14`); open F1 phases were renumbered in Revision 5 and
Revision 6. Older plans, commits, TODOs and research use the earlier numbers:

| Rev 1–4 | Rev 5 | Rev 6 (current) | Phase |
| --- | --- | --- | --- |
| F6 | F1.8 | F1.8 (done) | Agent workflow through review |
| F1.5 | F1.9 | F1.9 (done) | Automatic commit links |
| — | F1.12 | F1.12 (done) | Commit provenance |
| F1.7 | F1.10 | F1.13 (done) | Portal views (incl. F3 Docs) |
| F1.6 | F1.11 | F1.14 (done) | Split proof |
| — | F1.7 | F1.15 | Deploy |
| — | F1.6 | F1.16 | Swarog in Lore |

Order (decisions I, J, K, L):
- **Done:** F1.0 → F1.1 → F1.2 → F1.3 → agent accounts → F1.4 → portal My agents → F1.5 → F1.8 → F1.9 → F1.12 → F3 (backend and CLI) → F1.13 (incl. F3 portal) → F1.14 → F2.
- **Remaining:** F1.15 → F1.16 → F4; F5 (import of `docs/todo`) blocks nothing and runs whenever useful (owner 2026-12-13).

Done phases (kept for their decisions):
- F2 milestones, Roadmap tab and duplicate review: `docs/plans/2026-12-18-2215-tracker-f2-milestones-plan.md` (done 2026-12-19).
- Agent accounts: `docs/plans/2026-12-12-1915-agent-accounts-plan.md` (done 2026-12-13).
- Portal My agents: `docs/plans/2026-12-13-0950-portal-my-agents-plan.md` (done 2026-12-13).

### F1.0 Feasibility research (done 2026-12-10)
- Findings: `docs/research/2026-12-10-2215-tracker-f1-0-feasibility.md`. Summary:
  1. `pg_trgm` 1.6 is available and trusted on local PG 19; the app role has `CREATE`
     on the database. Not executed: `CREATE EXTENSION` through `lifecycle::Ddl` and its
     removal by `DROP SCHEMA tracker CASCADE` (F1.1 step 2 proves both). Hetzner (Docker
     PG 17.11): the same, checked 2026-12-11.
  2. Confirmed: a blank-audience public client yields audience `swarog`.
  3. `opsapi::Status` has no 422: a closed-vocabulary refusal is `Invalid` (400) with the
     allowed set in the message text. No new status variant.
  4. Commit messages exist in Lore as revision metadata key `message`, reached through
     the `RevisionItem.metadata` hash and `lore.storage.v1` `GetMetadata`; swarog's lore
     drops that hash today and has never decoded a metadata blob. No loreserver change is
     needed if the decode works; the F1.9 plan proves the decode first.
     Erratum (2026-12-13): the decode landed and is proven against the reference Lore (`modules/lore/src/metadata.rs`).
  5. `review` events carry the merge request title only, no description.
  6. Nothing checks that a subscribed topic has a running producer; `profile-game`
     already hosts consumers without lore. Tracker subscribing to `lore.*` boots without
     lore.
  7. The routing and registration list for a new module is in the findings doc (F1.1
     step 6 works through it).

### F1.1 Module skeleton, schema, project registry (done 2026-12-11)
- Plan: `docs/plans/2026-12-10-2230-tracker-f1-1-skeleton-plan.md` (approved 2026-12-11).
- The player-to-user rename's step 28 (rename-only golden bless) landed 2026-12-11
  (183f58e8), so F1.1's goldens step blesses only tracker additions.
- Expected steps:
  1. Contracts `api/tracker/{api,events,rpc}`: project, member and area types and op
     signatures; `rpc` holds the user op glue; `events` empty on purpose until F4
     (decision 5 names the crates). State and link code lists come with F1.2.
  2. Module `modules/tracker` on pgpipe (function per op): schema `tracker`, `migrate`
     seeding the default vocabulary, `pg_trgm` in a `*_DDL` item; `requires()` = authz,
     accounts.
  3. authz kind `tracker` (resource = project; actions read, write, decide, admin;
     default roles) declared at `start`; project create/delete with lore's register
     pattern (pending row + grant + retry, `modules/lore/src/service.rs`); project
     list/get/visibility ops.
  4. Project members: grant/revoke/list roles with lore's keep/`LAST_HOLDER` rule (the
     last admin cannot be removed); per-project areas add/rename/archive by the project
     admin (decision B).
  5. `user.deleted` subscription and `user-purge` drain (decision A).
  6. `cmd/tracker-svc` (stubs for authz, accounts) and `cmd/server` registration with
     `profile-lore` (decision C).
  7. Gateway routing.
  8. The self-check lists (processctl fleet, checkmodules, `weles/fleet.split.toml`,
     conformance, topiccheck, opscatalog-gen, contract golden).
- Invariants and tests (the links table and code lists land in F1.2 steps 1 and 3):
  - Data model: one generic links table, edge = (from object, link kind, to object),
    many-to-many; object = (kind, id) with kind from a fixed code list (`item` now,
    `milestone` F2, `document` F3) or an external reference (`lore-revision`,
    `lore-review`, `git-commit` later) stored as plain values, never resolved or FK'd on
    write. Link kinds are a code list with allowed endpoint pairs; an unlisted pair is
    refused. Later phases add kinds and pairs, never a table.
  - Vocabulary (types, flags, priorities global; areas per project) is rows checked in
    the writing transaction; archived values stay readable on old items.
  - The project row is the only record of visibility; authz holds permissions only.
  - Register: a crash between insert and grant leaves a pending row that the same
    caller's retry completes and another caller sees as Unavailable (unit tests on both
    branches); delete removes the row, then `drop_resource`.
  - Members: revoking or demoting the last admin is refused; a grant needs `admin`.
  - Purge: owner/delegate/claim/`claimed_for` cleared, comments/history/decisions
    anonymised (including `on_behalf_of`), the tombstone race closed per project and
    unit-tested.
- Lane: core-implementer, top tier, one per step.

### F1.2 Item operations (done 2026-12-12)
- Plan: `docs/plans/2026-12-11-2205-tracker-f1-2-items-plan.md`.
- Expected steps:
  1. Item create/get by `KEY-n`/set fields/set state with optimistic concurrency
     (`version` / `expected_version`), write provenance (`on_behalf_of`, `model`),
     history and vocabulary refusal (`Invalid` with the allowed set); handles resolved
     through `accountsapi::Directory` before the transaction. When `on_behalf_of` is set
     and `owner` is omitted (e.g. on create or `needs-decision`), `owner` defaults to
     `on_behalf_of`.
  2. Duplicate check at create (`tsvector` + trigram): returns a structured response
     (`Created` vs `DuplicatesFound { candidates }`) instead of plain-text `400`;
     override with a written "distinct because" reason.
  3. Comments and links (link/unlink any allowed pair, external refs included);
     automatic `mentions` links from item keys in bodies and comments; comments record
     provenance (`on_behalf_of`, `model`).
  4. List/search `POST …/list` (`field:value`, `no:`/`has:`, text, "linked to X",
     `claimed_for`, `on_behalf_of`, `model`, plus listing `decision` records), compact
     JSON with field selection and bounded default page size + cursor pagination.
  5. `ready` and atomic `claim` as a TTL lease (`claimed_by`, `claimed_for`,
     `claim_model`, `claim_token`, `claim_expires_at`; renewed on activity/heartbeat;
     explicit `unclaim`/release allowed for the claim holder, `claimed_for` or project
     `admin`); expired claims re-enter `ready` and can be taken over atomically;
     automatic `discovered-from` on `create` when the caller passes an active claim key
     (never guessed across multiple active claims).
  6. `auth = "none"` public reads (projects, items in public projects), checking the
     visibility column in tracker's own query. Lore's public list works differently (a
     public-viewer grant, `api/lore/api/src/lib.rs:205`); the phase plan picks one rule.
  7. First-class `decision` records (recorded by = actor, decided by = asserted project
     member, when, what, optional verbatim quote, target item; written when closing `needs-decision` or recording an owner decision; recording needs `write`, closing `needs-decision` needs `decide`), listed
     through step 4's list op. Split out of step 1 to keep each step one mechanism.
- Invariants and tests: state preconditions (`duplicate` needs a `duplicates` link,
  `blocked` a `blocks` link, closing `needs-decision` needs `decide` on the JWT `actor`,
  never `on_behalf_of`; a `write`-only caller records a decision record but cannot close
  `needs-decision`); stale `expected_version` returns `Conflict`; `model` is
  length-capped free text; `on_behalf_of` and "decided by" naming a non-member are
  refused; every change in history in the same transaction; automatic
  links idempotent and recorded with their source; claim atomicity, lease expiry takeover
  and `claimed_for` release in sequential unit tests; structured `DuplicatesFound` on
  create and override path; bounded cursor pagination; a private project never visible
  through a public op; creating an item in, or moving one to, an archived area is refused
  (archived areas stay readable on old items). **Link visibility:** a link, a link count, an automatic `mentions`
  link or a "linked to X" search never reveals an item the caller cannot read; the far
  end is filtered out (test with a private project linked from a public one). No durable
  events published in F1.
- Trigram use (from the F1.1 step 2 review): `pg_trgm` lives in schema `tracker`, so F1.2
  names `tracker.gin_trgm_ops`, `OPERATOR(tracker.%)` and `tracker.similarity()` in full and
  never changes `search_path`; `migrate` refuses to boot when the extension already sits in
  another schema (today `IF NOT EXISTS` passes silently and the first trigram query fails).
- Lane: core-implementer, top tier, one per step.

### F1.3 Vocabulary admin page (done 2026-12-12)
- Expected steps: (1) Provider backend in `modules/tracker` (pattern
  `modules/config/src/admin.rs`, wallet currencies): add, rename, archive, remap global
  types/flags/priorities with hard caps; (2) the view from existing primitives.
- Invariants and tests: remap rewrites the items in one transaction and appends one
  history entry per item, never editing past history rows; caps refused; an archived
  value is refused on write and still shown on old items.
- Lane: core-implementer; mockup-implementer sonnet for the view.

### F1.4 CLI and access (done 2026-12-13)
- Expected steps: (1) zero-sharing CLI crate (plain JSON over HTTP, reqwest as in
  `tools/demoseed/src/client.rs`) with device-grant login and local refresh token, plus
  the archcheck rule keeping it zero-sharing; (2) commands `ready`, `claim`, `unclaim`,
  `create`, `show`, `list`, `comment`, `decide`, `state`, `link`, `--json` everywhere;
  reads `on_behalf_of` from CLI config/env (`TRACKER_ON_BEHALF_OF`), `model` from
  env/flag (`TRACKER_MODEL`), and the active claim from its claim file keyed by the
  agent session (`TRACKER_CLAIM` / `--claim` override; several active claims or no
  session key means it asks instead of guessing), so parallel sessions on one agent
  account never clobber each other (parallel work = one harness session per agent;
  subagents share their parent's session key); handles structured `DuplicatesFound` cleanly in
  `--json`; (3) installer/dev seed: apikeys role `tracker` and the public OIDC client,
  created like the `portal` role (`scripts/lore-install.sh:365-373`).
- Invariants and tests: the CLI crate depends on no workspace crate (archcheck); the
  role lists exactly the `trackerapi` user ops (test); a refused op prints the
  server's message and exits non-zero; `--json` output parses for every command
  including `DuplicatesFound` (integration test against a local server, under
  safe-verification).
- Lane: core-implementer, opus.

### F1.5 Dogfood prep (done 2026-12-13)
- Owner 2026-12-13. Small items that block daily agent use, plus the one schema change
  known ahead, so it lands before any dogfood data exists.
- Expected steps:
  1. Portal My agents: the session command names the agent id
     (`tracker agent session <id> --profile <name>`); the POSIX-quoted handle breaks in
     cmd (spaces) and PowerShell (apostrophes). The CLI already takes an id (`docs/reference/tracker-cli.md`).
  2. CLI `set-fields`, `decide` and `unlink` over the existing tracker user ops.
  3. CLI: retry a lost device-poll answer; `agent session` refuses to overwrite an
     existing profile without a flag.
  4. Dev seed: the dev-client apikeys role lists the tracker and agent ops.
  5. tracker: project → Lore repository link (former F1.9 step 4): one repository per
     project, one project per repository, set only by a caller holding admin/owner on the
     repository, checked through `AuthzQuery` on kind `lore` (no `requires(lore)`);
     cleared when `lore.repository_changed` reports the repository unregistered. A new
     column on `tracker.projects` (a DROP under today's rule, harmless before dogfooding).
- Invariants and tests: the portal command works unquoted in every shell; the repository
  link refuses a caller without admin/owner on the repository and a second project for
  the same repository.
- Lane: core-implementer per step; the portal step may be sonnet.

### F1.8 Agent workflow through review (Lore repositories) (done 2026-12-13)
- Decision H: the main demonstration that the system works. Decision I: it runs before Swarog in Lore (F1.16, formerly F1.6), so it works on Lore repositories in general; swarog uses it once F1.16 has copied it into Lore.
- Owner 2026-12-10: an agent pushes to a branch and opens a merge request; a reviewer
  agent reviews and leaves the review on the merge request (visible in the portal); the
  authoring agent merges after approval or when the round limit runs out ("to jest raczej
  detal workflow dla kazdego uzytkownika").
- The backend imposes no workflow: review on/off, round limit and merge rule are per-user
  settings of the CLI/agent setup.
- Needs: CLI `mr` commands over the existing `review` user ops; the agents' apikeys
  role lists them; author and reviewer are separate accounts (the phase plan checks that
  review refuses self-approval); merge from a client.
- Agent roles and keys (owner 2026-12-11): each agent role is its own account with its own
  apikeys role, e.g. `agent-implementer` (create MR, push, merge after approval or an
  exhausted round limit, tracker ops) and `agent-reviewer` (read MR, comment, approve,
  request changes; no merge, no MR create). The server roles are the hard limit; an
  agent's tool list is not (any agent with Bash can run the CLI). The agent definition
  (`.claude/agents/*.md`) names a CLI profile (`--profile reviewer`); the keys live in
  the CLI's user config outside the repo, one per profile; with no profile and no
  default the CLI refuses rather than use another account. This separates roles inside
  one harness session (claims stay per session), but only against mistakes: an agent
  that names another profile on purpose is not stopped, only the server roles bound it.
- Open question for the F1.8 research (owner 2026-12-13): different repositories may need different
  agent roles. Today an agent's per-repository rights come from its authz role on that repository or
  project, and its apikeys role is one global upper bound per key; the workflow rules (review on/off,
  round limit, who merges) are per-user CLI settings. Decide whether those rules move to a
  per-repository setting the CLI and review ops honour, and whether an agent role is just a
  per-repository authz role (no separate agent-type registry).
- Option for the F1.8 research (owner 2026-12-11): an asymmetric signing key per agent
  account, SSH style: the public key registered at the account on the server, the
  private key outside the repo with the CLI or a key agent, and the definition naming
  the key by its public key or fingerprint. The private key signs only a login
  assertion at accounts (a one-time challenge or `private_key_jwt`) and gets the
  standard 15-minute user JWT, so gateway, authz and the tracker keep today's single
  rail. Signing every request (timestamp/nonce) is rejected: a second auth rail in the
  gateway plus replay-nonce storage. It keeps the secret off the server, the repo and
  transcripts; it does not separate agents inside one session (the CLI cannot tell
  which subagent calls it). Unchecked whether accounts has `private_key_jwt` or a
  challenge login; if not, it is a new accounts login path with its own plan. F1.8 starts on apikeys keys with CLI profiles and decides
  on this once the research has priced it.
- **Merge (owner 2026-12-12):** the authoring agent merges locally like a human: `lore branch
  merge` in its working copy (Lore CLI, `lore-client/src/cli/commands/branch.rs`, conflicts
  resolved there), then a push to the target. `review` marks the merge request merged when that
  push reaches its source head (`docs/reference/lore.md` "Merge detection"; needs the event
  bridge; a squash is not detected). So the portal Merge button (`docs/todo/lore.md`) is not a
  prerequisite; a protected target needs `push-protected` for the agent's account.
- **Prerequisite (owner 2026-12-11; done 2026-12-13):** the feature-tracker row "Agent accounts
  (parent → agent)", lifecycle variant (relation, parent-managed agents, cascade on parent
  delete/disable, server-known `on_behalf_of`); hierarchical permissions are not required.
  Plain separate accounts are not enough once several humans run agents.
- Automatic (arrives with F1.9, not part of F1.8): the merge request links to items it names; findings still open when
  the round limit runs out become tracker items linked to the merge request.
- Invariants and tests: the CLI never merges without approval or an exhausted round
  limit; findings turned into items are idempotent per merge request.
- Applies to Lore repositories; this repo joins once F1.16 (formerly F1.6) has copied its history into Lore and new commits go to Lore, not through git support.

### F1.9 Automatic commit links (done 2026-12-13)
- Erratum (2026-12-13, landed): plan `2026-12-13-1500-tracker-f1-9-commit-links-plan.md`. A closing commit applies at once only on a default-branch push by a `pushed_by` with `write`; other pushes record an intent that a merge into the default branch applies (`write` for `merged_by_id`). `needs-decision` items are skipped, not closed with `decide`. Reference: `docs/reference/tracker-cli.md` Automatic links. The new subscription ids join the topic and subscription goldens at F1.14 (formerly F1.11). Not done: F1.12 commit provenance; the owner's fleet check.
- Step 4 (project → repository link) moved to F1.5 so its column lands before dogfood data exists. Once F1.16 (formerly F1.6) has copied swarog into Lore, commit links work for this repo too; the F1.16 import must keep commit messages verbatim (item keys in them become links).
- Expected steps:
  1. lore: keep the `RevisionItem.metadata` hash and decode the `message` key through
     `GetMetadata` (F1.0 answer 4); the phase plan proves the decode against the
     reference Lore before anything else.
  2. lore: `BranchPushed` and `BranchCreated` (the first push to a new branch emits only
     `BranchCreated`, `modules/lore/src/reconcile.rs:187`) gain an additive
     `#[serde(default)]` field with the new revisions' signatures and messages, from a
     walk of previous head..new head (new branch: from the fork point) done before the
     reconcile transaction. Bounded: at most 50 revisions and 1 KiB per message, with a
     `truncated` flag; samples, goldens and the public-api snapshot updated. Additive,
     so no DROP and no v2.
  3. tracker: subscribe to `lore.*`; item keys in a message link the item to the
     revision (`implemented-by`); a closing keyword changes the state (words and target
     state settled in the phase plan); merge request titles and descriptions link the same way through
     `review` events, which gain an additive `description` field (owner 2026-12-11).
  4. (moved to F1.5, decision H.)
- Invariants and tests:
  - Links idempotent under redelivery; an unknown key is ignored, not an error; the
    tracker never calls lore synchronously; boots without lore.
  - **Commit permissions:** a state change from a commit needs a known `pushed_by` who
    holds `write` on the item's project (`decide` for `needs-decision`); with
    `pushed_by` unknown or lacking the right, only the link is made. A key naming an
    item in a project not linked to the pushing repository makes no link (no probing of
    private projects).
  - A truncated message list never fails the push.
  - Automatic writes carry no `expected_version`: they apply to the current row and bump
    `version`, so a concurrent human edit then gets `Conflict` and reloads.
- Lane: core-implementer, top tier, one per step.

### F1.12 Commit provenance (added 2026-12-13, decision J; done 2026-12-13)
- Goal: the tracker knows who made which change, with which model and agent, for which task, and can search it
  through an index without asking Lore. Today a commit's trailers (`Co-Authored-By`, `Claude-Session`,
  `Kind`) and the plan step in its subject live only in the message text in Lore; F1.9 reads the message,
  extracts item keys and closing keywords, and drops it.
- Expected steps (the phase plan settles them):
  1. Trailer vocabulary: which trailers an agent commit carries (today `Co-Authored-By`, `Claude-Session`,
     `Kind`; new ones such as an agent type and a task are to be named in the plan), parsed by one pure
     function with bounds (count, key and value length).
  2. lore: the F1.9 push events carry, per new revision, the subject, `committed_by` and the parsed
     trailers next to the signature (`pushed_by` is already on the event). The schema rule (DROP + fresh boot)
     applies to any breaking change.
  3. tracker: a `tracker.commits` projection (repository, signature, branch, pushed_by, committed_by, time,
     subject, trailers as `jsonb` with a GIN index, plus columns for model, session, kind and task), joined to
     `tracker.links` by signature; read ops to list by actor, model, kind, task or item.
  4. The account is the trusted source: `pushed_by` is checked by Lore; the model and agent type of an agent
     account come from `accounts` (through its contract or events), and a trailer only adds detail. A
     trailer that disagrees with the account is stored as given and marked as declared.
- Invariants and tests: the tracker never calls lore synchronously; redelivery writes no duplicate row; a
  trailer past its bounds is cut or dropped, never fails the push event; no backfill of revisions pushed
  before the phase lands.
- Lane: core-implementer, top tier, one per step.
- Done 2026-12-13 (plan `2026-12-13-1830-tracker-f1-12-commit-provenance-plan.md`, steps 1-7). Decisions that replace the
  expected steps above: model and agent type are declared per commit in trailers (`Co-Authored-By` or `Model:`, `Agent:`,
  `Task:`, `Kind:`, `Claude-Session:`), stored as declared and not checked against the account (nothing is stored per
  account); `pushed_by` is the only verified field. Lore's events carry `committed_at`, `committed_by`, `created_by` and a cut
  that keeps the last paragraph; tracker parses the trailers (`trailers.rs`) and writes `tracker.commits`, keyed on
  (repository, signature), in the link transaction. A `lore-revision` link is `<repository>:<signature>`. New item type
  `task`; read op `tracker.commits`, CLI `tracker commits`; `tracker lore --` signs commits. Reference:
  `docs/reference/tracker-cli.md`, open limits `docs/todo/tracker.md`. F3 note: a plan step heading carries the task key,
  `part-of` ties a task to exactly one plan, and `addresses` is many-to-many.

### F3 Documents (done 2026-12-14; portal part in F1.13)
- Plan: `docs/plans/2026-12-13-2100-tracker-f3-documents-plan.md` (steps 1–8 landed 2026-12-14, `520cf526`..`03124701`).
- Decision K: the backend and the CLI `doc` commands ran right after F1.12, before F1.13 (formerly F1.10); agents need plans and
  steps in the tracker to follow the workflow. The portal Docs tab and the document page live in F1.13; F1.14
  covers F3 in splitproof.
- Plans, research and reference as first-class objects (object kind `document` in the F1
  link table, no new link mechanism) with types from the vocabulary, `version` OCC on
  edits, provenance (`on_behalf_of`, `model`), and `decision` records linkable to
  documents as well as items; optional, never required for an item. One document can
  address many items. Portal Docs tab; a document page aggregates its items (state
  counts, done/total) and their commits; an item page lists its documents. CLI `doc`
  commands.
- Automatic: item keys named in a document's text link the document to those items
  (`addresses`), refreshed on every save; a commit naming a plan (`(<plan-slug> step N)`,
  the subject format this repo already uses) links the commit to that plan.
- Invariants and tests: a re-save removes `addresses` links whose key left the text and
  keeps manual links; the link-visibility rule of F1.2 holds for documents.

### F1.13 Portal views (formerly F1.10; done 2026-12-14)
- Done 2026-12-14 (plan `2026-12-14-1335-tracker-f1-13-portal-views-plan.md`, steps 1a–8): added signed-in read ops (`itemHistory`, `itemComments`, `itemLinks`, `projectByRepository`), key-or-UUID project lookup, 11 `public*` `auth = "none"` ops, portal tracker client/policy parity (`SWAROG_PORTAL_API_POLICY`), UI mockups and templates for `/tracker`, `/tracker/new`, `/tracker/my-agents`, `/t/{key}/*` (items, detail, settings, docs), unconditional `optional_session` + `anonymous_limiter` public browsing, `markdown::render_plain`, and conditional repository Issues/Docs tabs on `/r/{id}`. Goldens, `public-api-baseline` and split proof run in F1.14. Reference: `docs/reference/lore-portal.md`.
- Decision K: also the F3 portal part (Docs tab, document page with its items and commits, an item page listing
  its documents).
- The Lore review plan it waited for landed (eace8030, 183f58e8).
- Schema (research 2026-12-13): no tracker schema change. Every view reads existing tables (`projects`, `areas`, `items`, `item_history`, `comments`, `links`, `decisions`, vocabulary); missing are only read ops over them (item history, comment/link paging past `MAX_SHOWN`=200, public variants of `areas`, `vocabulary` and `decisions`). The repository setting and the repo Issues tab use the F1.5 column.
- Expected steps: (1) mockups in `UILayout/portal/` (owner sees them first); (2) portal
  typed client and serde types; (3) `fake_gateway` routes and tracker ops in
  `SWAROG_PORTAL_API_POLICY` with the policy test; (4) Tracker nav, project list, item
  list with filters and pagination, plus "My active agents" (`claimed_for = me`) view
  with model, lease expiry and one-click claim release; (5) item detail (fields,
  provenance `model`/`on_behalf_of`, decision records, history, links grouped by kind,
  Lore commits linking to the revision page, comments), create/comment/state/decide forms
  (CSRF + `expected_version`); (6) project settings (areas, members, visibility,
  repository) and the repo Issues tab; anonymous browsing through the F1.2 public ops
  with the portal API key alone (not `PORTAL_PUBLIC_CLIENT_ID`).
- Invariants and tests: the policy test compares the portal op list to `trackerapi`;
  anonymous pages never show a private project; a refusal shows the server's message
  (400/409 text), not a generic error.
- Lane: core-implementer for client and handlers, mockup-implementer sonnet for templates.

### F1.14 Split proof (formerly F1.11; done 2026-12-14)
- Done 2026-12-14 (plan `2026-12-14-2135-tracker-f1-14-split-proof-plan.md`, commits `d0edc18a`, `61d4f87f`, `c8489b4a`, `3e585401`, `0a656f2c`): extended `FakeLore` (`tools/splitproof/src/lorehub_bridge_checks.rs`) with `StorageService::get` metadata blobs, `RepositoryService::repository_get`, and `NotificationService::subscribe` push notifications; added `[TR1]`–`[TR8]` (`tracker_checks.rs`, `tracker_bridge_checks.rs`) and `[TA1]`–`[TA3]` (`tracker_admin_checks.rs`) in both split and monolith parity (`m`); blessed one-shot F1 baselines/goldens (`drawn_orders.txt` in `0a656f2c`, with `trackerapi.txt`, `contracts.txt`, and `input-fields.golden.tsv` at HEAD); `split-proof`, `public-api`, `topiccheck`, `contract-golden`, `conformance`, `fortress`, `admincheck`, and `tracker_cli` e2e (`cmd/server/tests/tracker_cli.rs`) green. C# client (`csharp-client`) and Weles (`weles/`, Decision D) out of scope.
- Covers F1.5, F1.8, F1.9, F1.12, F3 and F1.13 as well.
- Named `tools/splitproof` assertions through gateway-svc with the seeded `tracker`
  apikeys role key, DB-verified: create with structured duplicate candidates and
  override, OCC stale-version conflict, state preconditions (incl. `on_behalf_of` never
  granting `decide`), decision record write, claim lease + `claimed_for` release, member
  grant and last-admin refusal, private-project refusal, anonymous public read,
  user-deletion purge, and a push on lorehub-svc that becomes a link in tracker-svc (the
  at-risk cross-process path). The `FakeLoreServer` harness
  (`tools/splitproof/src/lorehub_bridge_checks.rs`) learns to serve revision
  metadata with a message; the vocabulary page through admin-svc (`tools/splitproof`, as
  `apikeys_admin_checks.rs`). Once F1.5, F1.8, F1.9, F1.12, F3 and F1.13 code is final.
- Goldens and verifyctl run once here at the end of F1 (decision F).
- Lane: test-author, top tier.

### F1.15 Deploy (formerly F1.7)
- Decision L (2026-12-14): runs before Swarog in Lore (F1.16) so the test host already has
  tracker, the widened portal policy and agent accounts before importing swarog and committing to it.
- A redeploy of the test host with `profile-lorehub` and the widened `lore-portal` apikeys policy; agent accounts
  per role (implementer, reviewer) and CLI profiles for the owner.
- No new code expected. Goldens and verifyctl already ran in F1.14 (decision F), not here.

### F1.16 Swarog in Lore (formerly F1.6)
- Plan: `docs/plans/2026-12-13-1245-tracker-f1-16-swarog-in-lore-plan.md` (approved 2026-12-15).
- Owner 2026-12-13: swarog is copied into Lore so agents work on it where F1.8 and F1.9
  apply. A small tool copies the git history into a Lore repository so both start at the
  same point; after that every commit goes to both Lore and git. Git stays the fallback
  if Lore has to be wiped.
- Shape (revision 2, owner 2026-12-15): `tools/lore-import` replays the first-parent history of `master`
  one commit at a time through the plain `lore` CLI (`stage`, `commit`, `push`), with the git sha and author date
  in a trailer of the Lore message; it resumes from the newest trailer. The copy runs in the swarog folder, which is
  the Lore instance. Landed 2026-12-15: 4257 revisions, 2 commits skipped as no change Lore can see; `SWG` linked.
  Reference: `docs/reference/lore-import.md`.
- Open question (deferred by the owner 2026-12-15, "zdecydujemy pozniej po kilku eksperymentach"): whether new
  commits reach Lore by hand or by re-running the tool. Interim: manual, the rule in
  `.agents/shared/core-rules.md` **Lore copy of each commit**.
- Invariants and tests: a re-run copies nothing new; a copied revision carries the git
  message byte for byte.

### F2 Milestones, Roadmap view, dedupe job (done 2026-12-19)
- Built by `docs/plans/2026-12-18-2215-tracker-f2-milestones-plan.md`; the job runs hourly and rescans a project every 7 days (not weekly on a fixed day), and its pair list is for project admins.
- Milestones per project (object kind `milestone`, linked through the F1 table),
  portal Roadmap tab. Weekly likely-duplicate pair list driven by `scheduler`, shown to
  the owner; merge = state `duplicate` + link, moving links and comments.
- Invariants and tests: a milestone's done/total counts only items the caller can read;
  the dedupe job is idempotent per week and never merges on its own; a merge moves every
  link and comment in one transaction.

### F4 Discussions and notifications
- Discussions (threads not tied to an item); `tracker.*` durable events consumed by
  `notifications` (and optionally `audit`).
- Invariants and tests: events published in the writing transaction (outbox); a
  notification never names an item the recipient cannot read; the split proof covers one
  event crossing tracker-svc → notifications-svc.

### F5 Import Swarog's own tracking
- Owner 2026-12-13: blocks nothing; off the critical path, after F4 or whenever useful.
- A one-shot import of `docs/todo` (and later plans) into a tracker project. The F5 plan
  names which source is authoritative from the day of import; the markdown TODO rule
  changes only by owner decision.
- Invariants and tests: re-running the import creates nothing new (keyed by source path
  and title); every imported item links back to its source file.

## Risks
- Two writers for delegation: owner/delegate stay item fields only; authz holds only
  permissions.
- Portal type drift: portal cannot import `api/tracker`; F1.13 (formerly F1.10) adds a test comparing the
  portal policy to `trackerapi` ops, as for lorehub.
- A vocabulary or schema change after release follows wipe (DROP + fresh boot).
- `pg_trgm` lives in schema `tracker`; an extension exists once per database, so another
  module wanting it later would need its own answer (cross-schema calls are banned), and
  `DROP SCHEMA tracker CASCADE` must not break anyone else.
- The commit-message decode (F1.9 step 1) reads a Lore metadata format swarog has never
  parsed; if it fails, option 1 needs a loreserver read and goes back to the owner.

## Not checked
- The items the F1.0 findings doc lists as not executed.
- Whether the demoseed client simulator must cover tracker ops ("every public op") and
  whether a gate enforces it: F1.2 plan.
- `ready` across projects (needs the caller's projects from authz) and its cost: F1.2
  plan.

## Owner decisions from the plan review (approved 2026-12-10)
- **A. Deleted user's comments/history:** keep the rows, author shown as "deleted user"
  (items stay readable).
- **B. Who edits per-project areas:** the project admin (authz `admin`) via
  user ops and the portal; the operator edits only global vocabulary.
- **C. Deployment:** `tracker` in `profile-lore` (and default features).
- **D. Weles is out of scope (owner 2026-12-11):** no tracker work plans, fixes or verifies
  anything under `weles/` (the fleet toml, the manifest, weles gates). Its gaps, such as
  review-svc missing from `weles/fleet.split.toml`, are not leftovers.
- **F. Goldens and verifyctl (owner 2026-12-12):** no phase plan blesses goldens or runs
  verifyctl; both run once after F1 is finished.
- **G. F1.8 early (owner 2026-12-12; phase numbers as of revision 5):** F1.8 starts as soon as it can be used, for dogfooding.
  Agent accounts land before it, before dogfooding starts: once agents use the tracker the
  data is kept and schema changes become migrations, not `DROP SCHEMA` (superseded: the DROP
  rule stays, owner 2026-12-12; order replaced by H). Order: F1.3 → agent
  accounts → F1.4 → F1.8 → F1.9 → F1.11 → F1.10. Owner 2026-12-12 (F1.4 plan approval): the portal
  "my agents" page comes right after F1.4, before F1.8.
- **H. Dogfooding order (owner 2026-12-13, replaces G's order):** F1.5 dogfood prep → F1.6
  swarog in Lore → F1.7 deploy → F1.8 → F1.9 → F1.10 → F1.11 → F2-F4; F5 "nie blokuje
  niczego". Swarog is copied into Lore and committed to both Lore and git ("na wszelki
  wypadek, jakby sie nam jednak lore wywrocilo i trzeba bylo wipe zrobic"). F1.8 "jest
  istotny bo to glowny pokaz tego ze dziala". The schema rule stays DROP + fresh boot
  until the owner switches it; the one known tracker column (repository) moves to F1.5 so
  it lands before dogfood data.
- **I. F1.8 first (owner 2026-12-13, replaces H's order):** "dobra zaczniemy od f1.8 i potem
  f1.9 i moze f1.10 deploy i mirror nie sa az takie wazne." Order: F1.5 → F1.8 → F1.9 →
  F1.10 → F1.11 → F1.6 → F1.7 → F2-F4; F5 unchanged. F1.6 (a one-shot copy of the git
  history into Lore, new commits made from this directory) and F1.7 (deploy) wait; their
  plans stay parked. F1.8 and F1.9 work on any Lore repository.
- **J. Commit provenance as its own phase (owner 2026-12-13):** "nie, dopisz do do radmapy, zrobimy to jako
  kolejny plan." Storing who made which change (account, model, agent type, task) and searching it is F1.12, the
  plan after F1.9, not part of the F1.9 plan. Order: F1.5 → F1.8 → F1.9 → F1.12 → F1.10 → F1.11 → F1.6 → F1.7 →
  F2-F4; F5 unchanged.
- **K. Documents before the portal (owner 2026-12-13, replaces J's order):** "punkt f3 jest za daleko bo bez
  niego agenty nie beda dzialac z naszym workflow"; "przepisz". Order: F1.5 → F1.8 → F1.9 → F1.12 → F3 (backend
  and CLI) → F1.10 (with the F3 portal part) → F1.11 → F1.6 → F1.7 → F2 → F4; F5 unchanged.
- **L. Deploy before Swarog in Lore and sequential open numbering (owner 2026-12-14, replaces K's tail order):**
  "ten F1.7 to powinien byc przed Swarog w lore, bo jak nie ma deploya to nie ma na co robic commitow";
  "ok popraw te roadmape i popraw numeracje". Done phases keep their numbers (`F1.0`–`F1.5`, `F1.8`, `F1.9`,
  `F1.12`, `F3` backend/CLI); open F1 phases renumbered sequentially in execution order: `F1.13` Portal views
  (was `F1.10`), `F1.14` Split proof (was `F1.11`), `F1.15` Deploy (was `F1.7`), `F1.16` Swarog in Lore
  (was `F1.6`). Remaining order: F1.13 → F1.14 → F1.15 → F1.16 → F2 → F4; F5 unchanged.
- **E. Red self-checks between steps (owner 2026-12-11):** a list or test that is red
  between steps of a plan (an svc without its checkmodules entry, say) is fine until the
  plan ends. It is neither a finding nor a reason to reorder steps.
