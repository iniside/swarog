# Local load test (`loadgen run`)

`tools/loadgen` drives the monolith on every player front at once: HTTP ops,
QUIC (`:9100`) and WebSocket `/push`. Each virtual player is pinned to one
front and loops over an op mix with think time (default 2000 ms, jittered),
so reads and writes run together. There are no retries; every call is timed
from send to the parsed response, failures included.

It is a dev tool, not a verify stage: no verifyctl or devctl wiring, no CI.
The run uses `compose.yaml` + `compose.dev.yaml` + `compose.loadgen.yaml` in
the separate compose project `swarog-loadgen`, so the `swarog-dev` stack and
its database are never touched.

## Limits of the numbers

- One host. Client generators, the server and Postgres share the machine and
  its network stack (on Docker Desktop, one WSL2 VM). Generator CPU competes
  with the server and Postgres.
- The server container is limited to 1 CPU by default (`--server-cpus`);
  generators and Postgres are not limited. A result is "what 1 CPU serves",
  not a capacity figure for a production host.
- Latency is client-side for all three fronts, and so is the per-front
  throughput per 5 s window. The server-side duration and the server-side
  per-window throughput come from `/metrics`, which covers HTTP only; QUIC
  and WS invokes have no server-side latency.
- A few generator container IPs stand in for many client IPs, so the per-IP
  limits are raised (below); the run does not exercise them.
- A failure at high player counts is a finding about the setup (possibly the
  host, e.g. the WSL2 `nf_conntrack_max`), not necessarily a server limit.

## Run one

Build once, then run from the repo root with no cargo, rustc, devctl or
verifyctl process alive (the runner refuses otherwise, and refuses while
another run holds `run/loadgen/.lock`):

```sh
cargo build --release -p loadgen
target/release/loadgen run --players 1000 --generators 2 --duration-secs 600
```

