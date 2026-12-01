# Lore on Swarog

Setup notes for a stock loreserver (v0.14.0) using Swarog as its identity provider and as the server behind its
`user_url`. Source: `modules/lore/src/lib.rs` and `grpc.rs` (headers), `modules/gateway/src/proxy.rs`,
`cmd/gateway-svc/src/addrs.rs`. Open limits: [docs/todo/lore.md](../todo/lore.md). Token rules:
[accounts-oidc.md](accounts-oidc.md).

## What Swarog serves

`lore` serves `lore.user.v1.UserService` and `lore.user.v1.RepositoryRegistryService` (gRPC; wire types in
`vendor/lore-wire`, Lore's generated code) on its process router. In the monolith that is the server's own
router; in the split it is lore-svc's HTTP port. Every RPC reads `authorization: Bearer <token>` and has
accounts' `TokenVerifier` check it for the login audience and, when set, `LORE_AUDIENCE`; a missing, empty or
refused token is `UNAUTHENTICATED`. `UserFind` by display name answers nobody.

## Reaching it from loreserver

Point `user_url` at the public front, never at lore-svc. In the split, gateway-svc forwards the two service
paths to lore-svc when `LORE_HTTP_ADDR` is set on it (blank: both paths are 404; under Weles the address comes
from the agent). The route is a gRPC passthrough:

- The front accepts HTTP/2 cleartext (h2c) and, under `TLS_MODE=files`, ALPN `h2`; the leg to lore-svc is
  h2c, with no TLS.
- Request and response frames, trailers included, are streamed through.
- The connect bound is 5 s; the response head and each gap between frames get 30 s. A dial failure, either
  timeout or a broken upstream answers a trailers-only `grpc-status: 14` (UNAVAILABLE), never 502.
- The whole-request timeout of `core/app` (`HTTP_REQUEST_TIMEOUT_MS`, default 30 s, in both topologies)
  answers an `application/grpc` request that has produced no response by then with the same
  `grpc-status: 14`; any other request gets 408.

## Environment (process hosting lore)

| Variable | Meaning |
|---|---|
| `LORE_LOGIN_AUDIENCE` | **Required**: unset fails `migrate`. The `aud` of the Lore CLI login client's tokens. Refused: blank, surrounding whitespace or control character, an `http(s)` URL, `swarog`. |
| `LORE_AUDIENCE`, `LORE_RESOURCE_TEMPLATE` | Both or neither. The resource server's token audience (an `http` or `https` URL) and a repository's URL with `{id}`. Declared with authz. |
| `LORE_ROOT_DOMAINS` | Comma list, needs the pair above. Copied into every token for the server, so the Lore client sends it to hosts under them: they must cover the host `user_url` and the server are dialed at. |

The accepted audiences are `LORE_LOGIN_AUDIENCE` plus `LORE_AUDIENCE` when set. The gateway-side variable is
`LORE_HTTP_ADDR` above.

## loreserver settings

Names are Lore v0.14.0's (see the Step 7 list of the
[roadmap plan](../plans/2026-11-24-0004-lore-integration-roadmap-plan.md) and the
[integration summary](../research/2026-11-23-2308-lore-v0-14-integration-summary.md)); they are not read from this
repository's code. `jwt_audience` must include `LORE_AUDIENCE`, the `aud` of the tokens exchanged for a
repository; `jwt_typ = ["at+jwt"]` is advised in [accounts-oidc.md](accounts-oidc.md).

## The Lore service client

For loreserver's own calls, create in the portal a confidential client holding `client_credentials` with its
**Default audience** set to `LORE_AUDIENCE`: Lore's request names no target, so the default stands in. The
client's Lore config must list no scopes: `/token` refuses any `scope` parameter with `invalid_scope`. The
client needs lore's creator role as a global role in authz to register repositories. Its token carries the
server's `root_domains`.

## Rate limit

gateway-svc's per-IP limiter is always on (20 rps, burst 40 unless `RATE_LIMIT_RPS` and `RATE_LIMIT_BURST`
override) and keys by the client address resolved over `TRUSTED_PROXY_CIDRS`. loreserver makes its calls from one
address, so all of them share one bucket. The monolith's limiter is off unless `RATE_LIMIT_RPS` is set.

## Proof

Split proof `[LU1]`-`[LU8]` (monolith twins `[LU1m]`-`[LU8m]`) call both services with the vendored client over
h2c through the front, with login, exchanged and service tokens (`tools/splitproof/src/lore_user_checks.rs`).
