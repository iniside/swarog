# Lore user service at user_url (lore roadmap step 6)

Status: approved (owner, 2026-11-30); Step 8 done, plan-end verification next

Parent: `docs/plans/2026-11-24-0004-lore-integration-roadmap-plan.md` (Step 6). Also amends
`docs/plans/2026-11-29-1950-service-client-credentials-plan.md` (5d) decision D1 (Step 1 below).

## Context

**Requested outcome (owner, 2026-11-30):** "dobra to mozemy zaplanowac 6" — the roadmap's Step 6: a
`lore.user.v1` gRPC server for stock loreserver v0.14.0's `user_url`, served by `modules/lore`,
with Lore's generated code vendored in `vendor/lore-wire`.

**Owner decisions (2026-11-30), closed:**
1. `user_url` is reached **through the gateway** in both topologies: "od tego mamy wlasnie gateway
   ... jak sie nie da tego zrobic, to gateway jest zle zaprojektowany i trzeba go naprawic". The
   gateway passthrough is fixed to carry gRPC (HTTP/2 with trailers); lore-svc is not a public front.
2. A resource server declares `root_domains`; the exchange and `client_credentials` copy them into
   the token so the Lore client sends it to the `user_url` host (option a).
3. 5d D1 changes: a confidential client gets an optional default audience, used by
   `client_credentials` when the request names no target (stock Lore sends none).
4. Token verification is a generic, wire-only `accountsapi` contract taking the accepted audiences;
   the Lore CLI login audience comes from lore's config.
5. lore accepts client principals (service tokens) in its registry operations.
6. `UserFind` by display name answers empty.
7. The shared 30 s `TimeoutLayer` stays; no `core/app` change.
8. `vendor/*` joins archcheck's places, plus one verifyctl stage for the three dependency
   invariants; no rule on who may depend on `lore-wire`.
9. `vendor/lore-wire` carries Lore's MIT `LICENSE` and a source header; no notice tooling.
10. The split proof calls gRPC with the client generated in `lore-wire`, without TLS.

**Exclusions (roadmap, unchanged):** loreserver is never modified; no Weles/installer work; the
other Lore packages (notification, revision, thin_client, storage, repository) come in later steps.

### Verified facts the plan rests on

Lore paths are relative to the v0.14.0 checkout (tag 317f48b9).
- loreserver calls only `RepositoryRegister` (create, `lore-server/src/grpc/repository/v1/repository_create.rs:71,309`),
  `RepositoryUnregister` (`repository_delete.rs:50,78`) and `RepositoryList` (`authnz/repository_catalog.rs:306-329`,
  drains the stream, ids must be 16 bytes, `permission` ignored) at `user_url`, forwarding the caller's raw
  `authorization` (empty value when none, `authnz/common.rs:14-18`). The Lore client calls `UserGet`/`UserFind`
  itself (`lore-transport/src/auth/user_service_v1.rs:46-118`). Services: `lore.user.v1.UserService` and
  `lore.user.v1.RepositoryRegistryService` (`lore-proto/proto/lore/user/v1/user.proto:8,21`).
- Status contract (`authnz/repository_registry.rs:81-86,182-240`): a repeat Register under the same name is OK;
  another name is `ALREADY_EXISTS`; `PERMISSION_DENIED`/`UNAUTHENTICATED` pass through; anything else fails the
  create. Unregister of an unknown id is OK; a caller who may not delete gets `PERMISSION_DENIED`.
- Tokens arriving: Register and List carry the Lore CLI login token (`aud` = that client's audience, no
  `resources`, `modules/accounts/src/store.rs:958-978`); Unregister, UserGet, UserFind carry a 5c exchanged token
  (`aud` = `LORE_AUDIENCE`, `resources`, no `root_domains`, `modules/accounts/src/jwt.rs:163-184`). A service
  token (`jwt.rs:52-62,207-217`) can reach any of them. The client refuses to send a token whose `root_domains`/
  `aud` do not cover the target host (`lore-credential/src/jwt.rs:248-268`).
