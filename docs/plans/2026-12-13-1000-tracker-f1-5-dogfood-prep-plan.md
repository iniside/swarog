# Tracker F1.5: dogfood prep

Status: approved by the owner 2026-12-13 ("ok zaczynaj" on the six recommendations and both deviations)

## Context

Roadmap revision 5, decision H (owner 2026-12-13, "ok mozesz zaczynac"): F1.5 is the first phase of the
dogfooding order (F1.5 dogfood prep → F1.6 swarog in Lore → F1.7 deploy → F1.8 agent workflow), see
[the roadmap](2026-12-10-1436-agent-tracker-roadmap-plan.md) section F1.5. The session-command fix opens this
plan (owner 2026-12-13: "mozemy to zrobic na poczatku kolejnego planu"). The project → repository link moves
here from F1.9 so the new column lands before dogfood data exists (decision H; the schema rule stays DROP +
fresh boot, memory `drop-schema-rule-stays-for-now`).

Requested outcome: agents and the owner can work on the tracker from the CLI and the portal on every shell:
the portal's session command works unquoted; the CLI has the item commands the contract already serves; a lost
device-poll answer and an `agent session` over an existing profile do not silently break a login; the dev
client key can call the tracker and agent ops; a tracker project can be linked to one Lore repository.

Exclusions: F1.6 (copy tool, the swarog repository in Lore), F1.7 (deploy), F1.8-F1.11; any portal page for the
repository link (F1.10); a by-repository lookup op (F1.10 needs it, added there); server-side revoke on
`tracker logout` (separate known limit); Weles, the C# client, admindiff, admincheck; goldens, verifyctl and
splitproof (decision F: once after F1.11). Contract goldens (`docs/reference/contract-golden/contracts.txt`,
`tools/conformance/input-fields.golden.tsv`) stay red after Steps 6-7 until then.

Research 2026-12-13: three researchers (portal, repository link, CLI), anchors below.

### What exists (research, verified)

- **Session command** (`portal/src/agents_pages.rs:78-81`, called at :73; module header :2-3): POSIX-quotes the
  handle (`'Build helper#4821'`), which breaks in cmd (spaces) and PowerShell (apostrophes). `AgentSummary.id`
  is a canonical UUID; the CLI's `agent_id` (`tools/tracker-cli/src/agent.rs:64-75`) takes anything without
  `#` as an id. Profile names are `[A-Za-z0-9._-]` (`tools/tracker-cli/src/config.rs:191-193`). Tests:
  `portal/src/agents_pages_tests.rs:12, 39-42, 52, 230-234`. Mockup `UILayout/portal/my-agents.html:84-87,
  109-110`; docs `docs/reference/lore-portal.md:43-45`, `docs/reference/tracker-cli.md:46, 51-52`.
- **CLI item commands** (`tools/tracker-cli/src/items.rs`; routes `routes.rs:13`, `route()` panics on an
  unknown wire name :36; flags `args.rs:6` `VALUE_FLAGS`): `tracker decide` (`record_decision`, items.rs:197)
  and `state --what --quote --by` (closing needs-decision, :214) exist. Missing: `set_fields`
  (`api/tracker/api/src/items.rs:576`, POST `/tracker/items/{key}/fields`, `tracker.setFields`; empty field =
  unchanged, `clear` list for `CLEARABLE` items.rs:53 = delegate, area, flags, body, priority; stale version =
  Conflict, no change = Invalid), `unlink` (:556, POST `/tracker/items/{key}/unlink`, `tracker.unlink`, answers
  `()`), `decisions` (:525, POST `/tracker/projects/{id}/decisions`, `tracker.decisions`, query `item:KEY-n`,
  `decided_by:`, cursor paging). Pattern: `dispatch` arm (`main.rs:114`), `args.only`, `Session::open`,
  `json!` body, `session.call` or `projects::call` for `{id}` routes, `emit`. Tests: `test_support.rs:31`
  `stub`, status `0` = dropped connection; e.g. `items_tests.rs:306`. The installer `tracker` role
  (`scripts/lib/tracker.sh:12`) already lists the three ops; `tools/apikeysctl/src/tests.rs:347` parses
  `routes.rs` one `Route { wire, method, path }` literal per line.
