# Agent accounts (parent → agent)

## Context

Item "agent accounts" of the [agent tracker roadmap](2026-12-10-1436-agent-tracker-roadmap-plan.md)
(decision G: before F1.4 and F6, so dogfooding starts with it), feature-tracker row "Agent accounts
(parent → agent)" (`docs/roadmap/feature-tracker.md:154`). Research: four researchers on 2026-12-12
(accounts API surface, identity usages, placement and patterns, mint paths and wiring); their anchors
are cited below.

Requested outcome (owner, 2026-12-11, lifecycle variant): agent accounts owned by a human account; the
parent creates, disables and deletes its agents; deleting or disabling the parent covers its agents
(one `user.deleted` per agent, the existing user token cut-off); the server knows whose agent an
account is, so the tracker's `on_behalf_of` stops being a client assertion. The fields
(`on_behalf_of`, `claimed_for`, "on behalf of" in the portal) stay. authz always checks the JWT
actor, never `on_behalf_of`. Owner, 2026-12-12 (approving the four recommendations, then "zgodnie z
rekomendacją, nie potrzebujemy rozróżniać konkretnych sesji"):

1. Suspension is built for every account: an operator suspends and re-enables a user on the accounts
   admin page; a parent disables and enables its own agents. A suspended account cannot mint a token on
   any path and its live tokens are cut off; a parent's suspension covers its agents.
2. An agent gets its tokens from its parent: the parent asks accounts to issue the agent a session
   (access + refresh token, a new token family). No device or browser login for an agent.
3. For an agent caller the tracker sets `on_behalf_of` (and `claimed_for`, `decided_by`) to the
   parent and refuses any other non-empty value; a human caller's value stays as today.
4. Flat: an agent cannot own agents; an agent cannot delete itself; the parent deletes an agent in one
   step, without a ticket.
5. One agent account per role (e.g. builder, reviewer), not per session: an agent may run many parallel
   sessions (token families); history names the account, never the session.

Exclusions: hierarchical permissions (an agent never exceeding its parent), deferred by the owner;
per-session attribution (`sid` in history); the tracker CLI (F1.4) and how it stores tokens; portal
code (`portal/`, the Lore portal's "my agents" page is a later portal item, not this plan); a
`user.disabled` event (no subscriber needs one: suspension removes no data); Weles, the C# client,
admindiff, admincheck; goldens and verifyctl (run once after F1, owner ruling).

### What exists (research, verified)

- Accounts has two identity kinds: users (`accounts.users`: `id, display_name, discriminator,
  created_at`, `modules/accounts/src/lib.rs:194`) and OIDC clients (`oidc_clients`, service accounts
  via `client_credentials`). No owner or parent on either; `AccessClaims` (`modules/accounts/src/jwt.rs:28-48`)
  has no actor or parent claim; `opsapi::Identity` carries only a user id (`core/opsapi/src/lib.rs:64-79`),
  built by the gateway from `sub` (`modules/gateway/src/admit.rs:~35-47`).
- No suspension exists: the admin `SUSPEND` and `SUSPEND_HEADER` actions answer
  `forbidden("not implemented yet")` (`modules/accounts/src/admin.rs:56-58,907-930,1625-1626`); the
  status column shows a hard-coded "active" (`admin.rs:99`).
- Schema: `SCHEMA_DDL` is create-only `CREATE ... IF NOT EXISTS` (`lib.rs:192-403`), so a new table
  is additive on an existing database; a new column on an existing table is not (`migrate`'s
  `refuse_*` guards, `lib.rs:407-505,2084-2107`). This plan adds only tables: no `DROP SCHEMA
  accounts`.
- Token mint: every user access token is signed by `Service::sign_access` (`lib.rs:709`), whose two
  callers are `mint_session_tx` (`lib.rs:673`; password, register, federated, guest, authorization
  code, device) and `issue_access_in_family_tx` (refresh and grace replay, callers at `lib.rs:1239,1334`);
  `sign_access` reads the user through `Store::mint_access_tx` (`store.rs:957`). Refresh rotates in
  the family (`refresh_as`, `lib.rs:1280`) and commits on any non-`Internal` error (~`lib.rs:1360`),
  so a refusal after rotation consumes the token; `refresh_allowed_tx` (`lib.rs:1249`) is the
  refuse-and-roll-back point. Token exchange (`mint_exchange_tx`, `web/token.rs:367-391`) mints from a verified subject
  token without `mint_access_tx`; its `key_share_subject_tx` (`store.rs:1061`) relies on "each
  revocation deletes what it revokes", which a suspension that keeps families breaks, so exchange needs
  its own suspension check. `client_credentials` mints no user token.
- Cut-off: `Store::kill_user_families_tx` (`store.rs:1268`) writes a user revocation
  (`token_revocations`, `insert_revocation_tx`, `store.rs:1174`) and deletes families, browser
  sessions and codes; the gateway sees it within one `token_state` pull (5 s).
  `revoke_user_families_tx` (`store.rs:1354`) is the admin revoke-all.
- Delete: `delete_user_atomic` (`lib.rs:1402`) locks the user, consumes the ticket and runs
  `delete_user_steps` (`lib.rs:1453`): handle read, `reserve_handle_tx`, receipt,
  `delete_user_tx` (`store.rs:699`, which calls `kill_user_families_tx`), `emit_tx(USER_DELETED)`,
  one transaction. Eleven modules plus audit subscribe to `user.deleted`; agents as `users` rows need
  no subscriber change. Per-child fan-out in one transaction has a precedent:
  `modules/groups/src/projection.rs:146-158`.
- User creation: `Store::insert_user_with_identity_tx` (`store.rs:464`) claims a handle
  (`claim_handle_tx`, `HANDLE_MINT_ATTEMPTS`) and inserts the user and its identity;
  `mint_session_tx` mints a family for a user id and client (`client_allows_tx`, `clients.rs:579`),
  returning `accountsapi::Session { user_id, token, refresh_token, access_expires_in_secs }`.
- Contracts: `Directory` and `ClientDirectory` are wire-only (`api/accounts/api/src/lib.rs:280-317`);
  `Auth` holds the `#[http] auth = "user"` ops (`:457-552`). Wiring per trait:
  `api/accounts/rpc/src/lib.rs` meta glue (`:21-29`) and `remote_factories()` (`:51-65`, with
  `route_bindings` for `#[http]` traits, `:57-62`), `modules/accounts/src/lib.rs`
  `register_server`/`describe`/`provide` (`:2237,2257,2314`); every `cmd/*-svc` taking
  `accountsrpc::remote_factories()` gets the stub with no per-svc edit (`cmd/tracker-svc/src/lib.rs:25-28`).
  Gates touched: `tools/conformance/src/policy.rs:~143-153` (one row per string input),
  `modules/accounts/src/conformance.rs` (cap cases), `tools/opscatalog-gen/src/main.rs:70-72`,
  `docs/reference/public-api-baseline/accountsapi.txt`, `docs/reference/contract-golden/contracts.txt` and
  `tools/topiccheck/src/golden.rs:~118-134` (the last three regenerated after F1).
- Tracker: the caller is `identity.user_id()` (`modules/tracker/src/service.rs:47`); `on_behalf_of`,
  `claimed_for` and `decided_by` are client handles checked by `Projects::named_member`
  (`items.rs:186-201`: `Directory::find_by_handle`, then a project action for the named user), called
  at `items.rs:211`, comments (`items.rs:452-465`), `claims.rs:84`, `decisions.rs:207-212`. An agent
  needs its own project role to write (authz checks the caller, `claims.rs:80-82`); granted today by a
  project admin (`User::add_member`) or the Access control page. A live claim is refused to any second
  claimant, the same account's other session included (`claim_schema.rs:~34`, `item_writes.rs:138`), so
  parallel sessions of one agent cannot take the same item.

### Why not

- **A new module**: it cannot cut tokens or refuse mints (accounts owns families, revocations and
  signing) and would make accounts depend on it while it depends on accounts.
- **Agents as OIDC clients**: service tokens have no user id, so the eleven `user.deleted` purges,
  handles, tracker's `users.find_by_handle` and every `identity.user_id()` caller would not see them.
- **A `parent_id` column on `accounts.users`**: not additive (`migrate` would need DROP SCHEMA accounts,
  wiping every user).
- **A parent claim in the JWT**: `Identity` drops every claim but `sub`; carrying it means an opsapi
  change in every module for one consumer, and a claim is stale for 15 minutes after a re-parent or
  delete. One wire lookup per tracker write (`parents_of`) is the cost instead.
- **`ON DELETE CASCADE` from parent to agent**: it would delete agent rows with no `user.deleted`,
  receipt or handle reservation (cf. `lib.rs:203-207` on `handles`).
- **A method on `Directory`**: about 30 `impl Directory` fakes across 10 modules would change; a new
  trait changes none.

## Shared rules (every step)

- Tables (additive, in `SCHEMA_DDL`):
  - `accounts.agents (agent_id uuid PRIMARY KEY REFERENCES accounts.users(id) ON DELETE CASCADE,
    parent_id uuid NOT NULL REFERENCES accounts.users(id) ON DELETE RESTRICT, created_at timestamptz NOT
    NULL DEFAULT now())`, index on `parent_id`. `RESTRICT` forces the explicit per-agent delete path.
  - `accounts.suspensions (user_id uuid PRIMARY KEY REFERENCES accounts.users(id) ON DELETE CASCADE,
    suspended_by text NOT NULL, created_at timestamptz NOT NULL DEFAULT now())`; `suspended_by` is
    `operator:<login>` or `parent`.
- An account is **suspended** when it has a `suspensions` row or its parent has one (one SQL predicate,
  `Store::suspended_tx(conn, user_id)`, used by every check).
- Lock order: parent user row, then its agents' user rows `ORDER BY id`, then families (the existing
  client → user → family order, `store.rs:1224`). Suspend, enable, delete and issue all take
  `lock_user_row_tx` on the parent first.
- Erratum (step 4 review): `issue_agent_session` locks parent → agent → client (`FOR KEY SHARE`) →
  family, beside the general client → user → family order; no cycle with either.
- Caps: at most `accountsapi::MAX_AGENTS_PER_PARENT` = 32 agents per parent; an agent display name
  follows the existing display-name rules (the same validator `register` uses).
- `Store::mint_access_tx` returns `Result<_, sqlx::Error>` and `sign_access` maps every error to
  `internal` (`lib.rs:715`): the suspension refusal is a typed outcome, never an SQL error.
- Errors: an agent id that is not the caller's agent is `NotFound` (never `Forbidden`, no enumeration
  oracle); an agent calling an agent op is `Forbidden` ("an agent cannot own agents"); a suspended
  account minting is `Unauthorized` with `ACCOUNT_SUSPENDED`.
