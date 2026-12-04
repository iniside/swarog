# `loadgen run` with the stack on a remote host

Status: approved 2026-12-04

## Context

Owner, 2026-12-04: run the same load test on the dedicated Hetzner server, with the same limits (server on 1 CPU in
Docker, server and Postgres on the host network), and drive it with generators started from this Windows machine
("hetzner to dedykowany serwer, a testery mozemy odpalac z tej maszyny"). Decision: "niech bedzie B, a reszte mozesz
zrobic jak rekomendujesz":
- **B.** Split `loadgen run` into a *stack half* (build, up, sysctls, docker stats of server and Postgres, pg
  snapshots and wait samples, plans, perf) that runs on the stack host, and a *drive half* (smoke, generators,
  `/metrics` scrapes, report) that stays local.
- The image is built on the host from a repo checkout, not pushed.
- A hard exposure precondition: the run refuses to start unless Postgres and every server listener other than the
  two load ports are unreachable from outside, and those two (18080/tcp, 19100/udp) accept only the owner's IP.
- Generators stay in Docker Desktop.

Goal behind it: [throughput on one server core](../todo/performance.md). The local bench shares one machine between
the server, Postgres, the generators and the WSL2 VM; on Hetzner the server and Postgres have the box.

**Today `loadgen run` assumes one Docker host** (`tools/loadgen/src/run.rs`):
- every compose call is `docker compose -p swarog-loadgen -f compose.yaml -f compose.dev.yaml -f
  compose.loadgen.yaml …` in the local repo root (`Compose::command`, `run.rs:337-349`); psql runs through
  `compose exec postgres` (`run.rs:380-400`);
- `Http` dials `http://127.0.0.1:<port>` (`run.rs:409-416`);
- `sample_docker` stats every container of the project on the local daemon (`run.rs:586-607`);
- `raise_net_sysctls` sets the caps through `wsl.exe docker-desktop` on Windows, otherwise through a privileged
  host-network alpine container (`run.rs:892-925`);
- the perf window starts from the generators' `State.StartedAt` read with `docker inspect` on the same daemon whose
  clock the perf sidecar reads (`run.rs:712-727`, `perf_target_env` `:784`);
- the generators dial the bridge gateway `172.29.93.1` hardcoded in `compose.loadgen.yaml` (entrypoint
  `--http-base`/`--quic-addr`), and `config.json` writes the same constant (`run.rs:41-42`, `:1004-1010`);
- the lock (`run.rs:455`), the live-toolchain refusal (`:476-494`) and the CA (`ensure_ca`, `:495-505`, mounted from
  `./run/loadgen-ca`) are local.

`loadgen drive` already takes `--http-base`, `--quic-addr`, `--server-name` (default `localhost`), `--ca` and
`--api-key` (`drive.rs:120-155`); the edge leaf's SANs are `localhost` (`core/edge/src/tls.rs:145-159`), so a
generator that dials an IP with server name `localhost` and the run's CA verifies as it does today.
`report::role` keys docker stats by container name (`report.rs:448-459`), so server and Postgres samples from the
remote daemon and generator samples from the local one fit the same report.

**The host** (read-only ssh probe, 2026-12-04): alias `hetzner` (root@159.69.137.186), CentOS Stream 10, kernel
6.12, i7-7700 (4 cores, 8 threads, governor `performance`), 62 GB RAM, cgroup v2 with the systemd driver, Docker
29.3.0, Compose v5.1.0, git 2.52, no cargo. `net.core.rmem_max`/`wmem_max` are 212992. Running: p4d (1666), forgejo
(3000), loreserver (41337/41339), and the Swarog monolith in `/opt/swarog` (443, 9100/udp), which is loreserver's IdP
and **not** a git checkout. 18080, 19100 and 15432 are free. **There is no host firewall:** firewalld and the
`nftables` service are inactive and the only nft tables are Docker's (`ip filter` holds just an empty `DOCKER-USER`),
so a host-network listener on any interface is reachable from the internet.

Exposure if the profile ran there unchanged: `compose.dev.yaml:15` sets `ADMINCTL_PASSWORD=admin`, plus the dev seeds
and a fixed KEK; Postgres (`gamebackend/gamebackend`) listens on every interface on 15432; the server's HTTP port also
serves `/admin`.

Overlap: nothing in the repo runs compose on another host. Weles is not relevant (`weles-design.md:207`). The
firewall stance follows `docs/reference/hetzner-deploy-checklist.md:88`.

