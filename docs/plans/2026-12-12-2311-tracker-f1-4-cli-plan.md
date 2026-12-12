# Tracker F1.4: CLI and access

## Context

Phase F1.4 of the [agent tracker roadmap](2026-12-10-1436-agent-tracker-roadmap-plan.md) (lines 291-309;
decision G order: agent accounts → **F1.4** → F6 → F1.5 → F1.6 → F1.7). Owner, 2026-12-12: "możesz zacząć
planować F1.4". Research 2026-12-12: five agents (tracker API surface, auth and access, CLI patterns, open
points, harness session variables); anchors below.

Requested outcome (roadmap F1.4, owner's shape): a **zero-sharing** CLI crate (plain JSON over HTTP, no
workspace crate), with device-grant login and a local refresh token, and an archcheck rule keeping it
zero-sharing; commands `ready`, `claim`, `unclaim`, `create`, `show`, `list`, `comment`, `decide`,
`state`, `link`, `--json` everywhere; `on_behalf_of` from config/env (`TRACKER_ON_BEHALF_OF`), `model`
from env/flag (`TRACKER_MODEL`); the active claim in a claim file keyed by the harness session
(`TRACKER_CLAIM` / `--claim` override; no session key or several active claims → it asks, never guesses);
structured `DuplicatesFound` in `--json`; installer/dev seed: apikeys role `tracker` and the public OIDC
client, created like the `portal` role. Session key chain (owner 2026-12-11): `TRACKER_SESSION_ID`, then
`CLAUDE_CODE_SESSION_ID`, then other harnesses' variables, verified, none guessed. Accepted limit:
subagents of one harness session share its claim file.

Since the roadmap was written, agent accounts landed (plan 2026-12-12-1915): an agent account gets its
session only from its parent (`accounts.issueAgentSession`), never by device login; the tracker itself
sets `on_behalf_of`/`claimed_for`/`decided_by` to the parent for an agent caller.

Exclusions: MCP server; F6 (`mr` commands, agent-implementer/agent-reviewer roles, signing keys); portal
code (F1.7); tracker server changes (every op exists, see below); per-session attribution; Weles, the C#
client, admindiff, admincheck; goldens and verifyctl (once after F1); no UI mockup (the CLI has no portal
surface).

### What exists (research, verified)

- **Ops.** Every command maps to an existing `auth = "user"` op, all `POST` with a JSON body
  (`api/tracker/api/src/items.rs`, trait `Items` :388; project ops trait `User`, `lib.rs:175`):
  `tracker.ready` (:625), `tracker.claim` (:637, `claimed_for, model, ttl_secs` → `Claim{token,item}`),
  `tracker.unclaim` (:660, `token`), `tracker.renew` (`token, ttl_secs`), `tracker.myClaims`,
  `tracker.createItem` (:406 → `CreateResult{created: Item|null, candidates[≤5]{key,title,state,score}}`,
  retry with `distinct_because`), `tracker.getItem` (:429), `tracker.listItems` (:454),
  `tracker.comment` (:488), `tracker.recordDecision` (:503), `tracker.setState` (:605,
  `expected_version`), `tracker.link` (:539). Wire name = `tracker.<lowerCamel(method)>`
  (`tools/rpc-macro/src/lib.rs:165`). No server change is needed.
- **Projects by uuid only.** `{id}` in project routes must be a canonical uuid (`modules/tracker/src/service.rs:133-138`);
  there is no get-by-key op; item routes take item keys (`TRK-5`). The CLI resolves a project key through
  `tracker.list` and caches the uuid.
- **Errors.** The gateway's HTTP front answers op errors as `text/plain` with the message at the mapped status
  (`modules/gateway/src/reply.rs:52`; 400/401/403/404/409/500/503, `core/opsapi/src/lib.rs:175-182`); no
  JSON error body, no 429. Item 409s differ by message prefix only: `expected_version: …`
  (`modules/tracker/src/item_writes.rs:58`), `tracker: the item holds an unlapsed claim`, `token: not the
  item's claim token` (`claims.rs:25-26`).
