---
paths:
  - "modules/groups/**"
  - "api/groups/**"
  - "cmd/groups-svc/**"
---

# groups

- **groups** — `MAX_MEMBERS` is enforced under a per-group `pg_advisory_xact_lock`,
  not a count-then-insert (two concurrent joins would both pass under READ
  COMMITTED). The wire-only `role_of` predicate (`groupsapi::Membership`, internal
  edge only, never the front door) lets `chat` authorize a group channel. `list_mine`
  doubles as the invitation inbox (all three states). A group the caller cannot see
  is `NotFound`, never `Forbidden`. A prune sweep deletes stale `invited`/`requested`
  rows past `GROUPS_RETENTION_DAYS` and emits `group.member_left`
  (`reason = "expired"`) per swept row rather than leaving the ledger silent. Open
  gaps: `docs/todo/groups.md`.
