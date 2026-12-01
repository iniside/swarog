# Core app

Last updated: 2026-12-01

## In progress

_None._

## Open

### Known limits (lore-user-service step 4)

- [ ] **The gRPC timeout answer also matches gRPC-web**
  `request_timeout` (core/app/src/lib.rs) treats any content-type starting with `application/grpc` as gRPC, so a
  `application/grpc-web` request times out with `content-type: application/grpc`. Its gateway test builds its config
  with `Config::from_env()`, so an ambient `RATE_LIMIT_*` or `TRUSTED_PROXY_CIDRS` can change it. Source:
  core-reviewer of 78935ae5 (2026-12-01).

### Other

- [ ] **A hung database answers 408, not 503**
  The production pool uses sqlx's default 30 s acquire timeout (core/app/src/lib.rs:841), the same as the
  30 s HTTP request timeout (`request_timeout`). So when the database hangs, rather than failing fast, the timeout layer answers
  408 before a module can map the DB error to 503 (for example the accounts JWKS, oidc-signing-keys D5).
  Fix: an app-wide pool acquire timeout shorter than the request timeout, not a per-route one.
  Source: core-reviewer of 1148ffe6 (oidc-signing-keys step 3, 2026-11-26).

- [ ] **Floor or clamp for MODULE_STOP_GRACE_MS**
  CORE-APP-01. `core/app/src/lib.rs:352-357` parses the env var with no floor, so
  a value below a module's inner stop timeout (gateway 2s, scheduler and party
  4s, remote `PROBE_STOP_GRACE`) drops the module's `stop` future and leaves its
  tasks detached. The fix belongs in `core/app` (a floor, or a published
  minimum) (`modules/gateway/src/lib.rs:237-244`, 2026-07-28).
