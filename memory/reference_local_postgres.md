---
name: reference-local-postgres
description: "Local Postgres on this Windows box (PG 19): DSN, psql path, service, bench settings; tests use it directly, never Docker"
metadata:
  node_type: memory
  type: reference
  originSessionId: 06be09ba-8f1e-4914-b67f-956ac1ccf67e
  modified: 2026-12-16T22:12:52.718Z
---

Windows box: PostgreSQL 19 on localhost:5432, service `postgresql-x64-19` (restart needs elevation: Start-Process -Verb RunAs). psql is not on PATH: `C:/Program Files/PostgreSQL/19/bin/psql.exe`.

- Project DSN and the no-Docker rule: `.agents/shared/gamebackend.md` (local Postgres section).
- Superuser `postgres`: password is the owner's — ask, never store it.
- Bench settings (2026-12-04/05): pg_stat_statements preloaded with track=all, max_connections=512; gamebackend has EXECUTE on pg_stat_statements_reset, pg_read_all_stats, pg_read_all_settings.

Never phrase the real DB as a caveat in reports (owner pushed back hard).
