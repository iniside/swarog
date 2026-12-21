---
paths:
  - "modules/party/**"
  - "api/party/**"
  - "cmd/party-svc/**"
---

# party

- **party** — Another user's party or invite is `NotFound`, never `Forbidden`;
  `invite` resolves the handle through `accountsapi::Directory` (outage = 503). Every
  change to an EXISTING party takes a per-party `pg_advisory_xact_lock`; `create`
  relies on the `members.user_id` primary key alone. `PARTY_LEASE_SECS`: only an
  UNSET variable takes the default, a blank one fails startup; a stalled or dead
  sweep turns the `"party"` readiness check red. `revision` comes from ONE global
  sequence and a "no party" view carries that user's own last
  `party.user_revisions` value (`0` if none). Client rule: apply a snapshot only
  when `revision >= hw`, then `hw = revision` (`hw` resets per connection). Pushes
  (`party.state`, `party.invite`) are best-effort via `ctx.push()`, so in the split
  `party-svc` holds a `remote::PushSender` to gateway-svc; a purge removal is not
  pushed. `party.user-deleted.v1` applies the leave rule in the delivery tx and
  plants a permanent `party.purged_users` tombstone; `create` and `accept` check it
  under a per-user advisory lock and answer `NotFound` for a purged user. No
  durable topics, no admin page. Known gaps: the Parties
  row of `docs/roadmap/feature-tracker.md`.
