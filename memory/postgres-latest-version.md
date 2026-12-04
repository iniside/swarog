---
name: postgres-latest-version
description: Owner decision 2026-12-03 - run the newest stable PostgreSQL; migration cost is not a factor
metadata:
  node_type: memory
  type: project
  originSessionId: 3f50d287-ee79-4a79-9f3a-7ee9af88588d
  modified: 2026-12-03T22:33:50.272Z
---

Swarog runs the newest stable PostgreSQL major everywhere (compose images, local test PG). The owner decided this on 2026-12-03 after seeing that compose pins `postgres:17.11-alpine` with no recorded reason. In the same message the owner asked to tune the Postgres config for our load, starting with `io_uring`.

**Why:** the owner said "koszt migracji mnie nie interesuje, najnowsza wersja". The old pin was an unexamined plan default, not a requirement.

**How to apply:** don't weigh or report migration cost when choosing a version; target the latest major, and verify which major that is before acting. Measure each config change with its own loadgen run. Related: [[shared-postgres-is-the-model]], [[reference_local_postgres]].
