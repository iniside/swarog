# Review schema wave: merge revisions, verdict quotes, resolved_by, MR timeline and revision comments

Status: done

Parent: [2026-12-14-1652-lore-portal-schema-wave-summary.md](../design/2026-12-14-1652-lore-portal-schema-wave-summary.md) (Wave A: `review`) and [2026-12-12-0000-lore-portal-mockup-inventory.md](../design/2026-12-12-0000-lore-portal-mockup-inventory.md).

## Context

**Requested outcome (owner, 2026-12-14):** Implement the `review` schema-wave items from the Lore portal Bucket C backlog — both backend (`modules/review`, `api/review/*`, small additive `lorehubapi::Revisions::merged_heads` extension) and `portal/` UI in one plan:
1. **`merge_revision`** on `review.merge_requests` + `reviewevents::Merged` + lookup op `review.byMergeRevisions`, so History renders `!N` on merge rows and Revision renders `merge of !N into <branch>`.
2. **`verdict_comment`** on `review.reviewers` (exposed on `reviewapi::Reviewer`), so the merge box quotes the reviewer's comment on *Changes requested*.
3. **`resolved_by_id` / `resolved_by_handle`** on `review.comments` (exposed as `resolved_by_handle` on `reviewapi::ReviewComment`), so resolved threads render *Resolved by `<handle>`*.
4. **MR timeline** (`review.timeline_events` + `review.timeline` op), so the Conversation page renders lifecycle rows (pushes, reviewer changes, verdicts, resolved threads, ready, close/reopen, merged, override).
5. **Revision comments** (`review.revision_comments` + `review.revisionComments` / `review.commentRevision` ops), so the Revision page renders and accepts line and file comment threads outside a merge request.

**Explicit exclusions (owner, 2026-12-14):**
- No new durable event topic (`review.revision_commented`) or `notifications` / `audit` subscription in this plan: `@mention` notifications for revision comments wait for Wave C (`notifications`).
- No anonymous/public read ops for revision comments (`reviewapi::User` stays `auth = "user"`).
- No non-schema `review` items (`review.create` requiring `write`, `reviewers` on `review.list`, label/target/text filters, per-repo filtered open counts, `@` mentions in MR descriptions) — those stay in the non-schema wave.
- No `accounts` or `notifications` schema changes (Waves B and C).
- Schema rollout follows wipe-is-migration (`DROP SCHEMA review CASCADE` + `refuse_stale_tables` / `ADDED_COLUMNS`), never `ALTER TABLE` or data backfills.

### Overlap and ownership (why extend, not build)

- **Revision comments in `modules/review` vs `modules/lorehub` vs a new module:**
  - *Extend `modules/review` (`review.revision_comments` + `reviewapi::User` ops):* Reuses `Review::requires()` (`authz`, `lorehub`, `accounts`), `AuthzQuery` `lorehub:read` (`NotFound` on unreadable), `purged_users` / `purged_repositories` / `repository_generations` and the `user-purge` sweep (`modules/review/src/purge.rs`), and comment validation (`modules/review/src/checks.rs`). Needs a separate table because `review.comments.merge_request_id` is `NOT NULL REFERENCES review.merge_requests`.
  - *Why not `modules/lorehub`:* `lorehub` has no comment tables, no `user.deleted` purge subscription, no `purged_repositories`/`repository_generations` async sweep, and no comment validation.
  - *Why not a new module:* Would duplicate `requires()`, authz checks, both purge pipelines, and add a new `cmd/<name>-svc` fortress and `api/<name>/*` crates for one table.
