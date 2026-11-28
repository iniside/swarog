# Lore token exchange, Tier 2 (roadmap B 5c)

Date: 2026-11-28
Parent: docs/plans/2026-11-24-0004-lore-integration-roadmap-plan.md, Phase B, Step 5c; consumes the authz module
(docs/plans/2026-11-28-1015-authz-module-plan.md) and the lore kind (docs/plans/2026-11-28-1750-lore-skeleton-plan.md).
Status: approved by the owner 2026-11-28 ("ok, moze tak byc"), S1 (authz absent is `temporarily_unavailable`) and
S2 (self-asserted `owner` on the mTLS-trusted edge, at least until 5d) accepted
Plan review: first draft (env config in accounts) reviewed by core-reviewer (opus, high), REJECT, local items applied;
then redesigned around a resource-server registry on the owner's isolation ruling (below); the redesign reviewed by
core-reviewer (opus, high), REJECT with local items (gates, overlap rule, owner-keyed rows, step splits), applied.

## Context

**Requested outcome (owner, 2026-11-28):** "jak doszlismy do testow to mozemy kolejny punkt zaplanowac", the next
roadmap point after 5b: 5c, the RFC 8693 token exchange in `accounts` that turns a Lore CLI login token into a
Lore token carrying the caller's per-repository actions from `authz`.

