# Lore "My repositories": repository management in the portal

Status: done (approved by the owner 2026-12-09, "ok zaczynaj"; Step 13 happy path checked live 2026-12-10)

Parent: `docs/plans/2026-11-24-0004-lore-integration-roadmap-plan.md`, Step 12b, without visibility in the admin (done in
`docs/plans/2026-12-09-1840-lore-anonymous-browsing-plan.md`) and without rename (decision 3).

## Context

**Requested outcome (owner, 2026-12-09):** "dobra to chyba mozemy isc pokolei" — the next roadmap item, 12b: from the
portal a signed-in player creates repositories, manages members, branch protection and visibility, and deletes
repositories; operators configure a default global role for new users. The deferred list columns and the lock icon
on the signed-out not-found page (`docs/todo/lore.md` Known limits, lore-anonymous-browsing step 5b) land here.

**Owner decisions (2026-12-09, "ok niech bedzie z rekomendacjami", then "niech bedzie b"):**
1. The portal's OIDC client gets audience `swarog`. The portal holds one Swarog player token per session and calls
   player `#[http]` ops through the gateway with an apikeys key. The per-repository token exchange is unchanged
   (`modules/accounts/src/web/token.rs:319` checks the subject against the client's own audience). The signed-in
   repository list moves from gRPC `RepositoryList` (`portal/src/lore/browse.rs:80`) to a new lore player op; the
   anonymous list is unchanged. The existing portal client is recreated, no bridge. Rejected: the gateway accepting
   the `lore-cli` audience; minting `swarog` tokens by exchange or dual-audience tokens; bespoke lore HTTP routes.
2. Create and delete act as the player, never as the bridge client, with no registry+loreserver dual-write. Mechanism
   (b), an intent record: the lore op checks the player's rights, writes a short-lived intent row (repository id,
   action, player, name, expiry), then calls loreserver with the bridge token; `register`/`unregister` honour an
   intent only when the caller is the bridge client, and then act as the player (creator grant, `registered_by`,
   the event's `by`). Rejected: accounts minting player tokens for the bridge.
3. Rename is out (loreserver v0.15.0 answers UNIMPLEMENTED); it stays a todo item.
4. A new catalog action `set-protected`, held by the `admin` preset. The protection form sets or clears protection
   on a named branch; no current-state list (loreserver has no read-back).
5. Members: a caller grants a preset role only at or below their own preset level, `viewer < developer < lead <
   admin`; a role holding `owner` (the `admin` preset, and the creator role) and every non-preset role need the
   caller to hold `owner`. Managing members needs `admin` or `owner`. Members are named by handle, never by id.
   Made precise in Step 4b: the caller's level is the highest preset whose STORED actions are all among the caller's
   held actions on the repository (global ones included), so an edited preset or a custom role is judged by what it
   holds, not its name; Change role and Remove need the caller's level at or above the holder's current role, and a
   holder with `owner` needs the caller to hold `owner`; the last holder of `owner` on a repository cannot be
   removed or demoted (GitHub behaviour; the repository is deleted instead).
   (Presented to the owner as "viewer < writer < admin < owner"; the preset names in `modules/lore/src/catalog.rs:30-35`
   are viewer/developer/lead/admin and "owner" is an action held by `admin` and the creator role.)
   **Erratum:** Changed 2026-12-09 by the owner: no levels; the subset rule: managing members still needs `admin` or
   `owner` on the repository (global included), and a caller gives a role, changes a member from role A to role B, or
   removes a member of role A only when every stored action of each role involved (the given role; A and B; A) is
   among the caller's held actions on the repository (global included). Custom roles follow the same rule; no
   preset-name, position or owner special case. The last holder of `owner` still cannot be removed or demoted.
   **Erratum:** the last owner is counted among players only; service clients do not count (owner 2026-12-09).
6. Default global role: lore subscribes to `player.registered` (non-guest) and `player.promoted` and grants the
   operator-configured global role on kind `lore`; typed env config; no backfill of existing accounts, no guests.
7. The installer creates an apikeys role `portal` limited to the lore player ops and a key, written to
   `portal.env` as `PORTAL_API_KEY` with the gateway URL.

**Exclusions:** rename; the "Open merge requests" column (needs review ops in the portal's role; it lands with Step 13,
review in the portal); the C# client; weles; admincheck; loreserver changes; anonymous CLI clone.

### Overlap (why extend, not build)

- **Op shape:** review's player ops are the precedent: `#[rpc(prefix = "review")]` with `#[http]` and `Identity`
  (`api/review/api/src/lib.rs:200-215`), glue in `api/review/rpc`, contributions in `modules/review/src/lib.rs:216-231`
  (SLOT, BINDING_SLOT, LOCAL_SLOT, EDGE_SLOT, DESCRIBE_SLOT). `api/lore/api` and `api/lore/rpc` already exist (they carry
  wire-only `loreapi::Revisions`); the player trait joins them.
- **Split front door:** review reaches the gateway through an `AddrClass::Edge` spec (`cmd/gateway-svc/src/addrs.rs:235-243`)
  and `describe_peer` (`cmd/gateway-svc/src/lib.rs:173-182`). lore already has a `GrpcPassthrough` spec
  (`addrs.rs:266-273`, `LORE_HTTP_ADDR`); an Edge spec feeds `with_peer_set` and a passthrough feeds
  `with_grpc_passthrough` (`addrs.rs:366-384`), separate maps, so a second spec for provider `lore` (`LORE_EDGE_ADDR`)
  is a new row, not a conflict.
- **Members:** the admin Access tab already does checked grant/change/remove by holder through `AuthzWrite::grant_checked`
  / `revoke_checked` (`modules/lore/src/admin.rs:704-794`), resolving handles through `accountsapi::Directory`. The
  player ops reuse those calls; only the level rule and the caller's own authorization are new.
- **Create/delete transport:** `client.create_repository` (`modules/lore/src/client.rs:211-231`, bridge token) is what
  the admin's New repository uses (`admin.rs:437-455`); delete is a new client call beside it. `register` /
  `unregister` (`modules/lore/src/service.rs:119`, `:146`) are extended, not paralleled; `delete_pending` and
  `REGISTRATION_PENDING` already handle an interrupted create.
- **Protection transport:** the admin's protection form (`admin.rs:524-588`) calls the bridge client's
  BranchProtect/Unprotect (`client.rs:193`); the player op reuses that call.
- **Visibility:** the admin's checked grant/revoke of `public-viewer` to `LORE_PUBLIC_CLIENT_ID` (Step 4 of the
  anonymous-browsing plan) is reused as the player op's write.