- Agents emit no `user.registered` (no starter grant, no lore default role; the parent or a project admin
  grants roles explicitly).
- Each step adds its own tests (local Postgres) and runs `cargo test -p <touched crates>`; no golden
  bless, no verifyctl, no devctl fleet. Gates may be red between steps.

## Steps

### Step 1: tables and store [opus]

(a) Add `accounts.agents` and `accounts.suspensions` to `SCHEMA_DDL` and the store functions:
`insert_agent_user_tx(conn, parent_id, display_name) -> User` (handle claim and user insert as
`insert_user_with_identity_tx`, no identity row, plus the `agents` row; the caller holds the parent's
`lock_user_row_tx`, and the cap is counted under that lock, never count-then-insert without it),
`agents_of_tx(conn, parent_id)`, `parent_of_tx(conn, user_id)`, `parents_of(pool, ids)`,
`suspend_tx` (an existing row is kept: an operator suspension overwrites a parent one,
`suspended_by` becomes the operator; a parent suspension never overwrites an operator one),
`unsuspend_tx(conn, user_id, only_by: Option<&str>)` (the parent passes `Some("parent")`),
`suspended_tx`. (b) Everything else builds on them. (c)
`modules/accounts/src/lib.rs` (DDL), `store.rs`, a new `tests/agents.rs`; boot twice on one database
to prove the DDL is additive. (d) core-implementer, opus, effort medium.