Owner decisions (2026-11-28):
1. ~~The Lore mapping is config in accounts~~ superseded: "czekaj i gdzie by ten ACCOUNTS_LORE_KIND mialbyc, bo jak
   bedzie w accounts to lamie to zasade izolacji", then "ok tak mozemy zrobic" on the registry design. accounts
   never names Lore: it holds a generic registry of resource servers (RFC 8707 resource indicators are the
   authorization server's concept) that a module fills at boot, the way lore declares its kind with authz.
2. The portal session as a subject token, and the resource-less exchange, move to roadmap Step 12. 5c accepts only
   an access JWT from the Lore CLI login.
3. The minted token lives `min(subject exp, now + 15 min)`, has no refresh token and stays in the subject's token
   family (same `sid`). Lore does not pull our revocations, so a revoked session keeps Lore access for at most
   15 minutes.
4. `accounts-svc` reaches `authz-svc` through an *optional* stub that adds no `/readyz` check (Step 1): a normal
   stub would deadlock the boot (authz-svc boots after accounts-svc) and an authz outage would turn login unready.
   Recorded in `docs/todo/core-remote.md` to be studied later.
5. Q1 read: "powinno sie dac ustawic read, bez write, ale write bez read nie ma sensu". Lore implies `read` for any
   matching entry, so the exchange refuses (`access_denied`) a caller whose actions lack the server's declared
   required action (lore declares `read`).
6. Q2 (an `api/lore` crate for the kind and action names) is gone: lore passes them as data in its declaration.

**Excluded:** the portal subject token and the resource-less exchange (Step 12); `client_credentials` and service
principals (5d); multi-resource exchanges; `scope`-mode exchange; loreserver changes; Lore's `user_url` /
`RepositoryList` (Step 6); admin pages, including an operator view or removal of resource servers (an operator
removes a stale row by SQL until a later plan adds a page); an undeclare call.

**What Lore v0.14.0 does** (source read at tag v0.14.0; anchors are paths in the EpicGames/lore repo):
- CLI request (`lore-transport/src/auth/oidc/exchange.rs:26,126-143`): a form POST to the issuer's
  `token_endpoint` with `grant_type=urn:ietf:params:oauth:grant-type:token-exchange`, `client_id` (the advertised
  `oidc.client_id`, no secret, no Basic auth), `subject_token` (the login access token),
  `subject_token_type` and `requested_token_type` both `urn:ietf:params:oauth:token-type:access_token`, and one
  `resource` = the server's `resource_template` with `{id}` replaced by the repository id (`:56-64`). No
  `audience`. Tier 2 is chosen because the server advertises a template (`:52-82`).
- The repository id is `Partition`, 16 bytes, rendered as 32 lowercase hex (lore-skeleton plan, Context).
- Response (`:42-47,250-276`): `access_token` (must decode as a JWT), `token_type` = `bearer` (any case),
  optional `issued_token_type` (access_token or jwt URN). Expiry is read from the JWT `exp`; no refresh token is
  used. Error mapping (`:221-242`): `invalid_grant` → not authenticated; `access_denied`, `invalid_target`,
  `invalid_scope` → not authorized; anything else (including 503 `temporarily_unavailable`) → internal error, no
  retry.
- CLI check on the minted token (`lore-credential/src/jwt.rs:97-136,238-269`): its domains come from
  `root_domains` or else from URL-shaped `aud` entries, and must cover the Lore host. An `aud` of the Lore URL
  satisfies it.
- loreserver (`lore-server/src/auth/jwt.rs:141-155,340-428`, `settings.rs:220-228,333-342`): `kid` required,
  key from the issuer's JWKS, `iss` in `jwt_issuer`, `aud` in `jwt_audience`, `exp`; claims `sub iss iat exp aud`
  required. With `resource_claim = "resources"` the claim is an array of
  `{"resource_id":"urc-<hex>","permission":[...]}` (`resource_grants_authorizer.rs:54-81`); an empty claim denies
  everything except lookup; `read` is implied by any matching entry.
- Action names (`repository_authorizer.rs:29-51`): `read write owner admin migrate push-protected obliterate
  presign`, the same eight as `modules/lore/src/catalog.rs`; `create-repo` is Swarog-only.

**What exists** (verified):
- `/token` (`modules/accounts/src/web/token.rs:227-249`): `grant()` authenticates the client
  (`authenticate_client`, `:162`), then matches `grant_type` against the client's listed grants; the device grant
  runs only for a public client; the fallback arm `AUTHORIZATION_CODE | REFRESH_TOKEN | DEVICE_CODE =>
  UnauthorizedClient` (`:247`). `parse_form` (about `:101`) refuses a repeated parameter (`invalid_request`). `TokenError` (`:37-75`) has `AccessDenied` (`:50`) but no `invalid_target`;
  `grant_error` (`:95`) maps `Internal | Unavailable` to 503 `temporarily_unavailable`. `TokenResponse`
  (`:196-223`) has no `issued_token_type`.
- `grant_types` (`api/accounts/api/src/lib.rs:101-113`): `ALL` feeds the portal's client form
  (`modules/accounts/src/admin.rs:307`) and `clients::canonical` (`clients.rs:113-122`); `CONFIDENTIAL_GRANTS`
  (`clients.rs:31`) keeps confidential clients to code and refresh. `oidc_clients.grant_types` is `text[]` with no
  value CHECK. Discovery lists the grants statically (`modules/accounts/src/discovery.rs:39`).
- `AccessClaims` (`modules/accounts/src/jwt.rs:27`), `Tokens::claims` / `Tokens::sign` (`:121-137`),
  `verify_signed(token, audience)` (`:309`), `verify_against` (`:321`, pins `SWAROG_AUDIENCE`, holds the family,
  player and client revocation cut-offs), `MAX_ACCESS_TOKEN_BYTES` and the boot-time `longest_token_bytes` check
  (`:187-232`; `check_token_size` `:209-235` runs in `start`). The gateway's `AccessClaims` (`modules/gateway/src/verifier.rs:126`) pins `SWAROG_AUDIENCE`.
- accounts' wire-only contracts: `accountsapi::Directory` (`api/accounts/api/src/lib.rs:256`), provided under
  `key("accounts","directory")` (`modules/accounts/src/lib.rs:2191`), the edge faces registered at `:2207`;
  `accountsrpc::remote_factories()` (`api/accounts/rpc/src/lib.rs:40`) is what authz-svc, friends-svc, wallet-svc
  use; `provide_factories()` (`:70`) is the gateway's capability-only set. Every wire op has a line in
  `docs/reference/contract-golden/contracts.txt` (e.g. `:343` `accounts.findByHandle`, `:347` `authz.declareKind`),
  and every wire field needs an input policy row (`tools/conformance/src/input_inventory.rs:607`; precedent
  `authz.declareKind`, rows `policy.rs:153-155`, CapCases `:767-794`). Tables are `CREATE TABLE IF NOT EXISTS` in the accounts DDL (`modules/accounts/src/lib.rs:178-371`).
- `authzapi::AuthzQuery::actions(Principal, kind, Option<resource>) -> Actions{global, resource}`
  (`api/authz/api/src/lib.rs:196-226`); undeclared kind is NotFound `UNKNOWN_KIND`; a `Client` principal is refused.
- lore: `modules/lore/src/catalog.rs` declares kind `lore` from a task spawned in `start`
  (`modules/lore/src/lib.rs:125`) with `declare_until_done` (retry with backoff, `/readyz` check `lore-catalog`);
  lore reads no env today, and the conformance policy records that stance (`tools/conformance/src/policy.rs:1501-1507`). lore-svc composes `Lore` plus an authz `Stub::new` (`cmd/lore-svc/src/lib.rs`), reads
  `AUTHZ_EDGE_ADDR` (`cmd/lore-svc/src/main.rs:31`; its header says it dials only authz-svc); weles peers it on authz (`weles/fleet.split.toml:64-75`);
  processctl gives it `deps = ["authz-svc"]` (`tools/processctl/src/fleet.rs:848-849`).
- Split: `cmd/accounts-svc/src/lib.rs:11-16` composes `Metrics + Accounts`, `main.rs:31` uses
  `ProcessWiring::new()`. A `remote::Stub` contributes `stub:<provider>` to `httpmw::READINESS_SLOT` in `init`
  (`core/remote/src/lib.rs:1648-1715`). `weles/master/src/fleet_toml.rs:595-640` requires an edge peer's provider
  strictly earlier; the literal-env precedent for a back edge is `GATEWAY_EDGE_ADDR` on notifications-svc
  (`weles/fleet.split.toml:189-193`). processctl orders by `deps` (`fleet.rs:585-605`).

**Overlap (why not extend X):** the exchange extends the one `/token` endpoint, signer and revocation checks. The
registry is new because nothing in accounts knows a resource server; authz's catalog knows kinds and actions, not
audiences or URL templates, and putting OAuth audiences in authz would make authz an OAuth component. The
declare-at-boot pattern copies lore's `declare_until_done` (read in full, `modules/lore/src/catalog.rs`).

## Decisions

- **X1 registry contract.** A wire-only trait `accountsapi::ResourceServers` (no `#[http]`), provided under
  `key("accounts","resource_servers")`, one method `#[retry_safe] declare_resource_server(ResourceServer) -> Result<(), Error>`
  (wire name `accounts.declareResourceServer`).
  `ResourceServer { owner, audience, resource_template, resource_id_template, kind, required_action, actions }`:
  - `audience`: an `http`/`https` URL with a host; never `SWAROG_AUDIENCE` (a minted token must never pass as a
    Swarog bearer); the minted `aud`.
  - `resource_template`: an `http`/`https` URL containing `{id}` exactly once; the `resource` the client sends.
  - `resource_id_template`: contains `{id}` exactly once; the claim's `resource_id` (lore: `urc-{id}`).
  - `kind`: the authz kind the actions come from; `actions`: the names the token may carry (non-empty, bounded,
    unique); `required_action` is one of `actions`.
  - The id that replaces `{id}` is lowercase hex, 1-64 chars, for every server (Lore uses 32).
  - **One validation authority:** a pure `ResourceServer::validate()` in `accountsapi` holds every field rule and
    the bound constants; accounts' `declare_resource_server` and lore's `init` both call it. Malformed or out of
    bounds is `Invalid`.
  - **Order in `declare_resource_server`:** field validation first (no I/O), then the authz-handle check, then the size
    bound, then the transaction. Without an authz handle (X5) it answers `Unavailable`, so a composition that
    forgot the authz stub keeps the declaring module unready instead of failing silently at exchange time.
  - **Size bound:** a declaration whose largest possible minted token (all `actions`, the longest id, the longest
    handle) exceeds `MAX_ACCESS_TOKEN_BYTES` is `Invalid`. `check_token_size` (`jwt.rs:209-235`, runs in `start`) also
    covers the stored `resource_servers` rows, so a longer `ACCOUNTS_OIDC_ISSUER` fails at boot; rows declared
    after boot are checked by `declare_resource_server`.
  - **Rows are keyed by owner:** a re-declaration replaces the owner's row whatever its audience or template (an
    operator changing `LORE_AUDIENCE` needs no SQL; the old audience stops minting). The audience and overlap checks
    run against other owners' rows only; a clash is `Conflict`.
  - **Overlap is exact:** each template is the language `P·[0-9a-f]{1,64}·S`; two templates conflict when their
    languages intersect, decided by a product of the two linear automata (a few hundred states), not by a
    prefix/suffix rule.
  - Over the edge through `accountsrpc` like `Directory`, in `remote_factories()` only (`provide_factories()`, the
    gateway's capability-only set, is unchanged).
- **X2 table.** `accounts.resource_servers (owner text PRIMARY KEY, audience UNIQUE, resource_template UNIQUE,
  resource_id_template, kind, required_action, actions text[], updated_at)`, a new table added with
  `CREATE TABLE IF NOT EXISTS` (no older version exists, so no DROP). The conflict check and upsert run in one
  transaction under a transaction-scoped advisory lock, so two concurrent declarations cannot both pass it.
- **X3 grant.** `accountsapi::grant_types::TOKEN_EXCHANGE = "urn:ietf:params:oauth:grant-type:token-exchange"`,
  appended to `ALL` (the portal form offers it) and to discovery's `grant_types_supported` always (an unknown
  resource is `invalid_target`). Only a public client may run it; `CONFIDENTIAL_GRANTS` is unchanged. `grant()`'s
  fallback arm (`token.rs:247`) gains `TOKEN_EXCHANGE`, so a public client that does not list it gets
  `unauthorized_client`, not `unsupported_grant_type`.
