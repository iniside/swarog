# Module-profile installers (monolith): Docker and native systemd

## Context

Owner request (2026-12-02): "potrzebujemy skryptow instalacyjnych zarowno docker i bez docker, ktore beda wciagac tylko moduly ktore sa potrzebne. Np. deployment do Lore nie potrzebuje wiekszosci modulow zwiazanych z gra. Mozemy miec interaktywny skrypt i mozemy miec tez takie ktore sa predefiniowane."

Owner answers (2026-12-02):
- Monolith subset = **Cargo features** on `cmd/server` (a profile = a set of features; the binary contains only the selected modules).
- **Monolith first**; the split installer is a later plan.
- Non-Docker = **Linux systemd**.
- Interactive UI: owner leans **bash**; a Rust CLI is acceptable only if the user can get a compiled installer. Decision in this plan: **bash**, because the Docker host has no Rust toolchain and no release pipeline ships prebuilt binaries; the dependency resolution is done by Cargo's own feature graph, so bash holds no second copy of the graph (see Step 2).

Exclusions: no split/compose-split installer, no Weles integration, no Windows installer, no prebuilt-binary/release pipeline, no change to any module, no runtime module selection (env/flag).

### Facts this plan stands on (verified 2026-12-02)
- `cmd/server/src/lib.rs:44-76` hard-codes 23 modules (gateway last); `cmd/server/Cargo.toml:21-46` has every module as an unconditional dep and no `[features]`. `main.rs` pushes `webui` after `modules()`.
- `app::validate_requires` is `pub` (`core/app/src/lib.rs:675`) and fails boot when a declared `requires()` name is absent.
- `requires()`: characters→config; inventory→characters,config; wallet→config,accounts; friends,groups,party,authz→accounts; match→rating; lore→authz,accounts; review→authz,lore,accounts; others none (`modules/*/src/lib.rs`).
- The gateway `try_require`s `accounts.token_state` and `apikeys.keys` and fails startup without them unless dev flags are set (`modules/gateway/src/verifier.rs:360-375`, `keys.rs:335`). So accounts + apikeys are always needed with the front door.
- Prunes/purges fire on `scheduler.fired`; schedule rows are seeded by scheduler's migration (`modules/scheduler/src/lib.rs:174-197`); accounts itself consumes it (`modules/accounts/src/lib.rs:2219`). Without scheduler nothing fails, retention silently stops.
- **Soft deps (`try_require`, not in `requires()`):** accounts → authz (`modules/accounts/src/lib.rs:2199-2203`); without authz, token exchange and `client_credentials` return Unavailable (`accounts/src/web/token.rs:321-324,464-467`) — boot is green, service tokens are dead. Gateway → accounts, apikeys (both base). No other `try_require` in modules/core/admin/demos.
- No module in the Lore set references mail (rg over accounts, authz, lore, review, core/admin: no hit).
- `tools/checkmodules/Cargo.toml:32` links `server` with default features; requirecheck/topiccheck go through checkmodules. archcheck reads cmd/server deps (`FRONT_DOOR_HOSTS`, `DEMO_HOST = "server"`, rule 5 metrics, rule 13 demos) — optional deps stay in `cargo metadata`.
- `scripts/docker-install.sh` (monolith, writes `.env`, self-signed cert, compose build/up, /readyz wait, admin seed); `Dockerfile` builds `-p server -p adminctl`; `compose.yaml` is monolith only. `install.sh`/`install.ps1` are only an admin-user wrapper over adminctl.

