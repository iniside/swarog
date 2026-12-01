# Lore live test on hetzner, monolith via Docker (lore roadmap step 7)

Status: approved (owner, 2026-12-01)

Parent: `docs/plans/2026-11-24-0004-lore-integration-roadmap-plan.md` (Step 7).

## Context

**Requested outcome (owner, 2026-12-01):** "ok przejdzmy teraz do realnego testu, instalatora i dockera.
punkt 7, narazie ograniczmy tylko do monolitu". Roadmap Step 7 is run against the real loreserver
v0.14.0 on `ssh hetzner` (159.69.137.186). Swarog is installed there with Docker (`compose.yaml`), in the
monolith only.

**Owner decisions already taken (2026-12-01):**
- The installer is Docker-based.
- Swarog replaces `arc-lore-auth` (systemd, ports 8080/8443) and `arcloreweb` (port 41380); both may be removed.
- Lore data on the host is disposable.
- No domain yet: bare IP with a self-signed certificate (SAN = IP), `TLS_MODE=files`.
- Weles is not tested.
- The split topology is out of scope here.

**Exclusions:**
- loreserver is never modified (configuration only).
- p4d (1666) and forgejo (3000) are not touched.
- No Weles.
- No split.

### Verified facts the plan rests on

Lore paths are relative to the v0.14.0 checkout.

**loreserver configuration**
- **Keys:** come from `lore-server/src/settings.rs:394-484`.
  - `[server.auth]`: `jwt_issuer`, `jwt_audience`, `jwt_typ`, `resource_claim`.
  - `[server.auth.oidc]`: `client_id`, `scopes`, `resource_template`.
  - `user_url` lives in `[environment.endpoint]` (`:200`).
- **`auth_url` must go:** with it set, the server picks the old auth service.
- **JWKS:** without `[server.auth.jwk]` the key set comes from the issuer's discovery (`auth/jwk.rs:68`).
- **Catalog:** with `repository_catalog*` unset and `user_url` set, listings go to the user service
  (`repository_catalog.rs:387`).
- **Claim defaults already match Swarog:** `resource_id`, `permission` and `urc-{id}` (`auth/jwt.rs:49`;
  `api/authz/api/src/lib.rs:258`; `modules/lore/src/catalog.rs:44`).

**Lore CLI and Swarog's OIDC endpoints**
- **Where the CLI learns its settings:** issuer, `client_id`, scopes and the template come from the server's
  environment endpoint.
- **Scope:** `/device_authorization` always adds `offline_access` (`lore-transport/src/auth/oidc/device.rs:42,68`).
- **Swarog refuses unlisted scopes:** a scope the client does not list gets `invalid_scope`
  (`modules/accounts/src/web/device.rs:92-95`). So the CLI client must list `offline_access`.
- **The exchange is accepted:** it sends no `scope`, so Swarog accepts it (`web/token.rs:304`).

**TLS and transport**
- **Trust:** loreserver and the CLI trust the webpki roots plus the OS store (`lore-transport/src/tls.rs:79-104`).
- **No plain http:** it is refused except on loopback.
- **The monolith serves gRPC on its TLS port:** the TLS front advertises ALPN `h2` (`core/app/src/lib.rs:1589`)
  and serves the whole router on `PORT`. The monolith registers lore (`cmd/server/src/lib.rs:69`).

**Compose and image**
- **Container port:** compose publishes container port 8080 only. The TLS front listens on that same port,
  so host 443 maps to container 8080.
- **Missing passthrough:** compose does not pass `LORE_AUDIENCE`, `LORE_RESOURCE_TEMPLATE` or `LORE_ROOT_DOMAINS`.
- **Seeding:** the secure variant seeds nothing.
- **Readiness:** `/readyz` stays red until `MAIL_PROVIDER` and `MAIL_FROM` are set (README, "Run with Docker").
- **The image builds without protoc:** `vendor/lore-wire` ships generated code and has no build script.

**Swarog setup is all doable in the portal**
- **CLI device client:** Clients page, `modules/accounts/src/admin.rs:377`.
- **Players:** Players page, `:1170`.
- **Roles and grants:** Access control page.
- **Resource server:** declared from environment at lore `init` (`modules/lore/src/lib.rs:148`).
- **Who calls `user_url`:** loreserver forwards the caller's own token there. It has no client secret of its
  own, so no service client is needed for this test.