- Stock Lore's `client_credentials` sends only `grant_type` and an optional `scope`
  (`lore-transport/src/auth/oidc/client_credentials.rs:69-78`); Swarog answers `invalid_target` today
  (`modules/accounts/src/web/token.rs:435-444`).
- The gateway passthrough (`modules/gateway/src/proxy.rs`) dials with reqwest over HTTP/1.1, strips `te` and
  `trailer` (`:38-48`) and relays data frames only (`:153,176`), so gRPC cannot pass. The front listeners already
  accept h2 (axum-server `auto::Builder`; ALPN `h2` at `core/app/src/lib.rs:1550`). The monolith registers no
  passthrough (`cmd/server/src/lib.rs:37-47`); module routes are in-process there.
- tonic 0.14.6 with `default-features = false, features = ["codegen", "channel"]`, tonic-prost 0.14.6 and prost
  0.14 pull no axum 0.8, no `*-sys` and no aws-lc-rs; `router` is what pulls axum 0.8. The generated
  `lore.user.v1.rs` uses `tonic::codegen`, `tonic::server::Grpc`, `tonic_prost::ProstCodec` and the
  `channel` client (`:246-255,339,512`).
- No current Swarog verifier accepts these tokens: the gateway and `verify_access` pin `aud = swarog`
  (`modules/gateway/src/verifier.rs:149`, `modules/accounts/src/jwt.rs:443-496`).
- lore-svc today: HTTP 8101, edge 9019, only an authz stub (`tools/processctl/src/fleet.rs:862`,
  `cmd/lore-svc/src/lib.rs:11-24`); `Service` methods are dead outside tests (`modules/lore/src/lib.rs:24-34`) and
  refuse a client principal (`modules/lore/src/service.rs:287-291`).

### Overlap: why not extend / depend on X

| Need | Candidate | Decision |
|---|---|---|
| Token check in lore | gateway's `TokenState` snapshot verifier | Not copied: lore cannot import the gateway, a second pull loop and readiness check would duplicate it, and it has no "subject exists" check. accounts owns keys, revocations and players. |
| Token check in lore | `accountsapi::Directory` / `ClientDirectory` | Not extended: lookup-only contracts. The new contract reuses their existence checks inside accounts. |
| Token check in lore | accounts `verify_access` / `verify_subject` | Internal and pinned to one audience; the new contract wraps `decode_signed` + `cut_off`, it does not add a second verifier. |
| gRPC routing | a new public front on lore-svc | Rejected by the owner (decision 1). |
| gRPC routing | the existing passthrough (`ProxyTable`) | **Extended**: a gRPC route kind on the same table, prefix matching and metrics labels reused. |
| root_domains | accounts client rows | The login token already takes them from the client row; the resource server gets the same field, and one validation rule (moved to `authzapi`) serves both. |
| Lore wire types | linking `lore-proto` | Rejected by the roadmap (C build, axum 0.8). Vendored. |

## Steps

Authority note for every step: permissions on a repository always come from authz through the existing `Service`
methods; a token's `resources` entry is never consulted (an exchanged token for repo A presenting Unregister for B
is authorized by authz `owner` on B, as `user.proto:115-120` permits). `UserGet`/`UserFind` answer any caller with
a valid Lore token: lore, as `Directory`'s consumer, decides that a Lore user may resolve Swarog user ids and handles.

### Step 1 [opus]: a default audience for client_credentials (5d D1 amendment)
(a) `accounts.oidc_clients` gains `default_audience text NULL` (`modules/accounts/src/lib.rs:246-263`,
`refuse_stale_clients` `:442-460`); `clients.rs` `CLIENT_COLUMNS`, `ClientRow`, `NewClient`, `insert_client`,
`token_client`/`TokenClient`; the admin create-client form (`admin.rs:1255-1340`) gets an optional field, accepted
only for a confidential client listing `client_credentials`; `web/token.rs` `client_credentials` arm.
(b) First: stock Lore cannot obtain a service token at all, and every later proof of service tokens needs it.
(c) A request with neither `resource` nor `audience` uses `default_audience` as if it were `audience`; with no
default it stays `invalid_target`. The value is checked at create time with the same rules `refuse_unsafe_audience`
applies at mint time (not `swarog`, not a client audience, a web audience); the mint-time guard stays the authority.
Schema: DROP SCHEMA accounts + fresh boot. An "Errata (2026-11-30)" note is appended to the 5d plan under D1 (an
appended errata, not a rewrite). Tests: the default used; no default → `invalid_target`; an explicit target
overrides the default; the form refuses an unsafe default and a default on a public client.

