# Native one-core run for `loadgen run`

Status: approved (owner 2026-12-04: "1. usun ... mozesz zaimplementowac plan")

## Context

Owner, 2026-12-04: "A jak wlaczymy monolit lokalnie bez dockera i zmierzymy tak, w tedy klienty tez moga byc
lokalnie. Monolit tylko trzeba by ograniczyc do jednego rdzenia." After the manual try: "bedziemy testowac natywnie
lokalnie, bo to chyba daje najbardziej realny obraz", "3. zrob". Then "1. usun": the docker and remote paths of
`loadgen run` are removed; native is the only mode. "4. zdejmij": the Hetzner loadgen stack and its nft table were
taken down by hand on 2026-12-04 (`/opt/swarog-loadgen` checkout and its volumes kept).

The manual try (run/loadgen-native, 2026-12-04) started `target/release/server.exe` pinned to one logical CPU with
`TOKIO_WORKER_THREADS=1`, loopback binds, local Postgres 19 and `loadgen drive` processes pinned to the other CPUs.
8000 players, fronts 40,30,30: about 5000 ops/s at about 91% of the pinned CPU, 0 failures, 8000/8000 connected.
Docker Desktop's NAT had lost QUIC connects; natively there were none lost.

Requested outcome: `loadgen run` does that run end to end and writes the run directory and report. Excluded: the
split topology (a load run only boots the monolith), remote hosts, perf profiling, any server change.

Overlap: `loadgen run` today (`tools/loadgen/src/run.rs:1468-1608` `execute`) drives everything through
`Compose` (`run.rs:354-430`) on a `Host` (`host.rs`, local or ssh), with `remote.rs`/`exposure.rs` for the ssh
stack, docker stats sampling (`run.rs:643-681,776`), net sysctls (`run.rs:1250-1285`) and the perf sidecar.
Generators already write unique `gen-*.json` into any `--out-dir` (`drive.rs:198-201,275`) and the report reads only
run-directory files (`report.rs:689-738` `load`). `devctl` boots the monolith natively
(`tools/devctl/src/supervisor.rs:551-655`) through `processctl::OwnedChild`, but it serves a dev fleet on the shared
`gamebackend` database and has no pinning or CPU sampling; `processctl` pulls `sqlx` and dev-fleet supervision into
loadgen, so loadgen uses the same OS mechanisms (Job Object, inherited affinity) directly. No affinity code exists in
tools/, weles/, cmd/. Kept as they are: `Http`, `ensure_ca`, `RunLock`, `refuse_live_toolchain`, `prepare_current`,
`finish`, `report::load`, `loadgen drive`.

## Decisions

1. **Native only.** `loadgen run` always runs natively. Removed: `--remote`, `--remote-dir`, `--profile-cpu`,
   `--fresh`, `--down`, `--server-cpus`; `remote.rs`, `exposure.rs`, `host.rs` (+ their tests), `Compose`, the
   docker stats/inspect/compose-ps sampling, the sysctl raise, the host clock and perf code in `run.rs`;
   `compose.loadgen.yaml`; the Dockerfile's `SERVER_PROFILE` arg and its `loadgen-builder`, `loadgen`,
   `inferno-builder` and `perf` stages; `[profile.profiling]` in `Cargo.toml`. The main image builds exactly as
   with `SERVER_PROFILE=release` today. An old flag is a parse error (the generic unknown-flag error).
2. **Binaries are prebuilt; run never calls cargo** (it must not trip its own `refuse_live_toolchain`,
   `run.rs:533-550`). Server: `target/release/server[.exe]`, overridable by `--server-bin <path>`. Generators and
   the smoke run use `std::env::current_exe()`. Missing server binary: an error naming
   `cargo build --release -p server`. `config.json` records both paths, their mtimes and `git rev-parse HEAD`.