### Hypotheses the live run settles (not code-verified)
- **H1, login-token audience.** Repository create and list send the CLI login token itself
  (`oidc/mod.rs:289`), so `jwt_audience` must also accept `lore-cli`.
- **H2, `SSL_CERT_FILE`.** It may replace the OS store, so the plan installs the certificate into the
  system trust instead: CentOS `/etc/pki/ca-trust/source/anchors` + `update-ca-trust`.
- **H3, certificate shape.** webpki may refuse a self-signed certificate with `CA:TRUE` as an end-entity
  certificate. Generate it with `basicConstraints=CA:FALSE`, `subjectAltName=IP:159.69.137.186` and
  `extendedKeyUsage=serverAuth`.
- **H4, the `lore` CLI on the host.** It may already exist on hetzner; if not, the v0.14.0 CLI is built
  there. Running the CLI on the host avoids certificate trust on Windows; only the browser that approves
  the device code sees a certificate warning.

## Steps

**Step 1: Compose passthrough and the Docker installer script.** `[sonnet]` core-implementer, effort medium.

*compose.yaml*
- Pass `LORE_AUDIENCE`, `LORE_RESOURCE_TEMPLATE` and `LORE_ROOT_DOMAINS` as bare names (no `:-default`).
  A blank value must not silently become a default (`docs/todo/lore.md` known problem).
- Add an `admin-seed` service under compose profile `seed`. It runs `adminctl create-user` with
  `ADMINCTL_PASSWORD` passed by name, so it is never stored in a file. It uses the pattern of
  `compose.dev.yaml`, but the secure variant's `up` does not run it.

*`scripts/docker-install.sh`* (POSIX bash, Linux host). It never overwrites an existing `.env` or certificate.
- Check `docker compose version`.
- Create `.env` if missing, mode `600`, with:
  - a random `SWAROG_DB_PASSWORD` (URL-safe);
  - a random 32-byte base64 `ACCOUNTS_SIGNING_KEK`;
  - `SWAROG_BIND=0.0.0.0`, `SWAROG_HTTP_PORT=443`;
  - `LORE_LOGIN_AUDIENCE=lore-cli` (must equal the CLI client's audience: the exchange checks the subject
    token against it, `modules/accounts/src/web/token.rs:304-307`);
  - `TLS_MODE=files`, `TLS_CERT_PATH=/tls/cert.pem`, `TLS_KEY_PATH=/tls/key.pem`;
  - `ACCOUNTS_OIDC_ISSUER=https://<host>/accounts/oidc`;
  - `MAIL_PROVIDER=log`, `MAIL_FROM`.
  The public host (IP or name) is a required argument. The `LORE_*` lines are written only when
  `--lore-audience` is given; the template and root domain are derived from the host.
- With `--self-signed` and no `tls/cert.pem`, create the certificate per H3 (openssl); `tls/key.pem` is mode
  `0600` owned by uid 65532.
- Run `docker compose build`, then `up -d`.
- Wait for `/readyz` over https, `curl --cacert tls/cert.pem`.
- Optionally seed one admin: `--admin <name>`, password prompted with no echo.

*README "Run with Docker"*: a short paragraph on the script.

*Done when:*
- `bash -n` passes.
- `docker compose config` renders, with and without `--profile seed`.
- No cargo run is needed: the step touches no Rust.

**Step 2: Host preparation.** `[main session]`, owner-approved host actions only.
1. **Back up the loreserver files:** `/opt/loreserver/config` and `/opt/loreserver/auth-ca-bundle.crt`, to
   `*.pre-swarog`.
2. **Stop and disable the replaced services:** `arc-lore-auth` and `arcloreweb`. Remove their units and files
   only after Step 4 passes; until then they are kept as a rollback.
3. **Enable Docker:** `systemctl enable --now docker`.
4. **Port 443:** check it is free (`ss -ltnp 'sport = :443'`), then open 443/tcp in firewalld if it is active.
4a. **QUIC certificate and remote address:** check that loreserver's certificate on 41337 has the IP in its
    SAN. The login token's `root_domains` is `[159.69.137.186]`, and the CLI refuses to send it to any other
    host (`lore-credential/src/jwt.rs:238-268`). So the CLI must dial loreserver by the IP.
