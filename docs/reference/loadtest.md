# Local load test (`loadgen run`)

`tools/loadgen` drives the monolith on every player front at once: HTTP ops,
QUIC (`:19100` in the load profile) and WebSocket `/push`. Each virtual player is pinned to one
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
- Postgres and the server run on the host network (`network_mode: host`;
  owner ruling 2026-12-04), not the compose bridge, so the numbers are for the
  deployment shape the owner chose and carry no netfilter/conntrack cost on the
  server. The generators run on a bridge network `generators` (subnet
  `172.29.93.0/24`, gateway `172.29.93.1`) because on Docker Desktop host mode
  forwards every listening socket to Windows, so each simulated player's UDP
  socket became a Windows port bind. They dial the server at the gateway (the
  host namespace where it listens), not `host.docker.internal`, and set their own
  `net.ipv4.ip_local_port_range` through the service `sysctls`. Because the
  generator sockets are outside the host namespace, the host `/proc/net/snmp`
  UDP counters cover the server's socket, not the simulated players'. The mode
  and dial addresses are in `config.json` and the report's Network line. Host
  mode shares the Docker host's ports, so the profile uses ports the dev stack
  and a local Postgres do not: Postgres 15432, server HTTP 18080
  (`LOADGEN_HTTP_PORT`), player QUIC 19100. Every run first raises
  `net.core.rmem_max` and `net.core.wmem_max` to 33554432 on the Docker host
  (host mode forbids per-service `sysctls`; the setting does not survive a
  Docker VM restart). On Linux it runs in a one-shot privileged `alpine:3.22`
  container on the host network, so on native Linux the host's
  `rmem_max`/`wmem_max` stay changed until the next reboot. On Docker Desktop on
  Windows that container cannot write `/proc/sys`
  (Permission denied), so it runs `sysctl` as root in the WSL2 `docker-desktop`
  distro (`wsl.exe -d docker-desktop -u root`), whose network namespace host-mode
  containers share. Both values are read back from an unprivileged `alpine:3.22` host-network container on both OSes (the namespace the stack shares), a mismatch fails the run, and
  they are recorded in `config.json` and the report's Network line, with the
  generators' `ip_local_port_range` (the compose `sysctls` value).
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
| `--profile-cpu [<secs>]` | record the server's CPU with `perf` for `<secs>` (default 60) during the drive; see "CPU profile" below; rejected with `--smoke-only` |
| `--party-hold-secs <h>` | with `h` above 0 every player holds a party for `h` seconds instead of the mix's create-heartbeat-leave cycle; see "Party hold" below; default 0; recorded in `config.json`; rejected with `--smoke-only` |
| `--smoke-only` | bring the stack up, run the smoke generator, take snapshots, write the report; no load |
| `--fresh` | `docker compose down -v` (the `swarog-loadgen` project only) first |
| `--down` | `docker compose down` after the report |
| `--remote <alias>` | run the stack (server, Postgres, perf) on the ssh host `<alias>`, the generators here; see "Remote stack" below |
| `--remote-dir <dir>` | the tool's checkout on that host, an absolute path; default `/opt/swarog-loadgen`; needs `--remote` |

The runner rejects a run whose QUIC players per generator exceed 20,000 (each
holds its own UDP socket) or whose players cannot all start within the
duration at the ramp rate. With `--profile-cpu` it also rejects a window that
does not fit (below).

Run steps, in order:

1. Check the repo-root files, refuse live toolchain processes, take the lock.
2. Create `run/loadgen-ca/edge-ca.{crt,key}` if missing. The server mounts
   both read-only; generators mount the certificate only.
3. `docker compose build server loadgen`, raise the UDP buffer caps (see
   "Limits of the numbers"), `up -d postgres server`, wait for `/readyz`
   (`127.0.0.1:${LOADGEN_HTTP_PORT}`, default 18080).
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

## CPU profile (`--profile-cpu [<secs>]`)

Shows where the server's CPU goes. The flag changes three things:

- **Build.** `run` builds the server with the `profiling` cargo profile
  (`Cargo.toml`: inherits `release`, `debug = "line-tables-only"`,
  `strip = "none"`) through the Dockerfile arg `SERVER_PROFILE`, and builds the
  `perf` sidecar image. Without the flag the arg is `release` and the server
  image is the unchanged release build.