- **MR timeline in `review.timeline_events` vs `asyncevents` / `audit`:**
  - *Extend `modules/review` (`review.timeline_events` written in-tx):* Mirrors `lorehub.events` (`modules/lorehub/src/event_log.rs`) and `tracker.item_history` (`modules/tracker/src/item_schema.rs`), giving read-your-writes consistency and retention beyond `asyncevents`'s 30-day `MinRetention`, and capturing `pushed` and `resolved` transitions that emit no `review.*` event.
  - *Why not `asyncevents` / `audit`:* Direct SQL on `asyncevents.*` is forbidden by `archcheck`, `review.*` topics expire after 30 days, and `review` cannot import or query `audit` (fortress rule).
- **Exact `merge_revision` in `lorehubapi::Revisions::merged_heads` vs storing `BranchPushed.head`:**
  - *Extend `lorehubapi::MergedHeads` additively (`matches: Vec<MergedMatch>`):* `modules/lorehub/src/ancestry.rs:111-158` already walks the parent graph from `head` to `stop_at`; recording the first-parent merge commit (or `source_head` itself on fast-forward) avoids misattributing a merge to a later commit when multiple commits are pushed to `target_branch` at once.

### Invariants

- Every write invariant is enforced inside `modules/review`'s own DB transaction under the existing lock order (`lock_users_tx` before `lock_repository_tx`, checking `repository_purged_tx`).
- Every new user-referencing column/table (`comments.resolved_by_id/handle`, `timeline_events.actor_id/handle`, `revision_comments.author_handle`) is covered by `store_purge.rs` (`handle_repositories_tx`, `clear_handles_tx`, `sweep_repository_tx`).
- Every new column on an existing `review` table is added to `ADDED_COLUMNS` in `modules/review/src/lib.rs` so `refuse_stale_tables` fails boot loudly against an un-dropped schema.
- Every new `review.*` op is added to `opscatalog/src/generated.rs`, `scripts/lib/portal.sh` (`SWAROG_PORTAL_API_POLICY`), `tools/conformance/src/policy.rs`, and `tools/conformance/input-fields.golden.tsv`.
- Every portal read of the new ops runs under `READS_TIME` / `read_budget` and marks the page stale on timeout or failure rather than failing the whole page.

## Steps

### Step 1: Return exact merge revisions from `lorehub::Revisions::merged_heads` [core-implementer, flash, independent]

- **Touched:** `api/lorehub/api/src/lib.rs`, `modules/lorehub/src/ancestry.rs`, `modules/lorehub/src/revisions.rs`, `modules/lorehub/src/tests.rs` (or `ancestry_tests.rs`).
- **Why now:** `modules/review`'s `merge_checks` needs the exact commit that merged each candidate `source_head` before Step 3 persists `merge_revision`.
- **How:**
  - Add `#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)] pub struct MergedMatch { pub source_head: String, pub merge_revision: String }` and additive `#[serde(default)] pub matches: Vec<MergedMatch>` on `lorehubapi::MergedHeads` (`api/lorehub/api/src/lib.rs:210-217`), keeping `pub merged: Vec<String>` unchanged.
  - In `modules/lorehub/src/ancestry.rs:111-158` (`merged`), replace the single-BFS walk with a two-phase walk under the same `Budget`:
    1. Walk `head`'s first-parent line (`parent[0]`) down to `below` first, marking every first-parent commit as seen with origin `None` (so fast-forward candidates on the first-parent line record `merge_revision = candidate`) and collecting `(merge_commit, parent[1])` pairs whenever `parent[1] != NONE`. Preserve the early-return at `ancestry.rs:128-131`, recording `merge_revision = head` when `head` is a candidate.
    2. Walk each collected `(merge_commit, parent[1])` side-branch in oldest-merge-first order (reversing the collected list), stopping at `below` and skipping commits already in `seen` (first-parent or earlier-merged commits), tagging every newly reached candidate in that side-branch with `merge_revision = merge_commit`.
  - Populate both `merged` and `matches` in `modules/lorehub/src/revisions.rs:70-95`.
