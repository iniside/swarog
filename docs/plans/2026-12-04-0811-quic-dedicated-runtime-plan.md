# QUIC drivers on their own runtime thread, loadgen on host networking

## Context

Owner, 2026-12-04: "ten quic za kazdym razem wypada coraz gorzej a to nasz podstawowy protokol do komunikacji
jest", "najpierw naprawimy QUIC" (QUIC before PERF-01), and "w dockerze wlaczylem host networking, nie ma chyba
sensu testowac przez emulacje na realnym deploymencie nawet z dockerem na linuksie natywnie tez bedzie uzywac
hosta". Target: [throughput on one server core](../todo/performance.md); only server CPU counts, Postgres stays
unlimited.

Measured: after the sqlx release patch, pool 100 (`run/loadgen/20261203-235327`) peaked at 2968 ops/s with the
server at about 89% of 1 CPU, and the player QUIC plane collapsed: 20-35% failed calls, 1360 redials. Pool 20
(`run/loadgen/20261203-235923`) had no QUIC failures. The more work the one tokio worker carries, the worse QUIC
gets.

Why (from the quinn 0.11.11 source): `Endpoint::server`/`client` spawn the endpoint driver on the current
runtime (`quinn-0.11.11/src/endpoint.rs:105-114,153`), and every connection driver is spawned there too
(`connection.rs:66`). In the bench that runtime has one worker (cgroup `cpu.max` → `available_parallelism` = 1),
shared with every HTTP request, DB call and handler. A driver that waits behind hundreds of ready tasks misses ACK
and loss-detection deadlines and drains the UDP socket late; the socket uses the kernel default receive buffer
(212992 bytes in the Docker VM, `rmem_max` 4194304), so datagrams are dropped under a burst. Handshakes and
calls then time out and the loadgen redials, which adds load. Not proven by a counter yet: Step 2 measures it.

Overlap: no module, contract, event, topic or admin change. `core/edge` owns all three QUIC endpoints that
change; `core/app` wires them for `cmd/server` (player server) and every `cmd/*-svc` (internal edge,
`core/app/src/lib.rs:1161`; player server in gateway-svc, `:1178`). Both topologies run the same code.
TLS: the dev leaf already carries 127.0.0.1 (`core/edge/src/tls.rs:156-159`), and loadgen dials with
`server_name` "localhost" (`tools/loadgen/src/drive.rs:124`), so host networking needs no cert change.

## Invariants every step keeps

- One rollout at a time: check for cargo, rustc and loadgen processes before any build or run.
- No `cargo fmt`; hand-format.
- Handler code (accept loop, admission, `serve_conn`/`serve_stream`, module calls) stays on the main runtime.
  Only quinn's endpoint and connection drivers, their timers and their UDP socket I/O move.
- Shutdown order and semantics are unchanged: `endpoint.close` + `wait_idle` from the caller; the QUIC runtime
  lives for the whole process and is never dropped (dropping it would drop `EndpointDriver` and kill every
  connection, `endpoint.rs:401-410`).
- `PlayerClient::dial` (`core/edge/src/player.rs:643`) stays on the caller's runtime: loadgen opens thousands of
  client endpoints and one shared thread would throttle the generator, not the server.
- No test races a real clock.

## Step 1 — loadgen bench on host networking [sonnet]

