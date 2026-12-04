# Performance

Last updated: 2026-12-04

## In progress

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
  The 2026-12-03 saturation profile (`run/loadgen/20261203-184733`, 4000
  players, server at 100% of 1 CPU) gave the same picture: `jsonwebtoken` was
  12.5% inclusive and all ECDSA P-256 samples sat under `JwtVerifier::verify`.
  Plan: `docs/plans/2026-12-04-0815-jwt-verify-cache-plan.md`.

## Open

- [ ] **Keepalive and drop-on-timeout in the loadgen QUIC client**
  `PlayerClient::dial` (`core/edge/src/player.rs`) runs on quinn defaults: no keepalive, 30 s idle
  timeout. Options: a keepalive (the internal edge sends one every 5 s) and closing a connection whose call
  timed out instead of reusing it. Changes only the simulated player, not the server; left out of the
  quic-dedicated-runtime plan so its proof run measures the server fix alone. Decide together with how the
  real client (SDK) should behave. Source: owner, 2026-12-04.
- [ ] **Cap concurrent QUIC calls on the server**
  Today only connections are admitted (`limiter.try_admit`); each may run 16 bidi streams and nothing caps
  calls in flight. At 100% CPU calls queue and all slow down together (the 20 s+ tail), clients time out and
  retry. A cap would answer "busy" at once above K calls in flight, keeping latency bounded and leaving CPU for
  the QUIC drivers; clients must handle the rejection, which probably needs a "busy" code in the contract
  (unchecked). Take up in its own plan if the tail remains after the quic-dedicated-runtime plan.
  Source: owner, 2026-12-04.

## Notes

- Load-test method, profiles and reports: `docs/reference/loadtest.md`.
- The sqlx pool flushes instead of pinging a connection on release (patched
  `vendor/sqlx-core`, see its `SWAROG-PATCH.md`). In `run/loadgen/20261203-223441`
  the release ping was 878 of 5586 server samples (15.7%).
- After that patch (server on 1 CPU, 4000 players), against the 2363 ops/s peak of
  `run/loadgen/20261203-225238`: pool 100 (`run/loadgen/20261203-235327`) peaked
  at 2968 ops/s, 661k ops in total, HTTP server mean 259 ms; pool 20
  (`run/loadgen/20261203-235923`) peaked at 2675 ops/s, HTTP server mean 1090 ms.
  At pool 100 the player QUIC plane collapsed (20-35% failed calls, 1360 redials);
  at pool 20 it had no failures.
- Step 2 of quic-dedicated-runtime, server and Postgres on the host network, before the QUIC fix
  (`run/loadgen/20261204-073336`, 8000 players, 5 generators, pool 100, server on 1 CPU): server-side HTTP
  peak 1594 req/s, server CPU mean 90.6%; QUIC failed 18-36% of calls, mostly 30 s timeouts;
  `Udp RcvbufErrors` rose by 779760 (the generators were on the host network too, so this counts every socket).
- Step 5 of quic-dedicated-runtime, after the dedicated QUIC runtime and 32 MiB UDP buffers, generators on a
  bridge (`run/loadgen/20261204-080836`, same command): client-side peak 2677 ops/s (all fronts, loop ops),
  server CPU mean 94.8%, server-side HTTP peak 1096 req/s. QUIC: 2 connect failures out of 2398, 0 redials,
  0 RcvbufErrors on the server's namespace, `edge_quic_lost_packets_total` and
  `edge_quic_congestion_events_total` 0, effective UDP buffers 64 MiB (the kernel reports double the
  32 MiB request). About 3% of calls failed with 503/`Unavailable` at the same rate on HTTP, QUIC and WS;
  client max 7.7 s, p99 about 6-7.5 s.
