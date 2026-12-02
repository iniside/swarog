# Performance

Last updated: 2026-12-02

## In progress

_None._

## Open

- [ ] **Cache verified access tokens in the gateway**
  PERF-01. Every op runs a full ES256 signature check on its bearer. That covers
  each HTTP request, each QUIC call, each WS invoke, and each push re-verify
  tick: `FrontDoor::admit` → `verify_bearer` (`modules/gateway/src/lib.rs:1007`,
  `:1045`) → `Loaded::verify` (`modules/gateway/src/verifier.rs:181`) →
  `jsonwebtoken::decode`. In the 2026-12-02 load run (monolith, 1 CPU, 2000
  players; `run/loadgen/20261202-205811`, `--profile-cpu 60`) ECDSA P-256 was
  9.6% of the server's samples. All of it was called from
  `jsonwebtoken::crypto::verify`, and `jsonwebtoken` was 11.7% inclusive.
  Proposed shape:
  - Inside `JwtVerifier`, keep a bounded map from the token bytes to the claims
    the check needs (`sub`, `sid`, `iat`, `exp`, `client_id`, `kid`).
  - Insert only tokens that verified.
  - Evict an entry no later than its `exp`.
  - A hit skips only the signature check. Every request still checks `exp`
    with the leeway, the family, player and client revocations, and that
    `kid` is still in the current snapshot, so revocation latency stays one
    pull (5 s).
  This works in both topologies, since the gateway hosts the verifier in the
  monolith and in gateway-svc. It changes no token contract.
  Rejected: HS256, because the gateway would hold the signing secret. EdDSA,
  because it is a smaller gain and a contract change. Verifying once per
  QUIC/WS connection, because it does nothing for HTTP and adds a second auth
  path.

## Notes

- Load-test method, profiles and reports: `docs/reference/loadtest.md`.
