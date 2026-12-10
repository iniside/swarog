# Local load test (`loadgen run`)

`tools/loadgen` drives the monolith on every player front at once: HTTP ops,
QUIC (`127.0.0.1:19100`) and WebSocket `/push`. Each virtual player is pinned to one
front and loops over an op mix with think time (default 2000 ms, jittered),
so reads and writes run together. There are no retries; every call is timed
from send to the parsed response, failures included.

It is a dev tool, not a verify stage: no verifyctl or devctl wiring, no CI.
The run is native: the server and the generators are child processes of
`loadgen run`, each pinned to its own CPUs, against a `loadgen_native`
database that every run drops and creates on the host Postgres. The dev
`gamebackend` database is never named.

## Limits of the numbers

- One host. The generators, the server and Postgres share the machine and its
  network stack. The server is pinned to one CPU (`--server-cpu`, default the
  highest logical CPU) and runs with `TOKIO_WORKER_THREADS` equal to its
  pinned set, so one worker thread; the generators are pinned to the other
  cores (`--generator-cpus`, default every logical CPU off the server's core,
  its SMT siblings included) with one worker thread per generator CPU. The
  fleet sets the worker count because on Windows a pinned mask does not size a
  runtime. A result is "what 1 CPU serves", not a capacity figure for a
  production host.
- Postgres and other host processes are not pinned or kept off the server's
  CPU. The report header says so, and the server CPU in the Processes table is
  the server process alone.
- Loopback only. The generators dial `http://127.0.0.1:<http port>` and
  `127.0.0.1:19100`; the server runs with `TLS_MODE=off` and serves the QUIC
  front a certificate of the run CA (`run/loadgen-ca/`), which the generators
  trust. The numbers carry no bridge or netfilter cost. A run refuses to start
  when either port is already in use, so it never measures a server it did not
  start. Every generator dials from one address, so the per-IP limits are
  raised (see "Server profile").
- No system setting is changed. The host's UDP buffer caps are read, not set:
  `config.json` `udp_buffers` holds `rmem_max` and `wmem_max` on Linux and
  `"n/a"` elsewhere, and the report header prints them.
- Latency is client-side for all three fronts, and so is the per-front
  throughput per 5 s window. The server-side duration and the server-side
  per-window throughput come from `/metrics`, which covers HTTP only; QUIC
  and WS invokes have no server-side latency.
- Loadgen's CPUs are its own process affinity mask. On Windows a CPU index
  above 63 is an error (one processor group), and a loadgen that spans
  processor groups has an empty mask, which is an error too.
- A failure at high player counts is a finding about the setup, not
  necessarily a server limit.
- Target: server alone on one core, 4000 ops/s success, 8000 very good, 10000
  win; Postgres is a separate target, optimised only when it slows the server.
  The Windows per-core ceiling is estimated at 8.5-10k ops/s (about 40% of
  server CPU is kernel I/O); measured facts are in `docs/todo/performance.md`.
- On Windows set `loopbackexecutionmode=worker` for both families (`netsh int
  ipv4 show global`, `netsh int ipv6 show global`; Postgres is reached on
  `::1`, players on IPv4). Inline mode runs the peer's receive on the server's
  core. Loadgen only reads it; note the mode next to any throughput number.
- Profile `server.exe` with xperf sampling (`xperf -on PROC_THREAD+LOADER+PROFILE
  -stackwalk Profile`, elevated, then `-a stack -butterfly 10 -process
  server.exe`), not the WPR CPU profile, whose context-switch stack walks cost
  about 35% of the core. In the butterfly HTML, TblSN lists each function's callers.

## Run one

Prerequisites:

- A release build of both binaries; `run` never builds and never calls
  cargo: `cargo build --release -p server -p loadgen`. The server is
  `target/release/server` (`.exe` on Windows), or `--server-bin`. The
  generators and the smoke run are `loadgen`'s own binary.
- A host `psql`: `--psql <path>`, else `psql` on `PATH`, else on Windows the
  newest `C:/Program Files/PostgreSQL/<version>/bin/psql.exe`.