- **Default role:** wallet's starter grant on `player.registered`/`player.promoted` (`AfterRegistration`) is the
  subscription precedent; the "Can create repositories" switch's checked global grant is the write.
- **Portal:** today it reaches Swarog only through OIDC and loreserver only through gRPC (archcheck rule 24 restricts crate
  dependencies, not HTTP calls); the op client is hand-written JSON over HTTP in `portal/`.

## Invariants

- **I1.** Every rule is enforced in lore over `authzapi` kind `lore`; the portal only renders what the ops answer.
- **I2.** The actor of a portal create or delete is the player: the creator grant, `registered_by` and the
  `lore.repository_changed` `by` name the player, never the bridge client.
- **I3.** `register`/`unregister` honour an intent only from `LORE_BRIDGE_CLIENT_ID`, only for a live intent matching
  the repository id, the action and (for create) the name; any other caller is authorized as itself, as today. An intent
  never grants anything by itself: the op checked the player's rights before writing it, `register` re-checks
  `create-repo` on the player and `unregister` re-checks `owner` on the player (the bridge's own global creator role
  holds `owner`, so without the re-check a revoke between the op and the callback would be ignored).
- **I4.** The registry row is written only by loreserver's callback; the op writes only the intent (no dual-write).
- **I5.** A member write never lets a caller grant above their own level (decision 5); every member write is checked
  against the state the portal showed (grant_checked/revoke_checked), a changed state answers a reload message.
- **I6.** Both topologies: every op is reachable through gateway-svc in the split (Edge spec + describe), and every
  piece it calls is an existing wire op or lore's own table.
- **I7.** Another player's private repository is NotFound, never Forbidden, for every op (no existence oracle).
- **I8.** Without a bridge configured the create, delete and protection ops answer Unavailable; members, visibility and
  list still work.

