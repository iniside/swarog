---
paths:
  - "modules/scheduler/**"
  - "api/scheduler/**"
  - "cmd/scheduler-svc/**"
---

# scheduler

- **scheduler** — each fire runs on its own DEDICATED connection so an abort can
  never strand the advisory lock in the pool; the whole tick shares ONE 30s budget
  (exhaustion skips the remaining due schedules to the next tick); `stop()`
  grace-then-aborts (4s, under the app-level 5s). `SCHEDULER_ENABLED`.
