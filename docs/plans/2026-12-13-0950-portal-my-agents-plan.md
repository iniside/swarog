# Portal: my agents page

Status: approved by the owner 2026-12-13 ("ok to zaczynaj" on the six recommendations; "ok opcja A" for Step 0)

## Context

Roadmap decision G (owner 2026-12-12, F1.4 plan approval): the Lore portal "my agents" page comes right after
F1.4, before F6 ([roadmap](2026-12-10-1436-agent-tracker-roadmap-plan.md) :489-493; Known limit of the
[agent accounts plan](2026-12-12-1915-agent-accounts-plan.md), `docs/todo/accounts.md`). Research 2026-12-13
(one researcher); anchors below.

Requested outcome: a signed-in user manages their agent accounts in the portal: list, create, disable,
enable, delete, and sees the CLI command that issues an agent a session.

Owner decisions (2026-12-13, all six recommendations accepted):

1. Scope is agent-account management. The existing `UILayout/portal/tracker-my-agents.html` is the F1.7
   claims view ("My active agents": claimed items, Renew/Release) and stays F1.7's; this plan adds a new
   mockup.
2. Place: a new top-level nav entry "My agents" (the portal has no profile page; `profile.html` is a mockup
   only).
3. The page never issues a session or shows a token. It shows the command to copy:
   `tracker agent session <handle> --profile <name>` (`docs/reference/tracker-cli.md`).
4. A disabled agent stays listed with Enable; one an operator suspended shows that, with no Enable (the server
   answers 403).
5. The limit shows as "n of 32" (`MAX_AGENTS_PER_PARENT`), with Create disabled at the limit.
6. A drift test ties the portal's agent paths and methods to the contract's route bindings, as for the CLI.

Exclusions: the F1.7 claims view and every tracker page; a profile page; issuing sessions or showing tokens;
renaming an agent (no op); operator actions (admin has them); Weles, the C# client, admindiff, admincheck;
goldens, verifyctl and splitproof (the portal is an external gateway client, so the split changes nothing).

### What exists (research, verified)

- **Ops** (`api/accounts/api/src/lib.rs:587-640`, all `auth="user"`; an agent caller is 403, another user's
  agent 404): `accounts.createAgent` POST `/accounts/agents` `{displayName}` → 201 `AgentSummary` (400 bad
  name; 409 at 32 or no free handle; 401 `ACCOUNT_SUSPENDED`); `accounts.listAgents` **GET**
  `/accounts/agents` → `[AgentSummary]`; `disableAgent` / `enableAgent` POST `/accounts/agents/disable|enable`
  `{agentId}` → `AgentSummary` (enable 403 when an operator suspended it); `deleteAgent` POST
  `/accounts/agents/delete` `{agentId}` → 204 (a repeat is 404). `AgentSummary{id, handle, display_name,
  created_at, suspended, suspended_by}` (:587; `suspended_by` from Step 0: `none` also covers an agent whose
  parent account is suspended, which then shows no Enable). The CLI's table is `tools/tracker-cli/src/routes.rs:14-19`.
  Checked by the plan review: `AgentSummary` carries only `suspended: bool` (its own suspension or its
  parent's); the store knows who suspended (`modules/accounts/src/store/agents.rs:7,37-40` `own_suspension`,
  `SUSPENDED_BY_PARENT`) but the wire does not, so decision 4 needs Step 0.
- **Portal** (`portal/`, rule 24: its only workspace dependency is `lore-wire`,
  `tools/archcheck/src/main.rs:315-320`): pages are `*_pages::routes()` merged under `counted` +
  `require_session` (`portal/src/main.rs:128-178`); nav is hard-coded in `portal/src/templates/shell.html:34-54`;
  every gateway call is a POST with `x-api-key` + bearer and hand-copied serde types
  (`portal/src/gateway.rs:1-5,120-180,231-245`; per-area files like `gateway/inbox.rs`); `OpError` maps
  401/403/404/400/409/503 (:31-55). There is no GET path. Writes: CSRF-checked form POST then redirect or a
  reason (`manage_pages.rs:198` `csrf_ok`, `lock_release.rs:109-143`). Tests use `fake_gateway.rs`
  (hand-listed routes :131-143) and `*_tests.rs`.
- **Policy**: `scripts/lib/portal.sh:129` `SWAROG_PORTAL_API_POLICY` (no accounts ops), applied by
  `scripts/lore-install.sh:409`; `tools/apikeysctl/src/tests.rs:183-206` pins it to lore User + review User +
  three inbox ops; the tracker policy test (:208-224) already reads `accountsapi::agent_accounts_rpc`; the
  route-drift test (:329-350) covers only the CLI's `routes.rs`.

## Steps

### Step 0: who suspended, on the wire [core-implementer, opus]

