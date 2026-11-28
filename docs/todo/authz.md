# Authz

Last updated: 2026-11-28

## In progress

_None._

## Open

### Known limits (authz-module step 2)

- [ ] **`delete_role`'s own checks are not told apart from the FK backstop**
  `delete_role_refuses_a_held_or_creator_role` and the creator race's first order still pass with
  `role_held_tx`, the `creator_role == name` check, the re-read after the role lock or the role's
  `Lock::Update` removed, because the FK answers the same `ROLE_IN_USE`. The behaviour holds; the tests
  do not pin the path their doc comments describe. Source: review of 3791b7c6 (2026-11-28).
- [ ] **Three loose asserts in the Step 2 tests**
  `grant_checks_its_principal`'s oversized id asserts only "not MALFORMED_PLAYER_ID" (should match the
  `principal.id:` prefix); `a_deleted_player_is_refused` tries uppercase but not the 32-hex spelling;
  `delete_role_refuses_a_held_or_creator_role` does not check the `keeper` row is gone.
  Source: review of 3791b7c6 (2026-11-28).

### Deferred

- [ ] **Kind ownership is self-declared**
  `declare_kind(kind, owner, actions)` makes the first declarer the owner and refuses another owner
  name. The internal network carries no caller-module identity (core/edge/src/server.rs:97-161), so
  this catches a name clash between modules, not a hostile process. Revisit when a better scheme
  exists, e.g. the module identity in the internal-network certificate.
  Source: owner answer 1 on the authz research (2026-11-28): option A for now.

- [ ] **Durable events for grant and role changes**
  The first authz plan ships no `api/authz/events` crate and no topics. When a consumer needs to react to a
  grant or role change (an audit trail, a cache in another module), add the topics with a durable
  subscriber (`ALLOW_UNSUBSCRIBED` is empty), the audit sink and the contract-golden entries.
  Source: owner answer 4 on the authz research (2026-11-28); roadmap
  docs/plans/2026-11-24-0004-lore-integration-roadmap-plan.md Step 5a lists the events crate.
