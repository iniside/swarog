---
name: decision-migrate-to-tokio-postgres
description: Owner decision 2026-12-06 - every module moves from sqlx to tokio-postgres (pgpipe) together with the one-function-call-per-DB-op sweep; Windows per-core ceiling accepted
metadata:
  node_type: memory
  type: project
  originSessionId: 3f50d287-ee79-4a79-9f3a-7ee9af88588d
  modified: 2026-12-06T11:50:15.412Z
---

Decision 2026-12-06 (owner: "nie ma co wiecej sie krecic w kolko realnie zostalo nam tylko przepisanie requestow i migracja na tokio-postgress"): the remaining per-op CPU levers are (1) one SQL function call per DB op, replacing every identified site regardless of its cost so there is one pattern, and (2) moving every module from sqlx to tokio-postgres via `core/pgpipe` (shared pipelined clients for single statements, the deadpool pool only for transactions). Both are done together, once per module, not as two passes. The storage trial (plan 2026-12-05-1327) is closed as "full migration".

Closed, do not revisit: HTTP/WS write coalescing, batching more QUIC datagrams per syscall, disabling the mio epoll emulation. Windows per-core ceiling estimated at about 8.5-10k ops/s (TechEmpower R23 extrapolation; ~40% of server CPU is kernel I/O). Measured facts live in `docs/todo/performance.md` Notes / Not doing.

**Why:** the owner wants to stop going in circles on micro-optimisations on Windows; the real levers are doing less and batching more.

**How to apply:** the migration plan merges the research `docs/research/2026-12-06-1032-one-function-call-per-db-op-summary.md` with the sqlx removal per module; never keep sqlx and tokio-postgres as two rails in one module. Related: [[throughput-target-one-core]], [[postgres-rust-functions-idea]], [[latest-dependency-versions]].