- **X4 request.** `subject_token_type` must be the access_token URN, `requested_token_type` absent or that URN
  (else `invalid_request`). Exactly one `resource`: a repeated `resource` is already `invalid_request` through
  `parse_form` (unchanged); a missing one, or one no row's template matches with a valid id, is `invalid_target`;
  more than one matching row (impossible by X1) is `invalid_target` with an error log. A `scope` parameter is
  `invalid_scope`. `audience` is ignored.
- **X5 subject and authz.** Stateless first: `verify_signed(subject, client.audience)`; `claims.client_id` equals
  the authenticated client; `now < subject.exp` (strict, no leeway, so a token is never minted already expired);
  the subject carries no `resources` claim (a minted token is never a subject); not cut off by the family, player or
  client revocations, the cut-off logic factored out of `verify_against` into one function both call, never a
  copy. Then authz, OUTSIDE any accounts transaction: accounts gets `Option<Arc<dyn AuthzQuery>>` by `try_require`
  in `init` (`requires()` unchanged); `actions(Principal{User, sub}, row.kind, Some(id))`; the token's actions are
  `(global ∪ resource) ∩ row.actions` in `row.actions` order. `row.required_action` missing (this includes an
  empty set) is `access_denied`. `Unavailable`, `Internal`, NotFound `UNKNOWN_KIND` or any other authz error is
  `temporarily_unavailable`, the unexpected ones logged; no handle is `temporarily_unavailable` with an error
  log. Then one transaction: player row, then family row FOR KEY SHARE in the refresh path's order
  (`store.rs:1019-1036`), and `client_allows_tx` re-checks the client still lists the grant; any failure is
  `invalid_grant`; then the mint.