(a) Owner chose option A (2026-12-13): `AgentSummary` gains `suspended_by: none | parent | operator` (`api/accounts/api`),
filled from the store's `own_suspension` in `modules/accounts`, and the CLI's copied type
(`tools/tracker-cli`) follows. Option B: no contract change; the page shows Enable for every suspended agent
and an operator suspension appears only as the 403 banner after Enable. (b) Decision 4. (c) `api/accounts`,
`modules/accounts`, `tools/tracker-cli`. Tests: `cargo test -p accounts -p accountsapi -p tracker-cli`.
(d) core-implementer, opus, effort medium.

### Step 1: mockup [mockup-implementer, sonnet]

(a) New `UILayout/portal/my-agents.html` in the style of the portal mockups (`UILayout/portal/README.md`,
`assets/`): nav entry "My agents"; header with "n of 32" and a Create form (display name, Create disabled at
32); a table: name, handle (mono, in full), created, status (active / disabled / suspended by an operator),
actions Disable or Enable (none for an operator suspension), Delete with a confirm; under each row or in a
panel the copyable `tracker agent session <handle> --profile <name>` command; states: empty, at limit, a
refused action banner (409 limit, 403 operator suspension); a suspended caller goes through the existing
session-failure path (`portal/src/manage_pages.rs:248`; `OpError::Unauthorized` has no body), no banner. Add the nav entry to the
other portal mockups' sidebars and the README page list. (b) Decisions 1-5. (c) `UILayout/portal/` only.
(d) mockup-implementer, sonnet, effort medium. The lead republishes the Lore Portal mockups artifact after it
lands.

### Step 2: gateway client and policy [core-implementer, opus]

(a) `portal/src/gateway/accounts.rs`: hand-copied `AgentSummary` and the five calls (list, create, disable,
enable, delete); a GET path in `gateway.rs` for `listAgents` (same key, bearer, error mapping; it sends no body,
unlike `send()` at `gateway.rs:237-245`); one table of the five calls written as
`Route { wire:, method: Method::X, path: }` literals, the shape `tools/apikeysctl/src/tests.rs:265`
`tracker_cli_routes` already parses, so one parser checks both tables. A hand-copied
`MAX_AGENTS_PER_PARENT` = 32 constant, which the drift test reads as text and compares with
`accountsapi::MAX_AGENTS_PER_PARENT`. Fake gateway routes for them. Add the five ops (not
`issueAgentSession`) to `SWAROG_PORTAL_API_POLICY` and its apikeysctl test; extend the route-drift test so
the portal's table is checked against `accountsapi` route bindings like the CLI's (decision 6). Check the
suspended-by hypothesis above and report it. Update the stale policy text: the `scripts/lib/portal.sh:126-128` and `scripts/lore-install.sh:368-369`
comments and the test name `the_installer_portal_policy_is_lore_ops_review_ops_and_three_inbox_ops`.
(b) Decision 6; rule 24 (Cargo dependencies only; a text read in `tools/apikeysctl` is fine).
(c) `portal/src/gateway*`, `fake_gateway.rs`, `scripts/lib/portal.sh`, `scripts/lore-install.sh` (comment),
`tools/apikeysctl`. Tests: `cargo test -p portal`, `cargo test -p apikeysctl`,
`bash scripts/tests/lore_install_test.sh` (run it, no edit: it does not pin the policy contents).
(d) core-implementer, opus, effort medium.

### Step 3: the page [core-implementer, opus]

(a) `portal/src/agents_pages.rs` + template per Step 1's mockup: GET `/agents` lists; POST create, disable,
enable, delete (CSRF, then redirect to `/agents` or the page with a reason banner; delete confirms by the portal's
server-side typed-name pattern, `DeleteForm.confirm_name`, here the agent's handle); nav entry in
`portal/src/templates/shell.html`; the CLI command with the agent's handle shell-quoted
(`tracker agent session 'Build helper#4821' --profile <name>`; a display name may hold spaces); a 403 on list is told apart by its body text: "an agent cannot own agents" gets a
plain refusal, an API-key policy refusal (a deployed portal whose policy was not reapplied) says to rerun the
installer.
Tests through the fake gateway for every state and refusal. (b) Decisions 2-5. (c) `portal/src`. Tests:
`cargo test -p portal`. (d) core-implementer, opus, effort medium.

### Step 4: docs [docs-writer, sonnet]

(a) `docs/reference/lore-portal.md` (the page, the policy ops), `docs/reference/tracker-cli.md` (portal
pointer), `docs/todo/accounts.md` portal item → `accounts-done.md`, feature-tracker row. (b) After code is
final. (c) Docs only. (d) docs-writer, sonnet, effort medium.

## Verification

Per step `cargo test -p portal` / `-p apikeysctl` as touched; one rollout at a time, local Postgres. One
core-reviewer pass per code step (proof-auditor on Step 2, a drift gate). No fleet; the owner checks the page on
the Hetzner host after redeploy (installer reapplies the portal policy).

## Risks

- `listAgents` is GET while every portal call is POST: the drift test pins the method.
- The hand-copied types drift silently on a field rename; the drift test covers paths, methods and the
  limit only. Accepted, as for the CLI.
