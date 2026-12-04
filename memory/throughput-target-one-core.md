---
name: throughput-target-one-core
description: "Owner's load target 2026-12-03 - ops/s on one server core; 4000 success, 8000 big success, 10000 win; max one core before multithreading"
metadata:
  node_type: memory
  type: project
  originSessionId: 3f50d287-ee79-4a79-9f3a-7ee9af88588d
  modified: 2026-12-04T07:02:36.969Z
---

Performance goal set by the owner on 2026-12-03: maximise throughput of ONE server core before scaling with threads/cores. Measured as loadgen ops/s with the server limited to 1 CPU (the run 20261203-223441 did about 2300 ops/s at steady state, all fronts).

- 4000 ops/s = success
- 8000 ops/s = very big success
- 10000 ops/s = win

Scope ruling 2026-12-04: "one core" = the server (monolith) process only. Postgres is a separate, independent optimisation target; it gets attention only when it is what slows the server down. Goal: the monolith alone on one core reaches 10000+ ops/s.

**Why:** owner: "jak najwiecej ... chodzi o to zeby zmaksymalizowac jeden rdzen zanim pozwoli na multithreading".

**How to apply:** count only server CPU; keep postgres unlimited in the bench; judge perf work by its effect on 1-CPU loadgen throughput; compare unprofiled runs (perf --profile-cpu costs server CPU). Related: [[postgres-latest-version]], [[proportional-verification-and-scope]].