- **Window.** The window starts `profile_delay` seconds after the generators'
  earliest container `StartedAt`, read with `docker inspect` in the Docker
  daemon's clock (the sidecar's `date +%s` reads the same clock), and lasts
  `<secs>`. `profile_delay` is one generator's ramp (`players per generator /
  ramp per generator`, rounded up) plus `PROFILE_AFTER_RAMP_SECS` (10), so the
  ramp is not in the profile.
- **Fit rule.** `run` rejects the flag unless `profile_delay + <secs> + 2 <=
  --duration-secs`; the 2 s is a rounding margin for the clocks' whole
  seconds.

The sidecar is the compose service `perf` (`compose.loadgen.yaml`, compose
profile `perf`, image `swarog-loadgen-perf:local`, Dockerfile target `perf`).
It is `privileged` and has `pid: "service:server"`, so it records the server
(pid 1 of the shared namespace) with `perf record -F 99 --call-graph dwarf`.
`run` starts it with `--no-deps` so the server is not recreated mid-run.
`perf script`, `inferno-collapse-perf` and `inferno-flamegraph` (inferno
0.12.8, pinned in the Dockerfile) run inside the sidecar, because the binary's
symbols are read through the server container's filesystem, which exists only
while that container does. After the Postgres after-snapshot and the plans,
`run` waits up to 600 s for the sidecar, then removes it.

Limits:

- Dwarf unwinding copies each sampled stack on the server's CPU, so the
  latency and throughput of a profiled run are not comparable with an
  unprofiled run. Use it for the flamegraph and the self-time table only.
- Recording needs `perf_event` access from the container. A host that
  forbids it (for example a high `perf_event_paranoid`) makes perf fail; `run`
  does not work around that and reports perf's own error.
- A perf failure (no start time, attach or record failure, a sidecar that
  exits non-zero or outlives the grace) does not fail the run: it writes
  `perf-error.txt` and the report says there is no profile.
- The profiling and release builds share the image tag
  `swarog-loadgen-server:local`. After a profiled run the tag holds the
  profiling build until the next run without the flag rebuilds it (`run`
  builds the server on every run).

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
| postgres `track_io_timing` | `on` | block read time (`read ms`) in the statement tables is real I/O time; adds timer overhead to every statement |
| postgres `listen_addresses` | `127.0.0.1` | on the host network Postgres would otherwise listen on every interface; the server and psql dial loopback |

The global connection caps are not set in the profile: `PLAYER_MAX_CONNS` and
the push `max_connections` default to 100,000 in the code
(`DEFAULT_PLAYER_MAX_CONNS` in `core/edge/src/player.rs`).

The `loadgen` service is opt-in (`profiles: [loadgen]`, image
`swarog-loadgen:local`, Dockerfile target `loadgen`), read-only with
`cap_drop: [ALL]`, `nofile` 262144 and the `generators` bridge network. Its
variables `LOADGEN_PLAYERS`, `LOADGEN_RAMP_PER_SEC`, `LOADGEN_DURATION_SECS` and
`LOADGEN_PARTY_HOLD_SECS` are per generator and set by the runner, as are `LOADGEN_FRONTS` and
`LOADGEN_API_KEY` (passed as `--fronts` and `--api-key`). The generators dial
`http://${LOADGEN_SERVER_HOST}:${LOADGEN_HTTP_PORT}` and `${LOADGEN_SERVER_HOST}:19100`;
`LOADGEN_SERVER_HOST` defaults to the bridge gateway `172.29.93.1` and only the runner sets
it (a value inherited from the shell is dropped, though compose can still fill it from a project
`.env` or `COMPOSE_ENV_FILES`); `config.json` `generators.http_base` and `quic_addr` record the
addresses compose resolved, which are the ones the generators dial.

`/metrics` is read from the server's HTTP port; the accounts dev seeds
(`compose.dev.yaml`) let players be created as guests.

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
assumes the party module's default 60 s lease (`PARTY_LEASE_SECS` is not set
in the loadgen compose). The tick runs at most 1.5 x the think time apart, so
`drive` refuses `--party-hold-secs` with `--think-ms` above 20000. At the
drive's end nobody leaves on purpose: the memberships left behind expire with
their lease.

## Remote stack (`--remote <alias>`)

Puts the server and Postgres on their own machine, so the generators' CPU does
not compete with the server's.

```sh
target/release/loadgen run --remote bench --players 20000 --duration-secs 600
```

`<alias>` is a host in your ssh config; the runner calls `ssh` non-interactively
(`BatchMode=yes`, a connect timeout and keep-alives, one session per call), so
key login must work without a prompt. The host needs git, Docker with Compose,
`nft`, `ss` and `nsenter`, and root or passwordless `sudo` for the ssh user (the
firewall table and the listener check).

