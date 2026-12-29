---
paths:
  - "modules/gateway/**"
  - "api/gateway/**"
  - "cmd/gateway-svc/**"
---

# gateway

- **gateway** — Local vs Remote is decided purely by slot presence; peer addresses
  are injected by `cmd/*` via `remote::Stub` → `opsapi::PEER_SLOT` contributions and
  the module never reads env. Passthrough origins (`/admin`, `/accounts/epic`, `/accounts/oidc`, `/accounts/session`,
  `/store/webhooks`, `/store/pay`, `/store/media`, `/payments/pretended`, `/payments/webhooks`) are passed in by `cmd/gateway-svc` via `Gateway::with_passthrough`;
  a path with a dot segment is never forwarded. `LOREHUB_HTTP_ADDR` (blank = 404) is a gRPC
  passthrough for `/lore.user.v1.UserService` and `/lore.user.v1.RepositoryRegistryService`
  (`Gateway::with_grpc_passthrough`): HTTP/2 over h2c to lorehub-svc, frames and trailers streamed, a 5 s
  connect bound and 30 s for the response head and between frames; every failure, and the 30 s
  `HTTP_REQUEST_TIMEOUT_MS` of `core/app` on an `application/grpc` request, answers a trailers-only
  `grpc-status: 14`, never 502 or 408, except a request body over `MAX_BODY_BYTES` (1 MiB), which is `grpc-status: 8`; an HTTP passthrough body over it is 413 (`modules/gateway/src/proxy.rs`). Op replies and errors carry `X-Content-Type-Options: nosniff`. The per-IP limiter is always on for gateway-svc and the monolith (20 rps, burst 40, `RATE_LIMIT_RPS`/`RATE_LIMIT_BURST` override); `*-svc` module hosts opt in. A `/push` hub is
  just a topic-prefix label (no per-hub subscription or authz); a client may `invoke`
  any `#[http]`-bound user op over the socket under the same API-key policy and
  session check. It contributes the inbound `push.deliver` face to `edge::EDGE_SLOT`
  so a producer elsewhere in the split can reach its sockets
  (`docs/reference/push-hub.md`). The FrontDoor is hosted ONLY by `cmd/gateway-svc`
  and the monolith `cmd/server` (`archcheck`: only those may depend on the `gateway`
  crate); a domain svc serves ops over the internal mTLS edge. Native TLS termination
  is `core/app` (`Config::with_tls(TlsFronts)`); env is read in each public front
  main and parsed by `app::TlsFronts::from_values` (`TLS_MODE=off|files|acme`,
  default off); rustls-acme is ring-pinned — `aws-lc-rs` must never enter the tree.
  The client QUIC front's certificate is chosen once at boot by `resolve_client_tls`:
  `CLIENT_TLS_CERT_PATH`+`CLIENT_TLS_KEY_PATH` (both or neither) > the HTTPS front's
  cert > a dev-CA leaf with a boot `warn!` when `TLS_MODE=off`. Admission is gated
  on a validated source address: an unvalidated `Incoming` gets a stateless QUIC
  Retry and reserves no slot, so a spoofed-source flood can't exhaust the admission
  budget.

Not a module: **`demos/webui`** — dev demo SPA at `/` exercising the accounts flow
from a browser. Non-shipping, monolith-only (registered in `cmd/server` only;
archcheck forbids any other consumer of a `demos/*` crate).