3. **Pinning.** `--server-cpu <n>` (default: the highest logical CPU) pins the server; `--generator-cpus <list>`
   (default: every logical CPU except the server's core, i.e. the server CPU and its SMT siblings) pins every generator.
   The sibling set comes from the OS: Linux `/sys/devices/system/cpu/cpu<n>/topology/thread_siblings_list`, Windows
   `GetLogicalProcessorInformationEx(RelationProcessorCore)`. The child runs no instruction outside the mask: Linux `sched_setaffinity(0, ..)` in `CommandExt::pre_exec`
   (`libc`); Windows (owner amendment 2026-12-04, after the step 1 review): the child is created suspended
   (`CREATE_SUSPENDED`), loadgen sets the child's mask (`SetProcessAffinityMask`, `windows-sys` 0.59), assigns it to
   the kill group's Job Object, then resumes its main thread, as `processctl` does
   (`tools/processctl/src/platform/windows.rs:173-226`); loadgen's own mask is never changed. Pinning does not size
   runtimes on Windows (std's `available_parallelism` reads `GetSystemInfo` and ignores the mask), so every child
   gets its worker count explicitly: the server `TOKIO_WORKER_THREADS=1`, each generator
   `TOKIO_WORKER_THREADS=<generator CPU count>`. After spawn the mask is read back (Windows
   `GetProcessAffinityMask`, Linux `sched_getaffinity` of every `/proc/<pid>/task/*`); a mismatch aborts the run. Up
   to 64 logical CPUs on Windows (one processor group); a CPU index past 63 there is an error. Both deps are pure FFI.
   Open files (owner amendment 2026-12-04, after the step 2 review): on Linux the same `pre_exec` raises the child's
   `RLIMIT_NOFILE` soft limit to its hard limit (the old `compose.loadgen.yaml` set `nofile 262144` for server and
   generators; a generator holds a UDP socket per player). A failed `setrlimit` fails the spawn. Windows has no such limit.
4. **Server env** is a typed list in `tools/loadgen/src/native.rs`: the `server` service env of `compose.yaml` and
   `compose.dev.yaml`, plus the load profile that `compose.loadgen.yaml` set at b4d11048
   (`DATABASE_POOL_MAX_CONNECTIONS=100`, `PLAYER_MAX_CONNS_PER_IP`/`PUSH_MAX_CONNECTIONS_PER_IP=100000`, every
   `*_RATE_LIMIT_*`/`PUSH_INVOKE_IP_*`/`PUSH_INBOUND_*` at 1000000), with native values: `DATABASE_URL`
   (decision 5), `PORT=127.0.0.1:<http_port>` and `ACCOUNTS_OIDC_ISSUER=http://localhost:<http_port>/accounts/oidc`
   (`LOADGEN_HTTP_PORT`, default 18080), `PLAYER_EDGE_ADDR=127.0.0.1:19100`, `TLS_MODE=off`,
   `EDGE_CA_CERT`/`EDGE_CA_KEY` = the absolute `run/loadgen-ca` paths (`TOKIO_WORKER_THREADS` is set by
   `Fleet::spawn` from the pinned set, decision 3). `ACME_CACHE_DIR` is
   skipped (read only under `TLS_MODE=acme`, `core/app/src/lib.rs:182-222`). A test parses `compose.yaml` and
   `compose.dev.yaml` and fails when a server key is neither in the native list nor in a named `NATIVE_ENV_SKIPPED`
   list with a reason, and pins the values above. The child gets only this env plus `PATH`/`SYSTEMROOT`/`TEMP` (no
   inherited `DATABASE_URL` etc.). `config.json` `server_environment` is this list through `redact()`
   (`run.rs:341`).
5. **Database: a dedicated `loadgen_native` database, dropped and created every run** (never the dev `gamebackend`
   database): `DROP DATABASE IF EXISTS loadgen_native WITH (FORCE)`, then `CREATE DATABASE loadgen_native` (from
   `template1`). DSN base from `LOADGEN_NATIVE_PG` (default `postgres://gamebackend:gamebackend@localhost:5432`; the
   role needs `CREATEDB`, which `gamebackend` has; it is not a superuser). Postgres calls go through the host
   `psql`: `--psql <path>`, else `psql` on PATH, else on Windows the newest
   `C:/Program Files/PostgreSQL/<ver>/bin/psql.exe`; none found is an error naming `--psql`. The password is stripped
   from the DSN and passed as `PGPASSWORD` in the child env, never argv. A `Psql` value (program + connection +
   database) replaces the compose exec at the existing call sites (`run.rs:604,612,624,1528,1556`; `psql_args` at
   `:439`); same text output.
6. **Postgres preflight, fail closed before anything starts** (loadgen never alters server config; each error prints
   the exact SQL to run and "restart Postgres" where needed):
   - sessions: `max_connections - superuser_reserved_connections - reserved_connections - (sessions in
     pg_stat_activity other than this one) >= 100 + 20` (pool + headroom; the `usable()` pattern of
     `tools/processctl/src/fleet.rs:561-592`, plus live sessions, so a running dev fleet is counted);
   - `pg_stat_statements` in `shared_preload_libraries` and `pg_stat_statements.track = all`;
   - after CREATE, in `loadgen_native`: the extension exists and `pg_stat_statements_reset()` is executable by the
     role. One-time owner setup, printed by the error: as a superuser in `template1`,
     `CREATE EXTENSION pg_stat_statements`, `GRANT EXECUTE ON FUNCTION pg_stat_statements_reset TO gamebackend`, and
     `GRANT pg_read_all_stats TO gamebackend`. So the run drops the `CREATE EXTENSION` at `run.rs:1528`.
   - `track_io_timing` and `server_version` are recorded in `config.json`, not required.
7. **CPU sampling.** Every 5 s, per pid: kernel+user CPU time (Windows `GetProcessTimes`, Linux `/proc/<pid>/stat`
   fields 14-15) for the server and each generator, written to `process-stats.jsonl` as
   `{t_ms, role, pid, cpu_pct}` (percent of one CPU; role `server` or `generator`). Postgres CPU is not sampled
   (Postgres is unlimited and not the target); the report says so. `/metrics` and the wait samples keep running.
8. **Drive loop.** `drive_generators` (`run.rs:796-865`) runs over native children: `--generators N` `loadgen drive`
   children with today's player split and flags (the old `compose.loadgen.yaml:80-111` entrypoint: `--http-base
   http://127.0.0.1:<http_port>`, `--quic-addr 127.0.0.1:19100`, `--ca`, `--fronts`, `--api-key`, the
   `LOADGEN_PLAYERS/RAMP_PER_SEC/DURATION_SECS/PARTY_HOLD_SECS` values as flags), `--out-dir` = `run/loadgen/current`,
   stderr to `gen-<i>.stderr.txt`. The cadence, `DRAIN_GRACE` and stop rule stay; exit codes become `GenExit`; a
   child still running after `DRAIN_GRACE` is killed and recorded as killed. The smoke step runs the same `drive`
   argv plus `--smoke --out-dir <dir>` with `LOADGEN_PARTY_HOLD_SECS=0`, as `smoke_command` (`run.rs:1383-1385`)
   does.
9. **Teardown on every path.** Every child (server, generators, smoke) is put in one Windows Job Object with
   `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, held by loadgen, so the OS kills them when loadgen exits for any reason; on
   Linux `prctl(PR_SET_PDEATHSIG, SIGKILL)` in `pre_exec`. A Drop guard also kills them on normal and error returns.
   The database is kept (the next run drops it). The `RunLock` stays.
10. **Wrong-server guard.** Before spawning, `run` refuses when 127.0.0.1:<http_port> (TCP) or :19100 (UDP) is
    already bound, naming the port. After `/readyz` passes, the server child must still be running; else the run
    aborts.
11. **Network.** No sysctl changes. `config.json` records `udp_buffers` as read (Linux
    `net.core.rmem_max`/`wmem_max`; Windows `"n/a"`) and `stack` as
    `{"os", "server_cpu", "server_siblings", "generator_cpus"}`.
12. **Report.** `report.rs` reads `process-stats.jsonl` and shows a "Processes" table (server and generator CPU:
    mean/max over the steady window it already uses) in place of the docker table; the header's server CPU line reads
    "pinned to CPU <n>" from `config.json`, plus a line that Postgres and other host processes are not kept off that
    CPU. The perf/flamegraph sections and the docker-stats parsing are removed.

## Invariants

- No cargo/rustc is spawned by `run`; a run with a live toolchain is refused as today.
- The server never starts unless the Postgres preflight passed and `loadgen_native` was freshly created.
- The server's affinity read back equals exactly one CPU; each generator's equals `--generator-cpus`; the two sets are
  disjoint, and the server core's SMT siblings are in neither unless the user named them.
- The dev `gamebackend` database is never dropped or written by a run (the admin DSN is used only for DROP/CREATE
  DATABASE `loadgen_native`; the server DSN names `loadgen_native`).
- Secrets (KEK, passwords) never reach argv or an unredacted `config.json`.
- Every spawned child is gone when `run` returns or loadgen dies, on every path (Job Object / PDEATHSIG).
- A run never measures a server it did not start (port guard, child alive after ready).
- Nothing in the repo still names `compose.loadgen.yaml`, `--remote`, `--profile-cpu` or `SERVER_PROFILE` outside
  dated plans/reviews (`docs/plans`, `docs/reviews` are archives).
- The main server image (`Dockerfile` final stage, `compose.yaml`) builds the same binaries as before.

## Steps

### Step 1 [core-implementer, opus] Process primitives: pinning, siblings, CPU time, kill-on-exit

(a) New `tools/loadgen/src/native.rs` + `native_tests.rs` (`lib.rs` module line), `tools/loadgen/Cargo.toml`
(`windows-sys` workspace dep with `Win32_System_Threading`, `Win32_System_JobObjects`,
`Win32_System_SystemInformation` on windows; `libc` on unix). `CpuSet` parse/format (`"8-45,47"`),
`logical_cpus()`, `core_siblings(cpu)`, `spawn_pinned(Command, &CpuSet, &KillGroup) -> Child` (decisions 3 and 9),
`affinity_of(pid)`, `cpu_time(pid) -> Duration`, `KillGroup` (Job Object / PDEATHSIG). Purely additive; the docker
path is untouched in this step. (b) First: everything else builds on them. (c) Errors are `io::Error` naming the OS
call. Tests: CpuSet round trip and rejects; a spawned helper child (a `current_exe` test helper spinning on several
threads) has the pinned mask on every thread, and on Linux `available_parallelism` inside it equals the set size
(Windows children get `TOKIO_WORKER_THREADS` explicitly in step 3, decision 3); `cpu_time`
grows while it spins; a CPU is in its own sibling set; a Windows index > 63 errors; dropping the `KillGroup` kills the
child. Verify: `cargo test -p loadgen native` after the gate.

### Step 2 [core-implementer, opus] Native env, host psql and the Postgres preflight

(a) `native.rs` (env list, `NATIVE_ENV_SKIPPED`, psql discovery, DSN split, preflight, DROP/CREATE, `Psql`). Additive:
not wired into `execute` yet. (b) Before step 3. (c) Decisions 4-6. Tests: the compose-drift test with pinned values;
no env value names the `gamebackend` database; preflight parsing rejects/accepts each condition of decision 6 (the
sessions arithmetic included); host psql argv has no password and has `-d loadgen_native`. Verify:
`cargo test -p loadgen` after the gate.

### Step 3 [core-implementer, opus] Native `run`; remove the docker and remote paths

(a) `run.rs`, `run_tests.rs`, `main.rs`/`lib.rs`, `native.rs` (the child fleet and the CPU sampler); delete
`remote.rs`, `exposure.rs`, `host.rs` and their tests, `compose.loadgen.yaml`; the Dockerfile stages/arg and the
Cargo profile of decision 1. (b) Needs 1 and 2. (c) Decisions 1-3, 5, 7-11. Children are spawned from the thread that runs `execute` (Linux PDEATHSIG fires when
the spawning thread exits; never from `spawn_blocking` or a short-lived thread). Linux `pre_exec` also raises
`RLIMIT_NOFILE` to the hard limit (decision 3); test: a pinned Linux child sees soft == hard. `execute`: lock, toolchain refusal,
`ensure_ca`, preflight, DROP/CREATE, port guard, spawn the pinned server in the kill group, `/readyz`, child alive,
smoke, `pg_stat_statements_reset`, drive + sampler, the existing snapshot/`finish`. If the report no longer builds
against the new files, step 3 makes the minimal compile change and step 4 does the rest. Tests: parse (new flags,
removed flags rejected, defaults), generator argv and env, `config.json` (stack, binaries, mtimes, HEAD, worker
threads, PG settings, redacted env), the port guard refuses a bound port, the fleet against helper children (exit codes
become `GenExit`, a child past an injectable drain grace is killed and recorded killed, sampler rows carry the right
roles and pids). Verify: `cargo test -p loadgen` and `cargo clippy -p loadgen --all-targets` after the gate; `docker
build` is not run (the final stage text is unchanged apart from the removed arg default).

### Step 4 [core-implementer, opus] Report

(a) `report.rs`, `report_tests.rs`. (b) Needs 3's files. (c) Decision 12. Tests: a native run-directory fixture
renders the Processes table and the pinned header; no docker/perf section remains. Verify: `cargo test -p loadgen`.

### Step 5 [docs-writer, sonnet] Docs and status

`docs/reference/loadtest.md` rewritten for the native run (prereqs: release build, psql, PG settings of decision 6;
flags; the one-time `template1` setup; transport, worker cap, unpinned Postgres in **Limits of the numbers**; **Output
files** and **Report fields**); the remote stack, CPU profile and load-profile sections go. `README.md` (the
`compose.loadgen.yaml` paragraph), the "no database access" line of the loadgen `lib.rs`/`Cargo.toml` comments,
`docs/todo/verifyctl.md` (the `compose_files_are_the_pinned_pair` item moves to done once the file is gone and the
test is seen green), `docs/todo/performance.md` mentions checked.

### Step 6 [main session] Live acceptance

After the owner applies the Postgres setup of decision 6: `cargo build --release -p server -p loadgen`, then
`loadgen run --players 8000 --fronts 40,30,30` with today's ramp and duration. Pass: the run completes, the report
shows server CPU from `process-stats.jsonl` near the manual run (~5000 ops/s at ~90%), the affinity is recorded, no
child is left running, `gamebackend` untouched. A failure is reported, not fixed in a loop.

## Not doing

- Split topology, remote hosts, perf/ETW profiling, Postgres CPU sampling or pinning, changing Postgres config from
  loadgen, building binaries from `run`, Windows processor groups beyond 64 CPUs, deleting `/opt/swarog-loadgen` or
  its docker volumes on Hetzner.

## Errata

- 2026-12-04, decision 3 (owner): Windows `logical_cpus()` returns loadgen's own process affinity mask
  (`GetProcessAffinityMask`), like Linux `sched_getaffinity(0)`, not the processor group's system mask; an empty
  mask is still an error.
- 2026-12-04, decision 6: the session count is only true when the role sees other roles' `pg_stat_activity` rows, so
  the preflight also fails closed unless the role has `pg_read_all_stats` or is a superuser, printing
  `GRANT pg_read_all_stats TO <role>`. Host `psql` gets a cleared env (`PATH`/`SYSTEMROOT`/`TEMP` plus its own
  `PG*` variables), so a host `PGHOSTADDR`/`PGSERVICE` cannot redirect DROP/CREATE.
- 2026-12-04, decision 4: the compose-drift test also compares values: every native key equals the merged
  `compose.yaml` + `compose.dev.yaml` value unless it is a named override or in `LOAD_PROFILE`.
- 2026-12-04, Step 2 (found in Step 6 live acceptance on PostgreSQL 19): `shared_preload_libraries` is readable only by
  a superuser or a member of `pg_read_all_settings`, so a run as `gamebackend` died in psql with no fix printed. The
  preflight first runs a privilege query that reads no setting and fails closed unless the role is a superuser or has
  `pg_read_all_settings`, printing `GRANT pg_read_all_settings TO <role>`; the one-time setup lists that GRANT too.
