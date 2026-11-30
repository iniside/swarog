# Service client credentials (lore roadmap step 5d)

Date: 2026-11-29
Parent: `docs/plans/2026-11-24-0004-lore-integration-roadmap-plan.md` (Step 5d)
Status: approved (owner, 2026-11-29); Steps 1-6 and 8 done; Step 7 part 1 done (red run 3 and the proof-auditor left)
Plan review: core-reviewer (opus, high) 2026-11-29: nine defects, all folded in below

## Context

Requested outcome (owner, 2026-11-29, accepting the five recommendations): a confidential OIDC client can obtain
a Lore access token for itself with the `client_credentials` grant, its permissions come from authz grants held by
the client, and deleting the client removes those grants.

Owner decisions:

1. Only service clients in 5d. Personal access tokens move to roadmap Step 12 with their player operations; whose
   permissions a PAT carries is decided there.
2. Token shape: an access token only — no refresh token, no token family, no `sid`; `sub` = `client_id`,
   `is_service_account: true`, 15-minute life. The accounts schema is unchanged. Revocation is the existing client
   cut-off on delete; loreserver does not pull it, so it honours a deleted client's token for up to 15 minutes (as 5c).
3. `resources`: a request with no `resource` parameter gets one entry whose `resource_id` is the server's wildcard
   (`urc-*` for lore), carrying the client's global-role actions; no global role → denied. A request with
   `resource` gets one entry exactly as the 5c exchange does. Lore declares the wildcard explicitly as a new
   `ResourceServer` field: authz schema DROP + boot fresh.
4. A durable `client.deleted` event from accounts and an authz grant purge like `player.deleted`.
5. Lore's own client id/secret config is deferred to roadmap Step 8, its first caller.

Also in scope (owner-accepted 5d scope): the authz Client principal allowed for writes and queries, a client choice
on the authz grants page, and the split proof.

Excluded: PATs; any loreserver client in `modules/lore`; extending apikeys (roadmap `:137`); a revocation pull
in loreserver; refresh tokens for service clients.

### What exists (verified 2026-11-29)

- Confidential-client authentication: `modules/accounts/src/web/token.rs:169-209` `authenticate_client` (basic or
  post, SHA-256 + `ct_eq`, `secret.rs:13-34`); reveal-once secret `admin.rs:1316-1343`. Client ids are assigned by
  the store (`admin.rs:1328` `insert_client`), never typed by the operator.
- Grant dispatch `token.rs:248-263`: `client_credentials` falls to `UnsupportedGrantType`.
  `api/accounts/api/src/lib.rs:105-121` `grant_types` has no `CLIENT_CREDENTIALS`; `clients.rs:31`
  `CONFIDENTIAL_GRANTS = [AUTHORIZATION_CODE, REFRESH_TOKEN]`, enforced at `admin.rs:1259` and in
  `client_allows_tx` (`clients.rs:313-330`, `secret_digest IS NULL OR $2 = AUTHORIZATION_CODE`).
- 5c exchange: `token.rs:286-332` `exchange_grant` → `authz.resource_access(Principal{User,…}, resource)` outside
  any accounts transaction → `mint_exchange_tx` (`:347-390`): `client_allows_tx(..., Some(TOKEN_EXCHANGE))` FOR KEY
  SHARE, audience must not be `SWAROG_AUDIENCE`, not any client's audience, and must be a web audience
  (`is_web_audience`), then `tokens.mint_resource` (`jwt.rs:145-197`, built from a subject `AccessClaims`).
- `AccessClaims` (`jwt.rs:28-44`) requires `sid` and `preferred_username`; the gateway verifier
  (`modules/gateway/src/verifier.rs:124-132`, aud `SWAROG_AUDIENCE` at `:149`) returns `sub` as the player id at
  `:180-207`. A service token is therefore safe from the gateway only through its audience.
- Lore v0.14.0 `AuthorizationToken`: `name`, `preferred_username` and `is_service_account` are `Option`;
  `is_service_account` has no authorization effect (hook metadata only). `resource_grants_authorizer.rs`: an
  entry matches when `resource_id` equals the rendered template or the configured `resource_wildcard`; permissions
  merge across matching entries.