### Overlap — why not extend / depend on X
- **Runtime selection inside `server::modules()`** — rejected by the owner (Cargo features chosen).
- **A new `cmd/lore-server` composition root** — would be a second front-door host (archcheck `FRONT_DOOR_HOSTS`, rule 5, rule 13) and a parallel twin of `cmd/server`; features on the one root avoid both.
- **`tools/checkmodules` / `requirecheck` as the graph source** — they read `requires()` at runtime from a built binary; the installer must resolve before building, on a host without cargo. Cargo features are statically readable and resolved by cargo itself; the self-check test (Step 1) ties them to `requires()`.
- **Weles (`fleet.monolith.toml`)** — Weles never builds and the owner chose systemd for the native path; 11-24 decision "no Weles/installer integration" stays.
- **`scripts/docker-install.sh`** — extended, not replaced; its env writing moves into a shared lib used by both installers.
- **A Rust TUI installer** — needs a compiled binary on a Docker host with no toolchain; rejected per the owner's condition.

### Base set and profiles
- **Base (always compiled, not optional):** metrics, admin, gateway, accounts, apikeys, scheduler, authz. Reason per member: metrics (archcheck rule 5), admin (portal), gateway (front door), accounts + apikeys (gateway boot), scheduler (accounts' and every module's prunes), authz (accounts' soft dep: without it service tokens silently die). The base set is written ONCE, as a `# base: ...` line in `cmd/server/Cargo.toml`; the Step-1 test checks it against the ungated `modules()` entries and bash reads it for the confirm screen.
- **Module features** (feature name = `Module::name()`; only `match` differs from its crate, `dep:match_module`): config, characters, inventory, audit, rating, match, leaderboard, wallet, notifications, mail, friends, groups, storage, party, lore, review, plus `webui` (dev demo). Each module feature = `["dep:<crate>", <every requires() name that is not base>]`, e.g. `review = ["dep:review", "lore"]`, `inventory = ["dep:inventory", "characters", "config"]`, `match = ["dep:match_module", "rating"]`.
- **Profiles:** `profile-full` = every module feature + webui (today's exact set); `default = ["profile-full"]` so every existing consumer (checkmodules, requirecheck, topiccheck, splitproof, devctl, verifyctl, Docker default) is unchanged. `profile-lore` = lore, review, audit. `profile-game` = config, characters, inventory, audit, rating, match, leaderboard, wallet, notifications, mail, friends, groups, storage, party.
- Feature-line format (the bash reader relies on it, Step 1 test enforces it): one feature per line, `name = ["a", "b"]` on a single line, profiles prefixed `profile-`, a `# desc:` comment line directly above each profile.

## Steps

### Step 1 — Cargo features on cmd/server  [opus] core-implementer
(a) `cmd/server/Cargo.toml` (`# base:` line, `[features]`, `optional = true` on the 16 non-base module deps and webui), `cmd/server/src/lib.rs` (`#[cfg(feature = "...")]` per non-base entry, header comment), `cmd/server/src/main.rs` (`#[cfg(feature = "webui")]` push), new test file `cmd/server/src/feature_tests.rs` (registered next to `mod tests;`).
(b) First: everything else builds on the feature graph.
(c) Invariants: default build is byte-for-byte the same module list and order as today. Tests (default features, no DB):
  1. every `Module::name()` returned by `modules()` is either base or a feature of the same name in `cmd/server/Cargo.toml`, and every module feature names a module `modules()` returns (no orphan in either direction);
  2. for each module feature, its feature closure contains every `requires()` name of that module that is not base;
  3. for each `profile-*`, filter `modules()` to base ∪ closure(profile) and `app::validate_requires` returns Ok;
  4. the `[features]` section and the `# base:` line match the single-line format above (the bash reader's contract), and `# base:` equals the names of the ungated `modules()` entries;
  5. **cfg gating itself** (runs only under `--no-default-features --features <profile>`, `#[cfg(not(feature = "profile-full"))]`): `modules()` names == base ∪ closure(active profile). Run once per profile and once bare. The existing `src/tests.rs` gets `#[cfg(feature = "profile-full")]` if it needs the full set.
  The test uses a line parser (`toml` is not a workspace dep; no Cargo.lock change) that rejects any line in `[features]` it does not understand. Revert-check: dropping `"lore"` from the `review` feature fails test 2.
  Verify: `cargo test -p server` (default), `cargo test -p server --lib --no-default-features --features profile-lore`, same for `profile-game` and bare `--no-default-features`, then `cargo run -p verifyctl -- --fast` (archcheck/checkmodules) per the safe-verification skill — one rollout at a time; the loadtest session may hold cargo, check first.
Also update the stale "hosts every module" prose in `cmd/server/src/main.rs:1-8`, the lib.rs header and the `tools/checkmodules/Cargo.toml` comment (checkmodules covers the full profile).
(d) [opus], core-implementer, effort medium.

### Step 2 — shared bash libs: module selection + env  [opus] core-implementer
(a) New `scripts/lib/modules.sh` and `scripts/lib/env.sh`; `scripts/docker-install.sh` env block moves into `env.sh` unchanged in behaviour.
(b) Both installers (Steps 3, 4) source them; doing it first keeps one copy.
(c) `modules.sh` (POSIX-ish bash 4+, no cargo, no python): reads `cmd/server/Cargo.toml` `[features]` per the Step-1 format; `swarog_select` resolves, in this order: `--profile <name>` | `--modules a,b,c` | interactive (only when stdin is a TTY) | default `profile-full`. Interactive: numbered list of profiles with their `# desc:`, then "customize?" → numbered module toggle list showing which modules each pick pulls in (closure computed from the same feature lines), confirm screen listing the final set (base included). Unknown profile/module → error listing the valid names. Output: the cargo feature string (`profile-lore` or `authz,lore,review`) and the resolved module set (for env.sh). `env.sh`: writes the env file given the resolved set — `LORE_*` only when `lore` is in the set (and `--lore-audience` keeps its meaning), `MAIL_PROVIDER/MAIL_FROM` only when `mail` is; never overwrites an existing file; mode 600; secrets never on argv or stdout; `ACCOUNTS_SIGNING_KEK` always. Takes a **target**: `compose` writes today's `.env` keys exactly (`SWAROG_DB_PASSWORD`, `TLS_*=/tls/...`, `SWAROG_BIND/HTTP_PORT`); `native` writes what compose sets inline today (`compose.yaml:42-46`): `DATABASE_URL`, `PORT=:443`, `PLAYER_EDGE_ADDR=:9100`, `DATABASE_POOL_MAX_CONNECTIONS`, `ACME_CACHE_DIR=/var/lib/swarog/acme`, `TLS_*=/etc/swarog/tls/...`. Records `SWAROG_FEATURES=<string>` in the env file. **Profile rule (both installers):** an env file without `SWAROG_FEATURES` means `profile-full` (every host installed before this plan, incl. hetzner); a selection different from the recorded one is refused with the instruction to edit the key and re-run; the file is never rewritten.
  Test: `scripts/tests/modules_test.sh` runs `modules.sh` non-interactively against the real Cargo.toml: profile-lore resolves to base+authz,lore,review,audit; `--modules review` pulls authz,lore; an unknown name exits non-zero. Runnable in Git Bash on Windows and on Linux.
(d) [opus], core-implementer, effort medium.

### Step 3 — Docker installer with profiles  [opus] core-implementer
(a) `Dockerfile` (builder stage: `ARG SWAROG_FEATURES=profile-full`; server built with `--no-default-features --features "$SWAROG_FEATURES"`, adminctl in its own cargo invocation with its defaults; the loadgen stages untouched), `compose.yaml` (`server.build.args.SWAROG_FEATURES: ${SWAROG_FEATURES-profile-full}` (dash, not colon-dash: an empty selection must stay base-only)), `scripts/docker-install.sh` (sources the libs; new `--profile`/`--modules`; interactive when neither is given and stdin is a TTY; non-TTY default stays full so today's invocations behave the same; usage text).
(b) After Step 2.
(c) Existing `.env`: the Step-2 profile rule (missing key = profile-full; mismatch refused). Dropped modules' schemas stay in Postgres (no DROP by the installer; noted in usage). `compose.loadgen.yaml` is NOT touched (another session has uncommitted work there).
  Verify: `docker compose build` with `SWAROG_FEATURES=profile-lore` locally, boot with compose.dev.yaml, `/readyz` green, the Lore OIDC discovery answers, and the log has no error from audit's durable subscriptions to topics with no producer or from scheduler firing for absent modules. Live run on the hetzner host only with owner approval (it holds the live Lore setup).
(d) [opus], core-implementer, effort medium.

### Step 4 — native Linux systemd installer  [opus] core-implementer
(a) New `scripts/native-install.sh` and the unit template it writes; own DB provisioning (NOT `scripts/db-provision.sh`: it puts the password on argv and prints it, `db-provision.sh:122,125,153`).
(b) After Step 2 (independent of Step 3).
(c) `native-install.sh <host> [--profile|--modules] [--self-signed] [--lore-audience] [--admin <name>]`: requires root, systemd, rustup/cargo, an already-installed local PostgreSQL 14+ (lore's bridge needs it; checked via `sudo -u postgres psql -tAc 'show server_version_num'`; missing → error with the distro install hint, the installer does not install PG). DB: role + database `swarog` created via `sudo -u postgres psql` with the SQL (incl. a generated password) on stdin, never on argv or stdout. Toolchain: `RUSTUP_TOOLCHAIN` read from the Dockerfile's `ENV RUSTUP_TOOLCHAIN=` line (one pin for both installers; `rust-toolchain.toml` says only `stable`). Builds `cargo build --release --locked -p server --no-default-features --features <sel>` and adminctl; installs to `/opt/swarog/bin`; system user `swarog`; env `/etc/swarog/swarog.env` via env.sh (600, root:swarog); TLS in `/etc/swarog/tls` (key root:swarog 640); `/etc/systemd/system/swarog.service` with `User=swarog`, `EnvironmentFile=`, `StateDirectory=swarog` (ACME cache), `AmbientCapabilities=CAP_NET_BIND_SERVICE`, `NoNewPrivileges=yes`, `ProtectSystem=strict`, `Restart=on-failure`; `systemctl enable --now`; waits on /readyz like docker-install; admin seed via `adminctl create-user --password-stdin`. Re-run = rebuild + replace binaries + restart (same profile rule as Step 3). Never overwrites env or certs. Prints a firewall note for TCP 443 / UDP 9100.
  Verify: shellcheck if available; a live run needs a Linux host — owner picks (see questions).
(d) [opus], core-implementer, effort medium.

### Step 5 — docs  [docs] docs-writer sonnet
README "Run with Docker" + new "Native install (systemd)" section with the profile list, `docs/reference/lore.md` (install with `--profile profile-lore`), `docs/reference/hetzner-deploy-checklist.md`, a one-line note that `install.sh` is the admin-user script, `.agents/shared/gamebackend.md:5` (the monolith hosts the selected profile; default full). Header of `cmd/server/Cargo.toml` features already written in Step 1.

## Review
Each code step: core-reviewer (opus) on the step commit + cumulative diff. Step 1 touches cmd/server and the verify path → proof-auditor not needed unless checkmodules changes.

## Open questions for the owner
1. Profile contents: base = metrics, admin, gateway, accounts, apikeys, scheduler, authz; lore = base + lore, review, audit (no mail, no config); game = base + every game module + audit + mail, no lore/review. OK?
2. Live acceptance: Docker profile-lore on hetzner as part of your planned redeploy? Native: which Linux host?

## Gaps found (not in scope; for owner decision)
- `weles/fleet.split.toml` has no `review-svc` while gateway-svc stubs review.
- A split subset needs gateway-svc's 13 compiled stubs to become conditional (next plan, split installer).
- compose `${LORE_LOGIN_AUDIENCE:-lore-cli}` defeats lore's "unset refuses boot" (already in docs/todo/lore.md).
