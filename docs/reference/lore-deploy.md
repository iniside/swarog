# Lore deploy installer

`scripts/lore-install.sh` installs Swarog (monolith, `profile-lorehub`) and the [Lore portal](lore-portal.md) natively on one
Linux host behind Caddy, for a loreserver that runs elsewhere. It is a monolith installer, like `native-install.sh`
(every module still boots as its own svc, unchanged). Source: `scripts/lore-install.sh` and
`scripts/lib/{env,portal,proxy}.sh`; text builders tested by `scripts/tests/lore_install_test.sh`. The plan it landed
under: [lore-deploy-installer](../plans/2026-12-08-2000-lore-deploy-installer-plan.md).

## Run it

```
sudo scripts/lore-install.sh --swarog-domain swarog.example.com --lore-domain lore.example.com \
  --lore-grpc-url http://203.0.113.7:41337 --database-url postgres://swarog:...@127.0.0.1:5432/swarog \
  --acme-email ops@example.com --admin alice
```

Run as root from a checkout. It needs systemd, rustup + cargo, a C linker, curl, tar, sha512sum, ss and openssl, an
existing PostgreSQL 14+ (the role and database exist; the installer installs and tunes none), and DNS `A` records of
both names pointing at the host. Caddy needs 80/tcp and 443/tcp: the installer refuses when firewalld or ufw is active
and closes them, or when another process holds either port.

| Flag | Meaning |
|---|---|
| `--swarog-domain` | Swarog's public name: API, `/admin`, the OIDC issuer, `lore.user.v1` gRPC. |
| `--lore-domain` | The portal's public name. Must differ from the first. |
| `--lore-grpc-url` | loreserver's gRPC URL, `http://<host>:41337`. Stock loreserver's gRPC listener is plaintext on TCP 41337 (41339 is its HTTP health port), so there is no TLS to configure. Its host becomes the default clone host when `--lore-clone-host` is omitted. |
| `--lore-grpc-ca` | A PEM file replacing the system roots; only for an `https://` URL, refused otherwise. |
| `--lore-clone-host <h>` | The host users clone from (`LOREHUB_CLONE_HOST`, `PORTAL_CLONE_HOST`, and included in `LORE_ROOT_DOMAINS`). Optional; defaults to `--lore-grpc-url`'s host. |
| `--database-url` | The existing database's DSN. |
| `--acme-email` | The account email Caddy gives Let's Encrypt. Optional. |
| `--admin <name>` | Creates one admin login; the password is prompted before the build (needs a terminal) and never echoed. |
| `--default-global-role <r>` | `LOREHUB_DEFAULT_GLOBAL_ROLE`, the global role on kind `lorehub` every new non-guest user gets ([lorehub](lorehub.md)); `''` gives none. Without it, asked on a terminal (Enter takes `repo-creator`, `none` gives none), else `repo-creator`. Only while `swarog.env` holds no `LOREHUB_DEFAULT_GLOBAL_ROLE`: once written it is kept, and a flag that differs is refused. |

The two domains, the gRPC URL and, on a first install, the database URL are required: a missing one is asked on a
terminal (the database URL silently, so its password stays off argv), else refused. Secrets are never put on argv or
printed. Answers go to `/etc/swarog/install.conf` (mode 600) and are reused on a re-run.

## What it does

1. Builds `server` (`--no-default-features --features profile-lorehub`; no module selection) and `portal`, `adminctl`,
   `accountsctl`, `authzctl`, `apikeysctl`, before touching the system, and installs them into `/opt/swarog/bin`.