- **Tests:** Unit tests in `modules/lorehub` proving (a) fast-forward (`merge_revision == source_head`), (b) single merge commit (`merge_revision == merge_commit`), (c) multi-commit push where `head` is above the merge commit (`merge_revision == merge_commit != head`), (d) `M2 -> B -> A -> C0` with `M2`'s `parent[1] = F2 -> C0` (ensuring `C0` stays fast-forward and earlier merges below `C0` are not attributed to `M2`), and (e) `F2` branching from an earlier feature `F1` merged at `M1` before `M2` (`F1` stays attributed to `M1`).
- **Verification:** `cargo test -p lorehub`.

### Step 2: Add `reviewapi` and `reviewevents` contracts, opscatalog and portal policy [core-implementer, flash, independent]

- **Touched:** `api/review/api/src/lib.rs`, `api/review/events/src/lib.rs`, `opscatalog/src/generated.rs`, `modules/apikeys/src/lib.rs`, `scripts/lib/portal.sh`, `scripts/lib/tracker.sh`, `tools/apikeysctl/src/tests.rs`, plus `reviewevents::Merged` test literals in `modules/notifications/src/review_tests.rs`, `modules/tracker/src/review_links_tests.rs`, `modules/audit/src/store_tests.rs`.
- **Why now:** All backend (`modules/review`) and conformance/splitproof work compiles against these contracts.
- **How:**
  - `api/review/api/src/lib.rs`:
    - Add `#[serde(default)] pub merge_revision: String` to `MergeRequest` (`:134-157`).
    - Add `#[serde(default)] pub verdict_comment: String` to `Reviewer` (`:189-207`).
    - Add `#[serde(default)] pub resolved_by_handle: String` to `ReviewComment` (`:215-228`).
    - Add `pub const MAX_MERGE_REVISIONS: usize = 50`, `pub const MAX_TIMELINE_LIMIT: i64 = 100`, `pub const MAX_REVISION_COMMENTS_LIMIT: i64 = 100`, and timeline kind constants (`TIMELINE_OPENED`, `TIMELINE_READY`, `TIMELINE_EDITED`, `TIMELINE_REVIEWERS`, `TIMELINE_PUSHED`, `TIMELINE_REVIEWED`, `TIMELINE_RESOLVED`, `TIMELINE_CLOSED`, `TIMELINE_REOPENED`, `TIMELINE_MERGED`, `TIMELINE_OVERRIDDEN`).
    - Add DTOs: `MergeRevisionRef { revision, merge_request_id, number, target_branch }`, `TimelineEvent { id, kind, actor_id, actor_handle, detail, created_at }`, `TimelinePage { items, next_cursor }`, `RevisionComment { id, repository, revision, author_id, author_handle, body, file, line, side, thread_root, created_at }`, `RevisionCommentPage { items, next_cursor }`.
    - Add `User` trait methods (all `auth = "user"`):
      - `#[http(POST "/review/repositories/{repository}/merge-revisions", auth = "user")] #[retry_safe] async fn by_merge_revisions(&self, identity: Identity, repository: String, revisions: Vec<String>) -> Result<Vec<MergeRevisionRef>, Error>;`
      - `#[http(POST "/review/merge-requests/{merge_request_id}/timeline", auth = "user")] #[retry_safe] async fn timeline(&self, identity: Identity, merge_request_id: String, cursor: String, limit: i64) -> Result<TimelinePage, Error>;`
      - `#[http(POST "/review/repositories/{repository}/revisions/{revision}/comments/list", auth = "user")] #[retry_safe] async fn revision_comments(&self, identity: Identity, repository: String, revision: String, cursor: String, limit: i64) -> Result<RevisionCommentPage, Error>;`
      - `#[http(POST "/review/repositories/{repository}/revisions/{revision}/comments", auth = "user")] async fn comment_revision(&self, identity: Identity, repository: String, revision: String, body: String, file: String, line: i64, side: String, thread_root: String) -> Result<RevisionComment, Error>;`
  - `api/review/events/src/lib.rs`: add `#[serde(default)] pub merge_revision: String` to `Merged` (`:171-196`) and update `golden_samples()`.
  - Regenerate `opscatalog/src/generated.rs` with `cargo run -p opscatalog-gen`.
  - Update policy lists for the 4 new `review.*` ops (`review.byMergeRevisions`, `review.timeline`, `review.revisionComments`, `review.commentRevision`):
    - Add all 4 to `DEV_CLIENT_POLICY` in `modules/apikeys/src/lib.rs:124-126` (so `dev-key-client` / `splitproof` / `devctl` can call them).
    - Add all 4 to `SWAROG_PORTAL_API_POLICY` in `scripts/lib/portal.sh:132`.
    - Add all 4 to `SWAROG_AGENT_IMPLEMENTER_API_POLICY` and `SWAROG_AGENT_REVIEWER_API_POLICY` in `scripts/lib/tracker.sh:17-18` (and mirror them in `tools/apikeysctl/src/tests.rs:289-344`, since both agent roles already hold `review.get` and `review.comment`).
  - Update `reviewevents::Merged` struct literals in `modules/notifications/src/review_tests.rs`, `modules/tracker/src/review_links_tests.rs`, and `modules/audit/src/store_tests.rs`.