- **Device poll** (`tools/tracker-cli/src/login.rs:81-110`): a transport error or unreadable body fails at once.
  Server (`modules/accounts/src/web/token.rs:650` `device_grant`, `device_codes.rs:68, :325`): an already
  redeemed code is a replay, which revokes the family it issued and answers `invalid_grant`. So a lost pending
  or `slow_down` answer is safe to retry; a lost success is not recoverable. Precedent: `auth.rs`
  `refresh_grant` retries a lost answer once (`auth_tests.rs:88`).
- **Agent session** (`agent.rs:114-165`): refuses target == caller and a mismatched client id or gateway, then
  mints, then `auth::replace` (:164) overwrites the target's tokens unconditionally; the old family stays live.
  `profile add` already refuses an existing profile (`config.rs:237`). `agent_tests.rs:138` pins the current
  overwrite.
- **Dev client** (`modules/apikeys/src/lib.rs:105-142`, `DEV_CLIENT_POLICY` :110-127): no `tracker.*` op and
  none of the six agent ops. `user_facing_catalog_ops_are_all_in_the_dev_client_policy`
  (`modules/apikeys/src/tests.rs:89-130`, `DEV_CLIENT_EXCLUDED` :91 = `match.report`) passes only because
  `opscatalog/src/generated.rs` is stale (last regenerated 9a9b9371, no tracker or agent ops; the generator
  `tools/opscatalog-gen/src/main.rs:99-100` covers both). Open item `docs/todo/tracker.md:93`.
- **Repository link**: `tracker.projects` DDL `modules/tracker/src/schema.rs:51-63`; `ADDED_COLUMNS` :180 and
  `refuse_stale_tables` :200-221 (remedy "DROP SCHEMA tracker CASCADE"); unique-index pattern :235;
  `store.rs:7` COLUMNS, :12-24 `ProjectRow`, :140-149 `set_public` CAS. Contract `Project`
  `api/tracker/api/src/lib.rs:89-101`; the model op `set_visibility` :228-240 (POST
  `/tracker/projects/{id}/visibility`, `auth="user"`, 204, `shown_public` CAS); service `service.rs:358-368`
  (`administered` :205-215, Invalid when unchanged, Conflict on a stale shown value); `fn project` :103-112;
  `UNKNOWN_KIND` → Unavailable `KIND_NOT_DECLARED` :63-68. `requires()` = authz, accounts (`lib.rs:149-151`);
  `AuthzQuery` :177; call shape `query.actions(principal, "lore", Some(repo_hex))` as review's `may_read`
  (`modules/review/src/service.rs:67-76`), admin-or-owner over global ∪ resource as lore `members.rs:58`.
  Lore's `OWNER_ACTION`/`ADMIN_ACTION` are `pub(crate)` (`modules/lore/src/service.rs:38-40`, used in
  `catalog.rs:12`, `members.rs:20`); `loreapi` exports `AUTHZ_KIND`/`READ_ACTION` (`api/lore/api/src/lib.rs:20,23`).
  Event `api/lore/events/src/lib.rs`: ids 32 lowercase hex, `RepositoryChanged{repository,name,change,by}`,
  `CHANGE_UNREGISTERED`, `REPOSITORY_CHANGED` v1; pattern review `purge.rs:24-27, 50-63` +
  `lib.rs:368-372`; tracker's own `purge.rs:13-35`, `lib.rs:215-216`. `cmd/tracker-svc/src/lib.rs:14-31` needs
  no new stub. Conformance needs a `tools/conformance/src/policy.rs` entry per new op.

## Owner decisions needed

Deviations from the roadmap's F1.5 text, for the owner to confirm: step 2 there names `decide`, which already
exists (`tracker decide`, items.rs:197), so this plan adds the missing `decisions` list instead; Step 5 (public
lore action names) and Step 9 (a `tracker project` CLI group, so the owner can link from the CLI before F1.10
gives the portal a form) are additions.