## Decisions

1. **The stack half runs over ssh, no binary on the host.** `loadgen run --remote <ssh-alias>` stays one local
   command. Every stack-half operation that today spawns `docker …` locally runs instead as `docker …` through
   `ssh <alias>` in a tool-owned checkout. The drive half (generator build, smoke, `up --scale loadgen`, its
   `compose ps`, `/metrics` scrapes, the report) stays on the local daemon. No cargo or loadgen binary is needed on the
   host, and what the stack half produces arrives over ssh stdout as it does from a local `docker` today. Only the
   perf sidecar's files are written on the host; the run copies them back.
2. **A tool-owned checkout at `/opt/swarog-loadgen`** (`--remote-dir`, this default), a git repo the tool creates and
   moves; nobody edits it. The run ships the local `HEAD` as a `git bundle` over ssh, fetches it there and checks out
   that commit detached. The run **refuses a dirty local tree** (tracked changes), so the commit it records is the
   code it built. `/opt/swarog` is never read or written.
3. **The CA is the local one.** `ensure_ca` runs locally as today; the run copies `run/loadgen-ca/` to the checkout's
   `run/loadgen-ca/` so the server signs leaves with the CA the generators trust.
4. **The exposure precondition: install the part the tool owns, check the rest.**
   - Before `up` the run installs one nft table of its own, `inet swarog_loadgen`, in one atomic `nft -f` that
     replaces only that table: an input-hook chain with **`policy accept`** whose only rules match the run's HTTP
     port (`LOADGEN_HTTP_PORT`, default 18080) over TCP and `QUIC_PORT` (19100) over UDP, accepting them from the
     owner's source address and dropping them from everywhere else. Nothing else is matched, so ssh and the host's
     other services are never affected. The owner's address is the client address of the run's ssh
     session (`$SSH_CLIENT` on the host). The table stays after the run (it only closes the load ports).
   - Postgres listens on `127.0.0.1` only (`listen_addresses` in `compose.loadgen.yaml`, for local runs too; the
     server and psql already use loopback or the socket).
   - After `up` and `/readyz`, before smoke, the run lists every listening TCP/UDP socket of the server's and
     Postgres' processes on the host and **refuses to go on, and brings the stack down,** if any listens on a
     non-loopback address on a port other than the run's HTTP and QUIC ports. The verdict comes from the live
     sockets (the containers' `.State.Pid`: the server binary and the postmaster are pid 1 of their containers), not
     from a hand list of the server's ports. The monolith opens only `PORT` and `PLAYER_EDGE_ADDR` today
     (`core/app/src/lib.rs:1181,1275`); the check catches a future third one.
5. **The perf window is on the server's clock.** With `--remote` the start of the window is the host's `date +%s`
   read over ssh **just before** the generators' `up`, not the local daemon's `StartedAt` (the Docker Desktop VM's
   clock). Reading it after `up` would bias the window late past `PROFILE_END_MARGIN_SECS` (`run.rs:51-53`); reading it
   before biases it early, which `PROFILE_AFTER_RAMP_SECS` absorbs. `perf_target_env` is unchanged; the local path
   keeps `StartedAt`.
6. **Sysctls on both hosts.** The UDP caps are raised and read back on the stack host (the existing non-Windows path,
   over ssh) and, as today, on the local Docker Desktop VM where the generators' sockets live.
7. **Generators dial a configurable server address.** `compose.loadgen.yaml` takes `LOADGEN_SERVER_HOST` for the
   generators' `--http-base` and `--quic-addr`, defaulting to `172.29.93.1`. With `--remote` it is the alias's
   `HostName` (`ssh -G`); `--server-name` stays `localhost`.
8. **`config.json` marks remote runs:** a `stack` object with `remote` (bool), the ssh alias, the resolved host, the
   remote dir, the commit built and the clock offset between Windows and the host (ms, from `date +%s.%N` against the
   midpoint of the ssh round trip; informational only, nothing is computed from it); `generators.http_base`
   and `quic_addr` show the address actually dialled.
9. **One run at a time on the host too:** the run holds a lock in the remote checkout for its whole life (created
   atomically, removed on exit), alongside the local lock and live-toolchain refusal. A lock left by a killed run
   makes the next run refuse with the remote path and the command that removes it.
10. **Two hosts, so mixed calls split.** In remote mode the server's `Http` base is `http://<HostName>:<port>`
   (`wait_ready`, `snapshot`, `sample_metrics`); compose calls that name stack and generator services together
   (`build server loadgen [perf]` at `run.rs:978-982`, `rm -f -s loadgen perf` at `:1037`) become one call per host;
   `compose config --format json` runs on both, the server and Postgres fields of `config.json` from the host, the
   generator fields from local; `sample_docker` samples `ps -q postgres server` on the host and `ps -q loadgen`
   locally, and the run refuses to start while the local `swarog-loadgen` project still has stack containers (their
   names would merge with the remote ones in `report::role`). In local mode every call stays as today.
11. **Bundle size:** when the remote checkout already has a commit, the bundle holds only `<old>..HEAD`; a full
   bundle is sent once.

Not in this plan: raising `MAX_PLAYER_BIDI_STREAMS` (asked separately); native Windows generators; any host firewall
beyond the tool's own table; anything about `/opt/swarog`, p4d, forgejo or loreserver.

## Invariants every step keeps

1. **A local `loadgen run` without `--remote` is unchanged:** same docker argv, same files, same `config.json` keys
   plus `stack.remote = false`. Unit tests pin the local argv. The one deliberate local change is Postgres'
   `listen_addresses=127.0.0.1` (step 1).
2. **Measurements that must sit beside the server stay on the server's host:** docker stats of server and Postgres,
   pg snapshots and wait samples, plans, perf. Only `/metrics` (HTTP, stamped with local Unix ms as today) crosses the
   network.
3. **No exposure:** the stack never comes up on the host without the `swarog_loadgen` table in place, and never goes
   past `/readyz` with a non-loopback listener outside the run's HTTP and QUIC ports. Postgres is never reachable from outside.
4. **Nothing else on the host is touched.** Compose project `swarog-loadgen` only; `--fresh`/`--down` act on that
   project; the only host-wide changes are the tool's own nft table and the two UDP caps (as the local run already
   does to its VM).