### Step 2: suspension refuses every mint and cuts live tokens [opus]

(a) `suspended_tx` check in `Store::mint_access_tx` with a typed outcome (`MintAccess::Suspended`)
that `sign_access` maps to `Unauthorized` `ACCOUNT_SUSPENDED` (covers every path through `sign_access`);
the same check first in `refresh_allowed_tx` (a refused refresh rolls back and keeps the token for a later
enable; a suspension committed between that check and `sign_access` still consumes that one refresh
token with a 401, which fails closed); in `mint_code_tx` after `key_share_user_tx` (`web/token.rs:723`);
an authorization or device code is already redeemed in its own statement (`token.rs:603,641`), so a
suspended account's code is consumed and refused like every refusal after redemption today; and in
`mint_exchange_tx` after the key-share lock (`suspend_user` holds the user row `FOR UPDATE`, so the two
serialise). `Service::suspend_user(user_id, by)`: lock the user (and its agents, shared lock order), insert
the row, write a user revocation for the user and each agent (`insert_revocation_tx`), keep families and
refresh tokens; `Service::enable_user` deletes the row. Both idempotent. (b) Rule 1 needs it before any
op exposes it. (c) `lib.rs`, `store.rs`, `web/token.rs`, `tests/suspension.rs`: one test per path asserting the status
(`ACCOUNT_SUSPENDED`) and that no family is minted, and for password, refresh and exchange that nothing
is consumed (password, refresh, authorization code, device, exchange of a pre-suspension token including a suspension committed between verify and lock, revocation in
`token_state`), enable restores refresh, a parent's suspension refuses its agent. (d) core-implementer, opus, effort medium.