- authz: `PrincipalKind::{User, Client}` (`api/authz/api/src/lib.rs:145-148`). `write_principal`
  (`modules/authz/src/service.rs:94-100`) refuses Client with `CLIENT_PRINCIPALS_NOT_YET` (`lib.rs:95`); the five
  write sites (`grant_role` `:395-425`, `write_global_role` `:534-568`, `delete_global_role` `:591-596`,
  `delete_grant` `:615-627`) then call `require_player` (`:339`), the player lock and `refuse_purged` (`:387`) and
  bind `USER`. Queries accept Client (`query_principal` `:105-111`; `store.actions(kind, pk, id, resource:
  Option<&str>)` `store.rs:626-654`). `resource_access` (`:973-1006`) gates Client to `Denied` at `:986`.
- `ResourceServer { audience, resource_template, resource_id_template, required_action, actions }`
  (`api/authz/api/src/lib.rs:205-211`), `validate()` `resource_server.rs:22-44`, DDL `modules/authz/src/lib.rs:89-98`,
  store tuple/select/upsert `store.rs:109, 329-374`; `migrate` is `CREATE … IF NOT EXISTS` with no stale-shape
  refusal (`lib.rs:161-191`). Lore builds it in `modules/lore/src/catalog.rs:71-98`.
- Player purge: `accountsevents::PLAYER_DELETED` (`api/accounts/events/src/lib.rs:75-85`) emitted with `emit_tx` in
  the delete transaction (`modules/accounts/src/lib.rs:1471-1482`); authz `on_tx` `TOMBSTONE_SUB
  "authz.player-deleted.v1"` (`modules/authz/src/lib.rs:224-239`, `projection.rs:16-26`) plants
  `authz.purged_players` (uuid PK, `lib.rs:100-104`, `ON CONFLICT DO NOTHING`); `PURGE_SWEEP_SUB` on
  `scheduler.fired{player-purge}` sweeps grants and global roles by principal kind (`projection.rs:47-105`,
  `store.rs:448-468`). `NOT_PURGED` (`store.rs:129-130`) filters only `principal_kind = 'user'`.
- `Store::delete_client` (`clients.rs:365-386`) runs its own transaction (client FOR UPDATE, families FOR UPDATE,
  `Revocation::Client`, DELETE) and emits nothing; `Store` holds no bus (the bus is on `Service`, `lib.rs:560`).
- accountsapi has `Directory` (players), `TokenState`, `Auth` (`api/accounts/api/src/lib.rs:263, 322, 344`); no
  client lookup. authz already requires accounts (`modules/authz/src/lib.rs:138-139, 200`) and `cmd/authz-svc`
  stubs it (`cmd/authz-svc/src/lib.rs:19`).
- authz admin: the principal field is `FieldKind::String` (handle or player id) resolved by `player()` through
  `Directory::find_by_handle` (`modules/authz/src/admin.rs:137-143`); client rows already render (`:561-571, 628-633,
  661-666`) with no actions.
- Discovery `modules/accounts/src/discovery.rs:40` and splitproof `d10_fields`
  (`tools/splitproof/src/oidc_discovery_checks.rs:146-154`) pin four grants.
- Conformance: `modules/authz/src/conformance.rs:116-132, 356-368` and `tools/conformance/src/policy.rs:166, 171,
  188` key on `CLIENT_PRINCIPALS_NOT_YET`; `tools/conformance/input-fields.golden.tsv:27-33` lists `server.*`.

### Overlap

- **apikeys**: issues opaque keys for the swarog API, not JWTs for an external resource server; ruled out by the
  roadmap (`:137`). Not extended.
- **5c token exchange** (`exchange_grant`, `mint_exchange_tx`, `resource_access`): the closest twin. The new grant
  reuses `authenticate_client`, the audience guards and the size bounds, and calls `resource_access` unchanged
  in shape for the `resource` case. It differs in having no subject token, so it gets its own claims constructor
  rather than bending `mint_resource`, which needs a subject `AccessClaims`.
- **`player.deleted` purge**: copied for clients (tombstone + scheduler sweep), not extended — the tombstone key
  is a text client id, not a player uuid, and the sweep scopes by `principal_kind`.
- **`Directory`**: a player directory. Client lookup is a sibling trait in `api/accounts` rather than a new
  `Directory` method, so modules that only need players do not get a client capability.