- **Gateway admission** (`modules/gateway/src/lib.rs:20-33`): `X-Api-Key` checked against the key's role
  policy (missing/unknown 401, policy miss 403), then `Authorization: Bearer` for `auth = "user"`. A policy
  is `full` or a comma list of exact wire names (`modules/gateway/src/keys.rs:160`,
  `modules/apikeys/src/store.rs:165-185`); no wildcards.
- **Login.** accounts serves RFC 8628 (`/accounts/oidc/device_authorization`, poll `/accounts/oidc/token`,
  approval page `/accounts/oidc/device` needing any browser session incl. federated, `web/device.rs:271-285`)
  and the refresh grant (rotation on each use; reuse outside the 30 s grace kills the family; access JWT 15 min,
  refresh 30 d; `docs/reference/accounts-oidc.md:76-123,172-180`). gateway-svc passes `/accounts/oidc` through
  (`cmd/gateway-svc/src/addrs.rs:262-277`), so one front origin serves ops and tokens. Tokens must carry
  `aud=swarog` (`modules/gateway/src/verifier.rs:175`).
- **Clients.** `lore-cli` is the public device-grant client to copy, but its audience is `lore-cli`
  (`scripts/lore-install.sh:306-320`); the portal client uses audience `swarog`. Dev seed:
  `ACCOUNTS_DEV_SEED` inserts only `dev-game` (`modules/accounts/src/clients.rs:34,409-421`).
- **Agent sessions.** `POST /accounts/agents/session` `{agentId, clientId}` → 201 `Session{user_id, token,
  refresh_token, access_expires_in_secs}` (snake_case, `api/accounts/api/src/lib.rs:191`); the client must be
  public and list `refresh_token`. The agent then refreshes at `/token` with that client id.
- **Roles.** `lore-portal` role: `apikeysctl create-role --policy "$SWAROG_PORTAL_API_POLICY"`
  (`scripts/lore-install.sh:361-398`, `scripts/lib/portal.sh:129,142`), shell-tested in
  `scripts/tests/lore_install_test.sh:243-262`; the Rust policy test compares it to `*api::user_rpc::wire_ops()`
  (`tools/apikeysctl/src/tests.rs:178-212`). No `tracker` role exists.
- **Zero-sharing precedent.** `portal` has archcheck rule 24 `portal_isolation_violations`
  (`tools/archcheck/src/main.rs:397-452`: all dependency kinds, one allowed dep, member must exist);
  `tools/*` is `Kind::Other` with no dependency rule (`:285-309`). `weles` pins its external crates locally
  (`weles/Cargo.toml:26-50`). `tools/demoseed/src/client.rs:87,216-230` is the HTTP-call pattern (copy,
  never depend: it uses `opscatalog`). No clap in the repo ("the `tools/` style — no clap",
  `tools/adminctl/src/lib.rs:3`); no per-user config dir code anywhere.
- **Tests.** Stub-server pattern: `tools/demoseed/src/client_tests.rs:2-23,256-270` (`TcpListener` on
  `127.0.0.1:0`, canned answers). Real-server pattern: `cmd/server/tests/tls_front.rs:178-290` (spawns the
  server binary on free ports, calls with reqwest) — a rollout under safe-verification.
- **Session variables** (verified 2026-12-12): Claude Code `CLAUDE_CODE_SESSION_ID` (set in tool subprocesses;
  subagents inherit the parent's value); Codex CLI `CODEX_THREAD_ID` (maintainer, openai/codex#8923; a
  subagent shell gets its own thread id); Antigravity exposes **no** variable (id only on the status-line
  stdin JSON). A Codex process started from inside Claude Code also inherits `CLAUDE_CODE_SESSION_ID`.

### Overlap

- `tools/demoseed` `Gateway`: an HTTP caller of the same front door — why not depend on it: it depends on
  `opscatalog` and `accountsapi`, which breaks zero-sharing; the CLI copies its header/path pattern.
- `tools/accountsctl`, `tools/apikeysctl`: operator tools on the DB/admin side, not user-token callers — why
  not extend: they act as the operator, the CLI acts as a user or agent through the gateway.
