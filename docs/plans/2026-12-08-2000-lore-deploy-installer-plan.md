# Lore deploy installer (Swarog + portal behind Caddy)

Status: approved 2026-12-08 (Q1–Q5 as recommended)

Parent: `docs/plans/2026-11-24-0004-lore-integration-roadmap-plan.md` (between Step 12 and 12b; the live check of
Step 12 runs on the host this plan deploys).

## Context

**Requested outcome (owner, 2026-12-08):** "trzeba zrobic deployment na hetzner. czyt trzeba przygotowwac nowy
instalator … Napewno swwarog z modulami ktore sa potrzbne lore. Reszta nie poinna byc dodana. I portal. … instaltor
powwinien sie tez pytac o adres swaroga/lore. Zkladamy ze lore juz bedzie gdzies zainstalowany, wiec musi tylko
wiedziec jak sie polaczyc z backendem." Then: "1-7 ok, pelny redeploy. Narazie uzyjemy istniejacego postgresa.
Instalator powinien byc prosty. wlaczasz, instaluje sie (ewentualnie zadaje pytanie) i jest skonfigurowane portal +
swarog i dziala." Domains `lore.arcx.dev` (portal) and `swarog.arcx.dev` (Swarog); fresh database, no migration.

**Owner decisions (2026-12-08, memory `lore-hetzner-deploy-decisions`):**
1. Caddy on 80/443 with automatic Let's Encrypt; Swarog and the portal listen on 127.0.0.1 only.
2. Two subdomains: `lore.arcx.dev` → portal; `swarog.arcx.dev` → Swarog (API, `/admin`, `/accounts/oidc`,
   `lore.user.v1` gRPC).
3. Native systemd units, no Docker for Swarog or the portal.
4. Prompts: the two domains, loreserver's gRPC address (plus optional CA file), the first admin login; everything
   else is derived.
5. The installer creates the OIDC clients itself.
6. Postgres is not installed; an existing one is used.
7. Full redeploy of the Hetzner host (DNS: A `lore` and `swarog` → 159.69.137.186, grey cloud).

**Exclusions:** Postgres install or tuning; Docker or Compose; the split topology (the installer is a monolith
installer, like `native-install.sh`; every module still boots as its svc, unchanged); loreserver install or its
certificate (Lore is "already installed somewhere"; the installer prints the loreserver settings to apply); the
loreserver service client (`docs/reference/lore.md` "The Lore service client"; not configured on the host today);
apt support for Caddy beyond the release binary (the binary path covers both); the C# client; weles.

### Verified facts the plan rests on

Installer today (`scripts/native-install.sh`, `scripts/lib/{env,modules,tls}.sh`):
- Flow: preflight (systemd, curl, sudo, `cc`, rustup; local PG ≥14 via `sudo -u postgres psql`, `:84-104`) →
  module selection (`:106-114`) → build `server` with `--no-default-features --features $SWAROG_FEATURES` and
  `adminctl` (`:131-135`) → user `swarog`, `/etc/swarog` (750), env file (600) → role/db via psql stdin (`:151-176`)
  → TLS files required (`:178-182`) → binaries to `/opt/swarog/bin` by rename (`:184-190`) → unit rewritten every run
  with `CAP_NET_BIND_SERVICE` (`:192-225`) → HTTPS-only `/readyz` wait on 443 (`:227`, `tls.sh:54-75`) → `adminctl
  create-user --password-stdin` (`:229-236`).
- `swarog_env_write` (`env.sh:68-152`) writes once under `noclobber`/`umask 077` and never rewrites
  (`:104-107`); it writes `PORT=:443`, `TLS_MODE=files`, `PLAYER_EDGE_ADDR=:9100`, the issuer from `<host>`,
  `LORE_LOGIN_AUDIENCE=lore-cli` and, with `--lore-audience`, `LORE_AUDIENCE`/`LORE_RESOURCE_TEMPLATE`/
  `LORE_ROOT_DOMAINS`. It never writes `TRUSTED_PROXY_CIDRS` or the bridge variables. Tested by
  `scripts/tests/modules_test.sh` (bash, no root or cargo).
- `cmd/server/Cargo.toml:37-38`: `profile-lore = lore, review, audit, notifications` on top of the always-built base
  (metrics, admin, gateway, accounts, apikeys, scheduler, authz). No mail.

