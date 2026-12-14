# Tracker F1.15: deploy

Status: approved (owner 2026-12-14)

## Context

Roadmap revision 6, decision L (owner 2026-12-14): F1.14 split proof → **F1.15 deploy** → F1.16 Swarog in Lore, see [the roadmap](2026-12-10-1436-agent-tracker-roadmap-plan.md) section F1.15.

**Requested outcome (owner, 2026-12-14):** "zrobimy ten deployment jak nalezy. Czyli przez instalator. Nowa baza danych, zainstalowana natywnie, monolit. Nie instaluj recznie (poza baza danych), skrypt instalacyjny powinien zostawic dzialajcy backend w odpowiednim profilu."
Plus F1.15 roadmap goals: deploy `profile-lorehub` (with tracker, review, lorehub, audit, notifications and widened `lore-portal` apikeys policy) on the test host (`ssh hetzner`, `159.69.137.186`), create agent accounts per role (implementer, reviewer) with dedicated per-role API keys, and configure local `tracker` CLI profiles for the owner and both agents.

**Closed owner decisions (2026-12-14):**
1. **Native PostgreSQL on port 5432:** Stop the old Docker container `swarog-postgres-1` (keeping its container/volume data untouched) so native `postgresql.service` binds `127.0.0.1:5432` with a brand-new `swarog` role and database.
2. **`--lore-clone-host` flag in `scripts/lore-install.sh`:** Add an optional `--lore-clone-host <host>` flag (with tests in `scripts/tests/lore_install_test.sh`) so `lore-install.sh` writes `LOREHUB_CLONE_HOST=swarog.arcx.dev`, `PORTAL_CLONE_HOST=swarog.arcx.dev`, and `LORE_ROOT_DOMAINS=swarog.arcx.dev` directly without post-install hand-edits to `swarog.env` / `portal.env` and without breaking re-runs.

**Explicit exclusions:**
- No manual installation or manual service/env wiring of Swarog, Portal, or Caddy — only native PostgreSQL provisioning is done before running `scripts/lore-install.sh` (plus applying the printed `LORE_CLI` `client_id` to external `loreserver` and post-install account/CLI provisioning).
- No split-topology deployment (`cmd/*-svc`), no changes to `weles/` (decision D), no C# client work, no new goldens or `verifyctl` run (decision F: already completed in F1.14).
- Leave untouched on `ssh hetzner` (`memory/hetzner-test-host.md:26`): `p4d` (1666), `forgejo` (3000), the old `/opt/swarog` compose tree and old Docker DB data, `inet swarog_loadgen`, and `/opt/swarog-loadgen`.

### What exists (verified by research, 2026-12-14)

- **Monolith profile:** `cmd/server/Cargo.toml:21,38` defines `profile-lorehub = ["lorehub", "review", "tracker", "audit", "notifications"]` on top of base `metrics, admin, gateway, accounts, apikeys, scheduler, authz`. There is no `profile-lore` feature.
- **Installer (`scripts/lore-install.sh:1-495`):**
  - Builds `server` with `--no-default-features --features profile-lorehub` separately from `portal`, `adminctl`, `accountsctl`, `authzctl`, `apikeysctl` (`:215-216`) and installs them to `/opt/swarog/bin` (`:223`).
  - Checks PostgreSQL >= 14 via `accountsctl check-db` (`:219-221`) — does not install PostgreSQL or create roles/DBs.
  - Writes `/etc/swarog/swarog.env` once (`scripts/lib/env.sh:226-270`), `/etc/swarog/install.conf` (`scripts/lib/portal.sh:54-60`), `/etc/swarog/clients.conf` (5 OIDC clients: `LORE_CLI`, `PORTAL`, `BRIDGE`, `PUBLIC`, `TRACKER_CLI`, `:323-336`), `/etc/swarog/bridge.env` (`:360-361`), `/etc/swarog/portal.env` (`:442-443`), and `/etc/swarog/tracker-cli.key` (`:437`).
  - Creates/widens all 4 API key roles (`:411-428`): `lore-portal` (`SWAROG_PORTAL_API_POLICY` in `scripts/lib/portal.sh:133`, already includes all F1.13 tracker + public ops), `tracker`, `agent-implementer`, and `agent-reviewer` (`scripts/lib/tracker.sh:12,17-18`), all pinned against contracts by `tools/apikeysctl/src/tests.rs:186-349`.
  - Configures systemd units `swarog.service` (`After=postgresql.service`, `:261`), `swarog-portal.service` (`:445`), and `swarog-caddy.service` (`:460`), and waits for `127.0.0.1:8080/readyz`, `127.0.0.1:8081/healthz`, OIDC discovery, and `https://<lore-domain>/healthz` (`:268,451,470-474`).