- A Postgres whose role may create databases. The DSN base is
  `LOADGEN_NATIVE_PG` (role, password, host, port, optional `sslmode`; no
  database), default `postgres://gamebackend:gamebackend@localhost:5432`.
  psql gets a cleared environment with only its own `PG*` variables, so the
  password must be in the DSN.
- Server settings, checked before anything starts (the run never changes
  server config; each failure prints the SQL to run): `max_connections` less
  the reserved and the other live client sessions leaves at least 120 (the
  server pool of 100 plus 20); `pg_stat_statements` is in
  `shared_preload_libraries`; `pg_stat_statements.track = all`; the role is a
  superuser or has `pg_read_all_stats` and `pg_read_all_settings` (checked
  first: without it Postgres refuses to show `shared_preload_libraries`). `track_io_timing` and the server
  version are recorded, not required.
- One-time setup in `template1`, as a superuser (the run creates
  `loadgen_native` from it and fails if the extension or the reset
  privilege is missing there): `CREATE EXTENSION IF NOT EXISTS
  pg_stat_statements;`, `GRANT EXECUTE ON FUNCTION pg_stat_statements_reset TO
  <role>;`, `GRANT pg_read_all_stats TO <role>;`, `GRANT pg_read_all_settings TO
  <role>;`.

Run from the repo root with no cargo, rustc, devctl or verifyctl process alive
(the runner refuses otherwise, and refuses while another run holds
`run/loadgen/.lock`):

```sh
cargo build --release -p server -p loadgen
target/release/loadgen run --players 1000 --generators 2 --duration-secs 600
```