Errata (step 2 as landed): the refusal message is `accountsapi::ACCOUNT_SUSPENDED` (a new constant in
`api/accounts/api`); at `/token` it is `400 invalid_grant` with that constant as `error_description`.
A refresh replayed outside the grace window skips the suspension check: it mints nothing and still kills
its family.

### Step 3: `AgentAccounts` contract, create and list [opus]

(a) New trait `accountsapi::AgentAccounts` (`#[rpc(prefix = "accounts")]`, `#[http] auth = "user"`,
paths under `/accounts/agents`): `create(identity, display_name) -> AgentSummary { id, handle,
display_name, created_at, suspended }` and `list(identity) -> Vec<AgentSummary>`. An agent caller is
`Forbidden`; a suspended parent cannot create. (b) The contract later steps extend. (c)
`api/accounts/api/src/lib.rs`, `api/accounts/rpc/src/lib.rs` (glue, `remote_factories`, route
bindings, `agent_accounts_tests.rs`), `modules/accounts/src/lib.rs` (impl; `agent_accounts_rpc::register_server`
in the `EDGE_SLOT` closure, `lib.rs:2234-2241`; `describe()` in the `DESCRIBE_SLOT` concat,
`lib.rs:2252-2259`; `provide`; the capability-count header), `modules/accounts/src/ops.rs`
(`agent_accounts_rpc::operations` into `SLOT`/`LOCAL_SLOT`, as `auth_rpc` at `ops.rs:22-25`, so the monolith
serves the ops), `tools/conformance/src/policy.rs` and `modules/accounts/src/conformance.rs` (the
`display_name` cap row and its `CapCase`), `tools/opscatalog-gen/src/main.rs` (`:70`),
`tools/topiccheck/src/golden.rs` (the hand list `:108-140`). Tests reach the ops in the monolith
(`cmd/server` wiring) and through gateway-svc's describe routing.
(d) core-implementer, opus, effort medium.

### Step 4: disable, enable and issue a session [opus]