- **Tests:** Existing `reviewevents` golden tests, `apikeys` policy tests, and `apikeysctl` role-policy tests (`modules/review` implements the new trait methods in Steps 3–5).
- **Verification:** `cargo check -p reviewapi -p reviewevents -p opscatalog` and `cargo test -p reviewevents -p apikeys -p apikeysctl`.

### Step 3: Implement `merge_revision`, `verdict_comment`, `resolved_by` and `by_merge_revisions` in `modules/review` [core-implementer, flash, independent]

- **Touched:** `modules/review/src/lib.rs`, `modules/review/src/schema_tests.rs`, `modules/review/src/store.rs`, `modules/review/src/store_purge.rs`, `modules/review/src/service.rs`, `modules/review/src/merge_checks.rs`, `modules/review/src/checks.rs`, `modules/review/src/tests.rs` (and topic test files).
- **Why now:** Lands all three existing-table DDL changes and their boot guards together before adding the two new tables.
- **How:**
  - Update `SCHEMA_DDL` in `modules/review/src/lib.rs:72-189`:
    - `review.merge_requests`: add `merge_revision text NOT NULL DEFAULT ''` and partial index `merge_requests_repo_merge_rev_idx ON review.merge_requests (repository, merge_revision) WHERE merge_revision <> ''`.
    - `review.reviewers`: add `verdict_comment text NOT NULL DEFAULT ''`.
    - `review.comments`: add `resolved_by_id text` and `resolved_by_handle text NOT NULL DEFAULT ''`.
  - Add `("merge_requests", "merge_revision")`, `("reviewers", "verdict_comment")`, `("comments", "resolved_by_id")`, `("comments", "resolved_by_handle")` to `ADDED_COLUMNS` (`modules/review/src/lib.rs:197-213`) and extend `schema_tests.rs` accordingly.
  - `merge_checks::mark_merged` + `store::mark_merged_tx`: map each matched `source_head` to its `merge_revision` from `MergedHeads.matches` (falling back to `head` if `matches` has no entry), write `merge_revision` on `review.merge_requests`, and set `reviewevents::Merged.merge_revision`.
  - `User::by_merge_revisions`: validate `repository` (Lore ID), `revisions.len() <= MAX_MERGE_REVISIONS`, and each revision (64 lowercase hex), check `readable`, and query `review.merge_requests WHERE repository = $1 AND merge_revision = ANY($2)` in one SQL round trip.
  - `User::review` + `store::set_reviewer_state_tx`: persist `body` into `review.reviewers.verdict_comment`. In `replace_reviewers_tx` (`modules/review/src/store.rs:609-637`), keep existing reviewers' `verdict_comment` untouched on `ON CONFLICT DO UPDATE` (just like `state`/`reviewed_head`/`rounds`), so newly added or removed-then-re-added reviewers get `verdict_comment = ''` from the column default while kept reviewers preserve their verdict quote.
  - `User::resolve` + `store::resolve_tx`: resolve caller's handle via `handle_of`, update `WHERE id = $1::uuid AND NOT resolved` setting `resolved = true, resolved_by_id = $2, resolved_by_handle = $3`, and return `bool` (`rows_affected() == 1`) so repeated idempotent `resolve` calls preserve the original resolver and signal no state change.
  - `store_purge.rs`: include `review.comments.resolved_by_id = $1` in `handle_repositories_tx` (matching `closed_by_id`/`merged_by_id`, not `handle <> ''`) and clear `resolved_by_id = NULL, resolved_by_handle = ''` in `clear_handles_tx`.
  - Add temporary `todo!()` stubs for `timeline`, `revision_comments`, `comment_revision` only if needed to compile Step 3 tests (replaced in Steps 4–5).