| Flag | Meaning |
| --- | --- |
| `--players <n>` | total virtual players; required unless `--smoke-only` |
| `--duration-secs <d>` | run length; required unless `--smoke-only` |
| `--generators <g>` | generator containers; default is derived from `n` and the front ratio (at most 25,000 players and 10,000 QUIC players per generator) |
| `--ramp-per-sec <r>` | player starts per second across all generators; default `2n / duration`, at least 1 |
| `--fronts <http,quic,ws>` | player ratio, default `40,30,30` |
| `--server-cpus <cpus>` | server container CPU limit, default `1` |
| `--api-key <key>` | client API key every generator sends (`X-Api-Key` on HTTP and the WS upgrade, the QUIC call's key), default `dev-key-client`; recorded in `config.json` |
| `--smoke-only` | bring the stack up, run the smoke generator, take snapshots, write the report; no load |
| `--fresh` | `docker compose down -v` (the `swarog-loadgen` project only) first |
| `--down` | `docker compose down` after the report |

The runner rejects a run whose QUIC players per generator exceed 20,000 (each
holds its own UDP socket) or whose players cannot all start within the
duration at the ramp rate.

Run steps, in order:

1. Check the repo-root files, refuse live toolchain processes, take the lock.
2. Create `run/loadgen-ca/edge-ca.{crt,key}` if missing. The server mounts
   both read-only; generators mount the certificate only.
3. `docker compose build server loadgen`, `up -d postgres server`, wait for
   `/readyz` (host port `LOADGEN_HTTP_PORT`, default 18080).
4. `CREATE EXTENSION IF NOT EXISTS pg_stat_statements`; the run stops here if
   the Postgres image lacks it.
5. Write `config.json`, run the smoke generator (two players per front, one
   session refresh, every op once); a failure stops the run and keeps its
   files in `run/loadgen/<ts>-smoke-failed/`.
6. `pg_stat_statements_reset()`, then the before-snapshots. The order is
   smoke, reset, before-snapshot, so smoke traffic and its cold-cache calls
   stay out of every delta and out of `max_ms`. With `--smoke-only` the
   smoke is the measured traffic, so the reset and the before-snapshots come
   before it.
7. Start the generators (`--scale loadgen=G`), sample `docker stats` and
   `http_requests_total` every 5 s, poll until every replica exits. A
   non-zero generator exit is recorded in the report; the run still finishes.
   Generators still running 600 s past `--duration-secs` are stopped; if
   no `docker compose ps` poll succeeds in 6 tries after the stop, their
   state is recorded as `not observed` with no exit code.
8. After-snapshots, move `run/loadgen/current` to `run/loadgen/<UTC
   yyyymmdd-hhmmss>/`, write `report.json` and `report.md`, print the path.

The stack stays up afterwards unless `--down`; Postgres data is kept between
runs unless `--fresh`.

## Load profile (`compose.loadgen.yaml`)

Defaults of a real deployment stay; the profile raises only what a few
generator IPs and 100k players would otherwise hit.

| Setting | Value | Why |
| --- | --- | --- |
| postgres `max_connections` | 300 | compose default is 100; the server pool is 100 |
| postgres `shared_preload_libraries`, `pg_stat_statements.track` | `pg_stat_statements`, `all` | statement times for the report |
| `DATABASE_POOL_MAX_CONNECTIONS` | 100 | default 10 (20 in compose) would queue before the CPU does |
| `PLAYER_MAX_CONNS_PER_IP`, `PUSH_MAX_CONNECTIONS_PER_IP` | 100000 | defaults are 32 / 64; all players of a generator share one IP |
| `PLAYER_RATE_LIMIT_RPS/BURST`, `PLAYER_CONN_RATE_LIMIT_RPS/BURST`, `PUSH_INVOKE_IP_RPS/BURST`, `PUSH_INBOUND_RPS/BURST` | 1000000 | per-IP and per-connection limiters would throttle the generators. Large, not 0: `PUSH_*=0` is rejected, and `PLAYER_*=0` removes the limiter, so a huge rate keeps the bucket on the hot path |
| `EDGE_CA_CERT`, `EDGE_CA_KEY` | `/ca/edge-ca.{crt,key}` | the dev-CA leaf the QUIC front serves is then one the generators trust |
| server `ulimits.nofile` | 262144 | one socket per connection |
| server `cpus`, `mem_limit` | `LOADGEN_SERVER_CPUS` (1), `LOADGEN_SERVER_MEM` (8g) | generators cannot starve the server |

The global connection caps are not set in the profile: `PLAYER_MAX_CONNS` and
the push `max_connections` default to 100,000 in the code
(`DEFAULT_PLAYER_MAX_CONNS` in `core/edge/src/player.rs`).

The `loadgen` service is opt-in (`profiles: [loadgen]`, image
`swarog-loadgen:local`, Dockerfile target `loadgen`), read-only with
`cap_drop: [ALL]`, `nofile` 262144 and the full local port range. Its
variables `LOADGEN_PLAYERS`, `LOADGEN_RAMP_PER_SEC` and `LOADGEN_DURATION_SECS`
are per generator and set by the runner, as are `LOADGEN_FRONTS` and
`LOADGEN_API_KEY` (passed as `--fronts` and `--api-key`).

`/metrics` is read from the server's HTTP port; the accounts dev seeds
(`compose.dev.yaml`) let players be created as guests.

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
| `config.json` | run args, host HTTP port, the server environment (redacted), server CPU and memory limit, postgres command |
| `gen-<container id>.json` | one per generator: per (front, op) counts, outcomes and latency percentiles, per-front connection counters, refresh cells, per-front 5 s windows |
| `generators.json` | final state and exit code of each generator |
| `metrics-before.txt`, `metrics-after.txt` | raw `/metrics` |
| `metrics-samples.jsonl` | `http_requests_total` sum every 5 s, stamped with the Unix ms it was read at |
| `pg-before.json`, `pg-after.json` | `pg_stat_database` row, top 50 `pg_stat_statements` by total time, `pg_stat_activity` counts by state |
| `docker-stats.jsonl` | `docker stats` of every container of the project every 5 s |
| `smoke/` | the smoke generator's own output |
| `report.json`, `report.md` | the merged report |

## Report fields

`report.md` is rendered from `report.json` (`tools/loadgen/src/report.rs`).

- **Header:** generators, players planned / started / set up, server CPU limit.
- **Generator exits:** container, state, exit code.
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
- **Containers:** server, postgres and generators; samples, CPU peak and mean
  (docker's % of one core, so above 100 on several cores), memory peak and mean.
- **Postgres database delta and gauges:** `pg_stat_database` counters
  (after minus before) and gauges (before, after).
- **Top statements:** the 20 statements with the largest total-time delta:
  calls, total / mean / max ms, rows, shared blocks hit / read, query (cut at
  160 chars). `max_ms` is the maximum since the reset, not a delta.