(a) `AgentAccounts::disable(identity, agent_id)`, `enable(identity, agent_id)` (step 2's service
methods with `by = parent`; enable deletes only a `suspended_by = 'parent'` row, an operator's
suspension is `Forbidden`; enable refuses while the parent itself is suspended) and
`issue(identity, agent_id, client_id) -> Session`: `mint_session_tx` for the agent under a public
client that lists `refresh_token` (`client_allows_tx`; a confidential client or one without the grant is
`Invalid`; the dev client `dev-game`, seeded public with `DEFAULT_GRANTS` under `ACCOUNTS_DEV_SEED`,
`clients.rs:409-421`, is the test and splitproof client and a test asserts it qualifies); refused for a suspended agent or parent. Each issue is a new token family, so parallel
sessions are independent (rule 5). (b) Rule 2: an agent gets tokens. (c) `api/accounts/api/src/lib.rs`,
`modules/accounts/src/lib.rs`, conformance rows for `agent_id`/`client_id` in `policy.rs` with their
`CapCase`s in `modules/accounts/src/conformance.rs`, `tests/agents.rs`. (d)
core-implementer, opus, effort medium.

Errata (step 4): the ops are `disable_agent`, `enable_agent` and `issue_agent_session` (wire
`accounts.disableAgent`, `accounts.enableAgent`, `accounts.issueAgentSession`, POST under
`/accounts/agents/{disable,enable,session}`); disable and enable answer the agent's `AgentSummary`.
`Service::suspend_user` now refuses a `by` that is neither `operator:<login>` nor `parent`, and writes
revocations only when the suspension row was written, so a repeat suspend or disable cuts nothing
twice. The op tests live in `modules/accounts/src/tests/agent_accounts.rs`, the dev-client check in
`clients_tests.rs`.

### Step 5: delete an agent, and a parent's delete covers its agents [opus]

(a) `AgentAccounts::delete(identity, agent_id) -> ()`: lock parent, then agent, then
`delete_user_steps` without a user ticket (the receipt is keyed by `user_id`,
`lib.rs:229-234`; its `ticket NOT NULL` value is a generated stand-in), one transaction, one
`user.deleted`. `delete_user_atomic` of a parent locks its agents `ORDER BY id` and runs the steps for
each agent before the parent, one `user.deleted` per agent, one transaction. `begin_delete` /
`delete_account` refuse an agent caller (`Forbidden`, rule 4), and so does `Auth::link`
(`lib.rs:1786`), so an agent can never add a password or federated login (rule 2). (b) The cascade requirement; it needs
steps 1-4. (c) `lib.rs` (`delete_user_atomic`, `delete_user_steps` split if the ticket must be
optional), `store.rs`, `api/accounts/api/src/lib.rs`, `tests/delete.rs` (parent with 2 agents: three
events, three revocations, both handles reserved; a failure mid-way leaves nothing, like
`delete_user_atomic_failure_after_receipt_insert_leaves_no_trace`). (d) core-implementer, opus, effort
medium.

### Step 6: wire-only `Agents::parents_of` [sonnet]

(a) `accountsapi::Agents` (wire-only, no `#[http]`, `#[retry_safe]`): `parents_of(user_ids) ->
Vec<(agent_id, parent_id)>`, at most 256 ids, unknown or non-agent ids left out. (b) The tracker's
server-known relation. (c) Copy `ClientDirectory` (`api/accounts/api/src/lib.rs:300-317`): the api trait, rpc glue and
`remote_factories` entry, `agents_rpc::register_server` in the `EDGE_SLOT` closure, `describe()`, `provide`,
`tools/topiccheck/src/golden.rs` and `tools/opscatalog-gen/src/main.rs` entries, an id-count row in
`policy.rs` (as `accounts.usersById`, `policy.rs:150`) with its `CapCase`; no ops, no route bindings;
`agents_tests.rs`. (d) core-implementer, sonnet, effort
medium (copies the `ClientDirectory` template).

### Step 7a: tracker `Agents` wiring, items and comments [opus]

(a) `registry.require` of `Agents` (`modules/tracker/src/lib.rs:173-179`), a field on the service
(`service.rs:44`), an `Agents` fake for the tracker tests, and one helper
`effective_member(field, project, caller, handle)`: for an agent caller an empty handle becomes the
parent, the parent's handle is accepted, any other handle is `Invalid` ("an agent writes on behalf of its
owner"); then the existing `named_member` check runs on the result (the parent must hold a project role).
A failed `parents_of` is `Unavailable` (fail closed), never read as "human caller". Applied to
`on_behalf_of` only, at `item_create` (`items.rs:211`) and comments (`items.rs:452-465`); `owner` and
`delegate` (`items.rs:212-213`) stay on `named_member`. A human caller is unchanged. (b) Rule 3, first
half. (c) `modules/tracker/src/{lib,service,items}.rs`, the test fakes, a test per call site. No tracker
schema change. (d) core-implementer, opus, effort medium.

