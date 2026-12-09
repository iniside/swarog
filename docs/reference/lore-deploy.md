# Lore deploy installer

`scripts/lore-install.sh` installs Swarog (monolith, `profile-lore`) and the [Lore portal](lore-portal.md) natively on one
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
| `--lore-grpc-url` | loreserver's gRPC URL, `http://<host>:41337`. Stock loreserver's gRPC listener is plaintext on TCP 41337 (41339 is its HTTP health port), so there is no TLS to configure. Its host becomes the clone host and a root domain. |
| `--lore-grpc-ca` | A PEM file replacing the system roots; only for an `https://` URL, refused otherwise. |
| `--database-url` | The existing database's DSN. |
| `--acme-email` | The account email Caddy gives Let's Encrypt. Optional. |
| `--admin <name>` | Creates one admin login; the password is prompted before the build (needs a terminal) and never echoed. |

The two domains, the gRPC URL and, on a first install, the database URL are required: a missing one is asked on a
terminal (the database URL silently, so its password stays off argv), else refused. Secrets are never put on argv or
printed. Answers go to `/etc/swarog/install.conf` (mode 600) and are reused on a re-run.

## What it does

1. Builds `server` (`--no-default-features --features profile-lore`; no module selection) and `portal`, `adminctl`,
   `accountsctl`, `authzctl`, before touching the system, and installs them into `/opt/swarog/bin`.
2. Checks the database is PostgreSQL 14 or newer (the lore bridge's leader lock needs it).
3. Writes `/etc/swarog/swarog.env` once (mode 600; never rewritten). Beside the database URL and a generated
   `ACCOUNTS_SIGNING_KEK` it holds the behind-a-proxy layout: `PORT=127.0.0.1:8080`, `PLAYER_EDGE_ADDR=127.0.0.1:9100`,
   `TRUSTED_PROXY_CIDRS=127.0.0.1/32,::1/128`, no `TLS_*`, and the Lore keys `ACCOUNTS_OIDC_ISSUER`,
   `LORE_LOGIN_AUDIENCE=lore-cli`, `LORE_AUDIENCE`, `LORE_RESOURCE_TEMPLATE`, `LORE_ROOT_DOMAINS` (the Swarog domain and
   the gRPC host), `LORE_CLONE_HOST`, `ADMIN_DEPLOYMENT_NAME`, `SWAROG_FEATURES=profile-lore`.
4. Starts `swarog.service`, then creates four OIDC clients with `accountsctl create-client` and records them in
   `/etc/swarog/clients.conf` (mode 600): the Lore CLI (public, device code), the portal (confidential, redirect
   `https://<lore-domain>/callback`) the bridge (confidential, `client_credentials`) and the anonymous browsing client (confidential,
   `client_credentials`, default audience `LORE_AUDIENCE`, no global role: lore's admin visibility toggle grants it
   per repository). A client is created only when
   the id stored in `clients.conf` no longer exists (`accountsctl client-exists`).
5. Gives the bridge client the built-in `creator` role on kind `lore` with `authzctl grant-global`, retried for 2
   minutes while lore has not declared the kind yet, writes `/etc/swarog/bridge.env` (`LORE_GRPC_URL`, the bridge
   client's id and secret, `LORE_GRPC_CA_FILE` when a CA was given, and `LORE_PUBLIC_CLIENT_ID`, the anonymous client's id,
   kept here because `swarog.env` is never rewritten) and restarts Swarog.
6. Writes `/etc/swarog/portal.env` (with `PORTAL_PUBLIC_CLIENT_ID` and `PORTAL_PUBLIC_CLIENT_SECRET`, the anonymous
   client) and starts `swarog-portal.service` on `127.0.0.1:8081`. It sets
   `PORTAL_LORE_RESOURCE_TEMPLATE`, equal to Swarog's `LORE_RESOURCE_TEMPLATE`; the two must match, see
   [lore-portal](lore-portal.md).
7. Installs Caddy v2.11.9 into `/usr/local/bin/caddy` from its GitHub release (x86_64 only; SHA-512 checked against
   the release's checksums file), writes `/etc/caddy/Caddyfile` and `swarog-caddy.service`, and waits until the OIDC
   discovery document and the portal's `/healthz` answer through Caddy, certificate issuance included.
8. With `--admin`, `adminctl create-user`.

Layout: `/etc/swarog/` holds `swarog.env`, `install.conf`, `clients.conf`, `portal.env`, `bridge.env` and, with a CA,
`lore-ca.pem`; the units are `swarog.service`, `swarog-portal.service` and `swarog-caddy.service`. Swarog and the portal
run as user `swarog` and listen on 127.0.0.1 only; Caddy runs as user `caddy` and is the only listener on 80 and 443.

## Caddy

`<lore-domain>` proxies everything to the portal. `<swarog-domain>` sends paths under `/lore.user.v1.` to Swarog over
h2c and everything else over HTTP/1.1 (the `/push` WebSocket cannot cross an HTTP/2 upstream); the gRPC matcher comes
first. The Caddyfile is rewritten on every run.

## Re-run

A re-run rebuilds, replaces the binaries, rewrites the units and the Caddyfile, keeps `swarog.env`, regenerates
`portal.env` and `bridge.env`, and creates a client only when its stored id is gone. The domains and the gRPC URL
cannot change: a run that gives other ones than `install.conf` or `swarog.env` records is refused. To change them,
stop swarog, delete `swarog.env`, `install.conf` and `clients.conf`, drop and recreate the database, and re-run. A
`--database-url` that differs from the one in `swarog.env` is refused.

## The loreserver block

At the end the installer prints the settings that make Swarog loreserver's identity provider: `user_url`,
`jwt_issuer`, `jwt_audience`, `jwt_typ`, `resource_claim`, and `[server.auth.oidc]` with the Lore CLI client's id and
`resource_template` (the shape of [lore](lore.md) "loreserver settings", with the Swarog domain). Apply it to
loreserver's config and restart it, then `lore login lore://<host>` with the gRPC URL's host. Until loreserver runs
with those settings Swarog's `/readyz` check `lore-bridge` is red. loreserver also calls
`https://<swarog-domain>`, so its trust bundle must hold Let's Encrypt's root.

## Reading the logs

`journalctl -u swarog`, `journalctl -u swarog-portal`, `journalctl -u swarog-caddy`. The portal logs every request
(method, path, status, milliseconds; a 4xx or 5xx at warn) and, at warn, the cause of each "Not found" page and of a
failed token exchange; a repository page that shows "Not found" is explained there.