- `lore-cli` (Lore's client, external repo): its own audience and ops — why not reuse its client: audience
  `lore-cli` is refused by the swarog gateway.
- Archcheck rule 24: extended (a second isolated `Kind`), not duplicated as a second walker.

## Owner decisions (2026-12-12, approved: "1. ok, ale to strone po prostu zrobimy zaraz po CLI. 2. ok.")

1. **Agent commands in the CLI.** The parent needs a tool to create its agents and issue them sessions
   (agent-accounts decision 2; the portal "my agents" page is later). Recommendation: an `agent` group —
   `agent create <role>`, `agent list`, `agent session <agent> --profile <name>` (writes that profile's
   tokens), `agent disable|enable|delete <agent>` — calling the existing `accounts.*Agent` ops; the
   `tracker` role then lists the tracker user ops **plus** those six accounts ops (an agent caller is refused
   by accounts itself). Approved. The portal "my agents" page comes right after this plan (owner), before F6.
2. **Session key order.** Research found a Codex run inside Claude Code inherits `CLAUDE_CODE_SESSION_ID`, so
   checking it before Codex's own variable would put a Codex session in the Claude session's claim file.
   Recommendation: `TRACKER_SESSION_ID` → `CODEX_THREAD_ID` → `CLAUDE_CODE_SESSION_ID` (innermost harness
   first for the Claude → Codex nesting); Antigravity has no variable, so there the CLI has no key and asks for
   `--claim` (or the user sets `TRACKER_SESSION_ID`). The mirror case stays wrong: Claude Code started from
   inside Codex inherits `CODEX_THREAD_ID` and would use the Codex session's file. A fixed order cannot detect
   nesting either way; for a nested run the harness sets `TRACKER_SESSION_ID`. We pick the order for the nesting
   we expect (Claude Code delegating to Codex). Approved.

## Shared rules (every step)

- Crate `tools/tracker-cli` (package `tracker-cli`, binary `tracker`), a workspace member that depends on no
  workspace crate in any dependency kind and pins its external crates locally as `weles` does
  (`weles/Cargo.toml:50`): `reqwest` at the workspace's version and features (`Cargo.toml:279`: `0.12`,
  `rustls-tls`, `json`, default features off) plus `blocking`, so `aws-lc-rs` never enters the tree; `serde`,
  `serde_json`. Hand-rolled argument parsing, no clap.
- Config root: `TRACKER_CONFIG_DIR`, else `%APPDATA%\swarog-tracker` on Windows, else
  `$XDG_CONFIG_HOME/swarog-tracker`, else `$HOME/.config/swarog-tracker`. Per profile: gateway origin, api key,
  client id (default `tracker-cli`), default project key, cached project uuids, `on_behalf_of`; tokens in their
  own file; claim files under `claims/<profile>/<session-key>.json`. Profile chosen by `--profile`, else
  `TRACKER_PROFILE`, else the configured default; none → refuse (never use another account).
- Token refresh: one refresh at a time per profile (a lock file holding pid and time; after taking it
  re-read the token file and skip the refresh when another process already rotated; a lock older than 30 s
  is taken over, so a crashed holder never blocks the profile), because a rotated token reused outside the grace
  window kills the family and every parallel session of that profile shares it.
