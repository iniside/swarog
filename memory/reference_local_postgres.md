---
name: reference-local-postgres
description: "Local Postgres on this Windows box (PG 19): DSN, psql path, service, bench settings; tests use it directly, never Docker"
metadata:
  node_type: memory
  type: reference
  originSessionId: 06be09ba-8f1e-4914-b67f-956ac1ccf67e
  modified: 2026-12-10T13:42:35.486Z
---

Windows box: PostgreSQL 19 on localhost:5432, service `postgresql-x64-19` (restart needs elevation: Start-Process -Verb RunAs). psql is not on PATH: `C:/Program Files/PostgreSQL/19/bin/psql.exe`.

- Project DB: role/password/db `gamebackend`; `DATABASE_URL=postgres://gamebackend:gamebackend@localhost:5432/gamebackend?sslmode=disable`.
- Superuser `postgres`: password is the owner's — ask, never store it.
- Bench settings (2026-12-04/05): pg_stat_statements preloaded with track=all, max_connections=512; gamebackend has EXECUTE on pg_stat_statements_reset, pg_read_all_stats, pg_read_all_settings.

Integration tests target this Postgres directly. Never suggest Docker/Testcontainers or phrase the real DB as a caveat (owner pushed back hard).