- **X6 minted token.** ES256 `at+jwt`, the active key: `iss`, `sub`, `aud` = `row.audience`, `client_id`,
  `sid` = the subject's `sid`, `iat` now, `exp` = `min(subject exp, now + ACCESS_TTL_SECS)`, a fresh `jti`,
  `preferred_username`, `resources` = `[{"resource_id": <resource_id_template with id>, "permission": [...]}]`. No
  `root_domains`. No family, no refresh token, `access_expires_at` unchanged. `resources` is an optional claim,
  absent on every other token; the gateway and `verify_access` refuse the minted token by audience.
- **X7 response.** `access_token`, `issued_token_type` = the access_token URN, `token_type` = `Bearer`,
  `expires_in`; no `refresh_token`, no `id_token`. `issued_token_type` is optional on `TokenResponse`, absent
  for the other grants.
- **X8 optional stub.** `remote::Stub::optional(provider, peer, factories)`: a `Stub::new` that contributes no
  `stub:<provider>` readiness check (still `PEER_SLOT`, still lazy, a down peer answers `Unavailable`).
  accounts-svc uses it for `authz`, its address a literal `AUTHZ_EDGE_ADDR` env in both fleets.
- **X9 lore declares itself.** lore reads `LORE_AUDIENCE` and `LORE_RESOURCE_TEMPLATE` at `init`, both or neither,
  and validates the pair with `ResourceServer::validate()` (one alone or a malformed value fails startup). The
  conformance lore stance changes from "parses no process environment" to `EnvValidation` with an `EnvCase` per
  validator branch. Neither: lore declares no resource server and logs it at info. Both: the spawned boot task
  declares the kind (unchanged) and then the resource server: `owner` `lore`, `kind` `lore`, `resource_id_template`
  `urc-{id}`, `required_action` `read`, `actions` the eight Lore names (`ACTIONS` without `create-repo`, derived
  from the one list), with the same retry and backoff. A second `/readyz` check `lore-resource-server` is red until
  it lands (absent when unconfigured). lore's `requires()` adds `accounts` and the handle is resolved
  unconditionally in `init` (requirecheck's harness runs with no env, so a conditional resolve would report it
  over-declared). lore-svc adds `Stub::new("accounts", …, accountsrpc::remote_factories())` and reads
  `ACCOUNTS_EDGE_ADDR`; accounts-svc boots before lore-svc, so no cycle.