### Step 2a [opus]: root_domains on a resource server (authz)
(a) `authzapi::ResourceServer` (`api/authz/api/src/lib.rs:213-221`) gains `root_domains: Vec<String>`, validated in
`api/authz/api/src/resource_server.rs:25` `validate()`; `ResourceAccess::Granted` (`:232-240`) gains
`root_domains`; `authz.resource_servers` gains the column (`modules/authz/src/lib.rs:90-100`,
`refuse_stale_resource_servers` `:286-301`, `store.rs:114,336-385`, `service.rs:908-945,1067-1112`).
(b) Before 2b, which copies the answer into tokens.
(c) The root-domain grammar moves from accounts (`modules/accounts/src/clients.rs:164` `root_domain_refusal`) to
`authzapi` as the one authority, and the accounts copy is deleted with its callers switched (`clients.rs:164`,
`admin.rs:28`). A resource server gets its own caps in `authzapi`: `MAX_RESOURCE_ROOT_DOMAINS = 4` and
`MAX_RESOURCE_ROOT_DOMAINS_BYTES = 256` (sum of the domains' bytes), and `MAX_RESOURCE_ANSWER_JSON_BYTES`
(`:71-75`) is raised by exactly what that adds, so accounts' boot size check (which already measures the longest
exchanged and service token from that bound) proves both stay within `MAX_ACCESS_TOKEN_BYTES` (4096,
`api/accounts/api/src/lib.rs:77`); the client caps (`clients.rs:22-23`) stay the clients' own. Contract break: DROP
SCHEMA authz + fresh boot; `authzapi.txt` baseline hand-edited; the authz rpc and conformance constructors updated.
Tests: validate refusals (count, bytes, grammar), the stored and answered domains.
Errata (2026-11-30): the conformance policy row, CapCase and input-golden row for `server.root_domains` belong to
2a (the wire field lands here), and validate also refuses a repeated root domain.

### Step 2b [opus]: the tokens carry the resource server's root_domains
(a) accounts `resource_claims` and `service_claims` (`modules/accounts/src/jwt.rs:163-217`; `ServiceClaims`
`:53-62` gains `root_domains`), `answer_within_bound`, the boot size check (`jwt.rs:289-373`), the false doc
comments at `jwt.rs:160-162`; lore declares the domains from a new env `LORE_ROOT_DOMAINS` (comma list, unset =
none, malformed fails startup) in `modules/lore/src/catalog.rs`; (conformance policy row moved to 2a); processctl and Weles fleet
env for lore (`tools/processctl/src/fleet.rs:862-865,1137`, `weles/fleet.split.toml:70-80`,
`weles/fleet.monolith.toml:33` and their pins `fleet_tests.rs:381-404`, `weles/master/src/manifest_tests.rs`).
(b) Needs 2a; Step 7 proves a token covering the gateway host.
(c) Tests: both mints copy the domains; the size bound with the maximum domains and the longest client id.