- **Tests:** `schema_tests.rs` pins every new `ADDED_COLUMNS` entry; DB tests prove `merge_revision` persistence + `by_merge_revisions` (including invalid input and unread repo `NotFound`), `verdict_comment` set/overwrite/clear, and `resolved_by_handle` set + user purge clearing.
- **Verification:** `cargo test -p review`.

### Step 4: Implement `review.timeline_events`, in-tx writes, `User::timeline` and purge [core-implementer, flash, independent]

- **Touched:** `modules/review/src/lib.rs`, `modules/review/src/timeline_store.rs` (new), `modules/review/src/service.rs`, `modules/review/src/merge_checks.rs`, `modules/review/src/store.rs`, `modules/review/src/store_purge.rs`, `modules/review/src/timeline_tests.rs` (new).
- **Why now:** Builds on Step 3's schema and `mark_merged_tx` so every MR mutation records its timeline row atomically.
- **How:**
  - Add `review.timeline_events` to `SCHEMA_DDL` (`modules/review/src/lib.rs`): `(id uuid PRIMARY KEY, merge_request_id uuid NOT NULL REFERENCES review.merge_requests(id) ON DELETE CASCADE, kind text NOT NULL, actor_id text, actor_handle text NOT NULL DEFAULT '', detail text NOT NULL DEFAULT '', created_at timestamptz NOT NULL DEFAULT clock_timestamp())` + index `(merge_request_id, created_at, id)`.
  - In `timeline_store.rs`, implement `insert_timeline_tx` and keyset-paged `list_timeline` (cursor = base64 `(created_at, id)`, ordered ascending).
  - Record a timeline row in the same DB transaction for: `create` (`opened`), `ready` (`ready`), `edit` (`edited`), `set_reviewers` (`reviewers`, detail = added/removed summary), `review` (`reviewed`, detail = verdict), `resolve` (`resolved`, detail = file or thread id — **only when `resolve_tx` returns `true`**, so idempotent retries never duplicate timeline rows), `close` (`closed`), `reopen` (`reopened`), `override_review` (`overridden`, detail = head), `track_push_tx` (`pushed`, detail = new `source_head`), and `mark_merged_tx` (`merged`, detail = `merge_revision`).
  - Lock order and purge safety in `track_push_tx` (`modules/review/src/store.rs:897-937`): mirror `mark_merged` (`modules/review/src/merge_checks.rs:306-312`) by calling `lock_users_tx` for `pushed_by` strictly **before** `lock_repository_tx` (matching `sweep_purged`'s lock order), writing `actor_id = None` when `pushed_by` is purged, and storing `actor_handle = ''` (since `BranchPushed` carries no handle and `on_branch_pushed` makes no `accounts::Directory` call).
  - Implement `User::timeline`: validate `merge_request_id`, `cursor`, `limit`, check `readable` on the MR's repository, return `TimelinePage`.
  - Update `store_purge.rs`: `handle_repositories_tx` (matching `timeline_events.actor_id = $1`) and `clear_handles_tx` clear `actor_id = NULL, actor_handle = ''` on `review.timeline_events` for purged users on non-authored MRs (authored MRs cascade via FK).
- **Tests:** `timeline_tests.rs` proves every event kind is recorded in-tx, idempotent `resolve` writes only one `resolved` row, `track_push_tx` omits purged `pushed_by`, keyset pagination works, unread repo returns `NotFound`, and user purge clears `actor_id`/`actor_handle`.
- **Verification:** `cargo test -p review`.

### Step 5: Implement `review.revision_comments`, `User::revision_comments`, `User::comment_revision` and purge [core-implementer, flash, independent]

- **Touched:** `modules/review/src/lib.rs`, `modules/review/src/revision_comments_store.rs` (new), `modules/review/src/service.rs`, `modules/review/src/checks.rs`, `modules/review/src/store_purge.rs`, `modules/review/src/revision_comments_tests.rs` (new).
- **Why now:** Completes the `review` backend implementation so all four new ops are live before conformance and splitproof.
- **How:**
  - Add `review.revision_comments` to `SCHEMA_DDL` (`modules/review/src/lib.rs`): `(id uuid PRIMARY KEY, repository text NOT NULL, revision text NOT NULL, author_id text NOT NULL, author_handle text NOT NULL, body text NOT NULL, file text NOT NULL DEFAULT '', line bigint NOT NULL DEFAULT 0, side text NOT NULL DEFAULT '', thread_root uuid REFERENCES review.revision_comments(id) ON DELETE CASCADE, created_at timestamptz NOT NULL DEFAULT clock_timestamp())` + index `(repository, revision, created_at, id)`.
  - Implement `User::revision_comments`: validate `repository`, `revision` (64 lowercase hex), `cursor`, `limit`; check `readable`; return keyset-paged `RevisionCommentPage` ordered by `(created_at ASC, id ASC)`.
  - Implement `User::comment_revision`: validate `repository`, `revision`, `body`, `file`, `line`, `side`, `thread_root` (reusing `checks.rs` caps); read `registration_generation` before `readable` (mirroring `create`, `modules/review/src/service.rs:256-275`), resolve caller handle, and open the transaction via `Service::begin_open(&repository, &caller, &[], generation)` (enforcing `lock_users_tx` -> `lock_repository_tx` -> `repository_tombstone_tx` -> `registration_generation` TOCTOU guard without needing an MR row); verify `thread_root` (if set) belongs to the same `(repository, revision)` and has `thread_root IS NULL`; insert and return `RevisionComment` (no durable event in this wave).
  - Update `store_purge.rs`: `sweep_repository_tx` deletes `review.revision_comments WHERE repository = $1`; `handle_repositories_tx` unions `SELECT repository FROM review.revision_comments WHERE author_id = $1 AND author_handle <> ''` (since `revision_comments` has no `merge_request_id`) and `clear_handles_tx` clears `author_handle = ''` on `review.revision_comments` when a user is purged.
- **Tests:** `revision_comments_tests.rs` proves file-level, line-level, and reply threads, rejects cross-revision or nested `thread_root`, returns `NotFound` on unread repo, deletes rows on repo purge, and clears `author_handle` on user purge.
- **Verification:** `cargo test -p review`.

### Step 6: Add conformance policies, CapCases, splitproof assertions and bless baselines [test-author, flash, independent]

- **Touched:** `tools/conformance/src/policy.rs`, `tools/conformance/input-fields.golden.tsv`, `tools/splitproof/src/review_checks.rs`, `docs/reference/public-api-baseline/lorehubapi.txt`, `docs/reference/public-api-baseline/reviewapi.txt`, `docs/reference/public-api-baseline/reviewevents.txt`, `docs/reference/contract-golden/contracts.txt`.
- **Why now:** All backend contracts and implementations are final; conformance, baselines and splitproof must prove every new op and field across the split topology before portal work builds on them.
- **How:**
  - Add `Validated` entries and `CapCase` tests in `tools/conformance/src/policy.rs` for every new external input field on `review.byMergeRevisions`, `review.timeline`, `review.revisionComments`, and `review.commentRevision`; update `tools/conformance/input-fields.golden.tsv` with only the new rows.
  - Extend `tools/splitproof/src/review_checks.rs` to assert across monolith and split (`gateway-svc` -> `review-svc` -> `lorehub-svc`): (a) merged MR carries `merge_revision` and `review.byMergeRevisions` returns it, (b) `verdict_comment` appears on `Reviewer` after `review.review`, (c) `resolved_by_handle` appears after `review.resolve`, (d) `review.timeline` returns lifecycle events, and (e) `review.commentRevision` + `review.revisionComments` round-trip and refuse an unreadable repository with 404. Ensure `review_checks.rs` teardown/cleanup also deletes `review.revision_comments` rows for the pass's repositories.
  - Re-bless baselines (`verifyctl -- --bless-public-api`, `--bless-contract-golden`) and verify `git diff` contains only the planned additive changes.
- **Tests:** Conformance `CapCase`s + splitproof assertions (audited by `proof-auditor`).
- **Verification:** `cargo run -p verifyctl -- --stage fortress --stage public-api --stage contract-golden --stage conformance --stage splitproof` (following `safe-verification`, after checking no other cargo/fleet is running).
- **Note:** Conformance policies/CapCases, baselines (`conformance`, `contract-golden`, `public-api` PASS), and splitproof `[RV12]`–`[RV16]` code landed in `42b0c5f2`; live `splitproof` execution is held per owner instruction until Waves A–D finish.

### Step 7: Wire `merge_revision`, `verdict_comment` and `resolved_by` in `portal/` [core-implementer, flash, mechanical]

- **Touched:** `portal/src/gateway/review.rs`, `portal/src/fake_gateway/review.rs`, `portal/src/history_pages.rs`, `portal/src/pages_history.rs`, `portal/src/merge_box.rs`, `portal/src/merge_request_pages.rs`, `portal/src/templates/history.html`, `portal/src/templates/revision.html`, `portal/src/templates/merge-request.html`, `portal/src/templates/merge-request-files.html`, and corresponding `*_tests.rs`.
- **Why now:** Consumes Step 3's fields on the existing portal pages before adding the two new UI surfaces (Timeline and Revision comments).
- **How:**
  - Extend `portal/src/gateway/review.rs` and `portal/src/fake_gateway/review.rs` with `merge_revision`, `verdict_comment`, `resolved_by_handle`, and `by_merge_revisions`.
  - History (`history_pages.rs`, `pages_history.rs`, `history.html`): for signed-in callers, batch-call `by_merge_revisions` for merge rows under `READS_TIME` (marking stale on error/timeout) and render `!N` link to `/r/{repo}/mr/{id}`.
  - Revision (`history_pages.rs`, `pages_history.rs`, `revision.html`): for signed-in callers on a merge revision, call `by_merge_revisions` and render `merge of !N into <target_branch>` linking to the MR.
  - Merge box (`merge_box.rs`, `merge-request.html`): render the reviewer's `verdict_comment` quote in the *Changes requested* detail when non-empty.
  - Resolved threads (`merge_request_pages.rs`, `merge-request.html`, `merge-request-files.html`): render `Resolved by <handle>` when `resolved_by_handle` is non-empty, falling back to `Resolved` when empty.
- **Tests:** Portal unit/route tests proving every rendered element and stale fallback; reverting any template or mapping breaks a test.
- **Verification:** `cargo test -p portal`.

### Step 8: Wire MR Timeline on Conversation page in `portal/` [core-implementer, flash, mechanical]

- **Touched:** `portal/src/gateway/review.rs`, `portal/src/fake_gateway/review.rs`, `portal/src/merge_request_pages.rs`, `portal/src/templates/merge-request.html`, `portal/src/merge_request_pages_tests.rs`.
- **Why now:** Adds the Conversation timeline view over Step 4's `review.timeline` op.
- **How:**
  - Add `timeline(merge_request_id, cursor, limit)` to `portal/src/gateway/review.rs` and `portal/src/fake_gateway/review.rs`.
  - On `GET /r/{id}/mr/{mr}`, fetch `review.timeline` under `READS_TIME` (marking the page stale if unavailable or late) and render compact timeline rows matching `UILayout/portal/merge-request.html:138-141` (pushes, reviewer changes, verdicts, resolved, ready, close/reopen, merged, override), using handles and relative times (rendering `pushed` / purged rows gracefully when `actor_handle` is empty, e.g. `"Pushed <short-rev>"` without a blank author).
- **Tests:** Portal tests in `merge_request_pages_tests.rs` asserting timeline rows render for each event kind and that a failed timeline read marks the page stale without failing the page.
- **Verification:** `cargo test -p portal`.

### Step 9: Wire Revision comments on Revision page in `portal/` [core-implementer, flash, mechanical]

- **Touched:** `portal/src/gateway/review.rs`, `portal/src/fake_gateway/review.rs`, `portal/src/history_pages.rs`, `portal/src/pages_history.rs`, `portal/src/main.rs`, `portal/src/templates/revision.html`, `portal/src/templates/file-diff.html`, `portal/src/history_pages_tests.rs`.
- **Why now:** Adds line and file comment threads on the Revision page over Step 5's `review.revisionComments` and `review.commentRevision` ops.
- **How:**
  - Add `revision_comments` and `comment_revision` to `portal/src/gateway/review.rs` and `portal/src/fake_gateway/review.rs`.
  - On `GET /r/{id}/rev/{sig}` (signed-in only), fetch `review.revision_comments` under `READS_TIME` (marking stale on failure/timeout), group into file-level and line-level threads, populate `FileDiff` (`line_href`, `file_level`, `DiffRow.threads`, `form`, keeping `FileDiff.viewed = "unknown"` so `file-diff.html:11` does not render the MR "Mark viewed" form), and share/render the `show_thread` and `comment_form` macros in `revision.html`.
  - Mount `POST /r/{id}/rev/{sig}/comment` under `require_session` in `portal/src/main.rs` (not inside `history_pages::routes()`, which runs under `optional_session` via `browse_pages::routes()`), CSRF-checked, calling `comment_revision`, redirecting back to the file/line anchor on success or re-rendering with refusal banner on error.
- **Tests:** Portal tests in `history_pages_tests.rs` proving line comments, file comments, replies, anonymous read omission, CSRF refusal, and stale fallback on comment read failure.
- **Verification:** `cargo test -p portal`.

### Step 10: Update TODOs and design inventory [docs-writer, flash]

- **Touched:** `docs/todo/review.md`, `docs/todo/review-done.md`, `docs/todo/lorehub.md`, `docs/design/2026-12-12-0000-lore-portal-mockup-inventory.md`, `docs/design/2026-12-14-1652-lore-portal-schema-wave-summary.md`.
- **Why now:** Closes all landed items in the status docs once code, gates, and portal views are verified.
- **How:**
  - Tick or move to `review-done.md`: MR timeline, `resolved_by`, `verdict_comment` quote, `merge_revision` on History/Revision, and Revision comments (noting `@mention` notifications remain for Wave C).
  - Mark Wave A (`review`) complete in `docs/design/2026-12-14-1652-lore-portal-schema-wave-summary.md` and update the matching rows in `docs/design/2026-12-12-0000-lore-portal-mockup-inventory.md`.
- **Verification:** Prose-only review against landed commits.