(a) `compose.loadgen.yaml`, `compose.yaml:13` (healthcheck port), `compose.dev.yaml:16,24` (hardcoded
`postgres:5432`, overridden in the loadgen file), `tools/loadgen/src/run.rs:381-387` (`psql_args`),
`run.rs:404,886` (HTTP base, `LOADGEN_HTTP_PORT`), `run.rs:905-916` (config record) + the `report.rs` renderer that prints it,
`docs/reference/loadtest.md` (the bench description).
(b) First, so every later number is measured on the deployment shape the owner chose. It also closes PERF-02.
(c) Every loadgen service gets `network_mode: host` and `ports: !reset []`. Ports that cannot collide with the
dev stack (8080/9100) or the owner's local Postgres (5432/5433): Postgres 15432, server HTTP 18080, player QUIC
19100. The server's listen addresses are overridden in `compose.loadgen.yaml` (base values `PORT=:8080`,
`PLAYER_EDGE_ADDR=:9100` at `compose.yaml:47-48`): `PORT=:${LOADGEN_HTTP_PORT:-18080}`, `PLAYER_EDGE_ADDR=:19100`.
Postgres: `-c port=15432` in the loadgen `postgres.command` (`compose.loadgen.yaml:7`) and the healthcheck
`pg_isready -h 127.0.0.1 -p 15432` (`compose.yaml:13`; without it `admin-seed` and `server` never pass
`service_healthy`). `ACCOUNTS_OIDC_ISSUER` (`compose.dev.yaml:30`) is overridden to the 18080 port, or the step
reports that no loadgen path uses it. `DATABASE_URL` for admin-seed and server points at `127.0.0.1:15432`; loadgen gets
`--http-base http://127.0.0.1:18080 --quic-addr 127.0.0.1:19100`. The loadgen `sysctls` entry goes (not allowed
in host mode). `psql_args` (run via `docker compose exec`) passes `-p 15432`. `config.json` and the report record `network_mode: host` and the
three ports. `loadtest.md` says the bench runs on the host network and why (owner ruling above). Move PERF-02
to `performance-done.md` after Step 2's run proves the stack comes up.
UDP buffer cap (owner 2026-12-04: raise it): before the stack starts, `loadgen run` sets `net.core.rmem_max`
and `net.core.wmem_max` to 33554432 on the Docker host through a one-shot privileged container
(`docker run --rm --privileged --network host alpine sysctl -w ...`; host mode forbids per-service `sysctls`), reads
both back and records them in `config.json` and the report. The setting does not survive a Docker VM restart, so
every run sets it.
Risk to check in the step: on Docker Desktop (Windows) host mode needs the host-networking setting the owner
enabled; `/readyz` and `/metrics` must still answer from the Windows side at 127.0.0.1:18080. If they do not,
stop and report (no workaround in the tool).
Tests: `cargo test -p loadgen` for the touched parsing/report code; `docker compose -f ... config` renders.
Amendment (owner 2026-12-04, after Step 2's run: "mozemy przestawic generatory na bridge"): on Docker Desktop host
mode forwards every listening socket in the VM to Windows, so each simulated QUIC player's UDP socket became a
Windows port bind (backend log flood, "Port Conflict" notifications). The generators go back to a bridge network;
Postgres, admin-seed and the server stay on the host network. The generators' bridge network gets a fixed subnet
in `compose.loadgen.yaml`, and they dial the server through that network's gateway address (the host namespace
where the server listens), not `host.docker.internal` (on Docker Desktop that resolves to Windows and would
hairpin through the port forwarder). The generator service gets its `sysctls` `net.ipv4.ip_local_port_range` back
(allowed on a bridge network). `config.json` and the report record the generators' network mode and dial
addresses. Effect on measurement: generator sockets leave the host namespace, so the host `/proc/net/snmp` UDP
counters then cover the server's socket and not the simulated players'. Risk to check: the smoke passes through the
gateway address on Docker Desktop; if not, stop and report.

## Step 2 — baseline run on host networking [main session]

(a) `run/loadgen/<ts>/`, `docs/todo/performance.md` Notes.
(b) Says whether QUIC still collapses without the bridge, before the code change, so Step 5 has a baseline.
(c) `loadgen run --players 4000 --generators <as before> --duration-secs <as before> --server-cpus 1`, pool 100,
unprofiled. Before and after the run, read `Udp: RcvbufErrors` from `/proc/net/snmp` on the host namespace
(one alpine `--network host` call). Record peak ops/s, QUIC failure % and redials, and the RcvbufErrors delta in
Notes. If QUIC is healthy here, stop and report to the owner before Step 3.

## Step 3 — dedicated QUIC runtime and UDP buffers in core/edge [opus]