2. Checks the database is PostgreSQL 14 or newer (the lorehub bridge's leader lock needs it).
3. Writes `/etc/swarog/swarog.env` once (mode 600; no key it holds is rewritten). Beside the database URL and a generated
   `ACCOUNTS_SIGNING_KEK` and `WEBHOOKS_SECRETS_KEK` it holds the behind-a-proxy layout: `PORT=127.0.0.1:8080`, `CLIENT_EDGE_ADDR=127.0.0.1:9100`,
   `TRUSTED_PROXY_CIDRS=127.0.0.1/32,::1/128`, no `TLS_*`, and the Lore keys `ACCOUNTS_OIDC_ISSUER`,
   `LORE_LOGIN_AUDIENCE=lore-cli`, `LORE_AUDIENCE`, `LORE_RESOURCE_TEMPLATE`, `LORE_ROOT_DOMAINS` (the Swarog domain and
   the clone host, when they differ), `LOREHUB_CLONE_HOST`, `ADMIN_DEPLOYMENT_NAME`, `SWAROG_FEATURES=profile-lorehub`. The answer for
   `LOREHUB_DEFAULT_GLOBAL_ROLE` is appended when the file holds none (a file from an older run gets it on a re-run);
   a file from before webhooks gets a generated `WEBHOOKS_SECRETS_KEK` appended the same way. `WEBHOOKS_OUTBOUND_ALLOWLIST`
   is never written (unset is empty; [webhooks](webhooks.md)).
4. Writes `swarog.service` (with `Environment=LORE_ALLOCATOR=system`, see [lorehub](lorehub.md)), starts it, then creates five OIDC clients with `accountsctl create-client` and records them in
   `/etc/swarog/clients.conf` (mode 600): the Lore CLI (public, device code, audience `lore-cli`), the portal
   (confidential, redirect `https://<lore-domain>/callback`, audience `swarog`: it calls the gateway's lorehub user
   ops with its login token), the bridge (confidential, `client_credentials`) and the anonymous browsing client (confidential,
   `client_credentials`, default audience `LORE_AUDIENCE`, no global role: lorehub's admin visibility toggle grants it
   per repository) and the tracker CLI (public, device code and `refresh_token`, audience `swarog`: it calls the
   gateway's tracker and accounts agent user ops). A client is created only when
   the id stored in `clients.conf` no longer exists (`accountsctl client-exists`). An existing client whose
   audience is not the one above (a portal client from an older run has `lore-cli`) stops the run with its id: the
   installer never edits a client, so delete it on the admin's OIDC clients page and re-run, which creates a new one.
5. Gives the bridge client the built-in `creator` role on kind `lorehub` with `authzctl grant-global`, retried for 2
   minutes while lorehub has not declared the kind yet, writes `/etc/swarog/bridge.env` (`LORE_GRPC_URL`, the bridge
   client's id and secret, `LORE_GRPC_CA_FILE` when a CA was given, and `LOREHUB_PUBLIC_CLIENT_ID`, the anonymous client's id,
   kept here because `swarog.env` is never rewritten) and restarts Swarog.
6. Creates the API key role `lore-portal` with `apikeysctl create-role`, its policy
   `SWAROG_PORTAL_API_POLICY` in `scripts/lib/portal.sh` (the ops it names and the tests that check it: the
   `PORTAL_API_KEY` row of [Lore portal](lore-portal.md)).
   A role that exists with another policy (an install from before an op was added) is set to the portal's with
   `apikeysctl set-policy --from <the stored policy>`, the old one printed; a role edited between the two calls is
   refused and the run stops. Then, only when `portal.env` holds no
   `PORTAL_API_KEY`, creates one key `lore-portal-<UTC timestamp>` under it with `apikeysctl create-key --out` into a
   0700 temp directory (the secret never reaches argv or the terminal). The same for the tracker CLI: the role
   `tracker` with every `auth = "user"` op of `trackerapi` plus the six `accounts` agent ops
   (`SWAROG_TRACKER_API_POLICY` in `scripts/lib/tracker.sh`, checked by `apikeysctl`'s tests), reset the same way,
   and, only when `/etc/swarog/tracker-cli.key` holds none, one key `tracker-<UTC timestamp>` written there alone
   (mode 600). The run ends by printing the `tracker profile add` command naming the tracker CLI's client id.
7. Writes `/etc/swarog/portal.env` (with `PORTAL_PUBLIC_CLIENT_ID` and `PORTAL_PUBLIC_CLIENT_SECRET`, the anonymous
   client, `PORTAL_GATEWAY_URL=http://127.0.0.1:8080` and `PORTAL_API_KEY`) and starts `swarog-portal.service` on `127.0.0.1:8081`. It sets
   `PORTAL_LORE_RESOURCE_TEMPLATE`, equal to Swarog's `LORE_RESOURCE_TEMPLATE`; the two must match, see
   [lore-portal](lore-portal.md). `LOREHUB_PUBLIC_CLIENT_ID` (`bridge.env`) and `PORTAL_PUBLIC_CLIENT_ID` must name the
   same client: lorehub lists the public repositories by the first, the portal reads them with the second's tokens.
8. Installs Caddy v2.11.9 into `/usr/local/bin/caddy` from its GitHub release (x86_64 only; SHA-512 checked against
   the release's checksums file), writes `/etc/caddy/Caddyfile` and `swarog-caddy.service`, and waits until the OIDC
   discovery document and the portal's `/healthz` answer through Caddy, certificate issuance included.
9. With `--admin`, `adminctl create-user`.

Layout: `/etc/swarog/` holds `swarog.env`, `install.conf`, `clients.conf`, `portal.env`, `tracker-cli.key`, `bridge.env` and, with a CA,
`lore-ca.pem`; the units are `swarog.service`, `swarog-portal.service` and `swarog-caddy.service`. Swarog and the portal
run as user `swarog` and listen on 127.0.0.1 only; Caddy runs as user `caddy` and is the only listener on 80 and 443.

## Caddy

`<lore-domain>` proxies everything to the portal. `<swarog-domain>` sends paths under `/lore.user.v1.` to Swarog over
h2c and everything else over HTTP/1.1 (the `/push` WebSocket cannot cross an HTTP/2 upstream); the gRPC matcher comes
first. The Caddyfile is rewritten on every run.

## Re-run

A re-run rebuilds, replaces the binaries, rewrites the units and the Caddyfile, keeps `swarog.env`, regenerates
`portal.env` (carrying its `PORTAL_API_KEY` over, so no second key is created) and `bridge.env`, and creates a client
only when its stored id is gone. `tracker-cli.key` is kept the same way; a lost one makes a new `tracker-*` key. A lost `portal.env` makes a new key; revoke the old `lore-portal-*` one on the API
keys page. To replace the portal's key, revoke it on the API keys page, delete `portal.env` and re-run: a kept
`PORTAL_API_KEY` is not checked against the database. The domains, the clone host and the gRPC URL cannot change: a run that gives
other ones than `install.conf` or `swarog.env` records is refused. To change them, stop swarog, delete `swarog.env`, `install.conf`, `clients.conf` and
`portal.env`, drop and recreate the database, and re-run. A
`--database-url` that differs from the one in `swarog.env` is refused.

## The loreserver block

At the end the installer prints the settings that make Swarog loreserver's identity provider: `user_url`,
`jwt_issuer`, `jwt_audience`, `jwt_typ`, `resource_claim`, and `[server.auth.oidc]` with the Lore CLI client's id and
`resource_template` (the shape of [lorehub](lorehub.md) "loreserver settings", with the Swarog domain). Apply it to
loreserver's config and restart it, then `lore login lore://<host>` with the clone host. Until loreserver runs
with those settings Swarog's `/readyz` check `lorehub-bridge` is red. loreserver also calls
`https://<swarog-domain>`, so its trust bundle must hold Let's Encrypt's root.

## Reading the logs

`journalctl -u swarog`, `journalctl -u swarog-portal`, `journalctl -u swarog-caddy`. The portal logs every request
(method, path, status, milliseconds; a 4xx or 5xx at warn) and, at warn, the cause of each "Not found" page and of a
failed token exchange; a repository page that shows "Not found" is explained there.
