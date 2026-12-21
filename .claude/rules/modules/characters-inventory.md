---
paths:
  - "modules/characters/**"
  - "api/characters/**"
  - "cmd/characters-svc/**"
  - "modules/inventory/**"
  - "api/inventory/**"
  - "cmd/inventory-svc/**"
---

# characters / inventory

- **characters / inventory** — the modularity reference case: plain-id relations,
  sync `Ownership` authz over the wire, starter-grant/wipe via durable
  `character.created/deleted`. `INVENTORY_DEV_GRANT` (explicit-only, default
  OFF/fail-closed, set by the `devctl` and split-proof development profiles) enables
  the simulated-IAP grant route. `scheduler.fired{inventory-grants-prune}` deletes
  `inventory.operator_grants` rows older than 30 days (`OPERATOR_GRANT_RETENTION_DAYS`).
