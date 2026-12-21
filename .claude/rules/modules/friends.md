---
paths:
  - "modules/friends/**"
  - "api/friends/**"
  - "cmd/friends-svc/**"
---

# friends

- **friends** — `request` resolves a target by handle (`Name#1234`) via the wire-only
  `accountsapi::Directory`. Another user's edge is `NotFound`, never `Forbidden`.
  Three durable topics (`friend.requested/accepted/removed`, `Removed.reason`
  folding decline/unfriend/withdraw/operator-removed), each denormalizing both parties' handles
  because `notifications`' handler runs inside the delivery transaction with no
  accounts stub available. Presence is session-derived `online_until` (RFC3339,
  empty = no live session), a timestamp rather than an `online` bool, since a quit
  user reads a future value for up to 15 minutes (the access-token TTL); socket
  presence did not ship
  (gateway has no DB, presence is per-process RAM, the offline transition runs in a
  `Drop` that cannot `await`, no fan-in primitive). Open gaps: `docs/todo/friends.md`.
