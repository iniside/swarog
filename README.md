# Swarog

Swarog is an open, self-hostable backend platform written in Rust — the same
category of system as Firebase or Supabase: accounts and sessions, configuration,
an admin portal, audit, scheduling, API keys, notifications, email, social
features, and user cloud saves (JSON documents), behind one public front
door. A game backend is the first module set built on it: characters,
inventory, matches, rating, leaderboards, and parties are modules compiled in
alongside the platform ones.

It is built as a **modular monolith with a proven split**: the whole backend runs
as a single `cmd/server` process, and every domain module also compiles and boots
as its own `cmd/<name>-svc` process. Both topologies run the same domain code and
are exercised end to end by a live integration suite on every verification run.

The architecture applies the **Open/Closed principle at the level of the system**:
the backend grows by addition — new modules, new contract traits, new event
subscriptions — and no module imports another's implementation. Because every
module already boots as a separate process, any module can run as its own process
without a rewrite.

### How it differs from Firebase and Supabase

Firebase and Supabase are generic hosted services into which you deploy data
models, access rules, and functions, and clients call the APIs they expose
(Supabase generates its data API from the database schema). Swarog is composed at
compile time from Rust modules that own their database schemas and typed
operations, and each module runs either inside the shared process or as its
own. It is not a drop-in replacement for either. Its vocabulary also shows its
origin in games — identities resolve to a `user_id`, and the front door
includes a client QUIC plane.

It runs as native processes on one machine with one PostgreSQL database; no
container orchestrator or cloud-provider service is required. The monolith also
ships a Docker Compose setup. No capacity or
cost figures have been measured yet.

## Highlights

- 19 domain modules plus a gateway — 13 general-purpose platform modules and 6
  game modules — each a "fortress" that never imports another module's
  implementation and boots as its own service.
- Three extensibility seams: a module registry, a synchronous capability registry
  that swaps local implementations for QUIC-backed remote clients, and a durable
  event bus over Postgres.
- Durable cross-module events: at-least-once delivery with a stable event id;
  effects are exactly-once for handlers that write their effect through the
  delivery transaction, which also commits the subscription checkpoint.