- **Clone-host limitation (`scripts/lore-install.sh:131-144`, `scripts/lib/env.sh:206-218,276-292`, `scripts/lib/portal.sh:54-83`):**
  - `lore_host` is currently derived exclusively from `--lore-grpc-url` (`swarog_grpc_url_host`). When `loreserver` runs locally (`http://127.0.0.1:41337`), the installer writes `LOREHUB_CLONE_HOST=127.0.0.1`, `PORTAL_CLONE_HOST=127.0.0.1`, and `LORE_ROOT_DOMAINS=swarog.arcx.dev,127.0.0.1`. Hand-editing them to `swarog.arcx.dev` causes subsequent `lore-install.sh` re-runs to fail in `swarog_env_check_proxied`.
  - Also `scripts/lib/portal.sh:244` still references `docs/reference/lore.md` instead of `docs/reference/lorehub.md`.
- **Stale config files on fresh DB (`scripts/lore-install.sh:147-154,414-438`, `docs/reference/lore-deploy.md:99-103`):**
  - Existing `/etc/swarog/{swarog.env,install.conf,clients.conf,portal.env,tracker-cli.key,bridge.env}` from the old Docker DB would block changing `DATABASE_URL` and silently keep stale `PORTAL_API_KEY` / `tracker-cli.key` secrets that do not exist in the new DB. Moving `/etc/swarog` aside to a timestamped backup directory before running `lore-install.sh` gives a clean first-install run.
- **Tracker global role (`api/tracker/api/src/lib.rs:25,36,53`, `modules/tracker/src/catalog.rs:26`, `modules/tracker/src/service.rs:373`, `modules/authz/src/admin.rs:50,290-297`):**
  - Creating a tracker project (`tracker.create`) requires the global `"create-project"` action on authz kind `"tracker"`, granted by built-in global role `"project-creator"`. `authzctl grant-global` only supports `--client <id>` (`tools/authzctl/src/main.rs:60-71`), so user global roles are granted via the admin portal (`/admin` → Authz → `tracker` → Global tab).
- **Agent roles & CLI profiles (`docs/reference/tracker-cli.md:216-240`):**
  - `lore-install.sh` creates the `agent-implementer` and `agent-reviewer` roles with zero keys; the operator mints one key per role (`apikeysctl create-key --role agent-implementer` / `agent-reviewer`), creates two agent accounts (`tracker agent create`), issues sessions (`tracker agent session <agent> --profile <p> --lore-client <LORE_CLI_CLIENT_ID>`), and replaces each inherited key (`tracker --profile <p> profile set-key < <key-file>`).

### Overlap: why not extend or replace X

- **`scripts/native-install.sh`:** Provisions a local Postgres `swarog` role/DB, but deploys a standalone TLS monolith with no `portal`, no Caddy, no `bridge.env`, no OIDC clients, and no `apikeys` roles. Why not use it: `scripts/lore-install.sh` is already the authoritative Lore+Portal+Tracker monolith installer tested by `scripts/tests/lore_install_test.sh` and `tools/apikeysctl`.
- **Extending `scripts/lore-install.sh` and `scripts/lib/portal.sh`:** Adding `--lore-clone-host` directly to `lore-install.sh` and `swarog_install_conf`/`swarog_check_answers` eliminates the manual `swarog.env`/`portal.env` workaround while remaining 100% backwards-compatible when `--lore-clone-host` is omitted.

## Steps

### Step 1: Add `--lore-clone-host` to `scripts/lore-install.sh` and tests [core-implementer, flash, mechanical]