## Steps

### Step 1: Mockups

- (a) `UILayout/portal`: `repo-new.html` (New repository: name, description, Public/Private radio, Create; error
  states); a **Settings** tab on the repository page (`repo-settings.html`) with three panels: **Members** (handle,
  role, Change role / Remove, Add member by handle with a role choice limited to what the caller may grant), **Branch
  protection** (branch name, Protect / Unprotect, the note that current state is not shown), **Visibility**
  (Public/Private) and a **Danger zone** (Delete, confirmed by typing the name); a **New repository** button on
  `repositories.html`; the Settings tab shown only to holders of `admin` or `owner`. READMEs follow.
- (b) First: steps 9 and 10 implement these mockups.
- (c) Data shapes only from this plan; no rename control.
- (d) `[mockup-implementer]`, sonnet.

### Step 2: catalog action and default global role

- (a) `modules/lore/src/catalog.rs`: `set-protected` joins `ACTIONS` (ten) and the `admin` preset. lore config
  `LORE_DEFAULT_GLOBAL_ROLE` (optional, blank = unset, format check at `init`). Two subscriptions,
  `AfterRegistration`: non-guest `player.registered` and `player.promoted`, each granting the configured global role
  through the checked global grant expecting none; a player who already holds a global role on `lore` (any) is left as
  is (idempotent on redelivery). Unset config: no grant. Topic consumption added to the topic table/topiccheck.
- (b) Before step 4c (protection op checks the action).
- (c) Guest flag: `PlayerRegistered.provider` (`api/accounts/events/src/lib.rs:29-33`). Write:
  `grant_global_checked` expecting none (`api/authz/api/src/lib.rs:454`); only its expected-none Conflict
  (`api/authz/api/src/lib.rs:105`) reads as "already holds a global role", every other Conflict is an error. A
  configured role that is not declared on kind `lore` is checked in `start` behind a `/readyz` check
  (`lore-default-role`, red while missing) and the handler logs and acknowledges instead of failing every delivery
  forever. Tests: grant on non-guest registered; none on guest registered; grant on promoted; redelivery no-op;
  existing global role kept; unset config no grant; missing role → ack + red check; authz unavailable → handler
  error (plane retries).
- (d) `[core-implementer]`, opus, effort medium.
- Errata (step 2 implementation): a deleted player (Conflict `PLAYER_DELETED`, NotFound `UNKNOWN_PLAYER`) is
  acknowledged with a log, not an error: retrying it could never succeed and would stall both subscriptions for every
  later player. An unknown role is acknowledged only once lore's own roles declaration (`lore-catalog`) has landed;
  before that it fails the delivery, so a delivery racing the boot declaration is retried, not lost. `set-protected`
  is also in the resource server's actions (every action but `create-repo` is), so repository tokens carry it;
  loreserver matches the actions it knows and ignores the rest.

### Step 3: intent records in register/unregister

- (a) `lore.repository_intents(repository_id, action create|delete, player_id, name, expires_at)`, additive table.
  `register`: caller `Client(LORE_BRIDGE_CLIENT_ID)` with a live create intent for (id, name) → the player is the
  effective principal for the `create-repo` check, the insert, the creator grant, `registered_by` and `by`; the intent
  is deleted inside `mark_granted`'s transaction (`service.rs:331-341`); `undo_insert` keeps it, so a repeated
  callback within the expiry after a failed grant still registers as the player. The expiry
  (10 minutes) gates only the FIRST insert: a repeated callback on a pending row honours that id's intent whatever its
  age, so an interrupted grant cannot leave a row stuck `REGISTRATION_PENDING` for the bridge
  (`service.rs:300`). `unregister`: a live delete intent for the id → re-check `owner` on the player, `by` is the
  player; the intent is deleted with the row. The bridge client calling `unregister` with no live delete intent is
  Forbidden: it never deletes as itself, since its global role holds `owner`. The daily `lore-events-prune` fire deletes expired intents that have no
  pending row.
  New `client.delete_repository` beside `create_repository` (`client.rs:211-231`).