### Step 7b: tracker writes, links, claims and decisions [opus]

(a) `effective_member` for `on_behalf_of` at `item_writes.rs:160,205` and `links.rs:218,255`, for
`claimed_for` at `claims.rs:84`, for `decided_by` inside `decider` (`decisions.rs:162`: today an empty
value falls back to the caller; for an agent it becomes the parent), and for the decision's
`on_behalf_of` (`decisions.rs:207-212`). `delegate` (`item_writes.rs:161-162`) stays on `named_member`.
(b) Rule 3 across every write. (c) `modules/tracker/src/{item_writes,links,claims,decisions}.rs`, a test
per call site. (d) core-implementer, opus, effort medium.

### Step 8: admin mockup [mockup-implementer, sonnet]

(a) In `UILayout/redesign`: the accounts user page's Suspend / Enable action with a confirm and a
"Suspended" status, an "Agents" tab on a user (agent name, handle, created, status, link to the agent's
user page) and a "Agent of <parent>" line on an agent's page. Ugly is fine (owner restyles later). (b)
Plans that change user-visible behaviour update mockups first. (c) `UILayout/redesign/` pages only. (d)
mockup-implementer, sonnet, effort medium.

### Step 9a: admin suspension backend [sonnet]

(a) `modules/accounts/src/admin.rs`: `SUSPEND` / `SUSPEND_HEADER` (`admin.rs:56,58,907-930`; today
`forbidden("not implemented yet")` at `:1625-1626`) call `Service::suspend_user` with
`by = operator:<login>`, an Enable action calls `enable_user`, the real status replaces
`ACCOUNT_STATUS = "active"` (`:100`), `ACCOUNT_KIND` (`:98`) is `agent` for an agent, plus the data for
the Agents tab and the parent line. (b) Rule 1's operator path. (c) `admin.rs`, its tests (the test that
expects Forbidden changes). (d) core-implementer, sonnet, effort medium.

### Step 9b: admin views [mockup-implementer, sonnet]

(a) Step 8's mockup (Suspend / Enable, status, Agents tab, parent line) in the accounts provider views,
per the `mockup-implementation` skill. (b) The visible half of rule 1. (c) The accounts admin view code
and templates. (d) mockup-implementer, sonnet, effort medium.

### Step 10: docs [docs-writer, sonnet]

(a) `modules/accounts/src/lib.rs` header and `modules/tracker/src/lib.rs` header; the accounts and tracker
bullets of `.claude/rules/domain-modules.md`; feature-tracker row `:154` to done; roadmap item marked
done; `docs/todo/accounts.md` Known limits (per-session attribution, hierarchical permissions, the
portal "my agents" page). (b) After the code is final. (c) Docs only. (d) docs-writer, sonnet, effort
medium.

### Step 11: splitproof [test-author]

(a) One split assertion: a user creates an agent, issues it a session, the agent writes a tracker item
through gateway-svc and the item names the parent as `on_behalf_of`; the parent suspends the agent and
its next write is 401 within one `token_state` pull; the parent deletes the agent. (b) Last, after the
code is final and reviewed (splitproof only then). (c) The splitproof crate, client `dev-game` (seeded public with `DEFAULT_GRANTS`, which lists
`refresh_token`, under `ACCOUNTS_DEV_SEED`; `clients.rs:34,409-421`). (d) test-author, opus,
effort medium.

## Verification

Per step `cargo test -p accounts` / `-p accountsrpc` / `-p tracker` / `-p conformance` as touched (one
rollout at a time, local Postgres). Goldens (`public-api-baseline`, `contract-golden`,
`conformancecheck` inventory) and verifyctl after F1, per the owner ruling. Review: one core-reviewer
pass per code step, at most two rounds.