- Output: human text by default, one JSON document with `--json`. Exit codes: 0 ok; 1 refused or failed (the
  server's text message printed verbatim; `--json`: `{"error":{"status":<http>,"message":"…"}}`); 2 usage error;
  3 `create` found duplicates and created nothing (`--json`: the `CreateResult` as sent).
- Every request: `X-Api-Key` from the profile, `Authorization: Bearer` (refreshed when expiring), path
  wildcards filled from arguments, a JSON body for `POST` and none for `GET` (`accounts.listAgents` is a `GET`,
  `api/accounts/api/src/lib.rs:611`). All routes (wire name, HTTP method, path) live in one table,
  `tools/tracker-cli/src/routes.rs`, which Step 6b checks against the contracts.
- Tests live in sibling `*_tests.rs` files (`docs/reference/testing.md:25-34`) and use the stub-server pattern;
  only Step 7 starts a real server. Per step: `cargo test -p tracker-cli` (plus each crate in `git show --stat`).

## Steps

### Step 1: crate, profiles, HTTP client, refresh [opus]

(a) New `tools/tracker-cli/{Cargo.toml,src/main.rs,src/args.rs,src/config.rs,src/http.rs,src/auth.rs}`; root
`Cargo.toml` members. Commands `profile add|list|use`: `profile add --gateway <origin>
--api-key-file <path> [--client-id] [--project]`. `http.rs`: request builder, status→error mapping, `--json`
error object. `auth.rs`: token file, expiry check, refresh grant at `<origin>/accounts/oidc/token` with the
lock rule; `src/routes.rs` (filled by later steps). (b) First: every later step calls through it.
(c) Stub-server tests: headers sent, 401/403/409/503 map to exit 1 with the body text, refresh rotates and
writes, a held lock means no second refresh, a stale lock (older than 30 s) is taken over, a missing profile
refuses. (d) core-implementer, opus, effort medium.

### Step 2: archcheck zero-sharing rule [opus]

(a) `tools/archcheck/src/main.rs`: a `Kind::TrackerCli` (exact path `tools/tracker-cli/Cargo.toml`) checked like
rule 24 — no workspace crate in any dependency kind, no workspace crate depends on it, member must exist;
tests in `tools/archcheck/src/tests.rs`. (b) After Step 1, since the rule fails when the member is missing.
(c) Rule 24's `classify`/report plumbing reused; a test per refusal (dep, dev-dep, reverse dep, missing
member). (d) core-implementer, opus, effort medium; proof-auditor with the review (verify gate).

### Step 3: login and agent sessions [opus]

(a) `tools/tracker-cli/src/{login.rs,agent.rs}`: `login` — device authorization, print `verification_uri` and
`user_code` (and `verification_uri_complete`), poll at `interval` honouring `slow_down`/`authorization_pending`/
`expired_token`/`access_denied`, store tokens; `logout` deletes the profile's tokens. Agent group per decision 1:
`agent create|list|session|disable|enable|delete`; `agent session <agent> --profile <p>` calls
`accounts.issueAgentSession` with the target profile's client id and writes the tokens into profile `<p>`
(created from the caller's profile's gateway and key when missing). (b) After Step 1; before the item
commands so Step 6 can run as an agent. (c) Stub-server tests for each poll answer and each agent op; the
session lands in the target profile, never the caller's. (d) core-implementer, opus, effort medium.

### Step 4: session key, claim file, claim commands [opus]

(a) `tools/tracker-cli/src/{session.rs,claims.rs}`: key chain per decision 2; claim file per (profile, key);
commands `ready [--project] [--limit]`, `claim <key> [--ttl] [--for]`, `unclaim [--claim]`, `renew [--claim]`,
`mine` (`tracker.myClaims`, to recover a lost claim file). The current claim: `--claim` → `TRACKER_CLAIM` →
the session's claim file holding exactly one live claim; none, several, or no session key → exit 2 with a
message naming `--claim`. Project key → uuid through `tracker.list`, cached in the profile. (b) After Step 3.
(c) Tests: chain order and fallthrough, two sessions keep separate files, ambiguity refuses, unclaim removes the
entry, a 409 lease/token message is shown verbatim. (d) core-implementer, opus, effort medium.

### Step 5: item commands [sonnet]

