---
paths:
  - "core/admin/**"
---

# admin

- **admin** — `core/admin` (a core module, not under `modules/`): GameOps portal at `/admin` (minijinja over the embedded Go-era theme),
  owning schema `admin`. CSRF is checked BEFORE the local/remote editability
  decision; one generic 401 for wrong-pass/unknown-user/locked (no username oracle);
  `Secure` cookie (the logout clearing cookie too) unless `ADMIN_COOKIE_SECURE=0` (dev opt-out, loud warn). Session tokens and reveal keys are stored as SHA-256 hex digests (the CSRF token stays raw); `POST /admin/login` answers 403 to `Sec-Fetch-Site: cross-site` before any attempt row. The events page's raw poison payload is its own Operator-only panel. The argon2
  permit is owned BY the blocking closure (not the async handler frame) so a
  cancelled request can't release it while the hash keeps running; login admission
  (`login_slots`/`IpLimiter`) still releases on cancel by design. The
  `admin_login_attempts_updated_idx` addition rolls out on a local database by `DROP SCHEMA admin CASCADE`,
  fresh boot, then user reseed with `adminctl`; the live host needs a forward migration with the owner's go. Users are created
  by **`cargo run -p adminctl`** (`create-user` upsert = also password reset,
  `--password-stdin`/`ADMINCTL_PASSWORD`, never argv) wrapped by the **`install`**
  script; zero-user boot warns instead of failing; `ADMIN_OPEN=1` bypasses sessions
  AND CSRF (deliberately open local portal, loud warn). `ADMIN_DEPLOYMENT_NAME` (read once at
  init, unset shows "—") names the deployment in the sidebar and the dashboard subtitle. `ADMIN_USER`/`ADMIN_PASS` no
  longer exist. Emits durable `admin.action` (login events local in BOTH topologies;
  form-submit where the form's module is co-hosted; field names only, never values).
  Remote providers are reached over the QUIC `cp.*` face
  (`controlplanerpc::register_face` / `remote_factory`; providers contribute to
  `controlplane::PROVIDER_SLOT`). admin-svc has a DB (schema `admin` + the
  durable plane).
