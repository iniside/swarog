# Review module (lore roadmap step 10)

Status: approved by the owner 2026-12-02 ("a plan zakceptowany na punkt 10")

Parent: `docs/plans/2026-11-24-0004-lore-integration-roadmap-plan.md` (Step 10, :475-495).

## Context

**Requested outcome (owner, 2026-12-02):** "mozemy zaczac plan dla review". Players open merge requests
between two branches of a Lore repository, comment on files and lines, review (approve / request changes),
close and reopen them; Swarog marks an MR merged when the target branch's new head contains the source head.

**Owner decisions (2026-12-02, "moze byc z rekomendacjami"):**
- R1 Merged detection: `lore` decodes `parent[1]` from each `RevisionList` item's `state` bytes, fail-closed
  (magic, format, length and hash checked against the signature, as Lore's own `lore-revision/src/find.rs:519-536`).
  Squash and cherry-pick leave no parent link: those MRs are closed by hand (`close`).
- R2 Authorization: `read` on the repository (authz kind `lore`) allows list, create, comment, review, close,
  reopen. No new action or kind. Anyone with `read` may close or reopen; only the author edits the MR (invariant 3).
- R3 No required-approvals setting; approvals are advisory and only counted.
- R4 `lore.repository_changed{unregistered}` drops every MR of that repository (tombstone + sweep).
- R5 A deleted player's comments and reviews stay, shown as a deleted user (author id kept, handle cleared); their
  authored MRs and their viewed-file rows are deleted.
- R6 An MR names its source and target by branch id (a rename emits no event: `docs/todo/lore.md:127`).
- R7 `authz` is a plain stub (no answer = review ops Unavailable). `lore` is required too, but only merge detection
  and `create` (which reads the heads) call it; the other ops never touch it. `accounts` is required for
  `accountsapi::Directory` (handles for payloads and reviewer lookup, the friends precedent
  `modules/friends/src/lib.rs:97-98`).
- R8 No admin page for review in this plan.
- R9 Step 11 (notifications) covers `review.*` and `lore.lock_changed` only; "release request" is out.

**Exclusions:** loreserver is never modified or built; no portal (roadmap steps 12-13), no notifications (step 11),
no admin page, no C# client, no mention parsing (step 11 decides), no detection of squash/cherry-pick merges.

### Verified facts the plan rests on

Lore paths are relative to the read-only v0.14.0 clone.
- Lore has no ancestry RPC. v1 `RevisionService` (`vendor/lore-wire/src/lore.revision.v1.rs:492-707`) has 8 RPCs;
  `RevisionList` walks `parent[0]` only, 100 items per page (`lore-server/src/grpc/revision/v1/revision_list.rs:56,
  661-678`), the start revision is always in the page (`lore.revision.v1.rs:367-374`).
- Each `RevisionItem` (`vendor/lore-wire/src/lore.model.v1.rs:133-146`) carries `state`, the full `StateData`
  header (`lore-revision/src/state.rs:1333-1364`) with `parent: [Hash;2]`; a non-zero `parent[1]` sets
  `StateFlags::Merge` (`state.rs:305-318, 3531-3561`).
- Merge paths (`lore-revision/src/branch/merge.rs:3071-3080, 5049-5131`, `lore-server/.../branch_push.rs:1176-1198,
  1443-1492`): a client merge puts the source head in `parent[1]` of the target's new revision; a server-side
  fast-forward merge wraps the pushed revision, so the source head is one more `parent[1]` hop away;
  `reverse_parents` swaps the slots, so both parents are tested. Cherry-pick and revert clear `parent[1]`
  (`merge.rs:3112,3147`).
- `loreevents::BranchPushed {repository, branch, branch_name, previous_head, head, pushed_by, revision_number}`
  (`api/lore/events/src/lib.rs:31-39`), all lore topics `MinRetention{30}`; `RepositoryChanged.change` is
  `registered`/`unregistered`; lore lets the same id register again after an unregister. The bridge runs only with `LORE_GRPC_URL` and the bridge credentials set
  (`.claude/rules/domain-modules.md` lore entry), so without it no push events arrive.
- `lore` has no `api/lore/{api,rpc}` crate, no op and no edge face of its own; lore-svc already serves the admin
  `cp.*` face on edge port 9019 (`tools/processctl/src/fleet.rs:906`). The loreserver client is
  `modules/lore/src/client.rs:89-300` (service token, no `RevisionList` or `BranchGet` call yet).
- `authzapi::AuthzQuery::actions(principal, kind, resource)` (`api/authz/api/src/lib.rs:378-390`); a repository's
  resource id is 32 lowercase hex (`api/lore/events/src/lib.rs:4-5`).
- Precedents: player ops and edge face `modules/groups/src/lib.rs:186-250`; typed durable subscriber
  `modules/notifications/src/lib.rs:174-226`; tombstone + `player-purge` sweep `modules/authz/src/lib.rs:104-198`
  and `projection.rs:17-36`; audit sinks `modules/audit/src/lib.rs:47-71`.
- Touch list for a new module: the `add-game-module` skill's self-check (checkmodules `tools/checkmodules/src/lib.rs:57-61`,
  fleet `tools/processctl/src/fleet.rs` + `fleet_tests.rs:202-221`, `weles/fleet.split.toml` + `weles/master/src/
  manifest_tests.rs:289-300`, topiccheck `golden.rs:237-283`, opscatalog-gen `main.rs:75-90`, conformance
  `policy.rs` + `input-fields.golden.tsv`, contract golden, public-api baselines, `cmd/server/src/lib.rs:52-69`,
  gateway `describe_peer` `cmd/gateway-svc/src/lib.rs:146-153`).