- (b) Before step 4a.
- (c) Tests: bridge + intent → player grant and `by`; bridge without intent → as today (bridge is the actor); another
  client with a matching intent → ignored; expired intent on a first insert ignored; expired intent on a pending repeat
  honoured; name mismatch ignored; repeated callback idempotent; delete intent sets `by`; delete intent for a player
  whose `owner` was revoked → refused; an expired delete intent or none → the bridge's unregister is Forbidden; a
  failed grant keeps the create intent and a repeat within the expiry registers as the player; prune keeps intents of
  pending rows.
- (d) `[core-implementer]`, opus, effort medium.

### Step 4: lore player ops

- (a) **4a** `api/lore/api`: `#[rpc(prefix = "lore")]` player trait with `#[http]` POST ops and `Identity`, glue in
  `api/lore/rpc`, contributions in `modules/lore/src/lib.rs` as review does: `list` (the caller's readable granted
  repositories plus, per row, the caller's actions summary), `create(name, description, public)` (checks global
  `create-repo`, writes the intent, calls loreserver; `public` grants `public-viewer` to the anonymous client after
  the registry answers; with `LORE_PUBLIC_CLIENT_ID` unset `public` is refused up front as Invalid; when the
  repository is created but the visibility grant fails, the repository stays private and the answer says so),
  `delete(repository, confirm_name)` (needs `owner`).
- **4b1** `members(repository)` (holders by handle and role, and the roles the caller may grant) and
  `add_member(repository, handle, role)`; **4b2** `change_member(repository, player, role, shown_role)` and
  `remove_member(repository, player, shown_role)`; decision 5 as made precise there, and I5.
- **4c** `protect(repository, branch, protected)` (needs `set-protected`), `set_visibility(repository, public,
  shown_public)` (needs `owner`; refuses as the admin toggle does when `public-viewer` is missing or widened).
- (b) After steps 2 and 3. 4a before 4b1, 4b2, 4c.
- (c) Unit tests per op, each rule's refusal included (I5, I7, I8). Gates in every sub-step for its ops:
  `opscatalog-gen` regenerated (`codegen-freshness`); `DEV_CLIENT_POLICY` (`modules/apikeys/src/lib.rs:111-125`,
  test `modules/apikeys/src/tests.rs:103`); `tools/conformance/src/policy.rs` rows with CapCase probes in a new
  `modules/lore/src/conformance.rs` (review precedent, commit `508fbd39`), the lore entry (`policy.rs:2044`) gaining
  any new env var; the `topiccheck` golden (`tools/topiccheck/src/golden.rs:293`); the public-api baseline. Each
  sub-step one commit.
- Errata (step 4a implementation): `modules/lore/src/conformance.rs` already existed (the `loreapi::Revisions` and
  admin-invoke probes), so 4a extends it with the player probes rather than creating it. The topiccheck golden needed
  a `loreapi::player_rpc` entry (its rpc-module hand-list refused the run without it) and a re-bless of
  `docs/reference/contract-golden/contracts.txt`; the `apikeys` test at `tests.rs:103` derives from the ops
  catalog and needed no edit.
- Errata (step 4b1 implementation): `members` lists player holders only; a service client holding a role on the
  repository (the anonymous client included) has no handle and stays on the admin Access tab. "Managing members needs
  admin or owner" reads as holding the `admin` or the `owner` action there, global ones included. A role holding
  `owner` is judged by its actions, so authz's creator role (whatever the kind's stored creator role is) needs `owner`
  like any other.
- Errata (step 4b2 implementation): `player` is capped at `loreapi::MAX_PLAYER_ID_BYTES` (64, pinned to
  `authzapi::MAX_PRINCIPAL_ID_BYTES`); empty is Invalid too. The per-repository serialization is a transaction-scoped
  `pg_advisory_xact_lock(MEMBERS_LOCK_NS, hashtext(repository))` on a pooled transaction (review's
  `lock_repository_tx` precedent), not a session lock: a cancelled call drops the transaction and the lock with it. It
  is taken before `managed()`, so the caller's standing is read under it too. The last-owner count takes every
  resource-level holder whose role holds `owner`, a service client included; global holders never count.
- (d) `[core-implementer]`, opus, effort medium, one per sub-step.

### Step 5: gateway-svc split wiring

