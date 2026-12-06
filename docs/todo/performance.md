# Performance

Last updated: 2026-12-06

## In progress

- [ ] **Send Postgres statements from concurrent requests together**
  Pipeline or merge statements from parallel requests so they leave in one `send`. Largest single item: TCP sends
  to Postgres through sqlx cost about 27 µs per op. First step: research how many sends sqlx makes per statement
  and whether BEGIN/COMMIT add round trips.
  Trial on the storage module: `docs/plans/2026-12-05-1327-tokio-postgres-storage-trial-plan.md`.
  Source: server CPU profile, `run/loadgen/20261204-232615` (12000 players, loopback worker mode on IPv4 and
  IPv6, about 230 µs per op); owner, 2026-12-05.

## Open

Order agreed by the owner on 2026-12-05: batching first, then doing less per op. The target is 50-100 µs of
server CPU per op (10-20k ops/s on one core); syscalls take about 70-110 µs per op and Rust code about 65-86 µs.

### Batching

- [ ] **Send several UDP datagrams per syscall on the QUIC plane**
  `WSASendMsg` costs about 17 µs per op. Windows has USO for this; whether quinn-udp uses it on Windows is not
  checked.
  Source: server CPU profile, `run/loadgen/20261204-232615` (12000 players, loopback worker mode on IPv4 and
  IPv6, about 230 µs per op); owner, 2026-12-05.
- [ ] **Coalesce HTTP response and WebSocket frame writes**
  Writes to one connection go out separately today (`write_vectored` and `WSASend` about 9-13 µs per op).
  Source: server CPU profile, `run/loadgen/20261204-232615` (12000 players, loopback worker mode on IPv4 and
  IPv6, about 230 µs per op); owner, 2026-12-05.

### Doing less per op

- [ ] **Every multi-round-trip DB operation as one SQL function call**
  One pattern in every module: an op that now takes more than one round trip to Postgres
  (several statements, sqlx `BEGIN`/`COMMIT`, an advisory lock before the queries,
  read-then-write) becomes one call of a function shipped as `CREATE OR REPLACE FUNCTION`.
  Every identified place is converted, whatever its measured cost. Redundant queries go in
  the same pass. Precedent: `storage.create_object`. Owner direction, 2026-12-06.
- [ ] **Fewer Postgres statements per op**
  The deferred party SQL view merge, a name cache and a leaderboard cache.
  Source: server CPU profile, `run/loadgen/20261204-232615` (12000 players, loopback worker mode on IPv4 and
  IPv6, about 230 µs per op); owner, 2026-12-05.
- [ ] **Typed structs instead of `serde_json::Value` on the hot path**
  Dropping `Value` trees alone took about 13% of server CPU in the inline-mode profile
  (`run/loadgen/20261204-222707`).
  Source: server CPU profile, `run/loadgen/20261204-232615` (12000 players, loopback worker mode on IPv4 and
  IPv6, about 230 µs per op); owner, 2026-12-05.
- [ ] **Fewer heap allocations**
  The heap costs about 15 µs per op; options are mimalloc or removing allocations from the hot path.
  Source: server CPU profile, `run/loadgen/20261204-232615` (12000 players, loopback worker mode on IPv4 and
  IPv6, about 230 µs per op); owner, 2026-12-05.

### QUIC calls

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

### Deferred