| Flag | Meaning |
| --- | --- |
| `--players <n>` | total virtual players; required unless `--smoke-only` |
| `--duration-secs <d>` | run length; required unless `--smoke-only` |
| `--generators <g>` | generator processes; default is derived from `n` and the front ratio (at most 25,000 players and 10,000 QUIC players per generator) |
| `--ramp-per-sec <r>` | player starts per second across all generators; default `2n / duration`, at least 1 |
| `--fronts <http,quic,ws>` | player ratio, default `40,30,30` |
| `--api-key <key>` | client API key every generator sends (`X-Api-Key` on HTTP and the WS upgrade, the QUIC call's key), default `dev-key-client`; recorded in `config.json` |
| `--party-hold-secs <h>` | with `h` above 0 every player holds a party for `h` seconds instead of the mix's create-heartbeat-leave cycle; see "Party hold" below; default 0; recorded in `config.json`; rejected with `--smoke-only` |
| `--smoke-only` | start the server, run the smoke generator, take snapshots, write the report; no load |
| `--server-cpu <n>` | the one CPU the server is pinned to; default the highest logical CPU |
| `--generator-cpus <list>` | CPUs every generator and the smoke run are pinned to (a list such as `0-5,8`); default every logical CPU off the server's core; must not include the server CPU |
| `--server-bin <path>` | the prebuilt server, relative to the repo root; default `target/release/server` |
| `--psql <path>` | the host `psql` |

`LOADGEN_HTTP_PORT` sets the server's HTTP port (default 18080); the QUIC port
is fixed at 19100. The old container flags (`--remote`, `--profile-cpu`,
`--fresh`, `--down`, `--server-cpus`) are unknown flags.

The runner rejects a run whose QUIC players per generator exceed 20,000 (each
holds its own UDP socket), more generators than players, or players that cannot
all start within the duration at the ramp rate.

Run steps, in order:

1. Take `run/loadgen/.lock`, refuse live toolchain processes, create
   `run/loadgen-ca/edge-ca.{crt,key}` if missing, find the server binary,
   plan the CPUs.
2. Find `psql`, run the Postgres preflight, drop and create `loadgen_native`
   and check its extension (the failures above stop the run here), check the
   ports.
3. Start the server pinned to its CPU; wait for `/readyz`
   (`127.0.0.1:<http port>`, 300 s at most). A server that exits meanwhile
   stops the run.
4. Write `config.json`, run the smoke generator (two players per front, one
   session refresh, every op once); a failure stops the run and keeps its
   files in `run/loadgen/<ts>-smoke-failed/`.
5. `pg_stat_statements_reset()`, then the before-snapshots. The order is
   smoke, reset, before-snapshot, so smoke traffic and its cold-cache calls
   stay out of every delta and out of `max_ms`. With `--smoke-only` the
   smoke is the measured traffic, so the reset and the before-snapshots come
   before it.
6. Start the generators, then every 5 s sample the children's CPU
   (`process-stats.jsonl`), `http_requests_total` and the Postgres waits, until
   every generator has exited. A non-zero generator exit is recorded in the
   report; the run still finishes. Generators still running 600 s past
   `--duration-secs` are killed. A server that exits during the drive stops
   the run and keeps the files in `run/loadgen/<ts>-server-exited/`.
7. After-snapshots, `pg-plans.txt`, move `run/loadgen/current` to
   `run/loadgen/<UTC yyyymmdd-hhmmss>/`, write `report.json` and
   `report.md`, print the path. A `current` left by an earlier run is first
   moved to `run/loadgen/incomplete-<ts>/`.

Every child is in one kill group, so the server and the generators end when
the run ends or loadgen dies. The `loadgen_native` database stays until the
next run drops it.

## Server profile

The server's whole environment is a typed list in `tools/loadgen/src/native.rs`
plus `PATH`, `SYSTEMROOT` and `TEMP`; nothing else is inherited. It is the
dev profile of `compose.yaml` + `compose.dev.yaml` (dev seeds, guest
registration, `MAIL_PROVIDER=log`; a test fails when a compose `server` key
is neither in the list nor named in `NATIVE_ENV_SKIPPED` with a reason), the
load profile below, and the run's own values: `DATABASE_URL` on
`loadgen_native`, `PORT=127.0.0.1:<http port>`, `PLAYER_EDGE_ADDR=127.0.0.1:19100`,
`TLS_MODE=off`, `EDGE_CA_CERT`/`EDGE_CA_KEY` of `run/loadgen-ca/`,
`ACCOUNTS_OIDC_ISSUER` and `TOKIO_WORKER_THREADS`.

| Setting | Value | Why |
| --- | --- | --- |
| `DATABASE_POOL_MAX_CONNECTIONS` | 100 | default 10 (20 in compose) would queue before the CPU does |
| `PLAYER_MAX_CONNS_PER_IP`, `PUSH_MAX_CONNECTIONS_PER_IP` | 100000 | defaults are 32 / 64; all players share one address |
| `PLAYER_RATE_LIMIT_RPS/BURST`, `PLAYER_CONN_RATE_LIMIT_RPS/BURST`, `PUSH_INVOKE_IP_RPS/BURST`, `PUSH_INBOUND_RPS/BURST` | 1000000 | per-IP and per-connection limiters would throttle the generators. Large, not 0: `PUSH_*=0` is rejected, and `PLAYER_*=0` removes the limiter, so a huge rate keeps the bucket on the hot path |

The global connection caps are not set: `PLAYER_MAX_CONNS` and the push
`max_connections` default to 100,000 in the code (`DEFAULT_PLAYER_MAX_CONNS`
in `core/edge/src/player.rs`). `config.json` records the list as
`server_environment` with secrets redacted.

`/metrics` is read from the server's HTTP port; the accounts dev seeds
(`compose.dev.yaml`'s values, carried in the list) let players be created as guests.

## Party hold (`--party-hold-secs <h>`)

With `h` above 0 the party tables hold live rows for the whole run instead of
emptying after each create-heartbeat-leave cycle. Each loop iteration runs a
party tick after the session check, making at most one party call:

- Friends pairs (players 2k and 2k+1) become two-member parties. The even
  player creates a party and invites its partner's handle, and invites again
  10 s after an invite that was not joined. The odd player lists its invites
  and accepts the first, once the pair's in-process state says it was invited.
  The pair shares that state in place of the `party.invite` and `party.state`
  pushes, because pairs mix fronts and only WS players receive pushes.
- Both members leave at the party's create + `h`; the even player then
  creates the next party.
- A player whose pairing exchanged no handle, an odd player whose partner
  never got to invite (its setup failed or it got no handle), and the odd last
  player, hold a one-member party.
- A Conflict or NotFound on a party call is followed by `party.get`, and the
  player takes its state from the view.
- The mix's party slot is a plain `party.get`, at the same weight.
- `party.invite`, `party.invites` and `party.accept` are report cells only in
  this mode. The smoke always runs without a hold.

A player in a party heartbeats 20 s after its last party op. That interval
assumes the party module's default 60 s lease (the native server env does not
set `PARTY_LEASE_SECS`). The tick runs at most 1.5 x the think time apart, so
`drive` refuses `--party-hold-secs` with `--think-ms` above 20000. At the
drive's end nobody leaves on purpose: the memberships left behind expire with
their lease.

## Sessions

Each player refreshes its access token at 80% of its lifetime and replaces
the refresh token at once; a used refresh token is never replayed. A failed
refresh is retried once only when the outcome proves the token was not
consumed (`rate_limited`, `connect_failed`). Refresh calls are counted apart
from ops. A WS socket closed by the server for an expired session or a
retryable close reconnects with the current token on the player's next call,
and so does a socket that dropped without a close frame (`1006`: a network
drop, a server restart); the call in flight fails as `ws_closed_1006`. Both
count as `reconnects after close`. There is no reconnect loop outside calls:
the think time paces the redials. A typed non-retryable close, or a protocol
close frame without a typed close, is final and stops that player
(`players_stopped_by_close`).

A WS player creates its guest over HTTP, because `/push` needs a bearer at the
handshake. That call is recorded as the `setup.createGuest` op, not in the
HTTP `accounts.createGuest` cell. The one-op-mix rule holds for the loop, not
for setup.


## Output files (`run/loadgen/<ts>/`)

| File | Content |
| --- | --- |
| `config.json` | run args, `stack` (OS, server CPU, its core's CPUs, generator CPUs), binaries (path, mtime), `head` (the commit), `worker_threads`, ports, database name, the Postgres settings the preflight read, `udp_buffers`, the server environment (redacted) |
| `server.log` | the server's stdout and stderr |
| `smoke.stdout.txt`, `smoke.stderr.txt`, `gen-<n>.stdout.txt`, `gen-<n>.stderr.txt` | the smoke generator's and each generator's stdout and stderr |
| `gen-<HOSTNAME>-<pid>-<nonce>.json` | one per generator: per (front, op) counts, outcomes and latency percentiles, per-front connection counters, refresh cells, per-front 5 s windows. A generator's environment is cleared, so the name is `local` |
| `generators.json` | final state and exit code of each generator |
| `metrics-before.txt`, `metrics-after.txt` | raw `/metrics` |
| `metrics-samples.jsonl` | `http_requests_total` sum every 5 s, stamped with the Unix ms it was read at |
| `process-stats.jsonl` | every 5 s, one row per running server and generator process: `t_ms` (since the drive started), `role`, `pid`, `cpu_pct` (percent of one CPU since that process's previous reading; the first reading of a process only sets its baseline) |
| `pg-before.json`, `pg-after.json` | `track_io_timing`, `pg_stat_database` row, every `pg_stat_statements` row of the database (keyed by `queryid`, `toplevel`, `userid`), `pg_stat_user_tables` and `pg_stat_user_indexes` rows, `pg_stat_activity` counts by state |
| `wait-samples.jsonl` | one line every 5 s: `t` (seconds since the drive started) and `rows`, the database's backends counted by state, `wait_event_type` and `wait_event`, without the sampler |
| `pg-plans.txt` | `EXPLAIN (GENERIC_PLAN)` of the top 10 statements by total time; a statement that cannot be explained has its error in the file |
| `pg-plans-error.txt` | only when the explain pass could not write `pg-plans.txt` |
| `smoke/` | the smoke generator's own output |
| `report.json`, `report.md` | the merged report |

## Report fields

`report.md` is rendered from `report.json` (`tools/loadgen/src/report.rs`).

- **Header:** generators, players planned / started / set up, then `Server:
  pinned to CPU n (its core's CPUs: ...); generators on CPUs ...; OS ....
  Postgres and other host processes are not kept off CPU n.`, the HTTP and
  QUIC ports and the UDP buffer caps.
- **Generator exits:** generator, state (`exited`, `killed` or `not observed`),
  exit code.
- **Fronts:** per front, `connections`, `connect failures outside calls`,
  `reconnects after close`, `redials`, `session rebinds`, `push messages`,
  `players stopped by close` by close code.
- **Ops (client-side ms):** per (front, op), `count`, the outcome tally,
  p50 / p90 / p95 / p99 / max. Success is the op's declared success (HTTP:
  its success status; QUIC and WS: transport ok and payload `status ==
  "Ok"`). Everything else is a typed outcome (`http_<code>`,
  `domain_<Status>`, `transport`, `timeout`, `rate_limited`,
  `connect_failed`, `ws_closed_<code>`).
- **Session refresh:** per front, attempts, retries, outcomes, percentiles.
- **HTTP server-side duration:** request count, mean, and p50 / p95 / p99 as
  histogram bucket upper bounds ("<="), from the `/metrics` delta.
- **Throughput per 5 s window and front (client-side):** per window and
  front, calls, calls/s, failure % and mean latency. Each generator counts a
  call in the window it ended in; windows are aligned to wall-clock time
  (start shown as UTC `hh:mm:ss`), so the runner sums the same window of
  every generator. Only loop calls count: a player's setup calls (including
  `setup.createGuest`) and its session refreshes do not. A rate is calls over
  the full 5 s, so the first and last windows, cut by the ramp and the
  deadline, read low. No percentiles per window.
- **HTTP throughput per 5 s window:** requests and per-second rate from the
  sampled `http_requests_total` (server-side). Each window runs between two
  consecutive samples, shown as UTC `hh:mm:ss` read times, the same axis as
  the client-side table; its edges fall where the sampler read, not on the
  client-side 5 s boundaries. HTTP only.
- **Processes** (`process-stats.jsonl`): the server and the generators, with
  processes, samples, CPU mean % and CPU max % in percent of one CPU (above
  100 on several CPUs). A generators sample is the sum of every generator's
  reading at that tick. The numbers cover the steady window: from the end of
  the ramp, `ceil(players per generator / ramp per generator)` s after the
  drive started, to `--duration-secs`, counting only samples whose whole
  interval lies inside it. When no sample does (a short run), the table covers
  the whole drive and its title says so. The generators' ramp clock starts
  when each generator process starts, slightly before the drive clock that
  timestamps the samples, so the window starts slightly late, never early.
  Only drive children count, not the smoke run.
- **Postgres database delta and gauges:** `pg_stat_database` counters
  (after minus before) and gauges (before, after).
- **Tables by seq_tup_read delta, Indexes by scan delta:** per table, seq and
  index scans, tuples read and fetched, inserts / updates / deletes / HOT
  updates, dead tuples after the run; per index, scans, tuples read and
  fetched. Indexes with zero scans during the run are listed as information
  only.
- **Statements:** three listings of up to 20 rows over all statements
  (deltas of every `pg_stat_statements` row, paired by `queryid`, `toplevel`
  and `userid`): by total time, by total shared blocks (hit + read), and
  "mostly empty" (100+ calls, under 0.1 rows per call, utility statements
  left out, by calls). Columns: calls, total / mean / max ms, rows, rows per
  call, blocks hit / read, blocks per call and per row, read ms, query (cut
  at 160 chars). `max_ms` is the maximum since the reset, not a delta. The
  recorded `track_io_timing` is printed; `read ms` is I/O time only when it is
  `on`.
- **Generic plans:** a link to `pg-plans.txt`, or the explain pass's error.
  The plans come from `EXPLAIN (GENERIC_PLAN)` on a read-only session, never
  `ANALYZE`, so no captured statement runs. Statements whose `$n`
  parameter types cannot be inferred show their error instead of a plan.
- **Backend waits:** the totals of `wait-samples.jsonl` by state and wait
  event. A 5 s sample under-counts short waits.
