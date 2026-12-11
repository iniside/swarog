# Tracker

Last updated: 2026-12-11

## In progress

_None._

## Open

### Known limits (tracker-f1-1-skeleton step 8)

- [ ] **Directory outage proof for the member ops**
  The conformance InfraOutage503 stance for tracker drives `Projects::handles`
  directly, so it proves only that helper passes the accounts directory's
  Unavailable through. Nothing proves the same for `find_by_handle` in
  `addMember` (`modules/tracker/src/members.rs`, around line 158: an `.ok().flatten()`
  there would answer Invalid `UNKNOWN_HANDLE` during an outage) or for the
  callers of `handles` (`member_list`, the member change path). Fix: a direct
  probe of the handle lookup, plus one op run over a stub whose authz allows and
  whose directory is down.