- **`resource_access`**: answers a concrete resource URL. The no-resource case has no URL to match, so it is a
  new `AuthzQuery` op keyed by audience, sharing `store.actions` and the permission intersection.

## Decisions

D1. **No-resource request names the audience.** A `client_credentials` request without `resource` must carry
`audience` (RFC 8693 parameter name) equal to a declared resource server's audience; missing → `invalid_target`,
unknown audience → `invalid_target`; an `audience` over `MAX_RESOURCE_AUDIENCE_BYTES` (`api/authz/api/src/lib.rs:54`) is
`invalid_target` too (authz answers it Invalid). A request with `resource` must not also carry `audience` (`invalid_request`).
`scope` → `invalid_scope` (as 5c).

**Errata (2026-11-30):** amended by `docs/plans/2026-11-30-1128-lore-user-service-plan.md` Step 1 (owner decision 3),
because stock Lore's `client_credentials` names no target. A confidential client holding `client_credentials` may carry
an optional default audience (`accounts.oidc_clients.default_audience`, set by Create client); a request with neither
`resource` nor `audience` uses it as if it named that `audience`, and stays `invalid_target` for a client without one.
Create client refuses a default that the mint-time audience guard would refuse; that guard stays the authority.

D2. **New authz op `audience_access(principal: Principal, audience: String) -> Result<ResourceAccess, Error>`** on
`AuthzQuery`. It selects the server by audience (unique), reads the principal's global role only
(`store.actions(kind, pk, id, None)`), requires the server's `required_action` among the held actions (same rule as
`resource_access`), and answers `Granted { audience, grant: ResourceGrant { resource_id: server.resource_wildcard,
permission: catalog ∩ global ∩ server.actions } }`, `Denied`, or `NotAResource` for an unknown audience; an audience over `MAX_RESOURCE_AUDIENCE_BYTES` is Invalid, as `resource_access`
treats an over-cap URL (`service.rs:975`). Both
`resource_access` and `audience_access` accept User and Client principals (the `:986` gate is removed).