## Steps

### Step 1 [opus]: the optional stub
(a) `core/remote/src/lib.rs` (`Stub`, `Stub::assemble`, `Stub::init`, a new `Stub::optional`) and its tests.
(b) Step 6's accounts-svc composition needs it; it is core, so it lands and is reviewed on its own.
(c) X8: a flag `init` reads to skip the `READINESS_SLOT` contribution; everything else as `Stub::new` (including
the zero-factory `register` bail). Whether the probe loop still runs is the implementer's call, stated in the doc
comment; it must not affect readiness. Tests: an optional stub's `init` contributes `PEER_SLOT` and no readiness
check; `Stub::new` still contributes both (revert the flag check and the first test fails); a call through an
optional stub to a dead address answers `Unavailable`.

### Step 2 [opus]: the registry contract, its wire glue and its gates
(a) `api/accounts/api/src/lib.rs` (`ResourceServers`, `ResourceServer` with `validate()` including the exact overlap
helper, the bound constants, `TOKEN_EXCHANGE` in `ALL`, a `TOKEN_TYPE_ACCESS` URN const), `api/accounts/rpc/src/lib.rs`
(the client in `remote_factories()` only, the face), `docs/reference/public-api-baseline/accountsapi.txt`,
`docs/reference/contract-golden/contracts.txt` (the `accounts.declareResourceServer` line),
`tools/conformance/src/policy.rs` (seven input policy rows plus CapCases as for `authz.declareKind`,
`policy.rs:153-155,767-794`), tests.
(b) Steps 3 and 5 build on it. It touches three gates, so a proof-auditor follows the core-reviewer.
(c) X1's types, trait and validator, X3's constants. Tests: the rpc round-trip like `Directory`'s; `remote_factories()`
registers the new key and `provide_factories()` does not; `validate()` per field rule; the overlap test, including
`https://h/{id}a` vs `https://h/{id}` (conflict), `https://h/a{id}` vs `https://h/{id}b` (conflict) and
`https://h/{id}` vs `https://h/x{id}` (no conflict). Gate bar: the contract-golden, public-api and conformance stages
of verifyctl green (stage commands per `docs/reference/testing.md`).

### Step 3 [opus]: the registry in accounts
(a) `modules/accounts/src/lib.rs` (DDL for X2, `provide` under `key("accounts","resource_servers")`, the face, the
`try_require` authz handle of X5), a new `modules/accounts/src/resource_servers.rs` (conflict check, upsert, the
lookup by resource), `modules/accounts/src/jwt.rs` (`check_token_size` over stored rows),
`modules/accounts/Cargo.toml` (`authzapi`), `modules/accounts/src/admin.rs` only if the client form needs the longer
`ALL`, tests `modules/accounts/src/tests/resource_servers.rs`.
(b) Needs Step 2; Step 4's exchange reads the registry.
(c) X1's rules and X2. Tests, each the once-wrong branch: a valid declaration stores; the same owner re-declaring
replaces its row, also with a new audience and template; another owner on the same audience is `Conflict`; an
overlapping template of another owner is `Conflict`; a malformed field is `Invalid` before any I/O (with no authz
handle it is still `Invalid`); a token over the size bound is `Invalid`; no authz handle is `Unavailable`; two
concurrent overlapping declarations: exactly one wins; the boot size check fails on a stored row too long for the
issuer; lookup by resource finds the row and the id, refuses non-hex and over-long ids.