**What runs where.** The host builds and runs the stack half in its checkout:
`server`, `postgres` and, with `--profile-cpu`, the `perf` sidecar. The
generators always run on this machine and dial the host at the address the
ssh alias resolves to (`ssh -G`); `config.json` records it under
`generators.http_base`/`quic_addr`. Measurements that must sit beside the
server are taken on the host: `docker stats` of server, Postgres and perf
(the generators' are taken here, both on the same `t`), the pg snapshots,
wait samples and plans, and perf. Only `/metrics` crosses the network. Every
variable the three compose files read is forwarded from this shell to the
host's compose, with the run's own values on top, so both hosts build and
configure the same server; a project `.env` is not forwarded. Never
forwarded: `SWAROG_DB_PASSWORD`, `ACCOUNTS_SIGNING_KEK` and
`MAIL_SMTP_PASSWORD` (secrets would sit in the ssh argv, and the loadgen stack
fixes or does not need them) and `SWAROG_TLS_DIR` (a path on this machine).
Both hosts get the raised UDP buffer caps.

**The checkout.** The runner refuses a tree with uncommitted changes to
tracked files: the host runs the committed `HEAD`. It syncs that commit into
`--remote-dir` (a git bundle over ssh, detached checkout) and copies
`run/loadgen-ca/` there. The directory must be empty or a checkout the tool
made; the operator's own checkout (`/opt/swarog`) is refused.

**The remote lock.** A run holds `<dir>/.git/loadgen-run.lock` (a directory)
on the host for its whole length, so two runs never share a host. A run that
died without releasing it leaves it behind; when no run is live, remove it
with `ssh <alias> rmdir -- '<dir>/.git/loadgen-run.lock'` (the error names
the exact command).

**No exposure.** Before the stack comes up, the runner replaces the `nft`
table `inet swarog_loadgen` on the host: an input chain with `policy accept`
whose only rules accept the run's HTTP port (TCP) and QUIC port (UDP) from the
address of this machine's ssh session and drop them from everyone else.
Postgres listens on `127.0.0.1` only. After `/readyz` the runner lists the
server's and Postgres' listening sockets on the host; any non-loopback
listener outside the HTTP and QUIC ports stops the run and takes the stack
down. A stack that fails to start or to answer `/readyz` is taken down too.

**CPU profile.** With `--profile-cpu` the window is set on the host's clock:
the runner reads the host's `date` over ssh just before the generators start
(early by at most the start's length, which the after-ramp margin absorbs).
The sidecar's output directory on the host is emptied before it starts, and
`perf.log`, `perf-folded.txt` and `perf-cpu.svg` are copied into the local
run directory once the sidecar has ended, or as soon as it fails, before the
runner reads the log.

**`config.json`** has a `stack` object: `remote` (false for a local run),
and with `--remote` the ssh `alias`, the resolved `host`, the checkout
`dir`, the `commit` built and `clock_offset_ms` (the host's clock minus this
machine's at the middle of an ssh round trip; informational, nothing uses it).

**What stays on the host.** The checkout in `--remote-dir`, the
`inet swarog_loadgen` nft table, the raised UDP caps and, after any run that got
past `/readyz` and the listener check, the stack itself (Compose project `swarog-loadgen`) until `--down`.
`--fresh` and `--down` act on that project on the host only. Nothing else on
the host is touched.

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
| `config.json` | run args, `network_mode`, the generators' network (`generators`: mode, subnet, dial addresses), the three ports, the UDP buffer caps, the server environment (redacted), server CPU and memory limit, postgres command |
| `gen-<HOSTNAME>-<pid>-<nonce>.json` | one per generator: per (front, op) counts, outcomes and latency percentiles, per-front connection counters, refresh cells, per-front 5 s windows |
| `generators.json` | final state and exit code of each generator |
| `metrics-before.txt`, `metrics-after.txt` | raw `/metrics` |
| `metrics-samples.jsonl` | `http_requests_total` sum every 5 s, stamped with the Unix ms it was read at |
| `pg-before.json`, `pg-after.json` | `track_io_timing`, `pg_stat_database` row, every `pg_stat_statements` row of the database (keyed by `queryid`, `toplevel`, `userid`), `pg_stat_user_tables` and `pg_stat_user_indexes` rows, `pg_stat_activity` counts by state |
| `wait-samples.jsonl` | one line every 5 s: `t` (seconds since the drive started) and `rows`, the database's backends counted by state, `wait_event_type` and `wait_event`, without the sampler |
| `pg-plans.txt` | `EXPLAIN (GENERIC_PLAN)` of the top 10 statements by total time; a statement that cannot be explained has its error in the file |
| `pg-plans-error.txt` | only when the explain pass could not write `pg-plans.txt` |
| `perf-cpu.svg`, `perf-folded.txt`, `perf.log` | `--profile-cpu` only: inferno flamegraph, collapsed stacks, the sidecar's stderr |
| `perf-error.txt` | only when the profile failed: the reason |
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
- **Server CPU profile** (`--profile-cpu` only): the window, a link to the
  flamegraph and collapsed stacks, the total sample count (a near-empty
  profile is visible), and "Top self time", the 25 frames with the most
  self samples. Or the reason there is no profile.
