# Hetzner deploy checklist (public front + hardened admin)

Manual, deploy-day steps that CANNOT be verified locally (ACME needs public DNS +
port 443). Run `cargo run -p verifyctl -- --all --strict` before deploying; its
blocking split-proof stage covers split/monolith parity locally.
Companion plan: `docs/plans/2026-07-10-2314-admin-hardening-plan.md`.

A Lore host installed by `scripts/lore-install.sh` ([lore-deploy](lore-deploy.md)) differs from the rest of this
checklist: Caddy owns 80 and 443 and gets the certificates, Swarog listens on `127.0.0.1:8080` with no `TLS_*`, and the
units are `swarog`, `swarog-portal` and `swarog-caddy`.

## Prerequisites

- [ ] DNS `A`/`AAAA` record for the public domain points at the server
      (e.g. `api.example.com`); propagation confirmed (`nslookup`).
- [ ] Port **443** reachable from the internet on the gateway host (ACME here is
      TLS-ALPN-01 — **no port 80 needed**, no HTTP→HTTPS redirect exists).
- [ ] Port **9100/udp** (`CLIENT_EDGE_ADDR`) reachable from the internet if clients
      connect over QUIC. It is a separate UDP listener: the 443 rule above does not
      cover it.
- [ ] Postgres provisioned; `DATABASE_URL` set for every backend process.
- [ ] Real (non-dev) `EDGE_CA_CERT`/`EDGE_CA_KEY` minted via `cargo run -p edgeca`
      and distributed to all processes (never the ephemeral in-memory dev CA —
      watch for its loud warn in logs).

## Public front (cmd/gateway-svc or cmd/server) env

- [ ] `TLS_MODE=acme`
- [ ] `ACME_DOMAINS=api.example.com` (comma-separated for more)
- [ ] `ACME_CONTACT=you@example.com` (bare email; `core/app` adds the `mailto:`
      prefix when it is missing; optional but recommended —
      expiry mails from Let's Encrypt)
- [ ] `ACME_CACHE_DIR=<persistent path>` (default `run/acme-cache`; MUST survive
      restarts or you re-issue on every boot and hit LE rate limits)
- [ ] `PORT=:443`
- [ ] Client QUIC (:9100) serves the same certificate as HTTPS under `TLS_MODE=acme`
      (one ACME order; `ACME_DOMAINS` must include the host clients dial) and the
      `TLS_CERT_PATH` pair under `TLS_MODE=files`. `CLIENT_TLS_CERT_PATH` +
      `CLIENT_TLS_KEY_PATH` (both or neither) override both. With `TLS_MODE=off`
      and no `CLIENT_TLS_*` it serves a dev certificate and logs a warning.
- [ ] `ADMIN_HTTP_ADDR=<admin-svc host:port>` (the `/admin` passthrough origin;
      `cmd/gateway-svc` only — `cmd/server` does not read it)
- [ ] Dev knobs NOT set: no `APIKEYS_DEV_ALLOW`, no `GATEWAY_DEV_VERIFIER` unless
      deliberately on.

## Admin process (cmd/admin-svc or monolith) env

- [ ] `TRUSTED_PROXY_CIDRS=<gateway host IP>/32` — REQUIRED for correct per-IP
      lockout: without it every client resolves to the gateway's address and one
      attacker's failures throttle everyone (IP row locks at 20 fails). With
      `cmd/server` as the public front, leave it unset when nothing proxies it,
      or set it to the reverse proxy's range.
- [ ] `ADMIN_COOKIE_SECURE` NOT set (defaults to Secure ON — correct behind
      https). Never set `=0` in production.
- [ ] `ADMIN_DEPLOYMENT_NAME` set to the deployment's name (shown in the sidebar and the
      dashboard subtitle; unset shows "—").
- [ ] `ADMIN_OPEN` NOT set (it disables sessions AND CSRF).

## First boot

- [ ] Create the real admin user: `ADMINCTL_PASSWORD` unset →
      `./install.sh <username>` (no-echo prompt; NEVER pass the password as an
      argument). Repeat later to reset a password. `install.sh` only creates the admin user;
      it does not install the server.
- [ ] An existing `.env` without `SWAROG_FEATURES` is read as `profile-full`: re-running
      `scripts/docker-install.sh --profile profile-lorehub` is refused, and `.env` is never rewritten.
      To switch such a host, add `SWAROG_FEATURES=<profile>` to `.env` by hand, then re-run.
      The compose default is `${SWAROG_FEATURES-profile-full}` (dash form): an explicitly empty
      value builds the base modules only.
- [ ] Boot; grep gateway logs for rustls-acme issuance events (order/finalize/
      cert). First request may be slow while the order completes.
- [ ] `curl -I https://api.example.com/leaderboard -H "X-Api-Key: <real key>"` →
      200, valid LE chain (no `-k`!).
- [ ] Client QUIC: `cargo run -p clientcli -- --addr api.example.com:9100
      --system-roots --api-key <real key> leaderboard.topScores` → exit 0 (the
      OS trust store validates the chain and the host name; no `--ca`). Until the
      first ACME certificate exists the QUIC handshake fails, like HTTPS.
- [ ] Browser: `https://api.example.com/admin` → redirects to `/admin/login` →
      log in → portal renders; devtools shows `admin_session` cookie with
      `Secure; HttpOnly; SameSite=Strict; Path=/admin`.

## Post-deploy security spot-checks

- [ ] Wrong-password burst (6×) from one machine → all answers are identical
      generic 401s; then
      `SELECT * FROM admin.login_attempts;` shows the user row locked
      (`locked_until` set) and the ip row counting but unlocked below 20.
- [ ] `SELECT * FROM asyncevents.events WHERE topic='admin.action' ORDER BY created_at DESC
      LIMIT 5;` shows login-succeeded/login-locked rows; `audit.log` mirrors them.
- [ ] A mutating admin form POST without `_csrf` (devtools-edited) → 403.
- [ ] `/admin` reached ONLY via the gateway passthrough; admin-svc's own port is
      not exposed publicly (firewall check).
- [ ] Restart gateway-svc → no re-issuance (ACME cache hit), https still valid.

## Known non-goals (documented decisions)

- No HTTP→HTTPS redirect on :80 (nothing listens there).
- No TOTP/2FA yet (sessions design accommodates it later).
- Client QUIC (:9100) is rate-limited both per validated source IP across
  reconnects and per persistent connection. Stateless Retry happens before a
  connection slot is reserved.
- TLS environment parsing is `app::TlsFronts::from_values`, called by both public
  front mains (`cmd/gateway-svc` and `cmd/server`). Domain services remain
  internal mTLS peers.
