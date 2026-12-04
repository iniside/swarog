# Performance (done)

Last updated: 2026-12-04

- [x] **Cache verified access tokens in the gateway** (2026-12-04, jwt-verify-cache step 2)
  PERF-01. `JwtVerifier` keeps a bounded map of verified tokens, so a hit skips only the ES256 signature,
  `iss`, `aud` and header checks; `exp` and every revocation are still checked per request against the fresh
  snapshot. In `run/loadgen/20261204-084356` (8000 players, 1 CPU) the client-side peak rose from 2677 to
  3206 ops/s, and `jsonwebtoken`/ECDSA left the server profile (`run/loadgen/20261204-085204`), down from
  12.5% inclusive.
- [x] **QUIC connect failures and a 20 s+ tail under load** (2026-12-04, quic-dedicated-runtime step 5)
  quinn's drivers now run on their own runtime thread, with 32 MiB UDP buffers. In `run/loadgen/20261204-080836`
  (8000 players, 1 CPU) QUIC failed at the same ~3% rate as HTTP and WS, with no redials, no kernel drops,
  and a client max of 7.7 s. Before the fix, QUIC failed 18-36% of calls with 30 s timeouts.
- [x] **Keep Docker bridge networking out of loadgen CPU profiles** (2026-12-04, quic-dedicated-runtime step 1)
  PERF-02. The server and Postgres run on the host network. The generators stay on a bridge with a
  fixed subnet and dial its gateway, because Docker Desktop's host mode forwards every generator socket to Windows.
