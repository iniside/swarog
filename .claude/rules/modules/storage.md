---
paths:
  - "modules/storage/**"
  - "api/storage/**"
  - "cmd/storage-svc/**"
---

# storage

- **storage** — Values are stored as `jsonb` and read back normalized; byte identity
  is not preserved. The owner object cap and the purge sweep share an owner advisory
  lock. Publishes no events and has no synchronous domain dependencies. Known limits
  and acceptance status: the storage section of `docs/roadmap/feature-tracker.md`.
