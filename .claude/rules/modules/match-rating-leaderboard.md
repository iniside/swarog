---
paths:
  - "modules/match/**"
  - "api/match/**"
  - "cmd/match-svc/**"
  - "modules/rating/**"
  - "api/rating/**"
  - "cmd/rating-svc/**"
  - "modules/leaderboard/**"
  - "api/leaderboard/**"
  - "cmd/leaderboard-svc/**"
---

# match / rating / leaderboard

- **match / rating / leaderboard** — `/match/report` requires a `ReportId`
  idempotency key: a duplicate with the SAME winner/loser is a 202 no-op, with a
  DIFFERENT winner/loser a 409; `report` is explicitly `#[retry_safe]`. HTTP body keys
  are Go-parity `Winner`/`Loser`; the durable `match.finished` payload is snake_case
  `winner`/`loser` — a distinct shape. Rating is a persistent MMR projection provided
  as wire-only `MmrReader`; restarts preserve MMR.