### Step 3 [opus]: vendor/lore-wire and the dependency gate
(a) New member `vendor/lore-wire` (root `Cargo.toml` members and `[workspace.dependencies]` tonic 0.14.6
`default-features = false, features = ["codegen", "channel"]`, tonic-prost 0.14.6, prost 0.14): Lore's committed
`lore-proto/src/grpc/lore.user.v1.rs` unchanged under the module path `lore::user::v1`, `LICENSE` (Lore's MIT text),
`lib.rs` header naming the source tag 317f48b9, `license = "MIT"`, `test = false`, crate-level allows limited to
the lints the generated file trips (named in the commit). If `tonic::server::Grpc` needs the `server` feature, the
implementer adds exactly `server` and shows with `cargo tree` that no axum 0.8 and no TLS crate entered.
`tools/archcheck/src/main.rs` `OTHER_PLACES` gains `"vendor/*"` with its classify tests
(`tools/archcheck/src/tests.rs:2277-2347`). New blocking verifyctl stage `StageId::DepInvariants`
(`tools/verifyctl/src/stages/dep_invariants.rs`, registered in `stages/mod.rs` and its frozen stage list
`:335-360`, modelled on `audit.rs:10-35`): reads the package names in `Cargo.lock` (all targets) and is red on
more than one `axum` version or any `aws-lc-rs`/`aws-lc-sys`; runs `cargo tree -p lore-wire --target all -e
normal,build --locked` and is red on `cc` or a `*-sys` crate, and red when that command itself fails.
(b) Steps 4-6 compile against it.
(c) The gate's red runs (a second axum in a scratch lock, an aws-lc-rs entry, a `*-sys` dep, a failing cargo) are
shown by unit tests over fixture inputs plus one live green run.

### Step 4 [opus]: the gateway carries gRPC
(a) `modules/gateway/src/proxy.rs`: a route kind `Grpc` beside today's HTTP route; `Gateway::with_grpc_passthrough(prefix,
origin)` (`lib.rs:415` precedent); a `hyper_util::client::legacy::Client` with `http2_only(true)` over h2c for those
routes, keeping `te: trailers`, streaming request and response frames including trailers, XFF as today; a connect
timeout and a per-frame idle bound equal to today's HTTP route constants (`proxy.rs:27-36`), a stall ending the stream
with an `UNAVAILABLE` trailer. `cmd/gateway-svc/src/addrs.rs`: a new class `AddrClass::GrpcPassthrough { prefixes }`
(beside `Passthrough`, `:236-253`) mapped to `with_grpc_passthrough` in both the env path and the managed (Weles
agent) path, spec `LORE_HTTP_ADDR` with bare prefixes `/lore.user.v1.UserService` and
`/lore.user.v1.RepositoryRegistryService` (blank = no route); `addrs_tests.rs` pins; gateway-svc env in the
processctl fleet and `weles/fleet.split.toml:271` with their pins.
(b) Before the server so Step 6b can be proven through the gateway in the split.
(c) The HTTP route and its tests stay unchanged. A dial failure answers a trailers-only `UNAVAILABLE`, not 502. The
monolith needs no route: lore's mount is on the same router. Tests in `proxy_tests.rs` with a loopback hyper h2
upstream: trailers and `grpc-status` reach the client, a server stream arrives frame by frame, `te` survives, an
unreachable origin and a stalled stream give `UNAVAILABLE`, and an h2c prior-knowledge request through the real
front listener reaches the route.

### Step 5 [opus]: the token verification contract
(a) `api/accounts/api/src/lib.rs`: a wire-only `#[rpc(prefix = "accounts")]` trait `TokenVerifier` with
`verify_access_token(token: String, audiences: Vec<String>) -> Result<Option<VerifiedSubject>, Error>`,
`#[retry_safe]`, no `#[http]`; `VerifiedSubject { kind: Player | Client, id: String }`. accounts implements it,
provides it beside `ClientDirectory` (`modules/accounts/src/lib.rs:2241`), joins its describe to the concat
(`:2178-2186`) and serves its edge face (`:2257-2258`).
(b) Step 6b calls it.
(c) Common checks: ES256 by a JWKS key, `typ = at+jwt`, issuer, `exp`, `aud` in `audiences`; `audiences` empty or
holding `swarog` is `Invalid`. Kind is Client exactly when `is_service_account` is set: decoded as `ServiceClaims`,
checked against the client cut-off and the client row's existence, no family check. Otherwise decoded as
`AccessClaims`, checked against the family and player cut-offs and the player row. Any failed check is `Ok(None)`; a
store failure is `Unavailable`. The false comment "accounts never verifies a service token" (`jwt.rs:49-52`) is
corrected. `accountsapi.txt` baseline hand-edited. Tests: each refusal, a login token, an exchanged token and a token
from the real `mint_service`, a deleted player's and a deleted client's still-valid token.