- A single public front door (HTTP, a WebSocket push hub, and a QUIC client, with an internal mTLS QUIC edge between services.
- Architecture rules enforced by tooling where they can be checked: dependency
  checks, per-process boot checks, wire-contract snapshots, and a
  split-versus-monolith parity proof, with advisory public-API snapshots.
- Self-hosted on native processes. Development, verification, and supervision
  tooling run on Linux, macOS, and Windows without containers; Docker Compose is
  an additional way to run the monolith. The code is licensed under the EUPL-1.2.

## Architecture

### Three seams

**Module registry (`core/lifecycle`).** Every feature is a `lifecycle::Module`
registered in a `cmd/*` composition root. Dependencies are declared as a manifest
(`requires()`) rather than sorted topologically: a two-phase build runs every
provider's `register` before any module's `init`, so initialisation order does not
matter. A process whose module set lacks a required capability fails at startup.
Lifecycle phases are `register` → `init` → `migrate` → `start` → `stop`; `register`
and `init` perform no I/O, and `stop` runs in reverse registration order.

**Service registry (`registry::provide` / `require`).** Synchronous calls go
through capability traits. A consumer depends on the provider's contract crate,
never its implementation, and resolves `dyn Trait` under a registry key. In a
split deployment a `remote::Stub` provides a QUIC-backed client under the same
key; for synchronous calls, that registry swap is the only difference between
the two topologies.
Generated RPC operations are not retried unless the contract marks a method
`#[retry_safe]`.

**Event bus (`ctx.bus()`).** Every cross-module event is durable. A producer
appends to a shared, XID-ordered Postgres log inside its own database transaction,
without knowing its consumers. Each consumer owns a versioned pull subscription
with an explicit start position. Ordering is per subscription; a failing event
backs off and pauses its one subscription and is never skipped automatically
(operators inspect and resume it with `eventctl`). The bus is fire-and-forget:
request/response goes through the service registry, and state projected from
events is eventually consistent. The durable plane is owned by the application
runtime (`core/asyncevents`), not by any module. Replica-local caches are
refreshed by a separate LISTEN/NOTIFY invalidation plane (`core/invalidation`).

Two minor seams complete the picture: **contribution slots**
(`ctx.contribute` / `ctx.contributions`), a multi-value registry for cross-cutting
collections such as admin pages, HTTP operations, and readiness checks; and
**`edge::EDGE_SLOT`**, where a module unconditionally contributes its internal-edge
handlers and the runtime applies them only when the process serves an internal
edge.

### Fortresses and contract crates

Every directory under `modules/` is a fortress: it never imports another module's
implementation crate, and it compiles and boots as its own `cmd/<name>-svc`. The
only dependencies between fortresses are the contract crates under `api/<name>/`:

| Crate | Contents | May be imported by |
|---|---|---|
| `<name>api` | capability traits and operation metadata, transport-free | any module |
| `<name>events` | event payloads and `bus::define` descriptors | any module |
| `<name>rpc` | generated transport glue | its own module, `cmd/*` roots, other `api/*/rpc` crates |

Foundations in `core/` never depend on a module or a contract crate.

**Modules are topology-blind.** Domain code contains no optional transports, no
"if split" branches, and no topology environment switches. The `cmd/*` roots are
the only topology-aware code and differ only in their module list and in which
QUIC planes they serve.

### Persistence

All modules share one PostgreSQL database with full logical isolation: one schema
per module and no cross-module foreign keys. A reference to another module's data
is a plain id column, resolved through a capability call or kept in sync through
durable events.

## Modules

The 19 domain modules form two sets: 13 general-purpose platform modules and 6
game modules. Dependencies point one way. Several game modules use platform
contracts (accounts, config, scheduler, admin); no platform module depends on a
game module's crates in its production build, though some name game concepts as
data — for example, `audit` records the game events in its ledger, the
development API-key seed lists game operations, and the admin portal template
carries GameOps branding and game-specific icons and navigation. No build without
the game modules is defined or tested today.

### Platform modules

- **accounts** — user identity: one user id, many provider identities; opaque
  sessions with short-lived access tokens and rotating refresh-token families;
  federated login (Epic, Google, guest), account linking, and self-service account
  deletion. Deletion emits durable `user.deleted`; nine modules purge the
  user's data on a five-minute sweep, `party` removes the user directly, and `audit`
  records it. `leaderboard`, `rating`, `match`, and `mail` cannot purge yet; the
  open gaps are in [docs/todo/account-deletion.md](docs/todo/account-deletion.md).
- **authz** — who may do what on whose resources: modules declare resource kinds and
  their actions, write grants as resources come and go, and query what a principal may
  do. Every op is wire-only (internal edge); roles are edited through the module's
  service, not the wire.
- **lorehub** — the Swarog side of a Lore version-control server: a registry of the
  repositories Lore registered, whose per-repository permissions are authz grants on
  a `lorehub` resource kind. Runs as `lorehub-svc`; no client-facing op yet.
- **config** — database-backed settings with a monotonic revision, live reload
  through the invalidation plane, and a durable `config.changed` event.
- **admin** — the GameOps portal at `/admin`: session authentication with CSRF
  protection and login lockout, rendering admin pages contributed by other
  modules, including remote pages fetched over QUIC.
- **audit** — an append-only ledger fed by independent raw durable subscriptions,
  with scheduled retention.
- **scheduler** — data-driven interval schedules; a due schedule fires once
  across replicas under a per-schedule advisory lock, and missed intervals
  coalesce into a single fire.
- **apikeys** — per-key API access policy; the gateway requires an API key on
  every operation and enforces its role's policy.
- **wallet** — virtual currency: an operator-owned catalog, per-user balances,
  and an append-only ledger; credits and debits are internal-only and idempotent.
- **notifications** — a per-user inbox built from other modules' durable events,
  with operator messages and scheduled pruning.
- **mail** — outbound email through a durable outbox and a retrying worker, with a
  development log sink and an SMTP provider.
- **friends** — the social graph: friend requests by user handle, with symmetry
  and pair uniqueness enforced by the database schema.
- **groups** — social groups with roles and invitation/request membership states.
- **storage** — user cloud saves with owner-only writes, public or private
  reads, and compare-and-swap versioning.

### Game modules

- **characters / inventory** — the reference pair for new modules: plain-id
  relations, synchronous ownership checks over the wire, and starter grants and
  wipes driven by durable character events.
- **match / rating / leaderboard** — idempotent match reports, a persistent MMR
  projection, and a persistent leaderboard, connected by the durable
  `match.finished` event.
- **party** — short-lived user parties with lease-based membership and real-time
  state pushed to members.

### Front door

- **gateway** — the single public front door: HTTP operation routing (local or
  remote, decided by slot presence), a WebSocket push hub, the client QUIC plane,
  HTTP passthroughs, rate limiting, and native TLS termination. Domain services
  never host it; they serve operations only over the internal mTLS edge.

`demos/webui` is a development demo SPA for the accounts flow. It is not shipped
and is registered only in the monolith. `demos/shop` serves the built storefront app
at `/kovan/`, built and registered the same way.

Feature-level status and planned work are tracked in
[docs/roadmap/feature-tracker.md](docs/roadmap/feature-tracker.md); item-level gaps
per topic are in [docs/todo/](docs/todo/).

## Design principles

- **Extend by addition.** New capability arrives as new code: a new module, new
  contract traits, new subscriptions in the consuming modules. No module imports
  another module's implementation.
- **Every module is extractable.** Any domain module runs as its own process today.
  A feature that works in only one topology is treated as a defect.
- **One shared Postgres.** A single database server with schema-per-module
  isolation is a deliberate operational choice, not an interim step towards
  database-per-service.
- **Durable, transactional events.** Delivery is at-least-once. Effects are
  exactly-once for handlers that write their effect through the delivery
  transaction, which also commits the checkpoint; there is no inbox table. Effects
  outside the database, such as an SMTP send, are at-least-once.
- **Additive contract evolution.** A published event payload is never changed in
  place. A breaking change is a new contract version with new subscription ids.
- **Fail closed.** Development conveniences (dev authentication, seeded API keys,
  seeded currencies, simulated purchases) are off unless explicitly enabled, and a
  process missing a required capability refuses to start.
- **Mechanical enforcement over convention.** Dependency direction, the fortress
  rule, per-process boot, capability requirements, and durable-topic consistency
  are checked by blocking `verifyctl` stages; public-API snapshots are advisory.
  The standalone `topiccheck` stage is advisory but currently adds no check beyond
  the durability-strict topic run inside the blocking `fortress` stage.
  Extend-by-addition and the shared-Postgres model are conventions, not gates. See
  [docs/reference/architecture-enforcement.md](docs/reference/architecture-enforcement.md).

## Getting started

Prerequisites:

- The Rust toolchain pinned in `rust-toolchain.toml` (stable, installed by
  `rustup` on first use).
- A local PostgreSQL reachable at `DATABASE_URL`, defaulting to
  `postgres://gamebackend:gamebackend@localhost:5432/gamebackend?sslmode=disable`.
  `scripts/db-provision.sh` (or `scripts/db-provision.ps1`) creates the role and
  database. Module schemas are created by the services at boot. Integration tests
  use this database directly; Docker is not a test dependency.

Run either topology under the development supervisor:

```sh
cargo run -p devctl -- up monolith
cargo run -p devctl -- up split
cargo run -p devctl -- status
cargo run -p devctl -- down
```

`devctl up` builds the selected topology, mints the development edge CA, **wipes the
database at `DATABASE_URL`** (drops every non-system schema and empties `public`, so
never point it at data you want to keep), seeds the development admin account (`admin` / `admin`), enables the development
conveniences, starts each process with a typed environment, health-checks it, and
keeps ownership in the foreground until shutdown. While it runs, inspect or stop
the fleet with the already-built `target/debug/devctl` binary instead of starting
another Cargo command.

Smoke test against the monolith:

```sh
curl -X POST localhost:8080/match/report -H "X-Api-Key: dev-key-server" \
  -d '{"ReportId":"demo-1","Winner":"alice","Loser":"bob"}'
curl localhost:8080/leaderboard -H "X-Api-Key: dev-key-client"
```

### Run with Docker

`compose.yaml` runs the monolith and its PostgreSQL in containers (a distroless
image built from the `Dockerfile`). The split topology is not in compose yet.

Secure default: copy `.env.example` to `.env`, set `SWAROG_DB_PASSWORD` to a
password of URL-safe characters (it is embedded in `DATABASE_URL`), then:

```sh
docker compose up
```

On a Linux host, `scripts/docker-install.sh <host> [--profile <name> | --modules a,b,c] [--self-signed] [--admin <name>]`
does the steps below in one go: it builds the server with the chosen module profile, writes `.env` with a random database password and signing KEK
(and the TLS and OIDC issuer settings for `<host>`), creates a self-signed certificate under `tls/`
on request (run as root: the key is chowned to uid 65532), builds, starts, waits for `/readyz` and
can seed one admin with a prompted password. It never overwrites an existing `.env` or certificate.

The module set is chosen at build time by the Cargo features of `cmd/server`. The base modules (the
`# base:` line of `cmd/server/Cargo.toml`) are always built; `--profile` picks one of `profile-full`
(every module and the dev demo SPA, the default), `profile-game` (every game module, audit and mail, no
Lore) or `profile-lorehub` (lorehub, review, tracker, audit and notifications); `--modules` adds single modules plus the modules they
require. With neither flag a re-run uses the selection `.env` records as `SWAROG_FEATURES`, a first install
on a terminal shows a menu, and otherwise the build is `profile-full`. An existing `.env` without
`SWAROG_FEATURES` counts as `profile-full`, and a selection with another module set than the recorded one is
refused: edit `SWAROG_FEATURES` in `.env` and re-run. A module left out of a later build keeps its schema
and data in PostgreSQL; nothing is dropped. `install.sh` is only the admin-user script, not an installer.
The same admin can be created later with
`docker compose --profile seed run --rm -T -e ADMINCTL_PASSWORD admin-seed` (set `ADMINCTL_USER` for the name).

Do not write a `KEY=` line with an empty value in `.env`: the mail settings fail
startup when set but empty, and other keys read blank as unset. Nothing is seeded in this variant: no dev keys, no admin login,
and `/readyz` stays red until `MAIL_PROVIDER` and `MAIL_FROM` are configured (by
design). Create an admin login without echoing the password or putting it in argv:

```sh
read -rs ADMINCTL_PASSWORD; export ADMINCTL_PASSWORD
docker compose run --rm -T -e ADMINCTL_PASSWORD \
  --entrypoint /usr/local/bin/adminctl server create-user <name>
```

Git Bash on Windows (MSYS) rewrites POSIX-looking arguments, so that command
fails with `exec: "C:/Program": stat C:/Program: no such file or directory`.
Prefix it with `MSYS_NO_PATHCONV=1`. In PowerShell:

```powershell
$user = Read-Host -Prompt "Admin username"
$secure = Read-Host -AsSecureString -Prompt "Admin password"
$bstr = [Runtime.InteropServices.Marshal]::SecureStringToBSTR($secure)
try { $env:ADMINCTL_PASSWORD = [Runtime.InteropServices.Marshal]::PtrToStringBSTR($bstr) }
finally { [Runtime.InteropServices.Marshal]::ZeroFreeBSTR($bstr) }
docker compose run --rm -T -e ADMINCTL_PASSWORD `
  --entrypoint /usr/local/bin/adminctl server create-user $user
Remove-Item Env:ADMINCTL_PASSWORD
```

Set `SWAROG_DB_PASSWORD` by editing `.env`: a `SWAROG_DB_PASSWORD` exported in
your shell (`$env:SWAROG_DB_PASSWORD` in PowerShell) overrides the `.env` value.

The HTTP port is published on `127.0.0.1:8080` only; change it with `SWAROG_BIND`
and `SWAROG_HTTP_PORT`. For TLS, either:

- `TLS_MODE=files` with `TLS_CERT_PATH=/tls/cert.pem` and
  `TLS_KEY_PATH=/tls/key.pem`, the files placed in `./tls` (mounted read-only at
  `/tls`). On a Linux host the key must be readable by uid 65532 (for example
  `chown 65532` or mode 644). Put the `TLS_*` values in `.env` (compose reads it
  itself) rather than exporting them in Git Bash, which would rewrite `/tls/...`
  into a Windows path.
- `TLS_MODE=acme` with `ACME_DOMAINS`, which needs `SWAROG_BIND=0.0.0.0`,
  `SWAROG_HTTP_PORT=443` and public DNS.
- Or terminate TLS in a reverse proxy and set `TRUSTED_PROXY_CIDRS` to its
  address range. The proxy does not carry QUIC: set `CLIENT_TLS_CERT_PATH` and
  `CLIENT_TLS_KEY_PATH` (both or neither; PEM files under `/tls`) to give the.

The client QUIC port `9100/udp` is published too. It presents the certificate of
the TLS front: the `TLS_CERT_PATH` pair under `TLS_MODE=files`, or the same ACME
certificate as HTTPS under `TLS_MODE=acme` (`ACME_DOMAINS` must include the host. `CLIENT_TLS_CERT_PATH` and `CLIENT_TLS_KEY_PATH`, when set, win
over both. With `TLS_MODE=off` and no `CLIENT_TLS_*` it serves a development
certificate and logs a warning; only clients that trust the dev CA accept it.

Development variant: the overlay seeds the `admin` / `admin` login, enables the
development conveniences and dev API keys, and sends mail to the log.

```sh
docker compose -f compose.yaml -f compose.dev.yaml up
```

It runs as the separate project `swarog-dev` with its own containers and data, so
it never shares a database with the secure variant. The smoke test above works
against it.

`loadgen run` does not use compose: it runs the server and the generators as native
processes pinned to separate CPUs, against a `loadgen_native` database on the host
Postgres (see [docs/reference/loadtest.md](docs/reference/loadtest.md)).

Per-platform details (Linux, macOS, Windows) are in
[docs/reference/platform-notes.md](docs/reference/platform-notes.md).

### Native install (systemd)

`scripts/native-install.sh <host> [--profile <name> | --modules a,b,c] [--self-signed] [--admin <name>]`
installs the monolith without containers on a Linux host with systemd. Run it as root from a checkout; it
needs rustup and cargo, a C linker, openssl, curl, sudo and a running local PostgreSQL 14+ on
`127.0.0.1:5432` (it does not install PostgreSQL). It builds the server with the selected profile (the same
`--profile`, `--modules`, menu and recorded-selection rules as `docker-install.sh`), installs the binaries
under `/opt/swarog/bin`, creates the `swarog` system user and the `swarog` PostgreSQL role and database,
writes `/etc/swarog/swarog.env` (with `SWAROG_FEATURES`) and the `swarog.service` unit, restarts the service and
waits for `/readyz`. A re-run rebuilds and restarts; an existing `swarog.env` or TLS file is never
overwritten, and a selection with another module set than `swarog.env` records is refused. `--self-signed`
creates `/etc/swarog/tls/cert.pem` and `key.pem`. `install.sh` is only the admin-user script.

## Verification

```sh
cargo run -p verifyctl -- --fast
cargo run -p verifyctl -- --all
cargo run -p verifyctl -- --all --strict
cargo run -p verifyctl -- --slow
```

`verifyctl` runs a manifest of stages, prints a PASS/FAIL/SKIP table, and exits
non-zero on any applicable blocking failure.

- **Blocking** (`--fast`, the default): build, clippy with warnings denied, tests,
  dependency audit, `dep-invariants` (one `axum` and no `aws-lc` in `Cargo.lock`,
  no `cc` or `*-sys` crate under `vendor/lore-wire`), `fortress`, `routecheck`, `codegen-freshness`,
  `contract-golden`, `conformance`, control-plane manifest checks (`admincheck`),
  `docs-current`, `supported-targets`, three `weles` contract and boot stages, and
  `split-proof`.
- **Advisory** (`--all`; blocking with `--strict`): public-API snapshots, fuzzing,
  the external C# client, and event-topic checks (`topiccheck`).
- **Slow** (`--slow`): everything above plus mutation testing.

An audit installation, invocation, or network failure is a FAIL, not a green
SKIP. A stage is skipped only for an explicit `--no-install` with a missing tool or
a declared platform non-applicability.

**`split-proof`** is the central promise of the repository. Like `devctl up`, it first
**wipes the database at `DATABASE_URL`**, then boots every domain
service and the gateway as separate processes, drives real traffic through the
gateway (registration and login, authorisation negatives, cross-process event
flows, live config reload, scheduler exactly-once, API-key policy, the social and
storage modules, parties over the push socket, account-deletion purge) and
asserts database state directly. It then boots the monolith on the same client checks and proves its graceful shutdown.

All rollout-bearing tools (`devctl`, `verifyctl`, `weles`) share one lease at
`run/rollout.lock`, so only one fleet or verification run can use the shared
Postgres at a time.

## Operations tooling

- **`weles`** — a standalone supervisor for native processes with per-service
  restart-on-crash and capped backoff. It never builds; it runs binaries staged
  with `weles deploy` against a strict `fleet.toml`. See
  [weles/README.md](weles/README.md) and
  [docs/reference/weles-design.md](docs/reference/weles-design.md).
- **`eventctl`** (`cargo run -p eventctl`) — operator CLI for durable
  subscriptions: list, lag, retry, pause, resume, skip, and retire. See
  [docs/reference/event-plane-ops.md](docs/reference/event-plane-ops.md).
- **`adminctl`** (`cargo run -p adminctl`) — creates admin portal users or resets
  their passwords, reading the password from stdin, never from argv; wrapped by
  `install.sh` / `install.ps1`.

## Repository layout

```
cmd/            composition roots, the only topology-aware code
  server/         monolith (all modules in one process)
  gateway-svc/    public front door (remote stubs only, no database)
  <name>-svc/     one process per domain module
core/           foundations; never import modules or api/ crates
api/<name>/     contract crates per domain (api / events / rpc)
modules/        domain module implementations (the fortresses)
demos/          development demo SPA (monolith only)
weles/          standalone process supervisor
tools/          devctl, verifyctl, processctl, splitproof, architecture checkers,
                code generators, operator CLIs, test support
clients/        external C# client (generated bindings)
docs/           reference documentation, plans, reviews, roadmap
experiments/    archived earlier implementations (Go, JVM), reference only
```

The project began as a Go modular monolith, was explored on the JVM, and was
ported to Rust in July 2026. The earlier implementations remain under
`experiments/` as reference and are not developed further.

## Development with AI agents

Swarog is developed by one human maintainer directing AI coding agents. Most of
the code, tests, and documentation are written by agents running in Claude Code. The
maintainer owns the architecture, approves plans, and decides what lands. AI is
used only to build the project: the backend itself contains no language-model
integration and makes no calls to AI services at runtime.

The agents follow written instructions kept in the repository:
[CLAUDE.md](CLAUDE.md) and [AGENTS.md](AGENTS.md), with shared rules in
[.agents/shared/](.agents/shared/). Work proceeds in a fixed sequence:

1. **Plan.** Non-trivial changes start as a dated plan in `docs/plans/`, written
   from research into the existing code and reviewed by an independent agent. The
   plan is an ordered list of steps, each tagged with the model that will
   execute it.
2. **Implement.** Each step is dispatched to a specialised agent defined in
   [.claude/agents/](.claude/agents/): `core-implementer` for correctness-critical
   and cross-seam work, `mockup-implementer` for admin UI built against design
   mockups, and lower-cost models for mechanical changes.
3. **Test.** The implementer writes the tests with the code, required to exercise
   the branch that was previously wrong, on the topology at risk; verify gates
   and splitproof assertions are a separate step for `test-author`.
4. **Review.** An adversarial review of each code change by `core-reviewer`, in a
   separate context, that attacks the diff by failure class.
   `proof-auditor` is added when the change touches a verification gate.
5. **Document.** `docs-writer` corrects prose against the landed code, deleting
   claims the code does not support.

The failure classes agents are reviewed against are recorded in
[docs/reference/core-failure-taxonomy.md](docs/reference/core-failure-taxonomy.md),
derived from the fix commits of the project's own remediation history. Agent
working memory is mirrored into `memory/` so it is versioned with the code.

The central design decision is that agents are not trusted to follow the
architecture; where a rule can be checked, the verification run checks it.
Dependency direction, the fortress rule, per-process boot, wire contracts,
documentation references, and split-versus-monolith parity fail the blocking
`--fast` run; public API surface changes are reported by the advisory stage and
fail only under `--strict`. An agent's mistake in those areas surfaces as a failed
gate rather than depending on a reviewer to notice it.

## Project status

Swarog is pre-production and has no deployed users. Consequences of that phase:

- There is no hosted CI and no push hook. By convention,
  `cargo run -p verifyctl -- --fast` is run locally before every push.
- The test host runs live data, so nothing is dropped there. A schema or
  event-contract break is a forward migration that keeps the data, written per
  change with the owner's go: a new column is an `ADD COLUMN IF NOT EXISTS`
  through `lifecycle::Ddl::migration`. There are no dual-writes or long-lived
  migration bridges; local development data comes from seed scripts.
- The external C# client stage cannot run on macOS, and fuzzing cannot run on
  Windows; both are declared platform exceptions in `verifyctl`.

## Licence

Copyright © Łukasz Baran.

Licensed under the European Union Public Licence v. 1.2 (EUPL-1.2). See
[LICENSE](LICENSE).