5. **Any failed remote step stops the run** with the remote command and its stderr in the error, and the privileged
   perf sidecar is removed on every error path, as locally (`run.rs:1060-1064`).
6. **Bounded remote calls:** every ssh call has `BatchMode=yes`, `ConnectTimeout` and
   `ServerAliveInterval`/`ServerAliveCountMax`; sampling calls are killed if they outlive their tick (a missed sample
   is logged, as today). One ssh session per call (Windows OpenSSH has no multiplexing).
7. **Files:** `tools/loadgen`, `compose.loadgen.yaml` and `docs/reference/loadtest.md` only. No module, `api/`, core or
   wire change.

## Steps

### Step 1 — configurable generator target, Postgres on loopback `[opus, core-implementer, effort medium]`

(a) `compose.loadgen.yaml` (generator entrypoint, postgres command); `run.rs` (`config.json` generator addresses);
`docs/reference/loadtest.md` (Load profile section).
(b) `LOADGEN_SERVER_HOST` (decision 7) with the gateway as default; `compose_env` passes it only when set. Postgres gets
`-c listen_addresses=127.0.0.1`.
(c) Unit tests: `config.json` addresses with and without the override; existing tests stay green.
(d) Proof: `cargo test -p loadgen`, then one local `loadgen run --smoke-only`.

### Step 2 — stack host abstraction, local only `[opus, core-implementer, effort medium]`