### Step 4a [opus]: token plumbing
(a) `modules/accounts/src/jwt.rs` (`AccessClaims.resources`, the X6 mint and its size helper, the factored
revocation cut-off) and its tests.
(b) Needs Step 3; Step 4b uses it.
(c) X6 and X5's cut-off factoring. Tests: the minted claims (`aud` = row audience, `resource_id` from the template,
no `root_domains`, `exp` = the min); a Swarog token has no `resources` key; `verify_access` refuses the minted
token; `verify_against` behaves as before (its existing tests stay green).

### Step 4b [opus]: the exchange grant
(a) `modules/accounts/src/web/token.rs` (`TokenError::InvalidTarget`, `issued_token_type`, the `grant()` arm, the
fallback arm, `exchange_grant`), `modules/accounts/src/discovery.rs`, `store.rs` helpers, tests
`modules/accounts/src/tests/exchange.rs` with a fake `AuthzQuery`.
(b) Needs Step 4a; Step 7's proof needs it.
(c) X3-X5, X7. Tests, each the once-wrong branch: a granted resource yields `(held) ∩ row.actions` (a held action
not in `row.actions` is absent) and `exp` ≤ the subject's; a global grant alone works; no grant → `access_denied`;
held actions without `required_action` → `access_denied`; the fake authz observes no open accounts transaction (a
hook that tries the player row FOR UPDATE NOWAIT from another connection during the call and must succeed); fake
answers Unavailable → 503 `temporarily_unavailable`; an unregistered resource, a non-hex id, no resource →
`invalid_target`; two resources → `invalid_request`; another client's subject, a subject at or past `exp`, a
minted token as subject, a revoked family, a deleted player → `invalid_grant`; a confidential client listing the
grant (inserted by SQL) → `unauthorized_client`; a public client not listing it → `unauthorized_client`; a wrong
`subject_token_type` → `invalid_request`; no refresh token and the family's refresh state untouched; discovery
lists the grant; a confidential client cannot hold it through the portal.

