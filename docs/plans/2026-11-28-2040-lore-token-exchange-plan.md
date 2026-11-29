# Lore token exchange, Tier 2 (roadmap B 5c)

Date: 2026-11-28
Parent: docs/plans/2026-11-24-0004-lore-integration-roadmap-plan.md, Phase B, Step 5c; consumes the authz module
(docs/plans/2026-11-28-1015-authz-module-plan.md) and the lore kind (docs/plans/2026-11-28-1750-lore-skeleton-plan.md).
Status: revision 2 approved by the owner 2026-11-29 ("ok")
Plan review: first draft (env config in accounts) reviewed by core-reviewer (opus, high), REJECT, local items applied;
then redesigned around a resource-server registry on the owner's isolation ruling (below); the redesign reviewed by
core-reviewer (opus, high), REJECT with local items (gates, overlap rule, owner-keyed rows, step splits), applied.

## Context

**Requested outcome (owner, 2026-11-28):** "jak doszlismy do testow to mozemy kolejny punkt zaplanowac", the next
roadmap point after 5b: 5c, the RFC 8693 token exchange in `accounts` that turns a Lore CLI login token into a
Lore token carrying the caller's per-repository actions from `authz`.

Owner decisions (2026-11-28; decision 1's placement and the Overlap paragraph are superseded by Revision 2):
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
  (`api/authz/api/src/lib.rs:196-226`); undeclared kind is NotFound `UNKNOWN_KIND`; a `Client` principal is accepted and answers empty (`modules/authz/src/service.rs:110-116`).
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

**Overlap (revision 1, superseded by Revision 2):** the exchange extends the one `/token` endpoint, signer and revocation checks. The
registry is new because nothing in accounts knows a resource server; authz's catalog knows kinds and actions, not
audiences or URL templates, and putting OAuth audiences in authz would make authz an OAuth component. The
declare-at-boot pattern copies lore's `declare_until_done` (read in full, `modules/lore/src/catalog.rs`).

## Revision 2 (2026-11-28)

Owner, 2026-11-28, after the Step 2-3 reviews: "po co ta wiedza jest w ogole dla accounts, ktore ma zarzadzac kontami
uzytkownikow, a tu nagle potrzebuje jakis stalych z authz", then "tak zrob to poprawnie". accounts must know nothing of
the authz vocabulary (kinds, actions, the name grammar, authz limits), and `*api` crates must not reference each other.
This overrides owner decision 1's placement of the registry and the Overlap paragraph's "putting OAuth audiences in
authz would make authz an OAuth component": the registry describes a resource that authz protects, so authz owns it,
and accounts stays the token issuer that copies authz's answer into the token.

Landed under revision 1 and kept: Step 1 (`Stub::optional`, 28cc90d7); from Steps 2-3 `grant_types::TOKEN_EXCHANGE`,
`TOKEN_TYPE_ACCESS`, accounts' `try_require` authz handle, `longest_claims`, `AccessClaims.resources`.
Landed under revision 1 and removed by Step 2.1: the accounts registry (4dd9f0b2, 927d6f64, a6c12977): the
`accountsapi::ResourceServers` contract, `ResourceServer`, its validator and overlap automaton, the `accountsapi →
authzapi` and `url` dependencies, the rpc glue, the `accounts.declareResourceServer` golden, baseline and conformance
rows, the topiccheck entry, `accounts.resource_servers` and `modules/accounts/src/resource_servers.rs`, and the stored-row
loop in `check_token_size`. The overlap automaton and the lookup move to authz (Step 3.1) rather than being rewritten.
Research: researcher (opus, high), 2026-11-28, anchors below.

## Decisions

- **X1 registry contract, in authz.** An additive method on `authzapi::AuthzCatalog` (no new trait, so
  `authzrpc::remote_factories()` is unchanged; `declare_kind` is unchanged, so no BREAKING wire change):
  `#[retry_safe] declare_resource_server(kind, owner, ResourceServer) -> Result<(), Error>`, wire name
  `authz.declareResourceServer`. `ResourceServer { audience, resource_template, resource_id_template, required_action,
  actions }`:
  - One resource server per kind. The kind must already be declared by the same `owner` (else NotFound
    `UNKNOWN_KIND` or Conflict `KIND_OWNED_ELSEWHERE`, the existing codes); `actions` is a non-empty, unique subset
    of the kind's catalog (lore leaves out `create-repo`), `required_action` one of them. Names follow authz's one
    grammar (`check_name`, `modules/authz/src/service.rs:56`), made public in authzapi so lore's init and authz
    share it.
  - `audience`: an `http`/`https` URL with a host (so it can never equal accounts' `swarog` audience, without authz
    naming accounts); `resource_template`: an `http`/`https` URL containing `{id}` exactly once;
    `resource_id_template`: `{id}` exactly once (lore: `urc-{id}`). The id is lowercase hex, 1 to 64 chars.
  - **Field caps (authzapi constants, each a `Validated { cap }` conformance row):** `MAX_RESOURCE_AUDIENCE_BYTES`
    (256), `MAX_RESOURCE_TEMPLATE_BYTES` (256), `MAX_RESOURCE_ID_TEMPLATE_BYTES` (128), `MAX_RESOURCE_ID_BYTES` (64), and
    `MAX_RESOURCE_URL_BYTES` = `MAX_RESOURCE_TEMPLATE_BYTES` - 4 + `MAX_RESOURCE_ID_BYTES` for `resource_access`'s
    `resource` (longer than `MAX_RESOURCE_BYTES`, so `check_resource` is not its bound). Every string field is ASCII
    with no control character, `"` or `\`, so its JSON form is its raw bytes and a worst case of `x`s is exact.
  - A pure `ResourceServer::validate()` in authzapi holds every field rule except the catalog subset (which needs the
    store); lore's init calls it on `LORE_*`, authz's op calls it first. The `url` dependency moves to authzapi.
  - **Size bound, a contract of authz:** authzapi publishes `MAX_RESOURCE_GRANT_BYTES`, the `serde_json` length of one
    `ResourceGrant` (X5) with the longest id and all declared actions. authz refuses (`Invalid`) a declaration whose
    worst-case grant exceeds it. `MAX_RESOURCE_GRANT_BYTES` and `MAX_RESOURCE_AUDIENCE_BYTES` are picked so that
    accounts' worst-case exchange token fits `MAX_ACCESS_TOKEN_BYTES` with an issuer of 128 bytes (the default is far
    shorter) and lore's eight actions fit the grant bound; 2.2 measures with `longest_claims` and states the numbers in
    the constants' docs; if no values satisfy both, 2.2 stops and reports to the owner.
  - **Order in the op:** `validate()` (no I/O), then one transaction under an authz-wide advisory lock (the existing
    `lock_key` helper, `modules/authz/src/store.rs:7-30`): the kind row and owner, the catalog subset, then the audience
    and exact template-overlap checks against other kinds' rows (Conflict), then the upsert by kind. Overlap stays the
    exact language intersection of `P·[0-9a-f]{1,64}·S` (the automaton moves from `api/accounts/api/src/resource_server.rs`
    into `modules/authz`, private).
  - A re-declaration replaces the kind's row whatever its audience or template.
  - **Lock wait:** the authz-wide lock is taken with `SET LOCAL lock_timeout` (5 s); a timeout answers `Unavailable`, so
    lore's declare task retries.
  - A later `declare_kind` that narrows the catalog leaves the row as is; the query filters by the current catalog.
- **X2 table.** `authz.resource_servers (kind text PRIMARY KEY REFERENCES authz.kinds, audience UNIQUE,
  resource_template UNIQUE, resource_id_template, required_action, actions text[], updated_at)`, `CREATE TABLE IF NOT
  EXISTS`. The orphaned `accounts.resource_servers` from revision 1 is dropped by hand on dev and proof databases
  (DROP + boot fresh, no bridge in the DDL).
- **X3 grant.** Unchanged: `TOKEN_EXCHANGE` in `ALL` and discovery, public clients only, the fallback arm
  (`modules/accounts/src/web/token.rs:247`). Its doc comment stops linking to a registry type.
- **X4 request.** Unchanged, except "no row matches" is authz's `NotAResource` answer → `invalid_target`.
- **X5 subject and authz.** accounts' stateless checks are unchanged (strict `now < exp`, no `resources` claim on the
  subject, client binding, the revocation cut-off factored out of `verify_against`). Then one call OUTSIDE any accounts
  transaction, a new additive method on `authzapi::AuthzQuery`:
  `resource_access(principal: Principal, resource: String) -> Result<ResourceAccess, Error>` with
  `ResourceAccess::{NotAResource, Denied, Granted { audience, grant: ResourceGrant { resource_id, permission } }}`.
  authz is the one authority for matching the resource, extracting the id, the grant lookup (the existing
  `store::actions` query, `store.rs:546`, no second grant query), `(global ∪ resource) ∩ row.actions` in catalog
  order, and `required_action` (missing → `Denied`; a `Client` principal is always `Denied`). accounts maps `NotAResource` → `invalid_target`, `Denied` →
  `access_denied`, any error or no handle → `temporarily_unavailable` (S1). accounts never reads a kind or an action
  name; it copies `grant` into the token. Then the transaction of revision 1, any failure `invalid_grant`, then the mint. Erratum (2026-11-29): the
  transaction takes `client_allows_tx` first, then the player row and the family FOR KEY SHARE, the order
  `delete_client` locks in; the order once written here (player, family, client) would deadlock with it.
- **X6 minted token.** As revision 1, with `aud` = the answer's `audience` and `resources` = `[grant]`; the claim
  element type is `authzapi::ResourceGrant` itself (accounts' own `ResourceClaim` is deleted in 4a), so the bound and the
  token share one serde shape (`{"resource_id": …, "permission": [...]}`). The mint transaction refuses
  (`temporarily_unavailable`, error log) when the answer's audience equals any `accounts.oidc_clients.audience`, so a
  minted token never passes a relying party's check and a login token never passes the resource server's. accounts refuses to mint (`temporarily_unavailable`, logged) when the
  answer's audience is over `MAX_RESOURCE_AUDIENCE_BYTES`, its serialized grant over `MAX_RESOURCE_GRANT_BYTES`, or
  the signed token over `MAX_ACCESS_TOKEN_BYTES` (an authz peer of another build). `check_token_size` at boot checks
  the worst case from the two authzapi constants and reads no authz rows, so no module's row can stop accounts from
  booting. Amended by Step 4a.1 (owner, 2026-11-29): accounts reads authzapi's one answer bound,
  `MAX_RESOURCE_ANSWER_JSON_BYTES`, in place of the two field caps.
- **X7 response.** Unchanged.
- **X8 optional stub.** Unchanged (landed).
- **X9 lore declares itself, to authz.** lore reads `LORE_AUDIENCE` and `LORE_RESOURCE_TEMPLATE` at init, both or
  neither, validated by authzapi's `ResourceServer::validate()`; the conformance lore stance becomes `EnvValidation`
  with an `EnvCase` per branch. Both set: the boot task declares the kind, then the resource server (`urc-{id}`,
  `required_action` `read`, the eight Lore actions = `ACTIONS` without `create-repo`), same retry and backoff, a
  second `/readyz` check `lore-resource-server`. lore's `requires()` stays `["authz"]`; lore-svc, weles and processctl
  are unchanged (lore-svc already dials authz-svc, `cmd/lore-svc/src/lib.rs:18-22`).

## Steps

### Step 1 [opus]: the optional stub — done (28cc90d7)

### Step 2.1 [opus]: take the registry out of accounts
(a) Delete or revert what revision 1 added for the registry (list in Revision 2): `api/accounts/api/src/{lib.rs,
resource_server.rs,tests.rs}`, `api/accounts/api/Cargo.toml` (`authzapi`, `url`), `api/accounts/rpc/src/{lib.rs,tests.rs}`,
`api/accounts/rpc/Cargo.toml` (the `tokio` dev-dependency; `Cargo.lock`), `modules/accounts/src/{lib.rs,resource_servers.rs,
conformance.rs,jwt.rs}` (the row loop and `longest_exchange_token_bytes`; 4a writes the worst case fresh; the
`Service.authz` doc comment rewritten), `modules/accounts/src/tests/resource_servers.rs` (the whole file; 4b proves the
handle through `init_with`), the `TOKEN_EXCHANGE` doc link to `ResourceServer`, `tools/conformance/src/policy.rs` and `input-fields.golden.tsv`, `tools/topiccheck/src/golden.rs`,
`docs/reference/contract-golden/contracts.txt`, `docs/reference/public-api-baseline/accountsapi.txt`; the
`docs/todo/accounts.md` and `conformance.md` items about the removed code: those about logic that moves (template URL
check, audience canonical form, the concurrent test, the at-cap CapCase answer, count CapCases) move to
`docs/todo/authz.md`; the lock-wait and remedy-text items close as obsolete (X1 decides the lock wait); "A resource
server audience may equal a client audience" stays in accounts and closes in 4b (X6). 2.1 also drops
`accounts.resource_servers` on the local dev database by hand and says so in its report.
(b) First, so the tree never holds two registries. Three gates are touched: core-reviewer, then proof-auditor.
(c) Keep `TOKEN_EXCHANGE`, `TOKEN_TYPE_ACCESS`, the authz handle, `longest_claims`, `AccessClaims.resources`. Bar:
`cargo test -p accountsapi -p accountsrpc -p accounts`, the conformance, contract-golden and public-api stages green;
`api/accounts/api/Cargo.toml` has no `authzapi`.

### Step 2.2 [opus]: the registry contract in authzapi
(a) `api/authz/api/src/lib.rs` (`ResourceServer`, `validate()`, the public name rule moved from `check_name`,
`ResourceAccess`, `ResourceGrant`, the caps and size constants of X1, the two methods), `api/authz/api/Cargo.toml` (`url`),
every `AuthzCatalog`/`AuthzQuery` impl gets the methods (lore's fakes, accounts' test fakes, `modules/authz` answering
`Unavailable` until 3.1), `modules/authz/src/service.rs` calls the moved name rule (no second copy), tests.
(b) Needs 2.1. core-reviewer.
(c) X1's validator per field rule and per cap; the constants' measured numbers (X1 size bound).

### Step 2.3 [opus]: the wire glue and gates
(a) `api/authz/rpc` round-trip tests of both methods through `authzrpc::remote_factories()`, contract goldens,
public-api baseline, conformance input rows (the new fields, CapCases probing `validate()` directly until 3.1), the
basis strings of the authz rows at `tools/conformance/src/policy.rs:203-232` that name `authz::service::check_name`.
(b) Needs 2.2. Gates touched: core-reviewer, then proof-auditor.
Erratum (2026-11-29, Step 2.3): the CapCases drive the real ops, not `validate()`: `resource_access`'s
`principal.id` and `resource` have no pure check to probe, so `modules/authz`'s two ops run their field checks
(`check_name` on kind and owner, then `validate()`; `query_principal`, then the `MAX_RESOURCE_URL_BYTES` cap)
before answering Unavailable. The bases say "at the cap it is not Invalid", so 3.1 keeps the probes as they are.

### Step 2.4 [opus]: archcheck refuses a dependency between domain api crates
(a) `tools/archcheck/src/main.rs` (the `Kind::Api` checks next to `FORBIDDEN_API_DEPS`), its tests. A crate under
`api/<name>/` may not have a non-dev dependency on another domain's `<name>api` or `<name>events` crate; `opsapi`
stays allowed. The rule is derived from the workspace (the api crates that exist), not a hand list.
(b) Independent of 3.1; the gate is touched: core-reviewer, then proof-auditor.
(c) The gate passes on HEAD; a test or a temporary edit adding `authzapi` to `api/accounts/api/Cargo.toml` turns it red.

### Step 2.5 [opus]: archcheck refuses a crate of unknown shape
(a) `tools/archcheck/src/main.rs` (`classify`, the rule list in `main`), its tests. A workspace member under
`api/`, `modules/`, `cmd/`, `demos/` or `core/` whose manifest is not one of the known shapes
(`api/<name>/{api,events,rpc}/Cargo.toml`, `modules/<name>/Cargo.toml`, `cmd/<name>/Cargo.toml`,
`demos/<name>/Cargo.toml`, `core/<name>/Cargo.toml`) is a violation naming its path, instead of falling to
`Kind::Other` or to the wrong kind (today `modules/<a>/<sub>/Cargo.toml` classifies as `Module(a)`). Rule 5b also
fails when the metadata yields no api crate. Crates outside those folders (`tools/`) stay `Kind::Other`.
(b) Owner ruling 2026-11-29 on the 2.4 proof-auditor's structural finding. Independent of 3.1 and 4a; the gate is
touched: core-reviewer, then proof-auditor.
(c) The gate passes on HEAD. Tests: each unknown shape under each folder is refused; a known shape is not; 5b on
metadata with no api crate fails. The two matching items under "Known limits (lore-token-exchange step 2.4)" in
`docs/todo/archcheck.md` move to the done file.

### Step 2.6 [sonnet]: clippy -D warnings green again
(a) `modules/authz/src/admin.rs` (`picked_actions`, `result_large_err`), `modules/lore/src/tests.rs` (the
`FakeCatalog.calls` type, `type_complexity`; the `any(|held| *held == action)` lookup). No behaviour change.
(b) Owner ruling 2026-11-29. Runs after 2.5 (one cargo at a time). core-reviewer.
(c) `cargo clippy --workspace --all-targets -- -D warnings` passes; `cargo test -p authz -p lore` passes.
Erratum (2026-11-29, Step 2.6): the workspace run also fails in `tools/conformance/src/tests.rs:174`; the step covers
every mechanical lint the workspace run reports, each without behaviour change, and the tests of each touched crate.

### Step 2.7 [opus]: archcheck runs its rules as one tested sequence and knows every member's place
(a) `tools/archcheck/src/main.rs`, its tests, `docs/todo/archcheck.md` and its done file. (1) The rule calls in
`main` move into one `workspace_violations(...)` that `main` calls; one test runs it on fixture metadata that breaks
each rule once and expects every rule's violation. (2) `classify` matches the manifest path relative to
`workspace_root` from the metadata, not the absolute path. (3) `Kind::Other` is allowed only at listed places
(`tools/<name>`, `weles`, `weles/<name>`, `opscatalog`); any other member is `Unknown` and refused by rule 23, and
a listed place no member matches is a violation too.
(b) Owner ruling 2026-11-29 on the 2.5 proof-auditor's structural findings. Needs 2.5; the gate is touched:
core-reviewer, then proof-auditor.
(c) The gate passes on HEAD. Tests: the sequence test (deleting any rule call turns it red); a member in a new
top-level folder is refused; `tools/x/api/` is Other; a workspace root containing `/api/` classifies normally; a
listed place without a member fails. The TODO items this closes ("Nothing tests that main runs rules 5, 5b and 23",
"classify matches the absolute manifest path", the stale rule count in the header) move to the done file.

### Step 3.1 [opus]: the registry and the query in authz
(a) `modules/authz/src/{lib.rs (DDL),service.rs,store.rs}`, a new `modules/authz/src/resource_servers.rs` (overlap
automaton, lookup), tests. The field checks Step 2.3 put in both ops stay ahead of any I/O, and the CapCase probes stay
as they are (Step 2.3 erratum); `resource_access` runs `query_principal` before "a Client is always Denied". One
public action-list check in authzapi replaces the two copies (`modules/authz/src/service.rs` `check_actions` and the
action rule in `ResourceServer::validate()`); they differ only in the empty list, which `validate()` still refuses.
The comments describing the Unavailable stub (`modules/authz/src/conformance.rs` header, the matching
`tools/conformance/src/policy.rs` comment) are rewritten.
(b) Needs 2.3; 4b and 5 use it. The bases claim the field checks run before any statement, and 3.1 must keep that
true: core-reviewer, then proof-auditor.
(c) X1's op, X2, X5's query; the overlap automaton and its tests are restored from `git show 4dd9f0b2:api/accounts/api/src/{resource_server.rs,tests.rs}`, not rewritten. Tests, each the once-wrong branch: store, re-declare replaces, kind of another owner /
undeclared kind, action outside the catalog, audience or overlapping template of another kind → Conflict,
over the size constants → Invalid, two concurrent overlapping declarations → exactly one (sessions filtered by their
own `application_name`); query: NotAResource for an unknown template or bad id, Denied without `required_action`,
Granted with the intersection, global grant alone, a `Client` principal → Denied, a lock timeout → Unavailable.
Erratum (2026-11-29, Step 3.1): X1 names no message for its two Conflicts, so authzapi adds
`AUDIENCE_TAKEN` (another kind declares the same audience, compared in the form the URL parser writes) and
`RESOURCE_TEMPLATE_OVERLAPS` (another kind's template admits a resource this one admits), next to the existing
`KIND_OWNED_ELSEWHERE`; with `check_actions` they are the step's only public-api additions.

### Step 4a [opus]: token plumbing
(a) `modules/accounts/src/jwt.rs`. (c) X6: the mint from a `ResourceGrant`, the boot worst case from the authzapi
constants, the defensive mint-time bounds, the factored revocation cut-off, `resources` typed as `authzapi::ResourceGrant`. Tests as revision 1, plus: boot check reads
no rows; an over-bound answer refuses to mint.

### Step 4a.1 [opus]: accounts reads one authz bound, not authz's field limits
Owner ruling 2026-11-29 (on the 4a review): a module knows nothing about another beyond what that module's public api
says it promises; accounts must not hold authz's field limits. This step amends X6.
(a) `api/authz/api/src/lib.rs` and its tests, `modules/accounts/src/jwt.rs`, `modules/accounts/src/tests/tokens.rs`,
`docs/reference/public-api-baseline/authzapi.txt`, `docs/todo/accounts.md` and its done file.
(c) (1) authzapi publishes one promise, `MAX_RESOURCE_ANSWER_JSON_BYTES`: the most bytes the `serde_json` forms of a
`resource_access` answer's `audience` and `grant` take together, defined from its own field caps; an authzapi test
proves that any `ResourceServer` `validate()` accepts gives answers within it (the audience's JSON form included, so
escapes count). (2) The authzapi docs stop naming accounts or its token cap (the 3581/1410 figures leave authzapi).
(3) accounts uses only that constant (and `ResourceGrant`): `mint_resource` refuses when the JSON forms of the answer's
audience and grant together exceed it (this closes the raw-bytes TODO item) or the signed token exceeds
`MAX_ACCESS_TOKEN_BYTES`; `check_token_size` signs a worst case whose audience and grant JSON forms sum to it; no
`MAX_RESOURCE_AUDIENCE_BYTES` or `MAX_RESOURCE_GRANT_BYTES` in accounts. (4) accounts' tests pin that its worst case
under a 128-byte issuer fits `MAX_ACCESS_TOKEN_BYTES`, with the measured figure in the accounts test, and keep the bound,
at-cap and size refusal tests. Public-api golden for authzapi re-blessed (one added constant).

### Step 4b [opus]: the exchange grant
As revision 1 (`token.rs`, `discovery.rs`, `store.rs`, `tests/exchange.rs`), with a fake `AuthzQuery::resource_access`;
the intersection and `required_action` tests move to 3.1, 4b tests the mapping of each `ResourceAccess` arm and error,
an answer whose audience equals a client audience → `temporarily_unavailable`, and one test that takes the authz handle
through `init_with` from `key("authz","authz_query")` and sees a call reach the fake.

### Step 4c [opus]: the exchange's three contract gaps (owner, 2026-11-29)
Three gaps the 4b review found. Each module keeps to the others' public api only.
- **An over-long resource is not a resource.** authz's `resource_access` answers `NotAResource`, not `Invalid`,
  for a `resource` over `MAX_RESOURCE_URL_BYTES` (`modules/authz/src/service.rs:975-977`): no declared template
  can produce it. X5 stays true: every authz error is an outage. The accounts test that pins today's 503
  (`modules/accounts/src/tests/exchange.rs:246`) answers `invalid_target` and logs no error. Erratum (2026-11-29, step 4c): that case is a fake authz
  `Invalid`, which stays 503 under X5; an over-long resource now reaches accounts as `NotAResource`, which the test's
  first case already maps to `invalid_target`. The authzapi doc of
  `resource_access` states the arm.
- **Client and resource-server audiences are disjoint by syntax, a rule of accounts alone.** (Superseded by Step 4c.1: the predicate is authzapi's.) An audience is
  *web* when it starts with `http://` or `https://`, ASCII case-insensitive. Every path that writes
  `accounts.oidc_clients.audience` (the portal create at `modules/accounts/src/admin.rs:1264-1266`, any edit,
  any seed) refuses a web audience, and the exchange refuses to mint (`temporarily_unavailable`, error log, as
  X6's other refusals) when the answer's audience is not web. The X6 refusal of an audience equal to
  `SWAROG_AUDIENCE` or a client audience stays. Existing rows with a web audience are not migrated (DROP + boot
  fresh). Splitproof's Lore client audience `"lore"` (`tools/splitproof/src/oidc_code_checks.rs:95`) is not web
  and stays.
- **One registry key.** authzapi publishes the `AuthzQuery` registry key as one item; authz
  (`modules/authz/src/lib.rs:157`), accounts (`modules/accounts/src/lib.rs:2091`), lore
  (`modules/lore/src/lib.rs:111`) and the exchange test (`modules/accounts/src/tests/exchange.rs:422`) use it, and
  no `"authz_query"` literal is left outside authzapi. The public-api baseline
  `docs/reference/public-api-baseline/authzapi.txt` is edited by hand from `cargo +nightly public-api -p authzapi`
  (no `--bless-public-api`).
Tests: authz, an over-long resource answers `NotAResource`; accounts, the portal refuses `https://x` and
`HTTP://x` as a client audience and keeps a non-web one, and an answer with a non-web audience →
`temporarily_unavailable` with no token minted. Each new test is shown red against the reverted line.

### Step 4c.1 [opus]: one web-audience predicate in authzapi (owner, 2026-11-29)
The 4c review found two definitions of a web audience: accounts' prefix rule (`modules/accounts/src/clients.rs:181-187`)
and authz's `ResourceServer::validate` (`api/authz/api/src/resource_server.rs:23,64-70`), which takes any
`url::Url` http(s) parse with a host and so accepts `https:/lore.example` and `https:lore.example`. Such a declaration
makes every exchange for the kind a permanent 503, and the two audience sets are not disjoint.
- authzapi publishes one predicate, `is_web_audience(&str) -> bool`: the audience starts with `http://` or `https://`,
  ASCII case-insensitive.
- `ResourceServer::validate` refuses (`Invalid`, `server.audience:`) an audience the predicate rejects, in addition to
  its URL checks, so every audience authz accepts is web.
- accounts deletes its own `is_web_audience` and calls authzapi's in the portal create and in the mint refusal.
- The public-api baseline `docs/reference/public-api-baseline/authzapi.txt` is edited by hand.
Tests: authzapi refuses `https:/lore.example` and `https:lore.example` as audiences and accepts `HTTPS://lore.example`;
the existing accounts tests stay green. Each new test is shown red against the reverted line.

### Step 5 [opus]: lore declares its resource server to authz
(a) `modules/lore/src/{catalog.rs,lib.rs,tests.rs}`, `tools/conformance/src/policy.rs` (lore stance → `EnvValidation`).
No cmd, weles or processctl change. (b) Needs 2.2 (3.1 for a real answer). Conformance touched: proof-auditor.
(c) X9 tests as revision 1, the fake being an `AuthzCatalog`.

### Step 6 [opus]: accounts-svc dials authz, and the Lore env in both fleets
As revision 1 but needing Steps 1, 4b and 5, and without the lore-svc accounts peer: accounts-svc `Stub::optional("authz", …)`, literal
`AUTHZ_EDGE_ADDR`; `LORE_*` in `MONOLITH_BASE_ENV` and lore-svc's split env and `weles/fleet.split.toml`.
Erratum (2026-11-29, eb04edd2): `MONOLITH_BASE_ENV` feeds `MONOLITH_OVERRIDEABLE_ENV` and only copies a key from the
operator's shell, which contradicts "`overrideable_env` lists are unchanged" and would leave the split-proof monolith with
no Lore resource server. The two `LORE_*` keys are fixed entries in the monolith's env, as on lore-svc, in both flavors.

### Step 7 [test-author, opus, high]: the split proof
As revision 1, the row read from `authz.resource_servers`; at-risk paths lore-svc → authz-svc (the declaration) and
accounts-svc → authz-svc (the exchange).
Erratum (2026-11-29, 720a763d): the first red run overflowed the main thread's stack before any [LX] check ran, so
the step also runs the harness on a scoped thread with a 64 MiB stack (`PROOF_STACK_BYTES`,
`tools/splitproof/src/main.rs`), closing the owner-deferred splitproof TODO item; no check changed.

### Step 8 [docs, sonnet, medium]: docs
As revision 1, with the registry documented under authz (`.claude/rules/domain-modules.md` authz entry,
`docs/reference`), accounts' entry naming only the exchange and the optional stub, the lore entry (reads env, declares to authz, the second
readiness check; it dials no new peer), and the erratum adding revision 2 (authz absent is `temporarily_unavailable`).

## Plan-end verification
The workspace suite (Step 7 is the plan's splitproof; Steps 2.1, 2.3, 3.1 and 5 ran their gate stages).

## Not checked
- A real loreserver against the minted token (Step 7 of the roadmap, the live milestone).
- The CLI's behaviour on `temporarily_unavailable` beyond the source read (an internal error, no retry).
- `repository list` under Tier 2 needs `user_url` (roadmap Step 6).
- Who may declare: `owner` is self-asserted on the mTLS-trusted internal edge (owner, 2026-11-28: accepted until 5d).

## Appendix: revision 1 (superseded where revision 2 differs; "as revision 1" points here)

### Revision 1 decisions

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

### Revision 1 steps

#### Step 1 [opus]: the optional stub
(a) `core/remote/src/lib.rs` (`Stub`, `Stub::assemble`, `Stub::init`, a new `Stub::optional`) and its tests.
(b) Step 6's accounts-svc composition needs it; it is core, so it lands and is reviewed on its own.
(c) X8: a flag `init` reads to skip the `READINESS_SLOT` contribution; everything else as `Stub::new` (including
the zero-factory `register` bail). Whether the probe loop still runs is the implementer's call, stated in the doc
comment; it must not affect readiness. Tests: an optional stub's `init` contributes `PEER_SLOT` and no readiness
check; `Stub::new` still contributes both (revert the flag check and the first test fails); a call through an
optional stub to a dead address answers `Unavailable`.

#### Step 2 [opus]: the registry contract, its wire glue and its gates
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

#### Step 3 [opus]: the registry in accounts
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

#### Step 4a [opus]: token plumbing
(a) `modules/accounts/src/jwt.rs` (`AccessClaims.resources`, the X6 mint and its size helper, the factored
revocation cut-off) and its tests.
(b) Needs Step 3; Step 4b uses it.
(c) X6 and X5's cut-off factoring. Tests: the minted claims (`aud` = row audience, `resource_id` from the template,
no `root_domains`, `exp` = the min); a Swarog token has no `resources` key; `verify_access` refuses the minted
token; `verify_against` behaves as before (its existing tests stay green).

#### Step 4b [opus]: the exchange grant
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

#### Step 5 [opus]: lore declares its resource server, and lore-svc dials accounts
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

#### Step 6 [opus]: accounts-svc dials authz, and the Lore env in both fleets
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

#### Step 7 [test-author, opus, high]: the split proof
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

#### Step 8 [docs, sonnet, medium]: docs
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