- [ ] **Raise the pipe transaction pool size (T)**
  `PGPIPE_TX_CONNECTIONS` defaults to 4 per process. Kept small on purpose so a transaction with several round
  trips shows up as pool waits (Step 4 of the tokio-postgres storage trial found storage's create this way).
  Source: owner, 2026-12-05.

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
- Step 2 of jwt-verify-cache, with verified access tokens cached in the gateway (`run/loadgen/20261204-084356`,
  same command as `run/loadgen/20261204-080836`): client-side peak 3206 ops/s (was 2677), steady state about
  2871 ops/s (was 2542). Per front, steady: HTTP 1151 (1022), QUIC 859 (763), WS 861 (757). Server CPU mean
  91.4% (94.8%), server-side HTTP peak 1278 req/s (1096), HTTP server mean 617 ms (1138 ms). Failed calls,
  503/`Unavailable`, about 1.75% on every front (about 3.2%); client max 7.0 s. In the `--profile-cpu 60` run
  (`run/loadgen/20261204-085204`) `jsonwebtoken` and ECDSA P-256 had 0 of 5924 server samples, the verifier
  33 (0.6%), with no lock contention under `JwtVerifier`.
- The server dialling Postgres over a unix socket instead of TCP on loopback (`run/loadgen/20261204-090854`, same
  command as `run/loadgen/20261204-084356`, a one-off `compose.loadgen.yaml` change, not kept): client-side peak
  3436 ops/s (was 3206), steady state about 3344 ops/s (about 2893 over the same last 150 s), 846183 ops in total
  (738575), failed calls 10309 (12064), server CPU mean 94.0% (91.4%), HTTP server mean 576 ms (617 ms). The gain
  holds only with Postgres on the server's host; the profile stays on TCP so its numbers carry over to a separate
  database host. Owner ruling 2026-12-04.
- Steps 1-2 of emit-and-invites-round-trips. Each emit is now one statement (`asyncevents.emit_event`), and
  `party.invites` renews and reads in one statement (`run/loadgen/20261204-100052`, same command as
  `run/loadgen/20261204-084356`, TCP). Client-side loop ops, both runs counted the same way from the report's 5 s
  windows: peak 3247 ops/s (3206), steady state about 3135 ops/s over the last 150 s (about 2832), 808847 ops in total
  (738557). Top-level statements 1330341 (1321384), so 1.64 per op (1.79). Emits 23523 (23617), each now one
  statement instead of three. Server CPU mean 93.6% (91.4%), HTTP server mean 666 ms (617 ms), failed calls,
  503/`Unavailable`, about 1.9% (about 1.8%).
- UDP datagrams per QUIC call, from the server's `netns_udp_in_datagrams_total` / `netns_udp_out_datagrams_total`
  (host network namespace, before/after snapshots of `run/loadgen/20261204-102327`, same command as
  `run/loadgen/20261204-100052`): 806933 out and 858297 in over 238301 QUIC calls on 2399 connections, so about
  3.4 out and 3.6 in per call. Each sent datagram is one `sendmsg`. The kernel counts a GRO batch once, so the
  in figure is a lower bound.
- Per-call QUIC datagrams and frames on Windows, from the server's `edge_quic_*{role="player"}` counters
  (`run/loadgen/20261204-210758`, same command as `run/loadgen/20261204-165849`, server on CPU 47, unprofiled):
  612434 QUIC calls on 2399 connections (255 calls per connection), all fronts 3392 ops/s. Per call the server
  sent 4.41 datagrams in 4.40 send syscalls (`WSASendMsg`) and received 3.62 datagrams. Frames per call, sent:
  ack 2.76, stream 1.92, stop_sending 1.01, reset_stream 0.61, max_streams_bidi 0.06, immediate_ack 0.03.
  Received: ack 3.29, stream 1.00, stop_sending 1.00, immediate_ack 0.04. Per connection, sent: crypto 4,
  new_connection_id 4, new_token 4, ping 4, handshake_done 1, retire_connection_id 1; received: crypto 2,
  new_connection_id 5, ping 4, connection_close 1. Both sides read one length-prefixed frame
  (`read_frame_budgeted` / `read_frame_max`, `core/edge/src/player.rs`) and drop the receive half without
  reading the end of the stream, and each call carries one STOP_SENDING each way; the server answers 61% of the
  client's with a RESET_STREAM while `respond` waits in `stopped()`.
- After quic-stream-close-frames Step 1, both sides read each player stream to its end
  (`run/loadgen/20261204-213740`, same command as `run/loadgen/20261204-210758`): all fronts 4235 ops/s (3392),
  per front HTTP 1692 (1354), WS 1270 (1016), QUIC 1271 (1020); 763080 QUIC calls (612434). Per call the server
  sent 2.46 datagrams in 2.45 send syscalls (4.41 / 4.40) and received 2.08 (3.62). Frames per call, sent: ack 1.46
  (2.76), stream 1.82 (1.92), stop_sending 0 (1.01), reset_stream 0 (0.61), max_streams_bidi 0.06, immediate_ack
  0.06; received: ack 1.88 (3.29), stream 1.00, stop_sending 0 (1.00). QUIC client p50 about 19 ms (about 327 ms),
  p99 still about 5 s, max 9-10 s (about 5.9 s); failed calls on all fronts 6424 (4699), mostly 503/`Unavailable`.
  Step 2 (FIN in the response packet) ended with no code change: over a real player server a small reply arrived
  as exactly one STREAM frame on both runtimes, so the 1.82 STREAM frames sent per call are not explained yet
  (response size or retransmits, unmeasured).
- Step 3 of tokio-postgres-storage-trial, storage get/list/CAS/delete on shared tokio-postgres clients and
  create on a pipe transaction (`run/loadgen/20261205-160920` at dbe61ea8, same command as
  `run/loadgen/20261204-232615`: 12000 players, 1 generator, 600 s, loopback worker mode). Ops in total
  2 781 112 (2 664 587), steady about 5085 ops/s, server CPU mean 96.6% (97.1%). Profile of 61 s: 60535 server
  samples (59783) at about 4800 ops/s (4423), so about 205 µs per op (221). The tokio-postgres connection tasks
  took about 865 samples (about 3 µs per op); sqlx, still used by every other module, stays the biggest single
  stack. Shared clients: 537 561 statements in 300 875 socket writes, 1.79 per write, 4 dials, no redials.
  Storage reads got faster (client p50 about 42 ms, was about 400 ms). Failed calls rose to 2.45% (0.52%):
  9162 `storage.put` calls timed out on the client at 30 s with no server answer (HTTP 3941, QUIC 2296, WS
  2925), get 404/`NotFound` 3773 (33), put 409/`Conflict` 1427 (0), QUIC transport errors and 1876 redials
  (0); 7928 of 12000 players finished setup (11845). The 5 s `pg_stat_activity` samples show no lock waits
  and no session left idle in transaction, 2-3 sessions in steady state; the cause of the put timeouts is not found.
- Step 4 of tokio-postgres-storage-trial, create-phase histograms (`run/loadgen/20261205-170935` at 04645644,
  same command as Step 3). The put timeouts are the create's wait for one of the T = 4 pipe transaction
  connections: 14009 acquires, 7162 over 1 s, 4670 over 20 s, about 390 ended at the 30 s `tx_wait_timeout`
  default (`DEFAULT_PIPE_TX_WAIT_TIMEOUT_MS`, not 1 s), mean 10.4 s. Once a connection is held, each of the six
  awaits (begin, lock, purged, count, insert, commit) takes about 8 ms on the client (p99 up to 25 ms) while
  `pg_stat_statements` shows each statement well under 1 ms, so a create holds its connection about 50 ms and four
  connections serve about 80 creates/s. Create total: p50 up to 250 ms, 4972 over 10 s, 791 over 30 s.
- Step 5 of tokio-postgres-storage-trial, storage create as one SQL function call
  (`storage.create_object`) on the shared clients (`run/loadgen/20261205-173832` at e1e7deae, same command as
  Step 3, loopback worker mode). Ops in total 3 012 064 (Step 4: 2 584 318), steady about 5317 ops/s (4536),
  server CPU mean 96.3% (96.3%), so about 181 µs per op by CPU over ops/s (213), no profile taken. Failed calls
  1.88% (4.21%), mostly 503/`Unavailable` at a similar level on every op. Storage put: no client timeouts (2319),
  no 409/`Conflict` (992), HTTP p50 36 ms and p99 about 5 s (47 ms, about 30 s); get 404/`NotFound` 18 (1004).
  11890 of 12000 players finished setup (9673). Shared clients: 595 707 statements in 344 040 socket writes, 1.73 per
  write, 4 dials; the pipe transaction pool took no acquire (14009); no QUIC redials (392). Most other ops' client
  p50 about 280 ms (about 440 ms).
- Step 5 profile (`run/loadgen/20261206-100248`, same build and command, xperf 61 s in steady state):
  62977 server samples (Step 3: 61620) at about 5430 ops/s (about 4800), so about 189 µs per op (205). Exclusive
  samples by module barely moved: the kernel network path (ntkrnlmp, netio, tcpip, afd, NDIS, ws2_32, mswsock)
  about 32 000 (51%), ntdll heap 5709 (6189), tokio and mio 5304 (5095), sqlx_core and sqlx_postgres 1786 (1778),
  tokio_postgres 101 (107). The pgpipe connection tasks took 957 samples (865) inclusive of their socket writes,
  about 16 µs per pipe statement at about 1000 statements/s. The xperf session itself lowered throughput from about
  6400 to about 5400 ops/s during the window.

### Not doing

- Coalescing HTTP and WebSocket writes (checked 2026-12-06). The plain HTTP path already sends headers and body in
  one vectored `WSASend`: `axum_server` wraps the socket in `TokioIo<TcpStream>`, which reports
  `is_write_vectored`, so hyper uses its queue write strategy (hyper 1.10.1 `proto/h1/io.rs`). WebSocket sends
  one `WSASend` per frame; coalescing helps only bursts of queued pushes, about 287 pushes/s against about 2190 WS
  calls/s in the loadgen mix.
- Batching more QUIC datagrams per send syscall (checked 2026-12-06). UDP segmentation offload is active on
  Windows (quinn-udp 0.5.16), but replies leave at separate moments, so there is nothing to batch. Over a real
  player server a small reply goes out as 1.00 STREAM frame per call (1.07 datagrams per call sequential, 1.09
  at 32 calls in flight). `edge_quic_lost_packets_total{role="player"}` was 0 in `run/loadgen/20261204-213740`,
  so the 1.82 STREAM frames per call there are not retransmits; response size is the likely cause, unmeasured
  (no QUIC bytes metric).
- Chasing more per-op CPU on Windows beyond fewer statements and tokio-postgres (owner, 2026-12-06). About 40% of
  server CPU is the kernel I/O path (`NtDeviceIoControlFile` 32.5%, `NtRemoveIoCompletionEx` 8.3%). TechEmpower
  Round 23 (Linux, Xeon Gold 6330, 56 threads): axum + tokio-postgres 1.27M single-query req/s, about 44 µs per
  request per thread; the same app on a checkout-per-request pool 70k, on sqlx 41k. Extrapolated, our op (1.64
  statements, JWT, JSON, emits, three fronts) puts the Windows ceiling at about 8.5-10k ops/s per core; Linux is
  estimated at 10-20k, not measured.