- (a) `LORE_EDGE_ADDR` `AddrClass::Edge` spec for provider `lore` and `describe_peer` for lore (lore-svc already
  serves `EDGE_SLOT`, `modules/lore/src/lib.rs:296`); `("LORE", 9019)` in the hand list
  `tools/processctl/src/fleet.rs:985-999` and its `fleet_tests`; weles's gateway resolves by asking
  (`weles/fleet.split.toml:276-284`), so no weles change.
- (b) After 4a.
- (c) `cmd/gateway-svc/src/addrs_tests.rs:48,119` rows for the new spec.
- (d) `[core-implementer]`, opus, effort medium.

### Step 6: apikeysctl

- (a) New `tools/apikeysctl` (apikeys roles and keys exist only on the admin page today; the installer builds only
  `adminctl accountsctl authzctl`, `scripts/lore-install.sh:169,176`): `create-role` (insert-if-absent, policy checked
  with the store's `validate_policy`) and `create-key` for a role, the secret written to stdout or a file, never argv
  or logs; adminctl/authzctl are the CLI precedent.
- (b) Before step 8.
- (c) Tests: role insert-if-absent, invalid policy refused, key created once and its digest stored, secret never in argv.
- (d) `[core-implementer]`, opus, effort medium.

### Step 7: portal op client and signed-in list

- (a) `portal/src`: config `PORTAL_API_KEY` + `PORTAL_GATEWAY_URL`, REQUIRED whenever login is configured (with the
  portal client's audience `swarog`, lore's gRPC refuses the login token, `modules/lore/src/grpc.rs:69-79`); a
  JSON-over-HTTP op client sending `X-Api-Key` and the session bearer, mapping 401/403/404/409/503; the signed-in
  list from `lore.list` merged with the public list as today; the signed-in gRPC `RepositoryList` call
  (`portal/src/lore/browse.rs:80`) deleted; secrets never logged.
- (b) After step 5. Before step 8: the installer's audience change breaks signed-in browsing on any portal without
  this step.
- (c) Before writing, confirm the gateway verifier accepts a player token whose `client_id` is a confidential client
  (`modules/gateway/src/verifier.rs`). Tests with a fake gateway: headers set, status mapping, list merge, missing
  config refused at start when login is configured.
- (d) `[core-implementer]`, opus, effort medium.

### Step 8: installer

- (a) `scripts/lore-install.sh`: the PORTAL client with audience `swarog` (an existing `lore-cli` one is reported and
  must be deleted by the operator: the installer never edits a client); `apikeysctl create-role portal` with the
  policy entries of every Step 4 op (`lore.list`, `lore.create`, …) and `create-key` once, written to `portal.env`
  as `PORTAL_API_KEY` with `PORTAL_GATEWAY_URL`; a `LORE_DEFAULT_GLOBAL_ROLE` question (default `repo-creator`,
  blank = none). `docs/reference/lore.md` / `lore-portal.md` setup text, which stops saying the portal's login client
  uses `LORE_LOGIN_AUDIENCE`.
- (b) After steps 4c, 6 and 7.
- (c) A run against a scratch env on the local fleet.
- (d) `[core-implementer]`, sonnet, effort medium.

### Step 9: portal views — create, settings, delete

- (a) New repository page, the Settings tab (members, protection, visibility, danger zone) per Step 1, CSRF on every
  POST, errors rendered from op answers.
- (b) After steps 1 and 7.
- (c) Template/handler tests per form.
- (d) `[mockup-implementer]`, sonnet (routes and handlers `[core-implementer]` opus if a handler needs logic beyond
  form→op→render).

### Step 10: list columns and not-found icon

- (a) `repositories.html` columns Last push (branch heads, newest) and Locks (lock `Query` count) per repository via
  the per-repository token, filter by name and sort by last push; Open merge requests stays out (exclusions);
  the signed-out not-found lock icon and panel head. Closes the two lore-anonymous-browsing step 5b todo items.
- (b) After steps 1 and 7.
- (c) Tests for the column values and the sort.
- (d) `[mockup-implementer]`, sonnet.

### Step 11: split proof

- (a) splitproof: the lore player ops answer through gateway-svc in the split (`list`, `members`, `add_member`,
  `set_visibility` without a loreserver; `create` answers Unavailable without a bridge — I8).
  Also update `tools/splitproof/src/lore_checks.rs`: `ACTIONS` gains `set-protected` (ten entries, matching
  `modules/lore/src/catalog.rs` after step 2's 6b270c47), and "nine" becomes "ten" in its header and `[LO1]`
  (found by the step 2 review: `[LO1]` is red in both topologies until then).
- (b) After step 5; after code is final.
- (d) `[test-author]`, opus, effort medium.

### Step 12: docs sweep

- (a) `.claude/rules/domain-modules.md` lore entry (player ops, intents, default role, set-protected),
  `docs/reference/lore.md`, `lore-portal.md`, `docs/roadmap/feature-tracker.md`, todo moves (rename stays open; the
  two step-5b items closed by step 10); the lore entry's "no player op" and "nine actions" corrected.
- (d) `[docs-writer]`, sonnet.

### Step 13: deploy and owner check

- (a) Hetzner with profile-lore: recreate the portal client (asks the owner first), add `set-protected` to the stored
  `admin` role on the authz page (declare_roles leaves stored roles as they are; the creator role is full-catalog,
  `api/authz/api/src/lib.rs:91-93`, and picks it up itself), installer steps for
  the key and default role, then the owner checks create/members/protection/visibility/delete live.
- (d) main session; owner check.

## Errata 2026-12-09: plan review after Step 4 (owner-approved)

- **Step 4b3 (new, owner decision after the 4b2 review):** the last-owner rule moves into authz. 4b3a: `AuthzWrite::grant_checked`/`revoke_checked` gain `keep: Option<action>`; authz refuses (`LAST_HOLDER`) a write that leaves no player holding that action on the resource, check and write in one authz transaction. 4b3b: lore passes `keep = owner` on change/remove, deletes its members lock (`Store::lock_members_tx`), and judges a holder's role from the unfiltered role list (`repo-creator`/`public-viewer` granted on a repository are no longer action-less). Invariant: a rule guarding a write lives in the writer's transaction.
- **Step 4c is two tasks:** 4c1 `protect`, 4c2 `set_visibility`. The visibility refusal (role `public-viewer` missing or widened) is read in lore and written in authz, as the admin toggle; a concurrent operator role edit between them is accepted, as there.
- **Step 7 (c) settled:** the gateway accepts a player token minted for a confidential client (it checks signature, issuer, audience `swarog` and revocations only, `modules/gateway/src/verifier.rs:175-248`); Step 7 adds one gateway test that proves it.
- **Step 9 is three steps:** 9a New repository page and delete (danger zone); 9b members (role choices from `Members.grantable`, no levels; the Step 1 leftover "Settings tab by level" is void); 9c visibility and protection.
- **Step 10 data source (owner: a):** Last push and Locks come from Swarog's own tables, not per-repository gRPC: `lore.list` gains per-repository last push (newest `lore.events` push, as `modules/lore/src/admin_reads.rs` reads it) and lock count (`lore.locks`), one query; without a bridge they are empty and the portal shows "—". So Step 10 is 10a (`lore.list` fields, gates; `[core-implementer]` opus) and 10b (columns, filter, sort, not-found icon; `[mockup-implementer]` sonnet).
- **4b3b (`1d207b95`):** lore no longer counts owners nor takes `MEMBERS_LOCK_NS` (the 4b2 errata above is historical); change and remove pass `keep = owner` and map `LAST_HOLDER` to `LAST_OWNER`.
- **4b3a (`682a4751`): a holder "holds" `keep` by the actions authz answers for its role** (the stored actions still in the catalog, or the whole catalog for a full-catalog role such as the creator role), not by the raw stored list; otherwise a repository's creator would not count as an owner. Clients, global roles and deleted players never count.

## Errata 2026-12-10: repository metadata in Swarog's tables (owner-approved)

- **Rule (owner):** repository metadata the portal shows lives in Swarog's Postgres (schema `lore`), on the repository's row, written by the transaction that writes the fact.
- **Step 10a grows** (replaces the 2026-12-09 Step 10 data source for last push):
  - `lore.repositories` gains `description` and `default_branch`, carried by `lore.repository_intents` and copied in `register`'s transaction. A repository registered with no intent (a CLI create) has them NULL; the portal shows "—".
  - `lore.repositories` gains `last_push_at` and `last_push_by`, written by the bridge's reconcile in the same transaction that emits `lore.branch_pushed` (`lore.events` is pruned after 90 days, so it cannot be the source).
  - `lore.list` returns description, default branch, last push and lock count (`lore.locks`) per row; `loreapi::Repository` gains the fields.
  - Rollout: `DROP SCHEMA lore CASCADE` and a fresh boot; `migrate` refuses a `lore.repositories` without the new columns.
- **Description source of truth (owner: A):** Swarog. A description changed with Lore's CLI (`RepositoryMetadataSet`, no notification) does not reach the portal; that is a known limit in `docs/todo/lore.md`. Editing the description in the portal is not in this plan.
- **Default branch:** loreserver fixes it at create and never changes it, so the value written at create stays right.
- **10a review fix, round 1 (owner-approved 2026-12-10):** the row's `last_push_at`/`last_push_by` are the one source of the last push, the admin Repositories table, its keyset cursor and the repository page included (no read of `lore.events` for it). A branch the reconcile first sees (`lore.branch_created`) also writes them, with no `lore.branch_pushed` event; the pusher is the one the latest matching hint in stream order names. `lore.list` answers when the accounts lookup fails, every `last_push_handle` `None`.
- **10a simplification (owner-approved 2026-12-10):** `last_push_at`/`last_push_by` are written from the stream's push event, not by the reconcile: the stream keeps the user of the latest `BranchPushed` it heard and the repository's apply loop runs `UPDATE lore.repositories SET last_push_at = now(), last_push_by = <user> WHERE id = <repo> AND granted` before its next reconcile, the last write winning (not in the listening loop, which would stall behind a reconcile's row lock). This replaces the "written by the bridge's reconcile in the same transaction that emits `lore.branch_pushed`" bullet above and the round-1 rules for the pusher order and created branches: a first sighting, onboarding and a fresh schema leave the columns NULL, and a push made while the stream is down is not recorded there.

- **Step 10b (owner 2026-12-10: B, then B2):** signed-out rows show Last push and Locks too. A token of the anonymous client cannot reach the gateway (accounts never mints `swarog` for a client, `modules/accounts/src/clients.rs:612`; the gateway verifier needs `sid`), so lore gains a player op `lore.publicList` with `auth = "none"` (API key only): lore pages the granted rows on which its configured `LORE_PUBLIC_CLIENT_ID` holds `read`, with the same fields as `lore.list` (the pusher's handle included); no anonymous client configured answers an empty page. The portal's anonymous list and the public half of the signed-in merge read it instead of loreserver's list; the per-repository anonymous token stays for browsing. 10b1: the op, policy, installer, gates (`[core-implementer]` opus). 10b2: columns, filter, sort, not-found icon (`[mockup-implementer]` opus).

- **Step 11 (owner 2026-12-10, "tak zrob"):** the first split-proof run (`8c6c8536`) never booted: lore-svc's bridge followed ~350 granted `games/*` rows that lore's tests left in the shared database, and its reconciles starved the pool (2 in the split) so `/readyz` timed out. Both causes are fixed before the proof is rerun:
  - **11a:** the database wipe before a fleet boots moves from devctl (`tools/devctl/src/supervisor.rs` `wipe_dev_database`/`wipe_schemas`) into `processctl`, called by devctl and by split-proof before its fleet boots; lore's tests delete the repository rows they insert (`forget`).
  - **11b:** a reconcile reads loreserver (`BranchList`, lock `Query`) before it takes a pool connection; `lore.repositories` gains a generation the write transaction compares and bumps (a mismatch re-reads), so snapshots still commit in read order across processes; one bound on concurrent reconciles shared by the streams and the sweep. Rollout: `DROP SCHEMA lore CASCADE`.
  - **11c:** rerun the split proof (`[LP*]`, `[LO*]`) and the planned break runs.
- **11b decisions (owner 2026-12-10, "no ok to tak zrob"):** the generation comes from one lore-owned global sequence (a row re-registered under the same id never reuses a value, so a stale snapshot cannot match it); a compare-and-set miss re-reads loreserver at most 3 times, then falls to the stream's existing backoff path; one `tokio::sync::Semaphore` of 4 permits in `streams::Shared` bounds concurrent reconciles (loreserver read plus the short transaction) across the streams and the sweep, never held during a backoff sleep or in `listen`; `write_last_push` stays outside the bound and never bumps the generation; only the reconcile compares and bumps it.
- **11c additions (owner 2026-12-10):** the proof fleet configures an anonymous client (`LORE_PUBLIC_CLIENT_ID`, `public-viewer` declared) so `[LP4]` asserts 204 plus the client's grant row and `[LP6]` lists R through gateway-svc; the op-error checks read the plain-text body (`modules/gateway/src/reply.rs:51`); split-proof's `reset_config_baseline`, `reset_scoreboard_baseline` and the run-start `forget_declaration` go (the 11a wipe makes them no-ops; the wipe runs only before the split boots, so `monolith_parity`'s `forget_declaration` stays: without it `[LX1m]` would pass on the split's row); break 1 points `LORE_EDGE_ADDR` at a dead port (gateway-svc's default equals the fleet port); break 2 lands at `members.rs:56`; I8 stays a unit-test proof (`modules/lore/src/tests/player.rs:589`).
- **11c results (2026-12-10):** split proof green with binaries built in the same run (`--stage build --stage split-proof`; the `split-proof` stage alone reuses the last built binaries): `[LP1]`-`[LP6]`, `[LP1m]`-`[LP6m]`, `[LO*]`, `[LX*]`, `[LB*]` pass, new red 0. Break 2 (`members.rs:56` Forbidden) and break 3 (`publicList` reading the decoy client's grants), run together: exactly `[LP2]`, `[LP2m]`, `[LP6]`, `[LP6m]` new red. Break 1 (gateway-svc's `LORE` peer at a dead port): gateway-svc never turns ready, so the split proof fails before any check. All breaks reverted.

## Errata 2026-12-10: Step 13 owner findings (owner-approved)

- **Step 13b (new): the empty repository page tells the user what to do next.** Today the default-branch page of a
  repository with nothing pushed shows only "This repository is empty / Nothing has been pushed to its default branch
  yet." and a Repositories button (`portal/src/pages.rs:604`, `BrowseError::Empty` in `portal/src/browse_pages.rs:199`).
  It gains a quick start, as GitHub shows on a new repository: the clone address `lore://<PORTAL_CLONE_HOST>/<name>` (the
  one the Clone panel of `repo-files.html` shows) and the Lore CLI commands from login to the first push, each command
  checked against the Lore CLI in `G:\References\lore\lore-client\src\cli` (`cli.rs`: Login, Clone, Stage, Commit,
  Push). Other state pages are unchanged. `[core-implementer]` opus.
- **Initial file at create (README, license):** not in this plan; `docs/todo/lore.md`.
- **Step 13c (new, owner decision after the 13b round-2 review):** `lore.repositories.name` takes only names Lore
  itself accepts. `service::check_name` (`modules/lore/src/service.rs:479`, used by `register` and `rename`) applies
  loreserver's `is_valid_name` rule (`G:\References\lore\lore-revision\src\repository.rs:4223`: ASCII letters, digits,
  `/`, `-`, `_`, `.`; no empty segment, none starting with `.`), so the portal's clone and `cd` lines (built from
  Swarog's name) are shell-safe. The portal's empty-page `cd` line becomes `cd ./<folder>` (review round 1: `cd -- -` still goes to the previous directory) and its comment cites the
  Swarog check. The two Hetzner rows (`ArcGame`, `swarog-test`) pass the rule: no schema drop. `[core-implementer]` opus.
- **Step 13 result (owner 2026-12-10):** deployed to Hetzner with profile-lore (13b `b4f9b5f2`, `695f4124`; 13c
  `19d0c798`, `a6f6b66c`); the owner checked the happy path live and closed the step ("happy path dziala"); detailed
  live tests come later. Findings left for later are in `docs/todo/lore.md` (installer default-role choice, initial file
  at create, Add member handle hint, account suggestions).
