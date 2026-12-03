---
name: postgres-rust-functions-idea
description: "Owner's long-standing idea (stated 2026-12-04): hot-path logic as compiled Rust functions inside Postgres (pgrx-style extension) to squeeze max performance"
metadata:
  node_type: memory
  type: project
  originSessionId: 3f50d287-ee79-4a79-9f3a-7ee9af88588d
  modified: 2026-12-03T23:06:09.218Z
---

Owner, 2026-12-04: "kiedys byl moj plan zeby bezposrednio w postgres miec funkcje napisane w rust (skompilowane) zeby wycisnac maximum". Raised while researching the sqlx CPU share (38% of server CPU) toward the one-core target [[throughput-target-one-core]].

Not decided or planned. Open points told to the owner: what eats the server core is the round trip itself (sqlx + kernel), and any in-DB function removes that cost, whatever language it is written in. Rust inside PG beats plpgsql only once Postgres-side compute is the bottleneck. A custom extension also needs our own PG image and bare-metal install, tracks PG majors ([[postgres-latest-version]]), and a crash in it kills a PG backend.

**How to apply:** when DB-side functions come up, offer the Rust-extension route as an option alongside plpgsql/SQL, with these trade-offs; don't plan it without the owner's go.