### Step 6a [opus]: lore-svc reaches accounts
(a) `modules/lore/src/lib.rs` `requires()` gains `accounts` (`:110`), resolves `TokenVerifier` and `Directory`; new
env `LORE_LOGIN_AUDIENCE` (required; blank, malformed or `swarog` fails startup); `cmd/lore-svc` an accounts stub
(`accountsrpc` remote factories, `ProcessWiring::with_peer("accounts", …)`); lore-svc's fleet dependency on
accounts-svc and its env in processctl (`fleet.rs:862-865,1137`, `fleet_tests.rs:381-404`) and Weles
(`weles/fleet.split.toml:70-80`, `weles/fleet.monolith.toml:33`, `weles/master/src/manifest_tests.rs`); conformance
policy rows; `service.rs` accepts client principals (`CLIENT_PRINCIPALS_NOT_YET` and its refusal at `:287-291` go).
(b) Before 6b; the fleets must boot with the required env before any server code.
(c) Tests: startup refusals for the env, register/unregister/list with a client principal.

### Step 6b [opus]: the lore gRPC server
(a) `modules/lore/src/grpc.rs` implementing `UserService` and `RepositoryRegistryService` from `lore-wire`, mounted with
`ctx.mount` via `route_service` on the two service paths; the `dead_code` expects (`lib.rs:26,31`) go.
(b) Needs 3, 5 and 6a.
(c) Every RPC reads `authorization`; missing, empty or `Ok(None)` is `UNAUTHENTICATED`. Accepted audiences:
`LORE_LOGIN_AUDIENCE` and `LORE_AUDIENCE`. The subject becomes `authzapi::Principal`. Mapping: Forbidden →
`PERMISSION_DENIED`; Conflict → `ALREADY_EXISTS`; unregister of an unknown id → OK; Unavailable → `UNAVAILABLE`;
Invalid → `INVALID_ARGUMENT`. `RepositoryList` drains `Service::list` pages into the stream. `UserGet` →
`Directory::players_by_id` (more than `MAX_LOOKUP_IDS` ids → `INVALID_ARGUMENT`), unknown ids omitted; `UserFind` by
username → `find_by_handle`, by display name → empty. User id = the player uuid, username = handle. Tests: each
mapping, each RPC with a login, an exchanged and a service token, the stream draining more than one page.

### Step 7 [test-author, opus, high]: the split proof
New `tools/splitproof/src/lore_user_checks.rs`, wired beside `lore_exchange_checks` in both topologies, calling
through the gateway front with the `lore-wire` client over h2c. Checks: Register with a Lore CLI login token, a
repeat → OK, another name → `ALREADY_EXISTS`, no `create-repo` → `PERMISSION_DENIED`; List streams the registered
repo; Unregister with an exchanged token whose `root_domains` match the declared ones; UserGet/UserFind; an empty
and a `swarog`-audience token → `UNAUTHENTICATED`; a service token obtained with no target (Step 1) registers.
Red runs: drop the gateway's `LORE_HTTP_ADDR` route → split red, monolith green; strip trailers in the gRPC route
→ red; drop `LORE_AUDIENCE` from the accepted audiences → Unregister red. Followed by a proof-auditor (opus, high).

### Step 8 [docs, sonnet, medium]: docs
`docs/reference/lore.md` (new: loreserver config for `user_url` through the gateway, `jwt_audience`,
`LORE_LOGIN_AUDIENCE`, `LORE_ROOT_DOMAINS`, the Lore service client with a default audience and no `scopes`
(Swarog refuses `scope`), the per-IP rate limit seeing every loreserver call from one address),
`docs/reference/accounts-oidc.md` (default audience, root_domains), `.claude/rules/domain-modules.md` (lore,
gateway gRPC passthrough, accounts `TokenVerifier`), the tracker row and the roadmap's Step 6 line.

## Plan-end verification
`verifyctl --strict` (public-api, `DepInvariants`, the Weles managed-gateway stage), the full split proof in both
topologies, and a check that the hand-edited baselines match generated output.
