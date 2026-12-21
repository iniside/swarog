---
paths:
  - "modules/apikeys/**"
  - "api/apikeys/**"
  - "cmd/apikeys-svc/**"
---

# apikeys

- **apikeys** — A key references a role; editing a role's policy re-scopes every key
  pointing at it. Secrets are stored ONLY as a SHA-256 digest plus display prefix;
  plaintext is shown once on create. The gateway REQUIRES `X-Api-Key` (HTTP) /
  `api_key` (client-QUIC) on every op-dispatched request: 401 missing/invalid, 403
  denied, 503 (distinct from 401) when the verifier itself is load-shedding, so an
  uncached-but-valid key is never reported as invalid; 5s TTL cache never caches infra
  errors. `/healthz`, `/metrics` and passthroughs stay keyless. Dev keys
  `dev-key-client` (NO `match.report`) + `dev-key-server` (`full`) seed ONLY when
  `APIKEYS_DEV_SEED` is explicitly truthy; a gateway process without the capability
  FAILS STARTUP unless `APIKEYS_DEV_ALLOW=1` (allow-all, loud warn). Role create, edit and delete in the admin page need the Admin role. The admin page
  is a `controlplane::Provider` in `PROVIDER_SLOT`, remotely reachable via the
  `cp.*` face in both topologies.