(a) `tools/tracker-cli/src/items.rs`: `create` (`--type --priority --flag --area --owner --delegate
--distinct-because`, body from `--body`/`--body-file`/stdin; sends `claim_token` of the current claim when there is
exactly one live claim — no key or several claims mean no link and no error, `--claim` names one, `--no-claim`
sends none), `show`, `list [--query --fields --cursor --limit]`, `comment`, `decide --what --quote [--by]`,
`state <key> <state> [--expected-version|--current]` (`--current` reads the version first), `link <key> <kind>
<to-kind> <to>`. `on_behalf_of`: `--on-behalf-of` → `TRACKER_ON_BEHALF_OF` → profile, else not sent; `model`:
`--model` → `TRACKER_MODEL`. (b) After Step 4 (claim token, project cache). (c) Tests per command incl.
`DuplicatesFound` → exit 3 with candidates in text and `--json`, and `--json` parses for every command.
(d) core-implementer, sonnet, effort medium (follows Step 4's patterns).

### Step 6a: installer role and client [opus]

(a) `scripts/lib/tracker.sh` (`SWAROG_TRACKER_API_POLICY`: every `auth = "user"` op of `trackerapi` plus the six
accounts agent ops), `scripts/lore-install.sh`: `ensure_client` `tracker-cli` (public, audience `swarog`, grants
`device_code` + `refresh_token`), `create-role --name tracker` with the policy reset like
`swarog_portal_role_policy`, one key written next to `portal.env`; `scripts/tests/lore_install_test.sh` cases;
`tools/apikeysctl/src/tests.rs`: the policy equals `trackerapi::{user_rpc,items_rpc}::wire_ops()` minus the
`auth = "none"` ops, plus the agent ops (pattern `:178-212`). (b) After Steps 3-5 settled which ops the CLI calls.
(c) The policy test fails when a tracker user op is added and the policy is not. (d) core-implementer, opus,
effort medium; proof-auditor with the review (policy gate).

### Step 6b: dev seed client and route drift test [opus]

(a) `modules/accounts/src/clients.rs`: a second dev-seed insert for `tracker-cli` (public, audience `swarog`,
grants `device_code` + `refresh_token` — not `DEFAULT_GRANTS`, which has no device grant), under
`ACCOUNTS_DEV_SEED`, with its test; `tools/apikeysctl/src/tests.rs` (it already dev-depends on the `*api`
crates): a drift test reading `tools/tracker-cli/src/routes.rs` as text and comparing every entry's wire name,
HTTP method and path to `trackerapi::{user_rpc,items_rpc}::route_bindings()` and the accounts agent bindings
(not `opscatalog`: its checked-in catalog has no `tracker.*` op until the end-of-F1 regeneration). (b) After
Step 6a (same test file). (c) The drift test fails on a renamed op, a changed path or a changed method; the
CLI crate stays zero-sharing because the test lives outside it. (d) core-implementer, opus, effort medium;
proof-auditor with the review (drift gate).

### Step 7: end-to-end test against a local server [test-author]

(a) `cmd/server/tests/tracker_cli.rs`, `#[ignore]`d and run explicitly: it spawns the server with
`CARGO_BIN_EXE_server` like `tls_front.rs` (dev seed on) and the CLI from `TRACKER_CLI_BIN` (a prebuilt
`cargo build -p tracker-cli` binary; the test fails loudly when the variable is unset, and `server` gains no
dependency on the CLI, which Step 2 forbids). Setup: a parent registers and signs in by password as `dev-game`,
gets the global create-project grant and a project through the paths the tracker's own tests use, and the
test writes a CLI profile (gateway origin, the dev API key `dev-key-server` — the test checks its policy
admits the ops — and the parent's tokens in the documented token-file format). Then the CLI as the parent:
`agent create`, `agent session`; then as the agent: `ready`, `claim`, `create` (duplicate then `--distinct-because`),
`comment`, `state`, `unclaim`, all `--json`, DB-verified `on_behalf_of` = parent. Device login is covered by
Step 3's stub tests only (a browser step). (b) Last code step, one rollout; how to run it goes into `docs/reference/testing.md`. (c) safe-verification rules.
(d) test-author, opus, effort medium.

### Step 8: docs [docs-writer, sonnet]

(a) `docs/reference/tracker-cli.md` (install, profiles, login, agents, commands, exit codes, session key,
limits), `.claude/rules`/`AGENTS.md` pointer only if an area rule covers tools, roadmap F1.4 status line,
`docs/todo/tracker.md` Known limits (Antigravity has no session variable; subagents share a claim file; a 30-day
refresh needs a new `agent session`). (b) After the code. (c) Docs only. (d) docs-writer, sonnet, effort medium.