- **Touches:** `scripts/lore-install.sh`, `scripts/lib/portal.sh`, `scripts/tests/lore_install_test.sh`, `docs/reference/lore-deploy.md`.
- **Why now:** Must land in `HEAD` before archiving sources to `/opt/swarog-src` and running the installer in Step 2, so the installer leaves a working backend with `swarog.arcx.dev` without any manual env edits.
- **How:**
  1. In `scripts/lore-install.sh`:
     - Add optional flag `--lore-clone-host h` (usage header + option parser; missing value exits 2 via `usage`).
     - Resolve `lore_host`: flag value if given, else `$(recorded LORE_CLONE_HOST)` from `install.conf`, else `swarog_grpc_url_host` derived from `$grpc_url` (keep calling `swarog_grpc_url_host` on `$grpc_url` unconditionally so invalid `--lore-grpc-url` is still rejected).
     - Lowercase `lore_host` (`lore_host="${lore_host,,}"`) and validate with `swarog_root_domain_ok "$lore_host"` (refuse with a clear error naming `--lore-clone-host` if invalid).
     - Pass `"$lore_host"` to `swarog_check_answers`, `swarog_env_check_proxied`, `swarog_env_write_proxied`, `swarog_install_conf`, `swarog_portal_env`, and the final `lore login lore://$lore_host` hint.
  2. In `scripts/lib/portal.sh`:
     - Extend `swarog_install_conf` to accept optional 6th argument `${6:-}` (`lore_clone_host`, `set -u` safe for existing 5-arg callers) and write `LORE_CLONE_HOST=$6` when non-empty (so re-runs without flags reuse it from `install.conf`).
     - Extend `swarog_check_answers` to accept optional 5th argument `${5:-}` (`lore_host`, `set -u` safe for existing 4-arg callers): when `lore_host` is given, if `LORE_CLONE_HOST` is recorded in `install.conf`, require it to equal `lore_host`; if `LORE_CLONE_HOST` is absent in an older `install.conf`, derive the recorded host from recorded `LORE_GRPC_URL` via `swarog_grpc_url_host` and require it to equal `lore_host` (preserves immutability on legacy `install.conf`).
     - Fix stale comment in `scripts/lib/portal.sh:244` (`docs/reference/lore.md` → `docs/reference/lorehub.md`).
  3. In `docs/reference/lore-deploy.md`: document `--lore-clone-host` in the flags table and note that it defaults to `--lore-grpc-url`'s host.
  4. **Tests (`scripts/tests/lore_install_test.sh`):**
     - `--lore-clone-host` without a value exits 2; `--help` mentions `--lore-clone-host`.
     - `swarog_install_conf` + `swarog_check_answers` with explicit `LORE_CLONE_HOST` (passes when matching, refuses when changed, and legacy `install.conf` without `LORE_CLONE_HOST` still passes when `lore_host` matches `LORE_GRPC_URL`'s host and refuses when changed).
     - `swarog_proxied_lore_env` / `swarog_env_write_proxied` / `swarog_env_check_proxied` when `lore_host == swarog_domain` (`LORE_ROOT_DOMAINS=swarog.example`, `LOREHUB_CLONE_HOST=swarog.example`).
- **Verification:** Run `bash scripts/tests/lore_install_test.sh` and `cargo test -p apikeysctl` (via `build-runner` `flash_lite`).

### Step 2: Provision native PostgreSQL on `ssh hetzner` and run `scripts/lore-install.sh` [main]

- **Touches:** Live host `ssh hetzner` (`159.69.137.186`); no repo files edited.
- **Why now:** Depends on Step 1 being committed so `git archive HEAD` carries `--lore-clone-host`. Must complete before Step 3 creates accounts and CLI profiles against the new database.
- **How:**
  1. **Pre-flight & stop old stack (per owner decision 1):**
     - Inspect running units and Docker containers (`systemctl is-active swarog swarog-portal swarog-caddy loreserver postgresql`, `docker ps --filter name=swarog-postgres-1`, `ss -ltnp | grep 5432`).
     - Stop `swarog.service`, `swarog-portal.service`, `swarog-caddy.service`, and `docker stop swarog-postgres-1` (do **not** remove `swarog-postgres-1` or its volumes; leave `p4d`, `forgejo`, `/opt/swarog`, and `swarog_loadgen` untouched).
  2. **Provision native PostgreSQL 14+ on `127.0.0.1:5432`:**
     - Install `postgresql-server` (and `postgresql-contrib` if `pg_trgm` is packaged separately on CentOS Stream 10 — verify `SELECT available_version FROM pg_available_extensions WHERE name = 'pg_trgm'` after start!).
     - Initialize cluster if not yet initialized (`postgresql-setup --initdb`), configure `password_encryption = scram-sha-256` and `127.0.0.1/32 scram-sha-256` in `pg_hba.conf`, enable and start `postgresql.service`.
     - Generate a strong random password (never printed to stdout/logs), create native role `swarog` (`LOGIN PASSWORD ...`) and database `swarog` (`OWNER swarog`), and verify `pg_trgm` is available in `swarog` DB.
  3. **Archive old `/etc/swarog` and sync `/opt/swarog-src`:**
     - Move existing `/etc/swarog` to `/etc/swarog.docker-backup-<YYYYMMDDHHMMSS>` so `lore-install.sh` performs a clean first install against the new native DB (fresh `ACCOUNTS_SIGNING_KEK`, OIDC clients, `PORTAL_API_KEY`, `tracker-cli.key`).
     - Sync `/opt/swarog-src` from local `HEAD` (`git archive HEAD | ssh hetzner "rm -rf /opt/swarog-src.new && mkdir -p /opt/swarog-src.new && tar -x -C /opt/swarog-src.new && rm -rf /opt/swarog-src && mv /opt/swarog-src.new /opt/swarog-src"`).
  4. **Run the installer:**
     - Run as root with cargo/rustup on `PATH` (`PATH="/root/.cargo/bin:$PATH" /opt/swarog-src/scripts/lore-install.sh --swarog-domain swarog.arcx.dev --lore-domain lore.arcx.dev --lore-grpc-url http://127.0.0.1:41337 --lore-clone-host swarog.arcx.dev --database-url "$DATABASE_URL" --default-global-role repo-creator`, reading `DATABASE_URL` from a mode-600 temp file on the host, deleted immediately after; never echoed).
     - Confirm installer exits 0, `swarog.service` (`profile-lorehub`), `swarog-portal.service`, and `swarog-caddy.service` are active.
  5. **Admin account & `loreserver` OIDC update:**
     - Create admin user using `/opt/swarog/bin/adminctl create-user` with the existing `/root/swarog-admin.pw` (if present) or a freshly generated password stored in `/root/swarog-admin.pw` (mode 600).
     - Update `[server.auth.oidc]` `client_id` in `/opt/loreserver/config/local.toml` to the new `LORE_CLI_CLIENT_ID` from `/etc/swarog/clients.conf` and restart `loreserver.service`.
  6. **Live smoke checks:**
     - `curl -fsS http://127.0.0.1:8080/readyz` is 200 OK with `lorehub-bridge` green.
     - `curl -fsS https://lore.arcx.dev/tracker` is 200 OK (proves Caddy → Portal → `PORTAL_API_KEY` → widened `lore-portal` policy → `tracker.publicProjects` end-to-end).
     - Confirm `/etc/swarog/swarog.env` has `SWAROG_FEATURES=profile-lorehub`, `LOREHUB_CLONE_HOST=swarog.arcx.dev`, `LORE_ROOT_DOMAINS=swarog.arcx.dev`, and `/etc/swarog/portal.env` has `PORTAL_CLONE_HOST=swarog.arcx.dev`.

### Step 3: Provision owner account, agent accounts, agent API keys and local CLI profiles [main]

- **Touches:** Live host `ssh hetzner` (user/agent accounts, global `tracker` role, per-role API keys) and local workstation `tracker` CLI config; no repo files edited.
- **Why now:** Depends on Step 2 leaving a live backend with fresh DB, OIDC clients, and `tracker`/`agent-implementer`/`agent-reviewer` roles.
- **How:**
  1. **Owner user account:** Create the owner's non-admin user account on the fresh DB (via temporary `ACCOUNTS_OPEN_REGISTRATION=1` systemd drop-in, temporary `test-register` apikeys role/key allowing `accounts.register`, and temporary public `password`-grant OIDC client `test-register`, then `POST /accounts/register`, per `memory/hetzner-test-host.md:23`; immediately remove the systemd drop-in, restart `swarog`, revoke/delete the temporary `test-register` key/role and OIDC client). Grant the owner global role `project-creator` on authz kind `tracker` via the admin portal (`https://swarog.arcx.dev/admin` → Authz → `tracker` → Global tab, `modules/authz/src/admin.rs:50,290-297`, so F1.16 can create `SWG` without extra setup; `LOREHUB_DEFAULT_GLOBAL_ROLE=repo-creator` already grants `repo-creator` on `lorehub`).
  2. **Owner CLI profile:** Build `tracker-cli` locally if needed (`cargo build -p tracker-cli` via `build-runner` `flash_lite`), copy `/etc/swarog/tracker-cli.key` securely to the local workstation (never printed), add the owner profile (`tracker profile add <owner> --gateway https://swarog.arcx.dev --api-key-file <local-key> --client-id <TRACKER_CLI_CLIENT_ID>`), and complete `tracker login` (and `lore login lore://swarog.arcx.dev`) with the owner.
  3. **Agent accounts & role API keys (`docs/reference/tracker-cli.md:216-235`):**
     - Create two agent accounts as the owner: `tracker agent create` for `implementer` and `reviewer`.
     - On `ssh hetzner`, mint one key under `agent-implementer` and one under `agent-reviewer` via `apikeysctl create-key --name agent-implementer-<ts> --role agent-implementer --out <tmp>` and `apikeysctl create-key --name agent-reviewer-<ts> --role agent-reviewer --out <tmp>`, transfer both files securely to the workstation, and delete the remote temp files.
     - Issue sessions and replace inherited keys:
       - `tracker agent session <impl> --profile <impl-profile> --lore-client <LORE_CLI_CLIENT_ID>` + `tracker --profile <impl-profile> profile set-key < <impl-key-file>`
       - `tracker agent session <rev> --profile <rev-profile> --lore-client <LORE_CLI_CLIENT_ID>` + `tracker --profile <rev-profile> profile set-key < <rev-key-file>`
     - Remove local temporary key files after `profile set-key` stores them.
  4. **Verify:**
     - `tracker profile list` — confirms owner, implementer, and reviewer profiles exist and neither agent profile is marked inherited.
     - `tracker --profile <owner> agent list` — confirms owner auth + `tracker` API key and lists both created agents.
     - `tracker --profile <impl-profile> mine` — confirms implementer auth + `agent-implementer` API key (`tracker.myClaims`).
     - Verify `agent-reviewer` token + `agent-reviewer` API key with a `POST https://swarog.arcx.dev/tracker/projects/list` smoke call (since `SWAROG_AGENT_REVIEWER_API_POLICY` in `scripts/lib/tracker.sh:18` includes `tracker.list` without `accounts.*` or `tracker.myClaims`, and `tracker-cli` has no standalone project-list subcommand).

### Step 4: Update roadmap, docs and host memory [docs-writer, flash]

- **Touches:** `memory/hetzner-test-host.md`, `docs/plans/2026-12-10-1436-agent-tracker-roadmap-plan.md`, `docs/roadmap/feature-tracker.md`, `docs/todo/lorehub.md`, `docs/todo/tracker.md`, `docs/todo/tracker-done.md`.
- **Why now:** After Step 2 and Step 3 are live-verified so docs and host memory record the real post-deploy state.
- **How:**
  - Update `memory/hetzner-test-host.md` (and mirror per `memory-backup` skill): record native `postgresql.service` on `5432` (replacing `swarog-postgres-1` which stays stopped with data preserved), remove the `lore-install.sh` re-run workaround now that `--lore-clone-host swarog.arcx.dev` is stored in `install.conf`, and record the new owner/agent profile setup.
  - Mark **F1.15 Deploy** done in `docs/plans/2026-12-10-1436-agent-tracker-roadmap-plan.md`, `docs/roadmap/feature-tracker.md`, `docs/todo/tracker.md`, and `docs/todo/tracker-done.md`.
  - Close the `lore-install.sh` `LOREHUB_CLONE_HOST` re-run item in `docs/todo/lorehub.md`.