(a) New `core/edge/src/quic_rt.rs`; `core/edge/src/player.rs:262` (player server), `server.rs:251` (internal
edge server), `client.rs:73` (internal edge client); `core/edge/Cargo.toml` only if a tokio feature is missing
(`net` is reached through quinn today; check).
(b) The core of the fix.
(c) One process-wide runtime: a `current_thread` tokio runtime (`enable_all`) on a named std thread
`swarog-quic`, started lazily in a static `OnceLock`, never dropped; the thread blocks on a never-ending future.
Readiness via a channel, as in `weles/src/agentapi.rs:333-451` (pattern only, no shared code).
`PinnedRuntime { handle }` implements `quinn::Runtime` (`quinn-0.11.11/src/runtime.rs:16-29`): `spawn` →
`handle.spawn`; `new_timer` → under `handle.enter()`, `tokio::time::sleep_until`; `wrap_udp_socket` → under
`handle.enter()`, `quinn::TokioRuntime.wrap_udp_socket` (registers the socket with the QUIC runtime's reactor);
`now` → `tokio::time::Instant::now().into_std()`.
The three endpoints bind a `std::net::UdpSocket` themselves, wrap it in a `quinn::udp::UdpSocketState::new((&sock).into())`
(it re-applies quinn's GRO/ECN options, harmless) and set the receive and send buffers through
`set_recv_buffer_size` / `set_send_buffer_size`
(`quinn-udp-0.5.16/src/unix.rs:257,263`) to a const `UDP_BUFFER_BYTES` (32 MiB requested, owner 2026-12-04: "ten bufor na UDP mozesz nawet spokojnie ustawic na 32MB";
Linux caps at `rmem_max`/`wmem_max`), read the effective sizes back and log them once at listen (`tracing::info`), and build
with `quinn::Endpoint::new(EndpointConfig::default(), server_cfg, socket, Arc::new(PinnedRuntime))`. A failure
to set a buffer size logs a warning and continues with the kernel default; bind failures stay errors as today.
Transport configs, Retry, admission and shutdown code are unchanged.
Tests (in-step, `core/edge`): placement is asserted deterministically, never by timing. `PinnedRuntime` keeps a
spawn counter; a test reads it before and after its own player server `listen` plus one call and asserts it grew
(tests share the one process-wide QUIC runtime, so global task counts prove nothing). A task spawned through
`PinnedRuntime::spawn` reports the thread name `swarog-quic`. The existing edge round-trip tests (player and
internal) stay green. A unit test that the buffer helper returns what the socket reports back (no assertion on the
kernel's cap).

## Step 4 — QUIC metrics [opus]

(a) `core/edge` (counters + a `collectors()` hand-off returning `Box<dyn prometheus::core::Collector>` as
`core/invalidation/src/lib.rs:323` does; `core/edge` gains a `prometheus` dependency, not `metrics`), `core/app/src/lib.rs:993-995`
(registration, the existing collectors pattern).
(b) So a run can tell kernel drops from late drivers from real loss without a profiler.
(c) Gauges: effective UDP receive and send buffer per endpoint role (player, edge). Counters summed at connection
end from `Connection::stats()` (`quinn connection.rs:537`): `lost_packets`, `congestion_events` per role. On
Linux, `udp_rcvbuf_errors_total` read from `/proc/net/snmp` at scrape time (absent on other OSes). Counters end in `_total`, so loadgen's report delta shows them (`report.rs:713-715` keeps only non-zero
`*_total` deltas); the buffer gauges appear only in `metrics-after.txt`. The `/proc/net/snmp` counter is
named and documented as network-namespace-wide, not per process.
Tests: a unit test that the collector renders every series; a player round-trip test closes its connection and
asserts the connection-end accounting ran (the lost/congestion counters are present; values may be zero).
Amendment (owner 2026-12-04, after review of 1cd831ae: "ok napraw"): counting only at connection end misses
connections still open at loadgen's last scrape (the internal edge client lives for the whole process; loadgen
never closes player connections cleanly). The lost/congestion counters are therefore served by a custom collector:
each accepted/dialed connection registers in a process-global live set (per role); on scrape the series value is
the ended totals plus the current `stats()` of every live connection; on connection end its final stats move into
the ended totals and it leaves the set (exactly once, no double count across the move). `edge_quic_connections_ended_total`
is removed. Tests: a unit test over a real connection observes a value only it can cause (a live connection's
stats appear in the collected value, then remain after it ends) without relying on process-global deltas that
parallel tests could satisfy; an internal-edge (server + `Client`) path is covered too. No test races a real clock.

## Step 5 — proof run [main session]

Same command and pool as Step 2, unprofiled. Record peak ops/s, QUIC failure % and redials, RcvbufErrors delta
and the new series in `performance.md` Notes; close the "QUIC connect failures and a 20 s+ tail" item if failures
are gone, otherwise report the numbers and stop (no fix loop).

## Owner questions

1. Loadgen client keepalive and drop-on-timeout: decided, not in this plan (todo `performance.md`).
2. A concurrency cap on QUIC calls: decided, not in this plan (todo `performance.md`).
3. UDP buffer: decided, 32 MiB requested and the bench host's `rmem_max`/`wmem_max` raised to match (Step 1).
4. The split's internal edge (server and client): decided, in scope.
