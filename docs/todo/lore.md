# Lore

Last updated: 2026-11-29

## In progress

_None._

## Open

### Known limits (admin-second-pass step 5a)

- [ ] **Audit of Lore operator actions**
  Not built: no audit topic for Lore actions and no repository audit tab.
  The mockup's repository Audit tab was removed on 2026-11-24 because no code
  declares an `entity.repository.tab` audit contribution.

### Known limits (lore-skeleton step 1)

- [ ] **A permanent authz Invalid answer to declare_kind is retried forever**
  `declare_until_done` (`modules/lore/src/catalog.rs`) retries every error with the same backoff, so a
  declaration authz will never accept stays red on `/readyz` and logs a warning every 30 s.
- [ ] **No per-call timeout on declare_kind**
  A call that never answers stalls the declaration loop; the check stays red with no retry.
- [ ] **The Conflict log is not asserted in tests**
  Tests assert the readiness stays red on a Conflict, not the `error`-level log that tells the operator why.
- [ ] **The abort in Lore::stop is not observed by a test**
  No test shows that `stop` ends a declaration loop that is still retrying.

### Known limits (lore-skeleton step 2)

- [ ] **A register that keeps losing answers REGISTER_RACED**
  When the row its insert lost to is gone before it is read, `register` tries the insert three times
  (`INSERT_ATTEMPTS`), then answers Unavailable `REGISTER_RACED`. A caller that keeps hitting the race has no
  other bound.

### Known limits (lore-skeleton step 2b)

- [ ] **An absent-row unregister drop can race a fresh register**
  An unregister that finds no row calls `drop_resource`; a register that inserts the same id between the
  lookup and the drop can have its grant dropped while its row stays.
- [ ] **The repeat path treats authz Internal as terminal**
  A register repeat whose `grant_creator` answers Internal deletes the pending row, as for any non-Unavailable
  error, so a transient authz Internal loses the registration.
- [ ] **A creator grant can outlive its row**
  A grant made after the row was deleted (an unregister or an undo racing the winner) is not revoked by lore.
- [ ] **An unregister retried after a lost answer gets Forbidden**
  The retry finds no row and needs `owner` on global or the resource, which the dropped resource no longer
  grants. Relevant to `#[retry_safe]` on the unregister op in roadmap Step 6.
- [ ] **Unregister reveals pending ids**
  A pending row answers Unavailable `REGISTRATION_PENDING` to an unregister by any caller, which tells the
  caller the id is registered.
- [ ] **The delete-then-drop re-registration window**
  Between an unregister's row delete and its `drop_resource`, the id can be registered again; its creator
  grant is then refused (`RESOURCE_DROPPED`) or dropped.
- [ ] **No test for UNREGISTER_RACED**
  The branch where the pending row a global owner went to remove was granted or gone is not exercised.

### Known limits (lore-skeleton step 3)

- [ ] **The splitproof cleanup DELETE ignores its error**
  `tools/splitproof/src/lore_checks.rs:105-123`: the `DELETE FROM authz.grants` result is dropped, so a
  failed cleanup leaves grant rows with no report.
- [ ] **The monolith lore call is not Box::pin'd**
  `tools/splitproof/src/main.rs:547` awaits `lore_checks::assertions` directly, unlike the neighbouring
  checks that box their futures against `run`'s stack size.
- [ ] **Actions drift was never run as a red case**
  The red experiment broke the owner; a wrong action set from the right owner (stored by authz) was not run to
  confirm `[LO1]` fails on it.
- [ ] **Red experiments leave authz.kinds residue on the reused proof database**
  A kind written by a deliberately broken declaration stays in `authz.kinds`, so the next run sees that owner
  or set. The red-proof protocol must drop the `lore` row (or the database) before the green run.

### Known limits (lore-token-exchange step 5)

- [ ] **The web-audience refusal is not told apart from the URL check**
  `a_pair_validate_refuses_fails_init` (modules/lore/src/tests.rs:340) asserts only `server.audience:`, which the URL
  check's errors share; assert the "does not start with http:// or https://" text for the `https:host` rows. Source:
  proof-auditor of a8acab72 (2026-11-29).

### Deferred

- [ ] **Merge button in the portal (Swarog-side merge worker)**
  Owner decision 2026-11-23: merge requests are merged from the Lore client for
  now and the portal is review-only. Revisit if Lore does not ship server-side
  merge. Recipe: a worker linking `lore-revision` (`diff3_collect` against the
  real merge base, `merge_tree_changes`, upload, `BranchPush` with
  `fast_forward_merge`, no `force`); also enables squash. Must check locks
  itself. Do not use a bare `BranchPush` of A's head with
  `fast_forward_merge=true`: it merges only A's last revision. Open questions
  and costs: [server-side merge research](../research/2026-11-23-2325-lore-server-side-merge-summary.md).
- [ ] **Upstream server-side merge to Lore**
  Third option: add a merge RPC (or fix the merge base in
  `try_fast_forward_merge`) in Lore and send a PR upstream, instead of the
  Swarog worker. Stock `loreserver` stays unmodified locally either way.

- [ ] **Binary asset previews in the portal**
  Owner decision 2026-11-23: previews of maps, textures and meshes (the
  `AssetCard` thumbnails and the before/after previews in revision and merge
  request diffs) come in the second or third portal iteration. The first
  iteration shows binary metadata only: size, type, lock state, history and
  size changes. The mockups already show the preview design.

## Notes

- Lore's roadmap promises a review web client for 2027 (`docs/roadmap.md:81-85`
  in the Lore repo); check each Lore release for server-side merge before
  starting either deferred item.