Running behind a proxy (no code change needed):
- `PORT` accepts `IP:port` (`core/app/src/config.rs:166-176`); `TLS_MODE` unset/blank = off, plain HTTP
  (`core/app/src/tls.rs:94-96`); plain HTTP is served by `serve_http` through axum-server with connect info
  (`core/app/src/serve.rs:51-97`).
- The player QUIC front always starts in `cmd/server` (`main.rs:75,97`); `PLAYER_EDGE_ADDR=127.0.0.1:9100` keeps it
  local; with TLS off it uses a dev-CA leaf and warns (`tls.rs:205-221`).
- Issuer and discovery URLs come only from `ACCOUNTS_OIDC_ISSUER` (`modules/accounts/src/discovery.rs:27-40`; path
  must be exactly `/accounts/oidc`, `signing_keys.rs:138-160`); nothing reads `X-Forwarded-Proto/Host`. Cookies stay
  `Secure` (the browser sees https only).
- `TRUSTED_PROXY_CIDRS` is read by the rate limiter (`core/app/src/boot.rs:552`), admin (`core/admin/src/lib.rs:252`)
  and accounts (`modules/accounts/src/lib.rs:2344`); the portal reads `PORTAL_TRUSTED_PROXIES`.
- `lore.user.v1` is mounted on the monolith router (`modules/lore/src/lib.rs:291`) and is dialed with HTTP/2. That the
  plain listener accepts h2c prior knowledge is **a hypothesis** (`docs/reference/lore.md:29`,
  `tools/splitproof/src/lore_user_checks.rs:360-368`); Step 4 checks it live with `curl --http2-prior-knowledge`
  before Caddy relies on `reverse_proxy h2c://`.
- Portal: binary `portal` (`portal/Cargo.toml`), `GET /healthz` (`portal/src/main.rs:92`), reads only the CA file
  from disk (`portal/src/lore/channel.rs:78`); env per `docs/reference/lore-portal.md` "Configuration".

OIDC clients and grants:
- No CLI creates a client: `tools/accountsctl` has only `rotate-kek` (`main.rs:28-56`, already depends on the
  `accounts` crate); the only creation path is the admin `create_client` (`modules/accounts/src/admin.rs:1355-1490`:
  grant subset checks, `client_credentials` confidential-only, audience fallback and web-audience refusal, default
  audience only with `client_credentials`, `authorization_code` needs a redirect URI, `longest_token_bytes` cap) →
  `Store::insert_client` (`clients.rs:288`). Ids are generated `c_`+22 (`clients.rs:109-113`); the secret is `cs_`+32
  random bytes, stored as SHA-256 base64url (`secret.rs:12-13,21`). The token-size cap signs a sample token with the
  active signing key (`admin.rs:1440-1445`, `jwt.rs:325-332`), so it needs `ACCOUNTS_SIGNING_KEK` and the issuer.
- The accounts schema exists only after the server's first boot (`migrate`); `native-install.sh` already orders
  adminctl after readiness.
- The portal client needs no authz grant: token exchange is authorised as the user (`web/token.rs:322-328`).
- The bridge (`LORE_GRPC_URL` + `LORE_BRIDGE_CLIENT_ID/SECRET`, needs `LORE_AUDIENCE`;
  `modules/lore/src/bridge.rs:32-34`)
  mints through `ServiceTokens`; a client without a lore global role gets Forbidden (`web/token.rs:475,494-522`).
- authz: `Service::set_global_role` is already `pub` (`modules/authz/src/service.rs:586`); its only blocker for a CLI
  is `require_principal`, which needs the `ClientDirectory` (`service.rs:411-415`). A client's
  stored `principal_kind` is `"client"` (`modules/authz/src/service.rs:52-53`); the first `declare_kind` creates role
  `creator` with the full catalog (`service.rs:876-888`); lore declares kind `lore` in the background of `start`
  (`modules/lore/src/catalog.rs:124-131`), and `/readyz` `lore-catalog` is red until it lands. Role editing is
  `Service`-only, not on the wire; no CLI grants a role.