5. **Ship the source:** `ssh hetzner mkdir -p /opt/swarog`, then `git archive HEAD | ssh hetzner tar -x -C /opt/swarog`.
6. **Install** (under `ssh -t`, because the admin password prompt needs a terminal): `scripts/docker-install.sh 159.69.137.186 --self-signed --lore-audience https://159.69.137.186/lore --admin <name>`.
7. **Trust the certificate system-wide** (H2): copy it to the anchors directory, then `update-ca-trust`.

**Step 3: Swarog and loreserver configuration.** `[main session]`.

*In Swarog (portal at https://159.69.137.186/admin):*
- **CLI device client:** public, grants `device_code`, `refresh_token` and `token_exchange`
  (`urn:ietf:params:oauth:grant-type:token-exchange`, required at `modules/accounts/src/web/token.rs:259,361`), audience `lore-cli`,
  scopes `offline_access`, root domain `159.69.137.186`.
- **Players:** `writer` and `reader`.
- **Roles and grants:**
  - `writer` gets the global `create-repo` role.
  - `reader` gets only a read grant on the test repository, after it exists.

*In loreserver's config (from the backup):*
- `[environment.endpoint] user_url="https://159.69.137.186"`.
- Under `[server.auth]`:
  - `jwt_issuer="https://159.69.137.186/accounts/oidc"`;
  - `jwt_audience=["https://159.69.137.186/lore","lore-cli"]` (H1);
  - `jwt_typ=["at+jwt"]`;
  - `resource_claim="resources"`.
- Under `[server.auth.oidc]`:
  - `client_id=<CLI client id>`;
  - `scopes=[]`;
  - `resource_template="https://159.69.137.186/lore/repo/{id}"`.
- Remove `auth_url`, `repository_catalog*` and the old JWKS block.
- Restart `loreserver` and check its log.
- Lore data: reset the old repositories if their registration conflicts. The data is disposable.

**Step 4: Live sequence (owner check).** `[main session]` with the owner at the browser.

The CLI dials loreserver by the IP (Step 2.4a).

As `writer`:
1. `lore login` (device code approved in the browser).
2. Create a repository.
3. `lore clone`.
4. Commit and `lore push`.
5. `lore repo list` shows the repository.

As `reader` (read grant only):
6. `lore clone` succeeds.
7. `lore push` is denied.

Each result is recorded with its command and output. A failure stops the run (diagnose, report options,
no fix loop); fixes become a separate plan.

**Step 5: Setup note and cleanup.** `[docs]` docs-writer, sonnet, effort medium.
- **`docs/reference/lore.md` setup section:**
  - Tier 2 loreserver keys and the removal of `auth_url`;
  - the CLI client's `offline_access` scope;
  - `jwt_audience` holding both audiences (if H1 holds);
  - the `token_exchange` grant on the CLI client;
  - `LORE_LOGIN_AUDIENCE` equal to the CLI client's audience;
  - certificate shape and trust;
  - the Docker install command.
- **Close the old `lore.md` leftover:** the `[server.auth]`/oidc requirements item.
- **Close the IP root-domain owner check** in `docs/todo/splitproof.md` with Step 4's evidence.
- **Owner check:** a `docs/todo/lore.md` item for the split live run.
- **Host cleanup:** after the owner accepts Step 4, remove `arc-lore-auth` and `arcloreweb` (units and files)
  on the host.

## Verification
- **Step 1:** `bash -n` and `docker compose config`; the real proof is Step 2's install on the host.
- **Steps 2–4:** run live on the host. Evidence: the `/readyz` result, the loreserver log after restart,
  and the full output of each Step 4 command.
- **No cargo test:** no Rust changes, so the workspace suite is not rerun.

## Risks
- **Rollback.** A wrong loreserver config leaves Lore without auth until it is fixed. To roll back, restore
  the backups and restart `arc-lore-auth` (kept until Step 5).
- **Build on the host.** The image builds on the host, so the release build may be slow or run out of
  memory there. Fallback: build locally and `docker save | ssh docker load`.
- **QUIC certificate.** loreserver's own QUIC certificate on 41337 is unchanged and must already be
  trusted by the CLI on the host (Not checked).
