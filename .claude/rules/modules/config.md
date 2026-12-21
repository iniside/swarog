---
paths:
  - "modules/config/**"
  - "api/config/**"
  - "cmd/config-svc/**"
---

# config

- **config** — The NOTIFY payload is value-less (`pg_notify` hard-caps at 8000 bytes
  and the invalidation callback re-reads the whole snapshot anyway); the durable
  `config.changed` event still carries the full `value`. Local `Service` and remote
  `CachedConfig` (via `configrpc`) apply only newer revisions; `CachedConfig` keeps
  boot-fill-or-fail-startup. Each `config.settings` row carries `revision`, the
  global revision of the write that last wrote it, stamped by the `settings_stamp`
  BEFORE trigger (writers never supply it); the admin edit compares-and-swaps on it.
  The AFTER trigger appends one `config.setting_history` row per insert, update and
  delete with that revision and the writer: the `config.writer` setting the module's
  writers set for their own statement (the operator, or "system"), else the database role.
  The same trigger trims the key's history to its newest `store::MAX_REVISIONS` rows (the
  panel's bound, one constant feeding both), a delete entry counting like any other; the
  `CREATE OR REPLACE` function re-applies on boot, so no drop is needed.
  On a local database the column rolls out by `DROP SCHEMA config CASCADE` and a fresh boot; the live host
  needs a forward migration with the owner's go. An old table boots but fails on its first write.
