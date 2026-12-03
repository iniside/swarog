# Party

Last updated: 2026-12-03

## In progress

_None._

## Open

- [ ] **No-party `leave` takes extra round trips and races**
  A `leave` by a player with no party should start from `player_view` and finish in one round trip, which
  also closes the race between the lookup and the call. Structural finding of the db-round-trips step 4 review.
  Source: db-round-trips plan end, owner asked to record it (2026-12-03).
- [ ] **Fold `party_view` into `party.leave`**
  `leave` makes 3 round trips; returning the view from `party.leave` makes it 2 (db-round-trips step 4 review).
  Source: db-round-trips plan end, owner asked to record it (2026-12-03).
- [ ] **Lease sweep makes 2 round trips per expired party**
  `remove_expired_tx` (`modules/party/src/store.rs:449`) runs two statements for each expired party
  (db-round-trips step 4 leftover). Source: db-round-trips plan end, owner asked to record it (2026-12-03).
- [ ] **`invite`, `kick`, `promote` and `set_ready` make several round trips**
  Not covered by db-round-trips; belongs to the follow-up plan that brings every module to the round-trip
  rule. Source: db-round-trips plan end, owner asked to record it (2026-12-03).
- [ ] **Seq scans on `party.members` under load**
  Load run `run/loadgen/20261203-223441`: 62 673 seq scans on `party.members` (2 in the baseline `run/loadgen/20261203-184733`)
  and 15 423 dead tuples after the run (35 before). Lead, unverified: the plpgsql functions from db-round-trips
  steps 3-5 (`party.leave`, `remove_member`, `settle_removal`, `create`) run generic plans that pick a seq
  scan. Source: db-round-trips plan end, owner asked to record it (2026-12-03).
- [ ] **Socket-driven disconnect detection**
  PARTY-01. A disconnect is noticed by lease expiry, typically the lease plus
  one 5s sweep tick, not by socket close; socket-driven leases are the follow-up
  (docs/roadmap/feature-tracker.md:204 @ fd797b3a, 2026-10-05;
  docs/plans/2026-09-28-2212-push-multiplex-invoke-and-party-plan.md:679).
- [ ] **devctl override for PARTY_LEASE_SECS**
  PARTY-02. Only the proof fleet sets it (`PROOF_PARTY_LEASE_SECS` in
  `tools/processctl/src/fleet.rs:126,962,1025`); Grep over `tools/devctl` finds
  no party env (docs/plans/2026-09-28-2212-push-multiplex-invoke-and-party-plan.md:618,
  2026-10-05).
- [ ] **Purge residue window leaves a player_revisions row**
  PARTY-03. An op verified before the session revoke can re-insert a member row
  after the purge ran; the lease sweep removes the member row later but nothing
  deletes that player's `party.player_revisions` row. Taken from the plan
  (docs/plans/2026-09-28-2212-push-multiplex-invoke-and-party-plan.md:683,
  2026-10-05); the race itself was not reproduced at HEAD, only the purge path
  that deletes the row (`modules/party/src/store.rs:593`) was read.
- [ ] **Sweep COMMIT outside its statement_timeout**
  PARTY-04. `modules/party/src/sweep.rs:34-42` counts the transaction's commit
  as one of `PARTY_TX_STATEMENTS_MAX` statements, each assumed bounded by the
  2s `SET LOCAL statement_timeout`; a commit is not a statement that timeout
  covers (docs/plans/2026-09-28-2212-push-multiplex-invoke-and-party-plan.md:686,
  2026-10-05).
- [ ] **Conformance proof for the invite outage path**
  PARTY-05. Conformance drives `resolve_target` only
  (`modules/party/src/conformance.rs:81`); the outage rules are covered by the
  unit test `invite_target_rules` (`service_tests.rs:91`)
  (docs/plans/2026-09-28-2212-push-multiplex-invoke-and-party-plan.md:669,
  2026-10-05).
