# Performance

Last updated: 2026-12-04

## In progress

_None._

## Open

- [ ] **QUIC connect failures and a 20 s+ tail under load**
  Load run `run/loadgen/20261203-223441` (4000 players, server on 1 CPU): 1187 of 1200 QUIC connections came up (13 connect failures
  outside calls), 3987 of 4000 players finished setup, and QUIC call maxima reached 11-29 s
  (`notifications.markRead` 29.3 s, `accounts.me` 22.2 s) with p99 about 2.5-3.7 s. The baseline
  `run/loadgen/20261203-184733` QUIC max was about 4-5.6 s. Not diagnosed. Source: db-round-trips plan end, owner asked to record it (2026-12-03).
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

- [ ] **Keep Docker bridge networking out of loadgen CPU profiles**
  PERF-02. The loadgen stack runs the server and Postgres on the compose
  bridge network, so every packet between them passes netfilter/conntrack. In
  the 2026-12-03 saturation profile (`run/loadgen/20261203-184733`) the
  `nf_*`/`nft_*`/`br_nf*`/conntrack frames were 12.2% of the server's
  samples, most of them under sqlx socket calls. A production host does not
  pay that cost in that form, so the profile overstates the cost of each DB
  round trip and understates everything else. Fix it in the tool, for
  example with an option that runs the server and Postgres on one network
  namespace or on the host network. Record the choice in `config.json` and
  the report.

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