1. **Profile name in the command.** Recommendation: a concrete default, `tracker agent session <uuid> --profile
   agent-<first 8 hex of the id>`, copyable verbatim in every shell. Alternative: keep `<name>` (in cmd and
   bash `<` is a redirect, so it must be edited before running).
2. **Device-poll retry.** Recommendation: retry a transport error or a 5xx with doubled interval (RFC 8628 §3.5),
   bounded by `expires_in`; an `invalid_grant` after such a retry prints "the sign-in answer was lost; run
   `tracker login` again" instead of the raw error. A lost success is not recoverable without a server change
   (`docs/todo/accounts.md:151` stays open).
3. **`agent session` over an existing profile.** Recommendation: refuse, before the mint, when the target
   profile already holds tokens (`auth::load` answers `Some`), unless `--replace`; a saved profile without
   tokens is reused as today. With `--replace` the old refresh family is left to expire (no server revoke, like
   `logout` today). `login` gets no guard (re-login to the same profile is its normal use).
4. **Dev client.** Recommendation: all user-facing tracker ops (the `auth = "none"` public reads included) and
   all six agent ops, no new exclusions; it is the local development key.
5. **Repository link op.** Recommendation: one op `tracker.setRepository` (POST
   `/tracker/projects/{id}/repository`, 204) with `repository` (empty = unlink) and `shown_repository` CAS, like
   `set_visibility`, and like it with no history entry (the tracker has only item history); read as
   `Project.repository` (empty when unlinked). Linking needs tracker project admin and lore admin or owner on
   the repository, checked for the JWT actor (the roadmap rule: authz checks the actor, never on_behalf_of; an
   agent needs its own grant), over global ∪ resource like lore's member ops. Unlinking needs only tracker
   project admin. A second project for the same repository is Conflict. Accepted limits, written to
   `docs/todo/tracker.md`: the tracker cannot see whether a repository is registered (no `requires(lore)`), so a
   global lore admin can link an unregistered id, and an unregister that commits between the link's authz check
   and its write leaves a link no event will clear; unlinking by hand fixes both.
6. **Lore action names.** Recommendation: public `ADMIN_ACTION`/`OWNER_ACTION` in `loreapi` (additive); lore
   deletes its `pub(crate)` copies and imports them, instead of string copies in the tracker.

## Steps

### Step 1: session command by agent id [core-implementer, sonnet]

(a) `portal/src/agents_pages.rs` `session_command` takes the agent id (and builds the profile name of
decision 1); module header :2-3; `portal/src/agents_pages_tests.rs` (:12, 39-42, 52, 230-234);
`UILayout/portal/my-agents.html:84-87, 109-110`; `docs/reference/lore-portal.md:43-45`;
`docs/reference/tracker-cli.md:46, 51-52`. (b) First by owner decision; independent of the rest. (c) No
quoting at all: a UUID and `[A-Za-z0-9-]` need none; a test asserts the command has no quote, space-free
arguments and the id of the row. The lead republishes the Lore Portal mockups artifact after it lands. Tests:
`cargo test -p portal`. (d) core-implementer, sonnet, effort medium.

### Step 2: CLI set-fields, unlink, decisions [core-implementer, opus]

(a) `tools/tracker-cli/src/{items.rs,main.rs,args.rs,routes.rs}`, `items_tests.rs`. (b) First of the CLI steps;
Steps 3 and 9 touch the same crate after it. (c) `tracker set-fields <key> (--expected-version N | --current)
[--title --body --type --priority --flag.. --area --owner --delegate] [--clear F..]` (`--current` reads the item
first as `state` does; a repeated `--flag` is the full new set, flags are cleared only by `--clear flags`, as
the contract does); `tracker unlink <key> <kind> <to-kind> <to>` copies `link`; `tracker decisions [--project]
[--item KEY-n] [--by handle] [--cursor] [--limit]` copies `list` through `projects::call`. All take
`--on-behalf-of`/`--model` where the op does. Three `Route` lines in the one-literal-per-line shape. USAGE
text. Tests per command through `stub`: request line and body, `--json` output, a 409 and a 400 answer.
Tests: `cargo test -p tracker-cli -p apikeysctl`. (d) core-implementer, opus, effort medium.