(a) `run.rs`, and a new module beside it if that keeps `run.rs` readable (implementer's call).
(b) One type decides where a stack-half command runs: local, or `ssh <alias>` in `<remote-dir>`. Stack-service
compose calls, psql, `sample_docker` for server/Postgres, `docker inspect`/`date` for the perf window, the sysctl set
and read-back, and the perf sidecar go through it. The generators' compose calls always run locally. Mixed calls are
split per decision 10 only in remote mode, so the local argv stays byte-identical; the Windows `wsl.exe` sysctl branch
stays local-only. The ssh form
quotes each argument for the remote POSIX shell and passes the compose env as `env K=V …` before `docker`, never as
one interpolated string. No `--remote` flag yet: a pure refactor of the local path.
(c) Unit tests: local argv byte-identical to today's for compose, psql (both modes), stats and inspect; the ssh argv
for the same calls, including an argument holding a quote and a space, and the env passing.
(d) Proof: `cargo test -p loadgen`; one local `--smoke-only` run and one short local run (`--players 500
--duration-secs 60`), comparing `config.json` and the report sections with a run made before the step.

### Step 3a — remote sync, CA and lock `[opus, core-implementer, effort medium]`

(a) `run.rs` / the stack module.
(b) `--remote <alias>` and `--remote-dir` parsing; the dirty-tree refusal; bundle (decision 11), fetch and detached
checkout (decision 2); the CA copy (decision 3); the remote lock (decision 9); `HostName` via `ssh -G`.
(c) Unit tests: argument parsing; dirty-tree detection over captured `git status --porcelain`; the bundle range with
and without a remote commit; the lock refusal message.
(d) Proof: unit tests.

### Step 3b — exposure precondition `[opus, core-implementer, effort medium]`

(a) `run.rs` / the stack module.
(b) The nft table install (decision 4) with the source address from `$SSH_CLIENT` and the run's ports; the listener
check after `/readyz` with stack-down on refusal.
(c) Unit tests: the nft ruleset text for a v4 and a v6 source, pinning `policy accept` and that only the two ports
are matched; the listener verdict over captured `ss` output (loopback allowed; wildcard on the HTTP/QUIC ports
allowed; wildcard on any other port refused; `[::]`, `0.0.0.0` and `*` treated as non-loopback; a non-default HTTP
port).
(d) Proof: unit tests. The live check is step 5.

### Step 4 — remote run wiring, report, docs `[opus, core-implementer, effort medium]`

(a) `run.rs`; `report.rs` only if a field must render; `docs/reference/loadtest.md` ("Remote stack" section: how to
run, what runs where, the exposure precondition, what stays on the host).
(b) `execute` with `--remote`: stack half over ssh, generators local with `LOADGEN_SERVER_HOST`, the split calls and
the `Http` base of decision 10, perf window on the host clock (decision 5), sysctls on both hosts (decision 6), the
`config.json` `stack` object and clock offset (decision 8), `--fresh`/`--down` on the remote project.
`docker-stats.jsonl` holds remote server/Postgres samples and local generator samples on the same `t`. Perf files:
the remote `run/loadgen/current` is emptied before `perf` starts, and `perf.log`/`perf-folded.txt`/`perf-cpu.svg` are
copied back before `perf_failed` reads the log tail (`run.rs:683-685`) and inside `finish_perf` before it checks the
local error file (`run.rs:793`).
(c) Unit tests: `config.json` for local and remote; the perf target from a host clock reading; the copy-back order
before both readers; the remote output dir cleared before `perf`.
(d) Proof: `cargo test -p loadgen`; one local `--smoke-only` run (invariant 1).

### Step 5 — live acceptance (main session)

1. `loadgen run --remote hetzner --smoke-only`: build on the host, table installed, listener check passes, smoke
   green. From this machine: 15432 refused or filtered; `/readyz` on 18080 answers.
2. The reference command of `run/loadgen/20261204-100052` (8000 players, 5 generators, pool 100, server on 1 CPU)
   with `--remote hetzner`, then once more with `--profile-cpu 60`.
3. Check: server CPU mean near its one core (the server, not the uplink or the generators, is the bottleneck);
   generator connect failures no worse than locally; perf files present; `config.json` `stack` filled.
4. Report the numbers beside the local run, with the round-trip time to the host. A failure is reported with a
   diagnosis and options; no fix loop.

## Risks

- **The uplink may be the bottleneck,** not the server. About 3000 ops/s at a few KB each is tens of Mbit/s each
  way; step 5 checks which side saturates and records the RTT.
- **RTT adds latency to every closed-loop call,** so client-side latencies are not comparable with local runs;
  throughput at server saturation is.
- **Docker Desktop NAT with 2400 QUIC flows** may drop packets and raise generator-side failures; the fallback
  (native Windows generators) is out of scope.
- **The first release build on the host** takes long and competes for CPU with the production monolith (the IdP for
  loreserver), forgejo and p4d; the Docker build cache keeps later runs short. During a run the server is capped at
  one CPU; Postgres is not.
- **The owner's address seen in `$SSH_CLIENT` must be the generators' source address.** A VPN or split routing on
  Windows breaks it; step 5.1 catches it (smoke fails on the dropped ports).

## Questions for the owner

Answered 2026-12-04:
1. The tool installs its own nft table on the host (decision 4) and leaves it there: yes ("moze").
2. The host has no firewall at all: 443, 3000 (forgejo), 1666 (p4d) and 41337/41339 are open to the internet: they stay
   as they are for now ("narazie niech zostana"). Out of this plan.