Clients the deployment needs (`docs/reference/lore.md` "The Lore CLI client", "The event bridge";
`docs/reference/lore-portal.md` "Client registration"):
| Client | Kind | Grants | Audience | Other |
|---|---|---|---|---|
| Lore CLI | public | device_code, refresh_token, token-exchange | `lore-cli` | scope `offline_access`; root domains |
| Lore portal | confidential | authorization_code, refresh_token, token-exchange | `lore-cli` | redirect `https://<lore>/callback`; scope `openid` |
| Lore bridge | confidential | client_credentials | default audience `LORE_AUDIENCE` | authz global role on kind `lore` |

The Hetzner host today (read 2026-12-08): CentOS Stream 10, x86_64, IPv4 only. Swarog runs from `/opt/swarog` (a
repo checkout) as Compose: `swarog-server-1` (443→8080/tcp, 9100/udp) and `swarog-postgres-1` (postgres:17.11-alpine,
user and db `gamebackend`, volume `swarog_pgdata`, 5432 not published). loreserver v0.15.0 is native
(`/opt/loreserver/config/local.toml`, QUIC 41337, gRPC TCP 41339, `SSL_CERT_FILE=/opt/loreserver/swarog-ca-bundle.crt`);
its certificate is self-signed for `IP:159.69.137.186` (until 2029). Its config points at `https://159.69.137.186`.
No Caddy installed; port 80 free. Caddy's latest release is v2.11.9.

## Decisions to confirm (recommendations in bold)

- **Q1 — Event bridge in the installer: yes, when a loreserver gRPC URL is given.** review's merge detection depends on
  it. The installer creates the bridge client and grants it the **built-in `creator` role** globally on kind `lore`
  (full catalog; no new role-editing code). Alternative: a narrower `bridge` role with `read` only — needs a role
  create path in the CLI, more code.