### Step 3: CLI device-poll retry and agent-session guard [core-implementer, opus]

(a) `tools/tracker-cli/src/{login.rs,agent.rs,args.rs,main.rs}`, their tests (`agent_tests.rs` and the login
tests). (b) Same crate as Step 2, so after it. (c) Decisions 2 and 3. Poll: a transport error or 5xx doubles the
interval and continues while `expires_in` holds; a later `invalid_grant` after such a retry maps to the
lost-answer message; an `invalid_grant` with no prior retry keeps today's text. Session: the guard runs before
`issueAgentSession`; `--replace` added to the flags; `agent_tests.rs:138` (a saved profile without tokens)
stays as it is. Tests: stub `(0, "")` then pending then success logs in; `(0, "")` then `invalid_grant` prints
the lost-answer message; a target holding tokens without `--replace` is refused and the stub sees no request;
with `--replace` the tokens are replaced. Tests: `cargo test -p tracker-cli`. (d) core-implementer, opus,
effort medium.

### Step 4: dev client role and the ops catalog [core-implementer, opus]

(a) `opscatalog/src/generated.rs` (regenerated with `cargo run -p opscatalog-gen`, no hand edit);
`modules/apikeys/src/lib.rs` `DEV_CLIENT_POLICY`; `modules/apikeys/src/tests.rs`. (b) The catalog must be
regenerated and the policy widened in one step, or the drift test is vacuous (stale catalog) or red (new ops
missing). (c) Decision 4. Any other op the regeneration surfaces (not tracker or agent) goes into the policy or
into `DEV_CLIENT_EXCLUDED` with its reason, listed in the report. Check that the boot seed loop
(`modules/apikeys/src/lib.rs:348`, over `DEV_SEED_ROLES`) rewrites an existing dev-client role's ops and report
it. Close `docs/todo/tracker.md:93` into `tracker-done.md`. Tests: `cargo test -p apikeys -p opscatalog
-p gateway-svc -p demoseed -p loadgen` (they read `opscatalog::OPERATIONS`: `cmd/gateway-svc/tests/boots.rs:61`,
`tools/demoseed/src/client_tests.rs:157`, `tools/loadgen/src/mix_tests.rs:27`). (d) core-implementer, opus,
effort medium.

### Step 5: public lore action names [core-implementer, sonnet]

(a) `api/lore/api/src/lib.rs` (`pub const ADMIN_ACTION = "admin"`, `pub const OWNER_ACTION = "owner"` next to
`READ_ACTION`); `modules/lore/src/service.rs:38-40` (delete the local constants), `catalog.rs:12`,
`members.rs:20` (import from `loreapi`). (b) Step 6 uses them. (c) Decision 6; values unchanged. Tests:
`cargo test -p lore -p loreapi`. (d) core-implementer, sonnet, effort medium.

### Step 6: repository link: contract, storage, service [core-implementer, opus]

(a) `api/tracker/api/src/lib.rs` (`Project.repository`, op `set_repository` per decision 5);
`modules/tracker/src/{schema.rs,store.rs,service.rs}`, `modules/tracker/Cargo.toml` (`loreapi`); tracker tests.
(b) The column must land before F1.7 puts dogfood data on the host. (c) `repository text` nullable on
`tracker.projects` with `CHECK (repository ~ '^[0-9a-f]{32}$')` like `projects_key_check`;
`("projects","repository")` in `ADDED_COLUMNS` (15 → 16); `CREATE UNIQUE INDEX tracker.projects_repository` on
it (NULLs repeat). Store: `set_repository(id, shown, new)` CAS like `set_public`; a unique violation →
Conflict. Service: format check (32 lowercase hex) before authz → Invalid; `administered`; for a link,
`AuthzQuery::actions(actor, loreapi::AUTHZ_KIND, Some(repo))` holds `ADMIN_ACTION` or `OWNER_ACTION` (global ∪
resource), else Forbidden; `UNKNOWN_KIND` → Unavailable (lore not booted); unchanged → Invalid; no history
entry. `fn project` fills `repository` (empty when NULL). No `requires(lore)`. Tests: link, unlink, non-admin
on the repository Forbidden, a second project Conflict, stale shown Conflict, malformed id Invalid, lore kind
not declared Unavailable. Local dev databases need `DROP SCHEMA tracker CASCADE` once. Write decision 5's
accepted limits to `docs/todo/tracker.md`. Tests: `cargo test -p tracker -p trackerapi`. (d) core-implementer,
opus, effort medium.