### Step 5 [opus]: lore declares its resource server, and lore-svc dials accounts
(a) `modules/lore/src/catalog.rs` (or a new `resource_server.rs` beside it), `modules/lore/src/lib.rs` (env read and
validation, `requires()`, the unconditional handle, the spawned task, the second readiness check),
`modules/lore/Cargo.toml` (`accountsapi`), tests in `modules/lore/src/tests.rs` with a fake `ResourceServers`;
`tools/conformance/src/policy.rs` (lore's stance → `EnvValidation` with `EnvCase`s); `cmd/lore-svc/src/{lib,main}.rs`
and `Cargo.toml` (the accounts stub, `ACCOUNTS_EDGE_ADDR`, the header that says it dials only authz-svc);
`weles/fleet.split.toml` (lore-svc: an accounts edge peer); `tools/processctl/src/fleet.rs` (lore-svc: the accounts
peer address and `deps` on accounts-svc); the weles/processctl tests that pin lore-svc.
(b) Needs Step 2 (the contract), not Steps 3-4. lore-svc's composition lands here so the tree never holds a lore
that requires `accounts` in a lore-svc without the stub (`app::validate_requires`, `core/app/src/lib.rs:684`). It
touches the conformance gate, so a proof-auditor follows the core-reviewer.
(c) X9. Tests: one env var alone, or a malformed value, fails `init`; neither → no declaration and no
`lore-resource-server` check; both → the fake receives the declaration (eight actions, no `create-repo`,
`required_action` `read`, `urc-{id}`); a failing fake keeps the check red and is retried with backoff (paused
clock, like the kind's tests); the kind is still declared first. Gate bar: the conformance stage green; requirecheck
does not report `accounts` over-declared.

### Step 6 [opus]: accounts-svc dials authz, and the Lore env in both fleets
(a) `cmd/accounts-svc/src/{lib,main}.rs` (read `AUTHZ_EDGE_ADDR` with `env_addr` and `with_peer` as
`cmd/lore-svc/src/main.rs:31` does; `Stub::optional("authz", wiring.peer_or("authz","127.0.0.1:9018"),
authzrpc::remote_factories())`; fix the "dials no peer" doc comments) and `Cargo.toml`;
`tools/processctl/src/fleet.rs`: accounts-svc gets the authz peer address with no `deps` entry; `LORE_AUDIENCE` and
`LORE_RESOURCE_TEMPLATE` go into lore-svc's split-proof env and into `MONOLITH_BASE_ENV` (its array size and the
`concat_env_26_10` helper grow with it); `overrideable_env` lists are unchanged; `weles/fleet.split.toml`
(accounts-svc: literal `AUTHZ_EDGE_ADDR` with a comment like `GATEWAY_EDGE_ADDR`'s; lore-svc: the two `LORE_*` keys);
`weles/master/src/{manifest_tests,fleet_toml_tests}.rs` and `tools/checkmodules` if they pin these services. The
monolith composes nothing new.
(b) Needs Steps 1, 3, 5; the split proof needs it.
(c) Test bar: `cargo test` of processctl, weles-master and checkmodules; an accounts-svc composition test, if one
exists, shows the stub and no `stub:authz` check.

### Step 7 [test-author, opus, high]: the split proof
(a) `tools/splitproof/src/lore_exchange_checks.rs`, its `mod` line and calls in `main.rs` (monolith and split).
(b) The at-risk paths: lore-svc → accounts-svc (the declaration) and accounts-svc → authz-svc (the optional stub).
(c) lore-svc `/readyz` is 200 and `accounts.resource_servers` holds lore's row; create a public client with
`authorization_code` and the exchange grant through the portal as `oidc_code_checks.rs` does; get a login access
token by the code flow; grant the player the lore creator role on a 32-hex test resource (split: authz-svc's edge
`grant_creator` as `authz_checks.rs` / `lore_checks.rs` do; monolith: the SQL seed of `authz_checks.rs:65-90`);
exchange: assert `aud`, `sid`, `resources` (`urc-<hex>`, the eight actions, no `create-repo`) and `exp`; an
ungranted resource → `access_denied`; accounts-svc `/readyz` has no `stub:authz` check. Red proof: break the
intersection (return the held set unfiltered) and see the `resources` check fail, then green. The plan's only
splitproof run. Then a proof-auditor (opus, high).

### Step 8 [docs, sonnet, medium]: docs
(a) `docs/reference/accounts-oidc.md` (the exchange: request, errors, minted claims; the registry; the loreserver
Tier 2 config: `jwt_issuer`, `jwt_audience` = `LORE_AUDIENCE` plus the CLI client's login audience,
`resource_claim = "resources"`, `[server.auth.oidc] resource_template` = `LORE_RESOURCE_TEMPLATE`, `client_id`),
`.claude/rules/domain-modules.md` accounts entry (the registry, the exchange, the optional authz stub) and the lore
entry (now reads env, dials accounts, the second readiness check), the `modules/lore/src/lib.rs` header,
`docs/roadmap/feature-tracker.md` "Hosted Lore" row, an erratum under roadmap Step 5c (the resource is the template
URL, not `urc-<id>`; a registry filled by the module, not an operator; portal subject and resource-less exchange moved
to Step 12; the optional stub; `aud` carries the host; authz absent is `temporarily_unavailable` and `declare`
answers `Unavailable`, not `invalid_target`).
(b) After the code is final.

## Plan-end verification
The workspace suite (Step 7 is the plan's splitproof; Steps 2 and 5 ran their gate stages).

## Not checked
- A real loreserver against the minted token (Step 7 of the roadmap, the live milestone).
- The CLI's behaviour on `temporarily_unavailable` beyond the source read (an internal error, no retry).
- `repository list` under Tier 2 needs `user_url` (roadmap Step 6).
- Who may declare: `owner` is self-asserted on the mTLS-trusted internal edge (owner, 2026-11-28: accepted until 5d).