- **Q2 — loreserver certificate: keep the current self-signed IP certificate for now.** The portal and the bridge dial
  `https://159.69.137.186:41339` with `PORTAL_LORE_GRPC_CA_FILE`/`LORE_GRPC_CA_FILE` = a copy of that certificate;
  the Lore CLI keeps dialing `lore://159.69.137.186`, and the clone host shown by the portal is the IP. A Let's
  Encrypt certificate for a loreserver name (e.g. `lore.arcx.dev` reusing Caddy's) is a later, separate change.
- **Q3 — Existing Postgres: the installer takes `--database-url` (or prompts for it) and skips role/db creation.**
  Without it, it keeps the current local-psql path. On Hetzner, Step 4 publishes the existing container on
  `127.0.0.1:5432` and creates a fresh role and database `swarog` in it by hand.
- **Q4 — Caddy from the pinned release binary** (v2.11.9 from GitHub, SHA-512 checked against the release's checksums
  file), with our own `caddy` user and unit, rather than COPR (EL10 support unverified).

- **Q5 — `--lore-audience` in `native-install.sh`/`docker-install.sh`: remove it** (with its env code and test),
  so Lore deployments go through `lore-install.sh` only and two installers cannot derive the Lore env differently.
  Alternative: keep it for a Lore-less-portal host.

## Steps

Each code step is one commit, subject `type(scope): … (lore-deploy-installer step N)`. cargo fmt is unsafe: hand-format,
≤120 columns. One cargo rollout at a time.

### Step 1 — `accountsctl create-client` [opus core-implementer]

Files: `modules/accounts/src/{admin.rs,clients.rs,secret.rs,lib.rs}`, `tools/accountsctl/src/main.rs`, tests.

- (a) Move the admin `create_client` validation (`admin.rs:1378-1457`: grant sets, confidentiality, audience and
  default audience, redirect URIs, root domains, scopes, token-size cap) into one accounts function, e.g.
  `pub async fn create_client(pool, signer, NewClientSpec) -> Result<CreatedClient, ClientRefusal>` exported from the
  accounts crate; the token signer is an argument, so the size cap runs on both paths; the admin handler and the
  CLI both call it, so the two paths cannot drift. The admin page's behaviour and
  messages do not change.
- (b) `accountsctl create-client --name <n> --confidential|--public --grant <g>… --audience <a>
  [--default-audience <a>] [--redirect-uri <u>]… [--root-domain <d>]… [--scope <s>]…` with `DATABASE_URL`,
  `ACCOUNTS_SIGNING_KEK` and `ACCOUNTS_OIDC_ISSUER` (it refuses to run without them; the installer loads `swarog.env`).
  Output on stdout, two lines: `client_id=<id>` and, for a confidential client, `client_secret=<secret>` (the installer
  redirects stdout into a 0600 file; the secret never enters argv or a log). A refusal exits non-zero with the
  module's message.
- (c) `accountsctl client-exists <id>` (exit 0 present, 1 absent) so a re-run can skip creation when the id stored in
  the installer's env file still exists, and create a new client when it does not (fresh DB).
- (d) Tests (local PG, accounts' existing test harness): a valid confidential and a public client round-trip and
  authenticate at `/token` with the printed secret; an invalid spec (confidential with `device_code`, missing redirect
  for `authorization_code`) is refused by the CLI path with the same refusal as the admin path; `client-exists` both
  ways; a spec over the token-size cap is refused. Existing admin create-client tests stay green unchanged.

### Step 2 — `authzctl grant-global` [opus core-implementer]

Files: new `tools/authzctl` (workspace member, place `tools/*`), `modules/authz/src/{service.rs,lib.rs}`, tests.

- (a) No second write path: a variant of the existing `Service::set_global_role` / `write_global_role`
  (`service.rs:586`) that skips only `require_principal` (a CLI has no accounts peer) and keeps the kind, role and
  `refuse_purged` checks; it documents that the caller just created the client. An undeclared kind or unknown role is
  a distinct error ("kind not declared yet").
- (b) `authzctl grant-global --kind <k> --client <id> --role <r>` with `DATABASE_URL`; idempotent (the same role
  again is success); exit codes: 0 done, 3 kind/role not declared yet (the installer retries), other non-zero refusal.
- (c) Tests: grant then `AuthzQuery` sees the client's actions on kind `lore`; repeat is a no-op; undeclared kind →
  exit 3; a granted client's `ServiceTokens` mint for `LORE_AUDIENCE` succeeds where it was Forbidden before.
- archcheck must stay green (a new `tools/*` crate depending on `authz`); if a rule refuses it, stop and report.

### Step 3 — `scripts/lore-install.sh` [opus core-implementer]

Files: new `scripts/lore-install.sh`, `scripts/lib/{env.sh,proxy.sh(new),portal.sh(new)}`, per Q5
`scripts/native-install.sh`, `scripts/docker-install.sh`,
`scripts/tests/lore_install_test.sh` (new). `native-install.sh` behaviour does not change (shared helpers move to
`lib/`; its test stays green).

Usage: `sudo scripts/lore-install.sh [--swarog-domain d] [--lore-domain d] [--lore-grpc-url u] [--lore-grpc-ca f]
[--database-url u] [--acme-email e] [--admin <name>]`. Required: both domains, `--lore-grpc-url` (the portal fails
startup without it, `portal/src/config.rs:107,112`) and `--database-url`; optional: the CA file, the ACME email,
the admin. A required value not given is prompted when stdin is a terminal, else refused. Answers are recorded in
`/etc/swarog/install.conf` (0600) and reused on a re-run.

Flow and invariants:
1. Preflight as `native-install.sh` (systemd, curl, `cc`, rustup) plus ports 80/443 free or held by our caddy
   unit. Postgres ≥14 reachability is checked right after the build (step 2) with `accountsctl`, no host psql.
2. Build (pinned toolchain as today): `server` with `--no-default-features --features profile-lore` (no selection
   prompt; the profile is fixed), `portal`, `adminctl`, `accountsctl`, `authzctl`; install by rename into
   `/opt/swarog/bin`.
3. `/etc/swarog/swarog.env` written once (behind-proxy layout): `DATABASE_URL`, `ACCOUNTS_SIGNING_KEK` (generated),
   `PORT=127.0.0.1:8080`, `PLAYER_EDGE_ADDR=127.0.0.1:9100`, no `TLS_*`,
   `ACCOUNTS_OIDC_ISSUER=https://<swarog>/accounts/oidc`, `TRUSTED_PROXY_CIDRS=127.0.0.1/32,::1/128`,
   `LORE_LOGIN_AUDIENCE=lore-cli`, `LORE_AUDIENCE=https://<swarog>/lore`,
   `LORE_RESOURCE_TEMPLATE=https://<swarog>/lore/repo/{id}`, `LORE_ROOT_DOMAINS=<swarog>,<host of --lore-grpc-url>`,
   `LORE_CLONE_HOST=<host of --lore-grpc-url>`, `ADMIN_DEPLOYMENT_NAME=<swarog>`, `SWAROG_FEATURES=profile-lore`.
   `LORE_AUDIENCE` and `LORE_RESOURCE_TEMPLATE` are always written together (a lone one fails startup,
   `catalog.rs:85-92`). Bridge variables go to a separate `/etc/swarog/bridge.env` (0600), loaded by the unit as an
   optional `EnvironmentFile=-`, because they exist only after Step 6 below. On a re-run, if `install.conf`'s
   domains or gRPC URL differ from what `swarog.env` was written with, the installer refuses and says to wipe
   (`swarog.env` + database) rather than half-rewrite.
4. `swarog.service` without `CAP_NET_BIND_SERVICE`, otherwise the current hardening; start; wait for
   `http://127.0.0.1:8080/readyz` (plain HTTP).
5. Clients via `accountsctl`, each skipped when its id in `/etc/swarog/clients.conf` (0600) still exists
   (`client-exists`): Lore CLI (public, table above, root domains as `LORE_ROOT_DOMAINS`), portal (confidential,
   redirect `https://<lore>/callback`), bridge (confidential, `client_credentials`, default audience
   `LORE_AUDIENCE`). The CLI's stdout goes to a temp file renamed into `clients.conf`'s entry only after exit 0;
   secrets are never echoed. `portal.env` and `bridge.env` are regenerated on every run from `install.conf` +
   `clients.conf`, so a recreated client reaches them.
6. Bridge: `authzctl grant-global --kind lore --client <bridge> --role creator`, retried on exit 3 for up to 2 min;
   write `bridge.env` (`LORE_GRPC_URL`, `LORE_BRIDGE_CLIENT_ID/SECRET`, `LORE_GRPC_CA_FILE` when given, the CA copied
   to `/etc/swarog/lore-ca.pem`); restart Swarog and wait for readiness again.
7. Portal: `/etc/swarog/portal.env` (0600: issuer, client id/secret, redirect, gRPC URL, CA file, clone host,
   `PORTAL_LISTEN_ADDR=127.0.0.1:8081`, `PORTAL_TRUSTED_PROXIES=127.0.0.1,::1`, `PORTAL_DEPLOYMENT_NAME=<lore>`);
   `swarog-portal.service` (user `swarog`, same hardening, `After=swarog.service`); wait for
   `http://127.0.0.1:8081/healthz`.
8. Caddy: binary per Q4 into `/usr/local/bin/caddy` (skipped when that version is already there), user `caddy`,
   unit with `CAP_NET_BIND_SERVICE`, `/etc/caddy/Caddyfile` rewritten every run:
   `<lore> { reverse_proxy 127.0.0.1:8081 }` and, for `<swarog>`, gRPC only over h2c and everything else over
   HTTP/1.1 (WebSocket `/push` cannot cross an HTTP/2 upstream):
   `@grpc path /lore.user.v1.*` → `reverse_proxy @grpc h2c://127.0.0.1:8080`, then `reverse_proxy 127.0.0.1:8080`;
   plus `email` when given. Start; wait until
   `https://<swarog>/readyz` and `https://<lore>/healthz` answer 200 through Caddy (certificate issuance included,
   5 min bound).
9. `adminctl create-user --password-stdin` when `--admin`.
10. Print: the URLs, the firewall advice (80/tcp and 443/tcp only), and the loreserver settings block to apply
    (user_url, jwt_issuer, jwt_audience, jwt_typ, resource_claim, `[server.auth.oidc] client_id` = the Lore CLI id,
    resource_template), plus the `lore login lore://<host>` line.

Re-run: rebuilds, rewrites units and Caddyfile, keeps `swarog.env`, regenerates `portal.env`/`bridge.env`, creates
a client only when its stored id is gone.
Tests (`scripts/tests/lore_install_test.sh`, bash, no root/cargo, like `modules_test.sh`): env derivation for
both domains and a gRPC URL with port; the root-domains and clone-host derivation; the Caddyfile text (gRPC matcher
first); a missing required answer without a terminal is refused; an existing `swarog.env` is left untouched; changed
domains against an existing `swarog.env` are refused; `portal.env` regenerated with a new client id.

### Step 4 — Hetzner redeploy [main session; every host action approved by the owner first]

1. Stop and remove `swarog-server-1` (frees 443/tcp and 9100/udp). Keep `swarog-postgres-1` and its volume.
2. Publish the container on `127.0.0.1:5432` (Compose override in `/opt/swarog`, recreating only the postgres
   container; the volume stays). Create role and database `swarog` fresh in it (`docker exec … psql`, password via
   stdin). The old `gamebackend` database stays untouched until the owner says to drop it.
3. Confirm loreserver's TLS certificate path in `local.toml` and its SAN (`openssl x509 -noout -ext
   subjectAltName`, expected `IP:159.69.137.186`) before using it as the CA file. Update the checkout in
   `/opt/swarog` to this plan's commit; run `scripts/lore-install.sh` with the two domains,
   `--lore-grpc-url https://159.69.137.186:41339 --lore-grpc-ca /opt/loreserver/certs/swarog-cert.pem`, the
   `--database-url`, and `--admin`.
4. Before Caddy relies on it: `curl --http2-prior-knowledge http://127.0.0.1:8080/readyz` on the host (the h2c
   hypothesis). If it fails, stop and report.
5. Apply the printed loreserver settings to `/opt/loreserver/config/local.toml` (backup first) and restart
   `loreserver`. Check that `SSL_CERT_FILE`'s bundle trusts Let's Encrypt (loreserver now calls
   `https://swarog.arcx.dev`); if not, append the system bundle.
6. Live checks: `https://swarog.arcx.dev/admin` login; `https://lore.arcx.dev` sign-in → repository list;
   `lore login lore://159.69.137.186` from the owner's machine and a clone; `/readyz` with `lore-bridge` green;
   `lore-catalog` green.

### Step 5 — Docs [sonnet docs-writer]

`docs/reference/lore-deploy.md` (new: the installer, its prompts, files, units, Caddy, re-run, the loreserver block);
`docs/reference/lore.md` "Install and login" points at it; `lore-portal.md` "Client registration" names the CLI
path; `docs/reference/hetzner-deploy-checklist.md` names the new layout; the accountsctl and authzctl commands in
their tool headers; feature-tracker row. Memory `hetzner-installer-test-host` updated after Step 4 (main session).

## Execution notes

- Step 1: 58e8cc84 + ef941926 (review follow-up). Accepted change: the admin page now answers a form-decoding error
  (confidential flag, grant/scope picks, device-code lifetime) before the other field checks, so which error shows
  differs only when several fields are bad.
- Step 2: 40c2838b. The "ServiceTokens mint flips from Forbidden" check needs accounts and authz together; it is
  proven live in Step 4.6 (`lore-bridge` green), not by a unit test. 0dc46898 moves authzctl's tests into
  `src/tests.rs` so the testdb drift gate sees them.
- Step 3: 56c8f428 + 0281267a (review follow-up; second review ACCEPT). The stale `--lore-audience` paragraph in
  `docs/reference/lore.md:98-101` is deleted in Step 5.
- Step 4: live redeploy on the Hetzner host. Errata: loreserver's gRPC is plaintext `http://127.0.0.1:41337`, not
  `https://` 41339 (41339 is its HTTP health port). f57352b4 + 69a7674a add portal request and Not-found logging;
  ae903748 fixes the portal sending a bare id as the exchange resource (`PORTAL_LORE_RESOURCE_TEMPLATE`).

## Verification

- Steps 1–2: the new tests plus the existing `accounts` and `authz` crate suites, `archcheck`, one rollout at a time.
- Step 3: `bash scripts/tests/lore_install_test.sh` and `bash scripts/tests/modules_test.sh`; `bash -n` on the scripts.
- Step 4 is the live proof (monolith; the installer is monolith-only by design, as `native-install.sh`).
- Workspace suite once before Step 4 (code steps changed accounts and authz).

## Risks

- h2c on the plain listener is documented (`lore.md:29`) and dialed by splitproof, but not checked behind Caddy;
  Step 4.4 checks it first.
- Writing an authz global role from a CLI skips the `ClientDirectory` check; acceptable because the installer created
  the client seconds earlier, and authz's `client.deleted` purge still applies.
- `ACCOUNTS_SIGNING_KEK` is generated once; deleting `swarog.env` without a fresh database breaks boot (as today).
- loreserver's trust bundle may not include Let's Encrypt's root (Step 4.5).