D3. **`ResourceServer.resource_wildcard: String`.** `validate()`: 1 to `MAX_RESOURCE_ID_BYTES` (64, the cap of the
resource id the wildcard stands in for; no new constant) printable ASCII bytes, no `{id}` placeholder, and not a string `resource_id_template` renders for an id (its prefix,
1 to 64 lowercase hex digits, its suffix: `urc-0` is refused under `urc-{id}`). Lore declares
`resource_wildcard = "urc-*"` (a new `RESOURCE_WILDCARD` const beside `RESOURCE_ID_TEMPLATE`,
`catalog.rs:41`). Column `resource_wildcard text NOT NULL` in `authz.resource_servers`; the schema break is DROP +
boot fresh, and authz `migrate` refuses an existing `authz.resource_servers` without the column with a message
naming the DROP (the lore precedent `modules/lore/src/lib.rs:184-200`; the check takes the schema name, like
lore's `refuse_stale_repositories(pool, schema)`, so its test runs on a scratch schema). **Rollout:** the lead runs
`DROP SCHEMA authz CASCADE` on the local Postgres once, after the cargo/rustc and fleet gate shows nothing running,
before dispatching Step 1; authz re-creates the schema on the next boot or test. The same drop runs `DROP SCHEMA lore CASCADE`: a lore
repository row whose creator grant lived in the dropped authz schema would otherwise survive with no owner.

D4. **Service claims are mint-only.** A new `ServiceClaims { iss, sub, aud, iat, exp, client_id,
is_service_account, resources }` in `modules/accounts/src/jwt.rs` with a `mint_service` constructor that shares
`MAX_RESOURCE_ANSWER_JSON_BYTES` / `MAX_ACCESS_TOKEN_BYTES` and the 15-minute `ACCESS_TTL`. No `sid`, no
`preferred_username`. `AccessClaims` and the gateway verifier are unchanged: accounts never verifies a service
token, and the mandatory audience guard (D5) keeps it away from the gateway. `/revoke` of a service token stays
an RFC 7009 no-op 200 (`revoke.rs` decodes with the client's own audience).

D5. **The service mint keeps 5c's audience guards**: the audience is not `SWAROG_AUDIENCE`, not any client's
audience, and `is_web_audience`. The guard function is extracted from `mint_exchange_tx` and called by both, so it
has one authority.

D6. **Confidential clients may hold `client_credentials`.** `grant_types::CLIENT_CREDENTIALS =
"client_credentials"` (`ALL` grows to 7); `CONFIDENTIAL_GRANTS` adds it; `client_allows_tx` allows it only for a
confidential client; the admin form refuses it for a public client. Discovery's `grant_types_supported` and
`d10_fields` add it.

D7. **Mint ordering**: `authenticate_client` → call authz (`resource_access` or `audience_access` with
`Principal { kind: Client, id: client_id }`) outside a transaction → in one transaction
`client_allows_tx(..., Some(CLIENT_CREDENTIALS))` (FOR KEY SHARE, so a concurrent `delete_client` either precedes
and refuses the mint, or waits; the `FOR UPDATE` in `delete_client` conflicts with `FOR KEY SHARE`) → audience guard → `mint_service`. authz absent → `temporarily_unavailable` (503),
as 5c.

D8. **`client.deleted`**: `ClientDeleted { client_id: String }`, `CLIENT_DELETED = define("client.deleted", 1,
HistoryPolicy::MinRetention { days: 90 })` in `api/accounts/events`, with a golden sample. Emitted with `emit_tx`
inside the delete transaction: `Store::delete_client` becomes `delete_client_tx(&mut tx, client_id)` and the
Service wrapper owns the transaction and the emit (the `delete_player_steps` shape). Audit does not subscribe
(not requested): `client.deleted` goes into audit's `NOT_LOGGED` (`modules/audit/src/tests.rs:75-85`) with a reason,
or the audit drift test (`:96-125`) goes red. Every direct caller of `Store::delete_client` (tests at
`modules/accounts/src/tests/tokens.rs:436, 771`, `modules/accounts/tests/client_grants.rs:188`,
`modules/accounts/src/admin_tests.rs:1354`) moves to the Service path, so no delete path without the emit survives.

D9. **`ClientDirectory`** in `api/accounts/api`: `async fn find_client(&self, client_id: String) ->
Result<Option<ClientSummary>, Error>` with `ClientSummary { client_id: String, display_name: String, confidential:
bool }`, wire-generated like `Directory`, registry key `key("accounts", "client_directory")`, provided by accounts,
required by authz (authz already declares `accounts` in `requires()`), and served
cross-process by the meta glue and a `remote_factories` entry in `api/accounts/rpc/src/lib.rs:24-44` (shared by
every *-svc that stubs accounts, so `cmd/authz-svc` needs no edit), `register_server` on accounts' edge
(`modules/accounts/src/lib.rs:2127-2131`) and the `describe()` entry (`:2147`).

D10. **authz Client writes** mirror the player path: `require_client` (via `ClientDirectory`, unknown → the
existing not-found error shape), a client advisory lock key, a `purged_clients` tombstone check
(`refuse_purged_client`), and `CLIENT` bound instead of `USER`. `CLIENT_PRINCIPALS_NOT_YET` is removed from the
API. `NOT_PURGED` also excludes rows of purged clients.

D11. **Client purge**: `authz.purged_clients (client_id text PRIMARY KEY, deleted_at, swept_at)`; `on_tx` sub
`authz.client-deleted.v1` (Genesis) plants it idempotently; the existing `player-purge` scheduler fire also sweeps
`purged_clients` (bounded per fire like players, client lock in id order). Client ids are store-assigned, so a
tombstoned id is not reissued — with one exception: `seed_dev_client` (`clients.rs:182-194`) re-inserts the fixed
`dev-game` id when `ACCOUNTS_DEV_SEED` is on, and tombstones are permanent (`store.rs:463` only stamps
`swept_at`). A deleted-then-reseeded `dev-game` is refused by authz writes forever. Dev-only; filed as a Known
limit in `docs/todo/authz.md` in Step 4b, not handled.

D12. **Admin client choice**: the Grants and Global tabs get a `client` field (`FieldKind::String`, a client id)
beside `player`; exactly one of the two must be set. `client()` resolves it through `ClientDirectory` and shows
`display_name` in the toast. Client rows gain the same row actions as player rows (revoke / clear).

## Steps

### Step 1 [opus]: the resource-server wildcard
(a) `api/authz/api/src/lib.rs` (`ResourceServer`), `api/authz/api/src/resource_server.rs` (`validate`, D3),
`api/authz/api/src/resource_server_tests.rs`, `api/authz/rpc/src/tests.rs`, `modules/authz/src/lib.rs` (DDL,
stale-shape refusal taking the schema), `modules/authz/src/store.rs` (tuple, select, upsert),
`modules/authz/src/conformance.rs` (`probe_server`), `modules/authz/src/resource_servers_tests.rs`,
`modules/lore/src/catalog.rs` (+ `RESOURCE_WILDCARD`), `modules/lore/src/tests.rs`,
`tools/processctl/src/fleet_tests.rs`, `tools/conformance/input-fields.golden.tsv`, `tools/conformance/src/policy.rs`
(key + CapCase at `MAX_RESOURCE_ID_BYTES`), `tools/splitproof/src/lore_exchange_checks.rs` ([LX1] reads the new
column), `docs/reference/public-api-baseline/authzapi.txt` (hand-edited).
(b) First: D2's answer and the proof depend on the field. Before dispatch the lead runs the D3 rollout drop.
core-reviewer + proof-auditor (conformance golden, splitproof).
(c) Tests: `validate` refuses an empty wildcard, one over 64 bytes, one holding `{id}`, and one the id template
renders for a real id; the stale-shape refusal fires on a scratch-schema table without the column; the lore catalog declares
`urc-*`. Bar: revert each rule, its test fails.

### Step 2 [opus]: authz queries for clients and `audience_access`
(a) `api/authz/api/src/lib.rs` (`AuthzQuery::audience_access`, the `resource_access` doc), `api/authz/rpc`,
`modules/authz/src/service.rs` (remove the `:986` gate; `audience_access` per D2), `modules/authz/src/tests.rs`,
`modules/authz/src/conformance.rs` and `tools/conformance/src/policy.rs` (a probe and cap case for the new op),
`tools/conformance/input-fields.golden.tsv` (`authz.audienceAccess` rows, like lines 50-52),
`docs/reference/contract-golden/contracts.txt`, `authzapi.txt`.
(b) Needs Step 1's field; accounts (Step 6) calls it. Client writes arrive only in Step 4a, so these tests seed
client global roles and grants by SQL. core-reviewer + proof-auditor (conformance, golden).
(c) Tests: a client with a global role gets the wildcard entry with catalog ∩ global ∩ server.actions; no global
role → `Denied`; a global role lacking `required_action` → `Denied`; unknown audience → `NotAResource`; an over-cap
audience → Invalid; a client's resource grant reaches `resource_access` as `Granted` (the once-wrong `:986` branch).

### Step 3a [opus]: accounts `ClientDirectory`
(a) `api/accounts/api/src/lib.rs` (`ClientDirectory`, `ClientSummary`), `api/accounts/rpc/src/lib.rs` (meta glue,
`remote_factories` entry), `modules/accounts/src/lib.rs` (provide; `register_server` at `:2127-2131`; `describe()`
`:2147`), `modules/accounts/src/clients.rs` (the lookup query), accounts tests,
`docs/reference/contract-golden/contracts.txt`, `accountsapi.txt` (hand-edited).
(b) Step 4a requires it. core-reviewer.
(c) Tests: `find_client` returns the summary for a live client and `None` for an unknown and a deleted one; an rpc
round-trip test through the generated client and server.

### Step 3b [opus]: `client.deleted`
(a) `api/accounts/events/src/lib.rs` (D8 + golden sample), `modules/accounts/src/clients.rs` (`delete_client_tx`),
`modules/accounts/src/lib.rs` (Service `delete_client` owning the transaction and `emit_tx`),
`modules/accounts/src/admin.rs:1372-1380` caller, the four test callers named in D8, `modules/audit/src/tests.rs`
(`NOT_LOGGED`), `accountsevents.txt` (hand-edited) and the events golden.
(b) Step 4b subscribes. topiccheck learns the topic in 4b with its subscriber, so no step leaves it red.
core-reviewer + proof-auditor (event golden, audit drift list).
(c) Tests: a delete emits exactly one `client.deleted` in the same transaction; a delete that rolls back emits none;
the token families and the client cut-off still behave as before (the existing delete tests stay green).

### Step 4a [opus]: authz client writes
(a) `modules/authz/src/service.rs` (D10 without the purge: `require_client`, client lock, `CLIENT` bound),
`modules/authz/src/lib.rs` (require `ClientDirectory`), `api/authz/api/src/lib.rs` (drop
`CLIENT_PRINCIPALS_NOT_YET`, `AuthzWrite` doc), `api/authz/api/src/tests.rs:16`, `modules/authz/src/conformance.rs` and
`tools/conformance/src/policy.rs` (the probes keyed on the removed message; `answer()` installs a fake
`ClientDirectory`), `modules/authz/src/tests.rs`, `authzapi.txt`.
(b) Needs 3a. core-reviewer + proof-auditor (conformance).
(c) Tests: grant, global set, global clear and revoke for a client; an unknown client refused; player writes unchanged.

### Step 4b [opus]: the client purge
(a) `modules/authz/src/lib.rs` (`purged_clients` DDL, `on_tx` sub `authz.client-deleted.v1`),
`modules/authz/src/projection.rs` (plant, sweep on the `player-purge` fire), `modules/authz/src/store.rs`
(`NOT_PURGED`, plant, sweep), `modules/authz/src/service.rs` (`refuse_purged_client` under the client lock),
`modules/authz/src/tests.rs`, `tools/topiccheck/src/main.rs` (`defined_topics`), `docs/todo/authz.md` (the
`dev-game` Known limit, D11).
(b) Needs 3b and 4a. core-reviewer + proof-auditor (topiccheck). A second review round is allowed (purge race).
(c) Tests: a write for a tombstoned, unswept client is refused (the purge race); a redelivered `client.deleted` is a
no-op; a tombstoned, unswept client's grants are hidden from holder listings (`NOT_PURGED`); the sweep removes the
client's grants and global role and leaves a player and another client untouched; `tests.rs:1332-1369` (client rows
survive a player sweep) still holds.

### Step 5 [opus]: admin client choice
(a) `modules/authz/src/admin.rs` (D12: the `client` field on Grants and Global, `client()` resolver, row actions on
client rows; `FIELD_MESSAGES` maps `CLIENT_DELETED` to the `client` field, as `PLAYER_DELETED` maps to `player`),
its admin tests and goldens.
(b) Needs 4a. core-reviewer. Uses the existing field primitives; no new primitive.
(c) Tests: setting a global role and a grant by client id; both or neither field set is refused; an unknown client
id is refused; a deleted client is refused on the `client` field; revoke on a client row.

### Step 6 [opus]: the `client_credentials` grant
(a) `api/accounts/api/src/lib.rs` (`grant_types::CLIENT_CREDENTIALS`, `ALL` to 7), `accountsapi.txt:379`,
`modules/accounts/src/web/token.rs` (new arm, D1, D7; the audience guard extracted per D5),
`modules/accounts/src/jwt.rs` (D4, `check_token_size` covers the service shape),
`modules/accounts/src/clients.rs` (`CONFIDENTIAL_GRANTS`, `client_allows_tx`), `modules/accounts/src/admin.rs:1259`
(public client refused), `modules/accounts/src/discovery.rs:40`, `tools/splitproof/src/oidc_discovery_checks.rs`
(`d10_fields` + its test), `tools/splitproof/src/accounts_token_checks.rs:129-141` (the [TK3] public client takes
`ALL` minus `client_credentials`), accounts tests.
(b) Needs Steps 2 and 3a. core-reviewer + proof-auditor (splitproof pins).
(c) Tests in `modules/accounts/tests/`: a confidential client with a global role gets a token whose claims are
exactly `iss sub=client_id aud client_id is_service_account=true resources=[{resource_id:"urc-*",…}] iat exp` (no
`sid`, no `preferred_username`, 15 min); with `resource` the 5c entry; no global role → `access_denied`; neither
`audience` nor `resource` → `invalid_target`; both → `invalid_request`; a public client → `unauthorized_client`; a
wrong secret → `invalid_client`; authz absent → 503; a token with `aud = SWAROG_AUDIENCE` is never minted (the
guard's once-wrong branch). The D7 re-check: a fake authz that deletes the client while it answers → no token. The
confidential-only clause: a store-level `client_allows_tx` test with a public client holding `client_credentials`
in its row (inserted by SQL) answers false.

### Step 7 [test-author, opus, high]: the split proof
(a) New `tools/splitproof/src/client_credentials_checks.rs`, wired in `main.rs` beside `lore_exchange_checks` in both
topologies; `Created.secret` in `oidc_code_checks.rs` made `pub(super)`.
(b) At-risk paths: admin-svc → authz-svc → accounts-svc (the client global role set on the admin page, the client
lookup over the accounts edge), accounts-svc → authz-svc (`audience_access`), accounts-svc → plane → authz-svc
(`client.deleted` purge).
(c) Checks [CC1]–[CC4] and their monolith twins: a client created through the portal (`create_client`, confidential,
`client_credentials`) and given the lore `creator` global role on the authz page gets a token with the wildcard
entry whose permission is the eight actions without `create-repo`; with `resource` the 5c entry; a client with no
role gets `access_denied`; deleting the client through the portal (the [TK4] path) tombstones it and the forced
`player-purge` fire sweeps its `authz.global_roles` row (the [DL15] polling shape). Red runs: remove
`client_directory_rpc::register_server` from accounts' edge registration → split [CC1] red, monolith green; restore
the `:986` gate → [CC2] red; drop the `client.deleted` emit → [CC4] red. Followed by a proof-auditor (opus, high).

### Step 8 [docs, sonnet, medium]: docs
`docs/reference/accounts-oidc.md` (the grant, D1, D4, the 15-minute lag), `.claude/rules/domain-modules.md`
(accounts: confidential clients may hold `client_credentials`, emits `client.deleted`, provides
`ClientDirectory`; authz: client principals, the deleted-client purge beside the deleted-player one (today the authz entry names
only the player purge); lore: the wildcard, while "a client principal is
Invalid" stays true for lore's own ops), the three module headers, `docs/reference/module-reference.md`,
`docs/roadmap/feature-tracker.md`, the parent roadmap's 5d line (PATs → 12, lore client config → 8).

## Errata

- 2026-11-29, after 1accac31: D3 and Step 1(c) asked that the wildcard grant fit `MAX_RESOURCE_GRANT_BYTES` and that an
  oversized wildcard grant be refused. That rule cannot fire: the wildcard is at most `MAX_RESOURCE_ID_BYTES`, below
  any rendered id, so the id grant is always the longest. The branch and its test were removed. Review of 1accac31
  also found that a wildcard equal to a rendered id was accepted; D3 now refuses it.
- 2026-11-29, after 4c0b8b35: D9 named the registry key `client-directory`; the rpc macro registers the remote client
  under the trait's snake-case name, so the key is `client_directory` (D9 corrected). Step 3a's file list also missed
  the files every new wire trait touches: the `rpc_modules()` lists in `tools/topiccheck/src/golden.rs` and
  `tools/opscatalog-gen/src/main.rs`, the conformance policy row, `input-fields.golden.tsv` and the accounts probe.
  Step 3a's test `modules/accounts/src/tests/client_directory.rs` is a fifth direct caller of `Store::delete_client`
  that D8 does not list; Step 3b moves it with the others.
- 2026-11-30, after 1b77190d and d410159c: Step 3b(b) said topiccheck learns `client.deleted` in 4b so no step
  leaves it red. That cannot hold: `defined_topics_matches_every_define_site_on_disk` and contract-golden's STALE
  check force the `defined_topics()` entry in the same step as the `define` (d410159c), and from then on
  `topiccheck --strict`, `--durability-strict` and `current_tree_has_zero_unsubscribed_in_both_profiles` are red
  (`client.deleted` unsubscribed) until Step 4b's subscription lands. D8 also placed `client_grants.rs` under
  `modules/accounts/tests/`; it is `modules/accounts/src/tests/client_grants.rs`.

## Plan-end verification

`cargo run -p verifyctl -- --fast`, then the full split proof in both topologies (all [CC], [LX], [SK5], [DL15],
`d10_fields` green; no new red against `expected-red.txt`), and a check that every hand-edited baseline line
matches what `public-api` generates.

## Not checked

- A real loreserver accepting the service token (roadmap Step 7 live milestone).
- Gateway behaviour for a service token beyond the audience refusal (the token never carries `SWAROG_AUDIENCE`).
- Admin goldens for the authz page beyond the two tabs touched.
- A reseeded `dev-game` after its deletion (D11 Known limit).