### Step 7: repository link: policies and catalogs [core-implementer, sonnet]

(a) `tools/conformance/src/policy.rs` (entries for the op's fields, with the CapCase their basis cites, as for
`set_visibility`); `opscatalog/src/generated.rs` (regenerate); `modules/apikeys/src/lib.rs` dev-client line;
`scripts/lib/tracker.sh` (installer role gains the op). (b) Needs Step 6's op; the drift tests are red until
then. (c) Mechanical, following the existing `setVisibility` rows in each list. Tests: `cargo test -p
conformance -p opscatalog -p apikeys -p apikeysctl -p gateway-svc` (goldens not blessed). (d) core-implementer,
sonnet, effort medium.

### Step 8: repository link: clear on unregister [core-implementer, opus]

(a) `modules/tracker/src/purge.rs` (or a new `repository.rs`), `modules/tracker/src/lib.rs` `on_tx` and its
module header, `modules/tracker/Cargo.toml` (`loreevents`, never `lorerpc`), store, tests; `tools/topiccheck`
only if it lists subscribers (check and report). (b) Needs Step 6's column. (c) Subscription
`tracker.repository-changed.v1` on `loreevents::REPOSITORY_CHANGED`, from Genesis, as review's
`purge.rs:24-27, 50-63`; `CHANGE_UNREGISTERED` sets the column NULL in the event's transaction; other changes
are no-ops; idempotent. A re-registered repository stays unlinked. Tests: the handler clears, ignores other
changes, repeats safely. Tests: `cargo test -p tracker` (plus `-p topiccheck` if touched). (d) core-implementer,
opus, effort medium.

### Step 9: CLI project group [core-implementer, sonnet]

(a) `tools/tracker-cli/src/{projects.rs,main.rs,routes.rs}`, tests. (b) Needs Step 6's route. (c) A new
`project` command group: `tracker project show [--project KEY]` (`tracker.get`, POST
`/tracker/projects/{id}/get`, `api/tracker/api/src/lib.rs:209`) and `tracker project repository [--project KEY]
<repo-id | ->` (`-` unlinks): reads the project through `tracker.get` for `shown_repository`, then calls
`tracker.setRepository`. Two `Route` lines (`tracker.get`, `tracker.setRepository`); the hand-copied
`Project` (`projects.rs:14`) gains `repository`. Tests through `stub`. Tests: `cargo test -p tracker-cli
-p apikeysctl`. (d) core-implementer, sonnet, effort medium.

Erratum (Step 10): Step 9's clause that the hand-copied `Project` (`projects.rs:14`) gains `repository` is superseded; the
commands read the raw JSON and the field was dropped in review.

### Step 10: docs [docs-writer, sonnet]

(a) `docs/reference/tracker-cli.md` (new commands, `--replace`, login retry), `docs/reference/lore-portal.md`
if Step 1 left anything, `.claude/rules/domain-modules.md` (tracker: the `loreevents` subscription and the lore
authz check; lore: action names in `loreapi`), `docs/roadmap/feature-tracker.md` tracker row, roadmap F1.5
marked done, `docs/todo` items closed by Steps 1-9. (b) After code is final. (c) Docs only. (d) docs-writer,
sonnet, effort medium.

## Verification

Per step the listed `cargo test -p` set, one rollout at a time, local Postgres. One core-reviewer pass per code
step; proof-auditor on Steps 4 and 7 (drift gates). No goldens, verifyctl, fleet or splitproof (decision F).

## Risks

- Step 6 adds a column: every database with a tracker schema needs a DROP first; the test host has no dogfood
  data yet (F1.7 comes after).
- The lore authz check makes linking fail with Unavailable where lore is not booted (by design: no
  `requires(lore)`).
- Hand-copied CLI types drift on a field rename; the route-drift test covers paths and methods only.