### Overlap

- **lore** owns the loreserver client and token, so the revision walk lives there behind `loreapi`; review never
  imports `lore_wire` or decodes Lore state (why not let review dial Lore: a second client and token, and Lore's
  unversioned layout leaking into another module).
- **authz** answers access; review keeps no permission table (why not a review kind: R2).
- **notifications/audit** consume review events; review only emits (step 11 subscribes).

## Invariants

1. **`loreapi` (wire-only, no `#[http]`)** in `api/lore/api` + `api/lore/rpc`, served by `lore` on its edge face:
   - `branch_head(repository, branch) -> {name, head}` from loreserver `BranchGet` (NotFound for an unknown branch);
   - `merged_heads(repository, head, stop_at, candidates) -> {merged: Vec<String>, truncated: bool}`, at most
     `MAX_CANDIDATES` = 100 candidates (more is Invalid; mapped in the conformance input policy). The walk follows
     parent links from the anchor's own item only: a `RevisionList` page may hold revisions newer than the anchor
     (`vendor/lore-wire/src/lore.revision.v1.rs:368-372`), and items not on the chain are ignored. From `head` it
     follows `parent[0]`; a revision is "reached" when its signature or either parent is a candidate. It stops when
     the current revision's signature is `stop_at` or either of its parents is `stop_at` (so a reversed-parents merge,
     `lore-revision/src/branch/merge.rs:3074-3078`, ends at once). Each revision with non-zero `parent[1]` gets up to
     `MERGE_HOPS` = 2 hops: the hopped revision's signature and both its parents are tested (a server fast-forward
     merge wraps the pushed revision in `parent[1]`, `lore-server/src/grpc/handlers/branch_push.rs:1443-1445`, and that
     revision may itself have reversed parents). The first-parent walk stops at `MAX_WALK` = 500 revisions and then
     answers `truncated: true` with what it found.
   - Fail-closed decoding (layout from `lore-revision/src/state.rs:1333-1364`): a 32-byte header (magic, format,
     flags, reserved), `parent[0]` at bytes 32..64, `parent[1]` at 64..96; the item is accepted only when the length
     equals the header size, magic and format equal Lore's constants, and `blake3(state)` equals the item's signature
     (`Hash::hash_buffer` is `blake3::hash`, `lore-base/src/types/mod.rs:741-742`). A failure is Internal naming the
     signature, never "not merged". New workspace dependency: `blake3` (pure Rust with its `pure` feature or default
     features, checked against weles' C-free rule only if weles would link it; it does not).
   - Without a configured loreserver both answer Unavailable.
2. **Schema `review`**: `merge_requests` (id, repository, source branch id, target branch id, source head, base head
   = the target head at create (roadmap "base head", for the portal's diff), title, description, author, author
   handle, state open|closed|merged, draft, labels, created/updated, merged_at); `reviewers` (mr, player, handle,
   state requested|approved|changes_requested); `comments` (mr, author, author handle, body, file, line, revision,
   thread root, resolved, created); `viewed_files` (mr, player, file, revision); `merge_checks` (pending pushes);
   `purged_players` and `purged_repositories` tombstones. Bounds on every string and list (title, body, labels,
   reviewers) enforced in the op and mapped in the conformance input policy; that policy probes `viewed_files`' cursor
   at its own cap `MAX_VIEWED_CURSOR_BYTES` (the padded base64url length of a `MAX_FILE_BYTES` path), not
   `MAX_CURSOR_BYTES`. Ids are opaque, not sequential.
3. **Authorization**: every op asks `AuthzQuery::actions(caller, "lore", repository)` and needs `read`; an MR in a
   repository the caller cannot read is NotFound, never Forbidden. Authz unreachable is Unavailable. Only the author
   runs `ready` and `set_reviewers`; anyone with `read` comments, reviews, closes and reopens (R2). A merged MR
   cannot be reopened.
4. **Player ops** (`#[http]`): `list` (by repository and state, keyset cursor in the body), `get` (MR with reviewers,
   approvals count and comments page), `create`, `ready` (clear draft), `set_reviewers` (replace the list),
   `comment` (optional file/line/revision, optional thread root), `resolve` (thread), `review`
   (approve | request changes, optional body), `viewed` (mark/unmark a file at a revision), `viewed_files` (the
   caller's own marks, keyset-paged), `close`, `reopen`.
   Requirements beyond the roadmap's six: `get` is the only read of comments and reviewer states; `resolve` writes
   the roadmap's `resolved` column; `viewed` writes its viewed-files table and `viewed_files` reads it back; `ready`
   and `set_reviewers` exist only to clear `draft` and to change reviewers after create (title, description and
   labels are set at create and not editable).
   Reviewers are named by handle and resolved through `accountsapi::Directory` (unknown handle Invalid); handles are
   stored as a snapshot. `create` reads the source and target heads over `loreapi::branch_head`; source == target is
   Invalid; one open MR per (repository, source, target), a second is Conflict.
5. **Source head tracking**: `lore.branch_pushed` on a branch that is the source of an open or closed MR updates
   that MR's source head in the delivery transaction (no remote call there); for an open MR it also queues a
   `merge_checks` row against the MR's target (stop_at = the MR's base head, head = the target head lore reports at
   check time), because the bridge may deliver "source moved" after "target merged" in one sweep. A merged MR's head
   never moves. `reopen` makes no remote call: the closed MR's head is already current, and the reopen transaction
   queues a `merge_checks` row against the target, since target pushes while the MR was closed were not checked. A
   reopened MR whose source branch was deleted keeps its last head. `create` reads the source head before its
   transaction, so a push delivered between that read and the insert is missed; `create` therefore queues, in its
   transaction, a source re-check: the worker reads the source head over `loreapi::branch_head` and, only if no push
   delivery has moved the MR's head since `create` (compare-and-set on a per-MR push counter that every head move
   increments, not on the head value, since a forced Lore push can move a branch back to an earlier head), sets the
   new head and queues a target check. The `merge_checks` columns may change for this (DROP SCHEMA
   review CASCADE and a fresh boot).
6. **Merged detection**: `lore.branch_pushed` on a branch that is the target of open MRs inserts one
   `merge_checks` row (repository, target, previous_head, head) in the delivery transaction; a worker started in
   `start` drains rows (`FOR UPDATE SKIP LOCKED`; a claim pushes `not_before` out by a lease renewed after every lore
   call and is fenced by a token taken at claim time, so a worker whose lease ran out can no longer delete or delay
   the row; marking merged stays guarded by `state = open`), calls
   `loreapi::merged_heads(head, previous_head, open MRs' source heads)` and in one transaction marks each match
   merged and emits `review.merged`; candidates go in chunks of `MAX_CANDIDATES`; a `truncated` answer warns with
   the repository and target. Unavailable leaves the row for the next pass with a capped backoff; a row older than 7
   days is dropped with a warn. The mark-merged transaction and the source-head update take the repository's
   advisory lock (the one the sweep takes), so a dropped MR is never marked. The worker copies the supervised
   background-task pattern of `modules/mail` (start/stop and abort), polls every 5 s, and has a `/readyz` check
   `review-merge-checks` that is red only when the loop died. The delivery transaction never makes a remote call.
7. **Durable topics** (`MinRetention{30}`, each emitted in the transaction that writes the change, payloads denormalize
   the actor's handle per the friends precedent): `review.opened`, `review.updated`, `review.commented`,
   `review.reviewed`, `review.closed`, `review.reopened`, `review.merged`. Each gets an audit sink in this plan
   (`DURABLE_TOPICS` 21 -> 28); none is in `ALLOW_UNSUBSCRIBED`.
8. **Purge**: `player.deleted` and `lore.repository_changed` subscriptions (Genesis) only write tombstones; the
   `player-purge` fire drains them per R4/R5, at most `MRS_PER_FIRE` MRs per fire (precedent `PLAYERS_PER_FIRE`,
   `modules/authz/src/projection.rs:39`). A repository sweep also deletes its `merge_checks` rows. Every write op
   checks the purged-repository tombstone under the same per-repository advisory lock as the sweep, so a create racing
   the sweep cannot leave a live MR in a dropped repository. `registered` for a tombstoned id marks the tombstone
   "clear after sweep": the sweep removes it once that repository's rows are gone, so a re-registered repository works
   again and nothing from before the unregister survives. A player purge deletes the player's MRs and viewed-file
   rows and clears the handle snapshot on their comments and reviewer rows (R5). Before its first row write the player
   sweep locks, in one sorted set, the repositories of every row it writes (authored MRs, comments, reviewer rows), so
   a row is only ever written under its repository's lock; viewed-file rows are the exception, since only `viewed`
   writes them and the player lock fences it. Every write op that stores a row attributed to a player (the caller, or
   a reviewer named by `create` or `set_reviewers`) checks the purged-player tombstone under a per-player advisory
   lock that the player sweep also takes (precedent `party`); player locks are taken in lock-key order and always
   before any repository lock. Each repository has a registration
   generation that is never deleted and that every `unregistered` raises; `create` reads it before its `read` check
   and compares it under the repository lock, so a create that checked access before an unregister never inserts
   under the re-registration. A swept tombstone not marked "clear after sweep" answers NotFound; Unavailable only
   while the sweep is pending or the tombstone is marked to clear.
9. **Split**: `cmd/review-svc` = metrics + review + `remote::Stub` for authz, lore and accounts; review's ops reach players
   through gateway-svc in the split exactly as in the monolith; lore-svc serves `loreapi` on its existing edge.
   Schema and contract changes are DROP + boot fresh.

## Steps

Per-step verification is the touched crates' tests or a build (owner 2026-12-01); the split proof runs once, in 10h.

### Step 10a1: `loreapi` contract and client reads

- (a) `api/lore/api`, `api/lore/rpc` (new; root `Cargo.toml` members and workspace deps); `modules/lore/src/client.rs`
  `branch_get` and `revision_list`; lore's edge face contribution and provide in `modules/lore/src/lib.rs`
  (`branch_head` implemented, `merged_heads` answering Unavailable until 10a2).
- (b) Everything below depends on it.
- (c) Tests with `modules/lore/src/tests/fake_lore.rs` extended with `BranchGet` and `RevisionList`: bearer and partition
  sent, unknown branch NotFound, no client Unavailable.
- (d) `[opus]` core-implementer.

### Step 10a2: ancestry walk

- (a) `modules/lore/src/ancestry.rs` (new): the fail-closed decoder and the walk (invariant 1); `blake3` workspace
  dependency; the fake builds blake3-valid state bytes.
- (c) Tests: client merge (parent[1]), server fast-forward merge (one hop), reversed parents (ends at `stop_at` as a
  parent), plain push of the source revision, a page holding a newer source revision S2 when the MR's head is S2 and
  only S1 is merged (not merged), no match, `stop_at` respected, `MAX_WALK` truncated, `MAX_CANDIDATES` Invalid,
  bad magic / length / hash each Internal.
- (d) `[opus]` core-implementer.

### Step 10b: `loreapi` gates

- (a) contract golden, public-api baselines for the two crates, opscatalog-gen rpc list, topiccheck rpc table
  (`tools/topiccheck/src/golden.rs:230-285`), conformance input policy and golden for the two methods.
- (c) The gate binaries pass on the new baselines.
- (d) `[sonnet]` core-implementer; proof-auditor reviews.

### Step 10c: review contracts

- (a) `api/review/{api,rpc,events}` per invariants 4 and 7 with golden samples; root `Cargo.toml` members.
- (d) `[opus]` core-implementer.

### Step 10d1: schema, create, list, get

- (a) `modules/review` (lib, store, ops, `src/tests.rs`): schema (invariant 2), `create`, `list`, `get`, authz check
  (invariant 3), requires authz, lore and accounts; `review.opened` emit; `modules/audit` seven review sinks and its
  drift test (`modules/audit/src/tests.rs`); opscatalog-gen `reviewapi::player_rpc`
  (`tools/opscatalog-gen/src/main.rs:70-94`) and its regenerated catalog.
- (c) Tests: no `read` = NotFound, authz down = Unavailable, duplicate open MR = Conflict, source == target Invalid,
  bounds, emit inside the transaction, unknown reviewer handle Invalid; audit sinks store each topic.
- (d) `[opus]` core-implementer.

### Step 10d1b: the lore authz names in `loreapi`

- (a) `api/lore/api/src/lib.rs`: public constants for the authz kind (`"lore"`) and the `read` action;
  `modules/lore/src/catalog.rs:14-16` (`KIND` and the `read` entry of `ACTIONS`) and
  `modules/review/src/service.rs:24-25` (`AUTHZ_KIND`, `READ_ACTION`) use them and keep no copy. The loreapi
  public-api baseline, if one exists, gains the two constants.
- (c) Existing lore and review crate tests; `conformancecheck` and `archcheck` (an `api/*` step).
- (d) `[opus]` core-implementer.

### Step 10d1c: composition for the gates

- (a) Moved from 10g: `cmd/review-svc` (invariant 9; precedent `cmd/friends-svc`), `cmd/server` registration,
  gateway-svc's review stub (`cmd/gateway-svc/src/lib.rs`, `cmd/gateway-svc/src/addrs.rs:199` friends precedent,
  its `addrs_tests.rs`), and the conformance input policy and input golden for `create`, `list` and `get`
  (`tools/conformance/src/policy.rs:216` and :1331 friends precedent). A fleet, snapshot or checkmodules test that
  the new process or stub turns red brings its 10g piece along in this step.
- (c) `archcheck` green (rules 12 and 17); `conformancecheck --deny-gaps` reports only the nine ops 10d2 and 10d3
  implement; builds; the gateway-svc and touched fleet tests.
- (d) `[opus]` core-implementer; proof-auditor (conformance policy and golden).

### Step 10d1d: bound the keyset cursors of the other modules

- (a) A forged cursor whose micros fall outside PostgreSQL's timestamp range answers Internal where a module turns
  cursor micros into a `timestamptz` unbounded: `modules/mail/src/store.rs:518`, `modules/accounts/src/store.rs:1574`
  (parsed in `modules/accounts/src/admin.rs:224`), `modules/audit/src/store.rs:314` (`modules/audit/src/admin.rs:107`),
  `modules/apikeys/src/store.rs:486` (`modules/apikeys/src/admin.rs:337`), `modules/lore/src/admin_reads.rs:675`. Each
  site is first confirmed reachable; where it is, the module's own cursor parser refuses micros outside
  0..=9999-12-31T23:59:59.999999Z as Invalid, as review's `decode_cursor` does. No helper shared across modules.
- (c) Per module, a forged negative and an over-max cursor are Invalid and the edges decode; crate tests and clippy
  per touched crate (audit's plane tests with `--test-threads=1`).
- (d) `[opus]` core-implementer.

### Step 10d2: comment, resolve, viewed, review

- (a) the five ops `comment`, `resolve`, `viewed`, `viewed_files` and `review`, and `review.commented`,
  `review.reviewed`; their conformance input policy and input golden rows.
- (c) Tests per op: refusals, thread root in another MR refused, resolve of a non-root refused, emits.
  `viewed_files`: another player's marks never returned; no `read` on the repository = NotFound; readable on a closed
  or merged MR; the cursor round-trips on a `MAX_FILE_BYTES` path; `limit` 0 (default), negative (Invalid) and
  above `MAX_PAGE_LIMIT` (clamped). `viewed` on a closed or merged MR = Conflict; a `revision` not exactly
  `REVISION_LEN` = Invalid on a mark and an unmark; a `viewed_files` cursor one byte over
  `MAX_VIEWED_CURSOR_BYTES` = Invalid before decoding.
- (d) `[opus]` core-implementer.

### Step 10d3: ready, set_reviewers, close, reopen

- (a) the four ops and `review.updated/closed/reopened`; their conformance input policy and input golden rows, so
  `conformancecheck --deny-gaps` is green.
- (c) Tests: a non-author gets Forbidden on `ready` and on `set_reviewers`; `ready` on a non-draft is Invalid;
  `ready` or `set_reviewers` on a closed or merged MR is Conflict; the author's own handle in `set_reviewers` is
  Invalid; a handle named twice in `set_reviewers` is Invalid; `[]` clears every reviewer; an unchanged list emits
  no event; reopen of a merged MR refused.
- (d) `[opus]` core-implementer.

### Step 10e: source tracking and merged detection

- (a) `modules/review`: `lore.branch_pushed` subscription (invariants 5-6), `merge_checks` worker and its readiness check,
  and `reopen` re-anchoring (invariant 5).
  The `merge_checks` columns 10d1 chose may change here; the rollout is DROP SCHEMA review CASCADE and a fresh boot.
- (c) Tests with a fake `loreapi`: a target push marks the matching MR merged and emits once; Unavailable keeps the
  row; two workers never both process a row; a source push after the target push still ends merged; a closed MR is
  not marked; a truncated answer warns; candidates are chunked; a source pushed while the MR was closed is the MR's
  head after reopen; a target that merged the source while the MR was closed ends merged after reopen; a push between
  `create`'s head read and its insert ends as the MR's head; the source re-check never overwrites a newer head, even
  one a forced push moved back to the head `create` stored; a
  fenced worker whose lease ran out cannot delete or delay the reclaimed row.
- (d) `[opus]` core-implementer.

### Step 10f: purge

- (a) `modules/review`: tombstone subscriptions and the `player-purge` sweep (invariant 8). `create` meeting a
  pending or clear-after-sweep tombstone, or a changed registration generation, answers Unavailable; a swept
  tombstone answers NotFound, since a global `read` holder still passes the `read` check on an unregistered
  repository.
- (c) Tests: R4 and R5 outcomes; per-fire bound; a create racing a repository sweep leaves nothing live; a queued
  merge check for a dropped repository emits nothing; a re-registered repository works after its sweep; a create
  holding the repository lock blocks the tombstone planter and the next sweep removes its MR; a player sweep and a
  concurrent `set_reviewers` or `resolve` form no wait cycle; a write by a purged player is refused; a create that
  checked access before an unregister and re-register inserts nothing; a swept tombstone answers NotFound.
- (d) `[opus]` core-implementer.

### Step 10g: composition and fleet

- (a) What 10d1c did not take: public-api baselines for the review contract crates the
  public-api stage checks (`reviewapi`, `reviewevents`; it has no rpc baselines). The weles fleet is outside the
  current roadmap and is not touched.
- (c) Builds and the public-api check.
- (d) `[sonnet]` core-implementer; proof-auditor reviews.

### Step 10h: split proof

- (a) `tools/splitproof`: a named review assertion through gateway-svc (create, comment, review, close/reopen,
  DB-verified) and a merged-detection assertion using the existing fake Lore (`tools/splitproof/src/lore_bridge_checks.rs`,
  given blake3-valid state bytes): a push event marks an MR merged across processes; schema arrays and purge lists
  include `review`.
- (c) One verifyctl run with the split proof (the only rollout of this plan).
- (d) `[opus]` test-author; proof-auditor.

### Step 10i: docs

- (a) `.claude/rules/domain-modules.md` review entry, the lore entry (`loreapi`, edge face) and the audit entry (28
  topics); `.agents/shared/gamebackend.md` module list; `docs/reference/lore.md` (merge detection and its limits);
  `docs/todo/review.md` known limits: squash/cherry-pick not detected, `MERGE_HOPS` and `MAX_WALK` bounds, no bridge
  means no detection, a deleted source branch leaves the MR open, a check dropped after 7 days or failing Internal is a
  lost detection; roadmap step 10 status.
- (d) `[sonnet]` docs-writer.

Execution order: 10a1, 10a2, 10b, 10c, 10d1, 10d1b, 10d1c, 10d1d, 10d2, 10d3, 10e, 10f, 10g, 10h, 10i. 9n (lore-admin-pages) runs independently.

## Risks

- Lore's `StateData` layout is unversioned; a format change makes detection fail closed (Internal, row retried and
  eventually dropped), never mark wrongly.
- `RevisionList` cache-served pages (`try_serve_signature_from_cache`) are assumed to return the same `state`
  bytes; 10a's implementer reads it and reports.

## Errata

- 2026-12-02, after the 10a2 review (owner: "ok popraww"): invariant 1's `MERGE_HOPS` = 2 is replaced. It missed a
  source merged into another branch that was merged later (S into X, X into target) and answered `truncated: false`,
  and the walk had no bound on calls or time (up to ~1000 sequential `RevisionList` calls). Now `merged_heads` walks
  BOTH parents breadth-first from `head` with a visited set; a revision is reached only through parent links from
  `head`, every state is hash-checked, and verified states may be reused by signature from any page. `stop_at` ends the
  branch of the walk it is found on (as a revision or a parent). One budget covers the whole request: `MAX_WALK` = 500
  revisions visited, a cap on `RevisionList` calls and an overall deadline; spending any of them answers
  `truncated: true` with what was found. 10i's known limits name these bounds instead of `MERGE_HOPS`.
- 2026-12-02, the 10a2 review fix: the bounds are `MAX_WALK` = 500, `MAX_CALLS` = 32 and `WALK_DEADLINE` = 30 s
  (`modules/lore/src/ancestry.rs` says why). `stop_at`'s first-parent history, as far as the pages read hold it, ends
  the walk like `stop_at` itself, so a branch forked below `stop_at` does not lead the walk down the old history; the
  walk ends early once every candidate is reached. 10a2's tests add an indirect merge, a branch forked below `stop_at`
  and each budget spent; the reversed-parents case now reaches the source's older revisions too (they are merged).
- 2026-12-02, the second 10a2 review fix (owner: "ok to zrob"): a spent `WALK_DEADLINE` answers Unavailable, nothing
  merged, so the merge-check worker retries it; `truncated: true` now means only `MAX_WALK` or `MAX_CALLS` spent.
- 2026-12-02, the 10c review fix (owner ruled on the review findings): `update` is split into `ready` (author only,
  clears `draft`, Invalid when not a draft) and `set_reviewers` (wire `review.setReviewers`; author only, replaces
  the whole list and answers it; the author's own handle is Invalid); `ready`, `set_reviewers`, `comment` and
  `resolve` act only on an open MR (closed or merged is Conflict), so the author-only rule of invariant 3 covers both
  new ops. `review.reviewed` carries the review body; a review with a body emits only `review.reviewed`, never
  `review.commented`. `review.commented` carries `revision`. `get` no longer returns viewed files and no op reads
  them back; `MAX_VIEWED_FILES` stays, and re-marking an already-viewed file at the cap is not Conflict. `list` with
  an unknown state is Invalid. The player ops are now eleven.
- 2026-12-02, the second 10c review fix (owner: viewed marks get a paged reader, option A): `viewed_files` (wire
  `review.viewedFiles`, `#[retry_safe]`, success 200) pages the caller's own marks on one MR by `file` with the
  body cursor and `MAX_PAGE_LIMIT`; 10d2 implements it with `viewed`, so the player ops are twelve. `viewed` on a
  closed or merged MR is Conflict and its `revision` is exactly `REVISION_LEN`. `review.updated` carries `change`
  (`ready` or `reviewers`); a `set_reviewers` with an unchanged list emits nothing.
- 2026-12-02, the third 10c review fix: `viewed_files` has its own cursor cap `MAX_VIEWED_CURSOR_BYTES`, derived
  from `MAX_FILE_BYTES` (the cursor is base64url without padding of the page's last file, so a 256-byte cap refused
  a path over ~190 bytes); `set_reviewers` with a list naming one handle twice is Invalid; 10d2 implements five ops.
- 2026-12-02, owner ruling: the review topics in topiccheck's `defined_topics()`, the review golden samples,
  `reviewapi::player_rpc` in topiccheck's `rpc_modules()` and the contract golden rows moved from 10g to 10c.
  opscatalog-gen's `reviewapi::player_rpc` stays in 10g: its self-check refuses the entry until `modules/review` exists.
- 2026-12-02, owner ruling: the seven audit sinks move from 10d3 to 10d1, so topiccheck `--strict`, the fortress
  durability check and audit's `durable_topics_match_events` go green with the module; opscatalog-gen's
  `reviewapi::player_rpc` moves from 10g to 10d1, the step that creates `modules/review`.
- 2026-12-02, owner ruling ("ok to mozesz zrobic te 5 punktow"): steps 10d1b (lore authz names in `loreapi`),
  10d1c (`cmd/review-svc`, the monolith registration, gateway-svc's stub and the create/list/get conformance policy,
  moved from 10g) and 10d1d (bounded keyset cursors in mail, accounts, audit, apikeys and lore) run before 10d2;
  10d2 and 10d3 add their ops' conformance policy; 10e may reshape `merge_checks`; 10f answers Unavailable for a
  tombstoned `create`.
- 2026-12-02, owner ruling on the 10d1c reviews: the processctl fleet (review-svc, gateway-svc's `REVIEW` peer and
  dependency, the fleet snapshot) moves from 10g into the 10d1c review fix; the weles fleet and env golden leave the
  plan (weles is outside the current roadmap); `conformancecheck` stays red on the input-policy drift of the nine
  unimplemented ops until 10d3, with no placeholder rows committed.
- 2026-12-02, owner ruling on the 10d3 review ("popraw 1 i 2"): head tracking and merged detection covered only open
  MRs, so a reopened MR kept a stale source head and a merge made while it was closed was never detected. Invariant 5
  now has `reopen` read the source head and queue a merge check; 10e implements and tests it.
- 2026-12-02, step 10e: the merge-check worker treats a target lore answers NotFound `NO_HEAD` or `UNKNOWN_BRANCH`
  (no revision yet, or deleted) as holding no merge and ends the check; an Invalid answer from `merged_heads` drops the
  row with a warn instead of retrying it for 7 days. A claim is one `UPDATE` over a `FOR UPDATE SKIP LOCKED` pick that
  pushes `not_before` out by a lease, so the lore calls run outside any transaction; the `merge_checks` columns are
  unchanged.
- 2026-12-02, owner ruling on the 10e review ("ok to popraw z rekomendacja"): `reopen` read the source head before
  its transaction, so a push committed in between was dropped (the MR was still closed) and the reopened MR kept a
  stale head; `create` had the same window. Invariant 5 now tracks pushes on closed MRs too, `reopen` makes no
  remote call, and `create` queues a compare-and-set source re-check. The lease did not cover the work before its
  first renewal; invariant 6 now renews it after every lore call and fences delete and delay by a claim token.
- 2026-12-02, owner ruling on the 10e fix review ("ok to zrob i sprawdz"): Lore's push handler stores any head on a
  forced push (`lore-server/src/grpc/handlers/branch_push.rs` `decide_head_move`), so a branch can return to a head
  it held before and a compare-and-set on the head value can overwrite a newer head. The source re-check now
  compares a per-MR push counter instead.

- 2026-12-02, owner ruling on the 10f review ("ok napraww"): the player sweep wrote comment and reviewer rows in other
  repositories without their locks, a wait cycle with `set_reviewers` and `resolve`; writes never checked the
  purged-player tombstone, so a write in flight across `player.deleted` survived the sweep; a `create` that checked
  access before an unregister could insert under the re-registration; and a global `read` holder got Unavailable
  forever on an unregistered repository. Invariant 8 now locks the sweep's repositories up front, fences writes on
  the player tombstone under a per-player lock, adds a never-deleted registration generation, and answers NotFound
  for a swept tombstone.
- 2026-12-02, the 10f review fix: `create` and `set_reviewers` also take the locks of the named reviewers and answer a
  purged one Invalid like an unknown handle, since a reviewer row carries the reviewer's handle. A player sweep clears
  handles in at most the repositories its remaining budget allows, each counting one against `MRS_PER_FIRE`, so its
  set of repository locks stays bounded. Owner confirmed both ("ok moze zostac").
