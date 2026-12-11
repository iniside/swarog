# Lore portal: review screens (roadmap Step 13)

Status: approved by the owner 2026-12-10

Parent: `docs/plans/2026-11-24-0004-lore-integration-roadmap-plan.md`, section D, Step 13.

## Context

**Requested outcome (owner, 2026-12-10):** "dobra mozemy chyba zrobic resreach pod 13" — the roadmap's Step 13: in the
portal a signed-in player compares branches, opens a merge request, lists merge requests (across repositories and per
repository), reads and reviews one (conversation, files changed with inline threads, revisions, merge box with the
merge commands), sees the locks of a repository and their own locks, and reads their notifications. The BFF calls the
review, lore and notifications player ops through the gateway with the session's bearer and `X-Api-Key`.

**Owner decisions (2026-12-10):**
1. Cross-repository lists are server-side: the review list op reads every repository the caller may read ("Review
   requested", "Mine", "All open"); "My locks" is a lore op over `lore.locks`.
2. Review gains state counts for the tabs, closed-by and merged-by, editing the title and description, and author and
   reviewer filters. The draft-review batch ("3 pending comments") is dropped from the mockups. Unsubscribe,
   per-reason notification preferences and required approvals are deferred (`docs/todo/review.md`,
   `docs/todo/notifications.md`, `### Deferred`).
3. Locks are read-only in the portal: no release, bulk release, ask to release or lock it now (`docs/todo/lore.md`,
   "No lock or release from the portal", may change later).
4. No live notification push; the portal reads notifications on page load.
5. Editing a merge request: the author only ("Autor"), only while it is open, no notification.
6. A comment gets a `side` (old/new), so a deleted line can carry a thread ("Ok").
7. My locks: the "Merge request" column is composed in the portal (a lock on branch X shows the caller's open merge
   request whose source branch is X in that repository); the "Held by others on my files" tab is dropped and deferred
   (`docs/todo/lore.md` `### Deferred`); the "merging releases its author's locks" footer and the release panel go.
8. The per-repository lock view moves from loreserver's `LockService.Query` to a lore player op over `lore.locks`.
9. "Viewed" is a plain POST form with a page reload; `boot.js` is unchanged.

**Exclusions:** merging from the portal (planned separately, roadmap); lock writes; unsubscribe; notification
preferences; required approvals; live push; split diff view (the portal renders unified only, as on the revision
page); binary previews (`docs/todo/lore.md` Deferred); the C# client; weles; admincheck; loreserver changes.

### Overlap (why extend, not build)

- **Review ops** (`api/review/api/src/lib.rs:202`, `modules/review/src/service.rs`, `store.rs`): all twelve player
  ops exist; this plan extends `list` (cross-repository, filters, counts), `MergeRequest` (closed/merged by, comment
  count), `comment` (side) and adds one op, `edit`. No second review store.
- **Notifications** (`api/notifications/api/src/lib.rs:122-167`): `list` (unread filter, repository, kind, unread
  count), `mark_read`, `mark_all_read`, `delete` already cover the page; nothing is added.
- **Locks:** `lore.locks` (`modules/lore/src/lib.rs:158`, sole writer `reconcile.rs:239` `apply_locks`) already
  holds every lock with its branch and owner; the admin's lock reads (`modules/lore/src/admin_reads.rs:416-570`,
  `STALE` at :12) already page and flag stale locks. The two player ops reuse that query shape; the portal's
  `Lore::locks` (`portal/src/lore/history.rs:250`) is removed, not kept beside them.
- **Portal diff and history:** `Lore::diff` (`history.rs:142`, 3-way with `conflicts` between two branches,
  `cut` at `DIFF_CAP`), `Lore::history` (:203), `divergence` (:225), `pages_history::line_diff` (:387),
  `file_diff` (:454) and the `DiffRow`/`Hunk` rows are reused for compare, files changed and revisions; no second
  diff renderer, no second history walker.
- **Portal op client:** `portal/src/gateway.rs` (`call` :146, `send` :152, `OpError`) and its test double
  `portal/src/fake_gateway.rs` gain the new routes; the manage pages' pattern (`csrf_ok`, bearer from
  `session.login`, refused banner, re-render) is copied for every form.

## Invariants

- **I1.** Every rule lives in the module that owns the data: review authorizes over `authzapi` kind `lore` action
  `read` (and author-only where stated), lore over the same kind; the portal only renders answers.
- **I2.** A merge request or lock in a repository the caller cannot read is invisible: NotFound on a direct read, absent
  from every list and every count.
- **I3.** Both topologies: every new or changed op is `#[http]`, reachable through gateway-svc in the split (review and
  lore already have Edge specs), in the op catalog, the contract golden and the conformance goldens.
- **I4.** Contract breaks are DROP + boot fresh: review's new columns are create-only DDL. Review has no guard today
  (plain `CREATE TABLE IF NOT EXISTS`, `modules/review/src/lib.rs:51-135`), so Step 2 adds one copied from lore's
  `ADDED_COLUMNS` check (`modules/lore/src/lib.rs:545-570`): an old table refuses to boot and names DROP SCHEMA.
  No data migration, no dual-write.
- **I5.** Event changes are additive with `#[serde(default)]`; `Updated::change` gains a value, notifications'
  `updated_fan` ignores values it does not know (no notification for an edit, decision 5).
- **I6.** No portal page waits on a write it did not make: every form posts, the handler re-reads and re-renders (no
  PRG), as the manage pages do.
- **I7.** "Mine" compares player ids (the id token's `sub`), never handles: the portal sends `Session.player_id` to
  the review filters and compares lock owners by id.
- **I8.** Mergeability has three states: clean (diff finished, no conflicts), conflicts, unknown (diff cut or failed);
  unknown is never shown as clean.

## Steps

Every code step: hand-format (no `cargo fmt`), tests in the same step to the bar "revert and the test fails", one
test rollout at a time (`safe-verification`), commit `(lore-portal-review step N)`. Every step that changes an op
signature, a wire type or an event payload updates, in that step, the hand-kept lists a `cargo test` checks: the op
catalog (`opscatalog/src/generated.rs`), `docs/reference/contract-golden/contracts.txt`,
`tools/conformance/input-fields.golden.tsv`, the `Validated` entries and caps in `tools/conformance/src/policy.rs`
and the module's `conformance` cases, the event golden samples (`api/review/events/src/tests.rs`) the apikeys
dev policy (`modules/apikeys/src/lib.rs:124-126`) for a new op, and the public-api baseline
(`docs/reference/public-api-baseline/<crate>.txt`, `cargo run -p verifyctl -- --bless-public-api`, the diff checked
by hand) for a changed contract crate (added 2026-12-10 after the Step 3 review). From Step 6 on (owner, 2026-12-10)
the generated goldens and baselines (contract golden, input-fields golden, public-api baseline) are not re-blessed per
step and no verifyctl stage runs per step: while features keep landing a per-step bless only re-records the diff.
They are regenerated once, with one verifyctl run, in Step 15.

### Step 1: Mockups

- (a) `UILayout/portal`: `merge-requests.html`, `repo-merge-requests.html`, `merge-request.html`,
  `merge-request-files.html`, `merge-box-states.html`, `compare.html`, `new-merge-request.html`,
  `repo-locks.html`, `my-locks.html`, `notifications.html`.
- (b) First: the mockups are the spec of every later portal step.
- (c) Remove: the pending-review batch; Unsubscribe; Release lock, bulk release and selection checkboxes, Ask to
  release, Lock it now, "Your lock" buttons; "Held by others on my files" tab and panel; the release panel and the
  "Merging a merge request releases its author's locks" footer; the "Notify me about" panel; the Sort buttons (lists
  are newest first); the Unified/Split toggle; the count on the notifications "All" tab (the op returns only the unread
  count). Replace "Copy merge commands" with the commands shown in a `<pre>` (no clipboard script). The "viewed"
  checkbox becomes a button-styled form. Keep everything else; record the edits in `UILayout/portal/README.md`.
- (d) `[opus]` mockup-implementer. Test: none (static mockups).

### Step 2: Review storage — closed by, merged by, comment side, comment count

- (a) `modules/review/src/lib.rs` (DDL :51-135, indexes :187-210, new added-column check), `store.rs` (`MR_COLUMNS` :31,
  close/reopen writes, `track_push_tx` :673, `mark_merged_tx` :787, `clear_handles_tx` :934, comment insert),
  `merge_checks.rs` (worker), `api/review/api/src/lib.rs` (`MergeRequest`, `ReviewComment`, `comment`),
  `api/review/events/src/lib.rs` (`Merged`, `Commented`), golden samples, `modules/review/src/tests.rs`,
  `merge_checks_tests.rs`, `purge_tests.rs`; plus the contract files of the common touch list.
- (b) The list and detail screens show closed-by/merged-by and comment counts; inline threads need `side`.
- (c) Columns: `merge_requests.closed_by_id`, `closed_by_handle`, `closed_at` (set by close in its transaction,
  cleared by reopen); `merge_requests.merged_by_id`, `merged_by_handle`; `merge_checks.pushed_by` (nullable) written
  by `track_push_tx` from `lore.branch_pushed.pushed_by` ONLY on the target-push row (head set, :708-709); the
  source-push row (head `""`, :695-697) and `queue_source_recheck_tx` (:628) leave it NULL, so a merge detected by
  those rows has an empty merged-by rather than crediting the source author; `comments.side` (`''`, `old`, `new`). The merge-check
  worker resolves `pushed_by` to a handle through `accountsapi::Directory::players_by_id` BEFORE its transaction (a
  failed lookup leaves the handle empty, the id kept) and `mark_merged_tx` writes both. `MergeRequest` gains
  `closed_by_handle`, `closed_at`, `merged_by_handle`, `comment_count` (all comments of the merge request, replies
  included, read by a correlated count per row in `list` and `get`); `ReviewComment` gains `side`. `comment` gains
  `side`: a `line > 0` needs `side` `old` or `new`, `line == 0` needs `side` empty, else Invalid. `Merged`
  gains `#[serde(default)] merged_by_id: Option<String>`; `Commented` gains `#[serde(default)] side: String`. Purge's
  `clear_handles_tx` also clears `closed_by_handle` and `merged_by_handle` of the deleted player (and the ids, as for
  the author). The added-column check (I4) is new in review: copy lore's `ADDED_COLUMNS` and its refuse-in-`migrate` query, listing
  the six new columns over `merge_requests`, `merge_checks` and `comments`; the refusal names DROP SCHEMA review
  CASCADE.
- (d) `[opus]` core-implementer. Tests: close then reopen clears closed-by; merged-by comes from the push that merged;
  a push with `pushed_by` None merges with empty merged-by; side validation (each Invalid arm); comment count counts
  replies; purge clears the new handles; an old `Merged`/`Commented` payload without the new fields deserializes; a merge
  marked by a source-push row leaves merged-by empty; a table without a new column refuses to boot.

### Step 3: Review list — every readable repository, filters, counts

- (a) `api/review/api/src/lib.rs` (`list`), `modules/review/src/service.rs` (list, `may_read` :339),
  `store.rs` (`list` :492), `lib.rs` (indexes), `tests.rs`; plus the common touch list (`review.list` rows at
  `input-fields.golden.tsv:229-231`, `contracts.txt`).
- (b) Both list screens read this one op; Step 2's fields ride its rows.
- (c) `list(identity, repository, state, author_id, reviewer_id, cursor, limit) -> MergeRequestPage`, `MergeRequestPage`
  gains `counts: StateCounts { open, merged, closed }`. `repository` empty means every repository the caller may
  read: `AuthzQuery::resources_for(caller, "lore", "read", …)` paged to the end; `Resources::All` adds no repository
  filter, `Only` binds `repository = ANY($1)` (an empty set answers an empty page with zero counts, no query).
  `repository` set keeps today's `may_read` (NotFound when unreadable). `author_id` and `reviewer_id` are player ids
  (empty = any; I7: the portal sends `Session.player_id`, no handle lookup); an id that matches nothing answers an
  empty page. `reviewer_id` matches a reviewer row in any state (EXISTS). `counts` apply every filter except `state` (one `GROUP BY state` query). Ordering and cursor
  are unchanged (`created_at DESC, id DESC`). New indexes: `merge_requests (author_id, state, created_at DESC, id
  DESC)`, `reviewers (player_id, merge_request_id)`. Rename nothing; the HTTP path stays.
- (d) `[opus]` core-implementer. Tests: an unreadable repository's merge requests never appear in the cross list or
  its counts (I2); `All` sees every repository; author and reviewer filters; counts ignore `state` and honour the
  other filters; `Only` with an empty set → empty page; keyset paging across repositories.

### Step 4: Review edit

- (a) `api/review/api/src/lib.rs` (new `edit`; `create`'s "not editable later" sentence goes),
  `api/review/events/src/lib.rs` (`Change::Edited`), `modules/review/src/service.rs`, `store.rs`,
  `modules/review/src/lib.rs` (registration is by the generated glue), the op catalog
  (`opscatalog/src/generated.rs`), `docs/reference/contract-golden/contracts.txt`,
  `tools/conformance/input-fields.golden.tsv`, `tools/conformance/src/policy.rs` (Validated entries, :290),
  `modules/apikeys/src/lib.rs` dev policy (:124-126), `tests.rs`.
- (b) After Step 3 (both touch the same contract files; serial avoids conflicts).
- (c) `#[http(verb = "POST", path = "/review/merge-requests/{id}/edit", auth = "player", success = 200)]` with
  `path_args(merge_request_id = "id")` (as the ops from `api/review/api/src/lib.rs:262`) and no `#[retry_safe]` (a
  replayed edit could undo a newer one): `edit(identity, merge_request_id, title, description) -> MergeRequest`. Author only (another reader Forbidden, a non-reader
  NotFound); open only (closed or merged Conflict); title validated as in `create`; same title and description →
  Ok, no write, no event; else update + `Updated { change: Change::Edited, … }` in one transaction under the
  repository lock. Notifications unchanged (I5); a test there proves an `edited` update writes no row.
- (d) `[opus]` core-implementer. Tests: author edit, non-author Forbidden, closed Conflict, no-op emits nothing,
  notifications ignore `edited`.

### Step 5: Lore lock reads

- (a) `api/lore/api/src/lib.rs` (`Player`: `locks`, `my_locks`, types `Lock`, `LockPage`),
  `modules/lore/src/player.rs` (or the file holding `Player`'s impl), `store.rs`, `lib.rs` (index on
  `lore.locks (owner)`), op catalog, contract golden, conformance goldens and policy, apikeys dev policy, `tests.rs`.
- (b) The locks screens (Step 12) and the merge box (Step 9b) read them.
- (c) `locks(identity, repository, branch, cursor, limit)`: `read` on the repository (else NotFound); `branch`
  empty = every branch, else the branch name joined through `lore.branch_heads`; rows `Lock { repository,
  repository_name, branch, path, owner_id, owner_handle, locked_at, stale }`, `stale` by admin_reads' `STALE`,
  oldest first, keyset paged, limit clamped to 100. `my_locks(identity, cursor, limit)`: `WHERE owner = caller`
  (loreserver writes the token's `sub`, the player id: `lock_as_user(.., &caller_context.user_id)` at about
  `G:/References/lore/lore-server/src/grpc/lock_service.rs:203`; an admin lock from `handle_admin_lock` :619-647
  may carry any owner string, which then never equals a player id and shows with an empty handle in `locks`),
  restricted in the same query to the repositories of one `resources_for(caller, "lore", "read")` (`All` = no
  filter, `Only` = `repository = ANY($ids)`, empty set = empty page), as Step 3, so pages are never short; same
  row type. Handles come
  from one `players_by_id` lookup per page (a failed lookup leaves them empty, as `list`). Without the bridge both
  answer Unavailable (the table is empty then, and empty must not read as "no locks").
- (d) `[opus]` core-implementer. Tests: unreadable repository NotFound / filtered out of my_locks; branch filter;
  stale flag; paging; no bridge → Unavailable.

### Step 6: Portal access to the new ops

- (a) `scripts/lib/portal.sh:128` (`SWAROG_PORTAL_API_POLICY`), `tools/apikeysctl/src/tests.rs:182-196`,
  installer docs in `docs/reference/lore.md`.
- (b) Every later portal step calls these ops through the gateway.
- (c) The policy adds `review.list, review.get, review.create, review.edit, review.ready, review.setReviewers,
  review.comment, review.resolve, review.review, review.viewed, review.viewedFiles, review.close, review.reopen,
  lore.locks, lore.myLocks, notifications.list, notifications.markRead, notifications.markAllRead`. A host installed
  before this plan gets the new policy when the installer re-runs (Step 16 checks it).
- (d) `[sonnet]` core-implementer. Test: `the_installer_portal_policy_is_every_lore_player_op` today asserts the
  policy equals `loreapi::player_rpc::wire_ops()`; it becomes: lore's wire ops + review's wire ops + exactly
  `notifications.list`, `markRead`, `markAllRead` (no `delete`), and is renamed to say so.

### Step 7a: Session player id and the file-page lock

- (a) `portal/src/auth/mod.rs` (:301-308), `portal/src/session.rs` (`Session` :47), `portal/src/gateway.rs` +
  `fake_gateway.rs` (`lore.locks` only), `portal/src/pages.rs` (`lock_view` :458), `browse_pages.rs:366-373`,
  `portal/src/lore/history.rs:250`, `portal/src/lore/browse.rs:242` and their tests (`lore/tests.rs:299,542`,
  `history_tests.rs:104,378-409`, `pages_tests.rs:316-346`).
- (b) Every later portal step needs the caller's player id (I7); this also fixes today's "mine" bug (`lock_view`
  compares the lock owner, a player id, with the handle, so it never matches).
- (c) The id-token check returns `sub` (already required at :301) beside `preferred_username`; `Session` gains
  `player_id`. A typed `lore.locks` call on the existing `call`/`OpError` path; the file page reads it for its
  branch; `lock_view` takes lore's `Lock` rows and the session player id. `Lore::locks` and `Repo::locks` are
  removed with their tests (decision 8). Unavailable renders "unknown", as today's `None`.
- (d) `[opus]` core-implementer. Tests: `lock_view` "mine" by id (an owner equal to the session id is mine, one
  equal to the handle is not); Unavailable → unknown; the session carries `sub`.

### Step 7a2: Public lock read

Added 2026-12-10 after the Step 7a review: `lore.locks` needs `read` for the caller, so a page the portal opened
with the public client token (an anonymous visitor, or a signed-in player with no grant on a public repository) shows
"Lock state unavailable" where it used to show the real lock.

- (a) `api/lore/api/src/lib.rs` (`Player`), `modules/lore/src/locks.rs`, `player.rs` (`public_list`), conformance
  policy for the new op, `scripts/lib/portal.sh` policy, `portal/src/gateway.rs`, `fake_gateway.rs`,
  `browse_pages.rs` (`file_locks`), `lore/browse.rs` (the public-token fallback), docs `lore-portal.md`.
- (b) The file page shows lock state on public repositories to everyone who can open the page.
- (c) `lore.publicLocks` (`auth = "none"`, `#[retry_safe]`, same request and `LockPage` as `lore.locks`): reads as
  `LORE_PUBLIC_CLIENT_ID` the way `publicList` does — the repository must be one that client reads, else NotFound;
  unset client NotFound; Unavailable without the bridge. Same query as `lore.locks`, but each lock's `owner_id` is
  cleared, as `publicList` clears the pusher id: a signed-out reader gets the handle, never the player id (portal shows
  no owner rather than an id when the handle is empty). The portal calls
  `publicLocks` when the page was opened with the public token, `locks` otherwise.
- (d) `[opus]` core-implementer. Tests: public repository answers its locks; private repository and unset client are
  NotFound; no bridge Unavailable; the portal file page for an anonymous visitor and for a signed-in player with no
  grant shows the lock through `publicLocks`; the policy test (lore wire ops) passes with the new op.

### Step 7b: Portal client for the review ops

- (a) `portal/src/gateway.rs`, `fake_gateway.rs`, `gateway_tests.rs`.
- (b) Steps 8-12 call these.
- (c) One typed method per review op of Step 6 (thirteen), on `call`/`OpError`; the fake serves them from in-memory
  state enough for the page tests (list filters and counts, get with comments, each write).
- (d) `[opus]` core-implementer. Tests: request shape and error mapping per method on the fake.

### Step 7c: Portal client for lore.myLocks and notifications

- (a) As 7b.
- (b) Steps 12-13 call these.
- (c) `lore.myLocks`, `notifications.list`, `markRead`, `markAllRead` as 7b.
- (d) `[sonnet]` core-implementer (mechanical after 7b's pattern). Tests: as 7b.

### Step 8a: Merge request lists

- (a) `portal/src/review_pages.rs` (new), `portal/src/templates/merge-requests.html`, `repo-merge-requests.html`,
  `portal/src/pages.rs` (`TEMPLATES` grows), `portal/src/main.rs` (router), the repository tab bar (Merge requests
  count), `portal/src/review_pages_tests.rs`.
- (b) The entry points to every other screen.
- (c) `/merge-requests?tab=open|merged|closed&who=review|mine|all&cursor=` calls `list` with `repository` empty and
  `reviewer_id` or `author_id` = `Session.player_id`; `/r/{id}/merge-requests?…` with the repository. Repository
  names for cross rows come from ONE `lore.list` page (limit 100) read in the same request; an id not on it shows the
  id. Signed out: redirect to sign-in.
- (d) `[opus]` core-implementer, templates from the mockup checklist (`mockup-implementation`). Tests: render per tab,
  signed-out redirect, counts, a repository name not on the page.

### Step 8b: "Open merge requests" column on the repositories list

- (a) `portal/src/templates/repositories.html`, its handler, tests.
- (b) Deferred to this plan by the 12b plan's Exclusions.
- (c) Per listed repository one `list(repository, state open, limit 1)` and its `counts.open` (at most one call per
  row on a page of at most 100, run concurrently); a failed call shows "—". Superseded by Step 8c: the listing holds
  up to 1000 rows and the per-row calls break the round-trip rule.
- (d) `[sonnet]` core-implementer. Tests: count shown, failure shows "—".

### Step 8c: Open merge request counts in one call per page

- (a) `api/review/api/src/lib.rs` (op `open_counts` on `Player`, DTO `RepositoryCount`, contract constant
  `MAX_COUNTED_REPOSITORIES: usize = 1_000`), `api/review/api/src/tests.rs` (`review.openCounts` in `READS`, in the
  success table with 200, and in the no-path-argument exemption), `modules/review/src/service.rs`, `store.rs`, its
  tests, `modules/review/src/conformance.rs` (CapCases: one id at the probed length, the count cap),
  `tools/conformance/src/policy.rs` (`review.openCounts`/`repositories`, modelled on `review.setReviewers`/`reviewers`:
  per-item `Validated` cap `ID_HEX_BYTES` plus the count cap), `opscatalog/src/generated.rs` (`cargo run -p
  opscatalog-gen`), `modules/apikeys/src/lib.rs` dev policy, `scripts/lib/portal.sh` `SWAROG_PORTAL_API_POLICY`;
  `portal/src/gateway/review.rs` (local DTO copy and client), `portal/src/fake_gateway/review.rs`,
  `portal/src/browse_pages.rs`, `portal/src/review_pages_tests.rs`. `contracts.txt`, `input-fields.golden.tsv` and
  the public-api baselines are NOT blessed here: they regenerate once in Step 15.
- (b) Replaces Step 8b's per-row fan-out, which broke the "Fewest round trips per request" rule
  (`.agents/shared/gamebackend.md`) and, in the split, spent gateway-svc's shared per-IP rate limit (20 rps, burst
  40) on one page of up to 1000 rows (`LISTING_CAP`, not the 100 the Step 8b text assumed). Plan defect, owner
  decision 2026-12-10: a batch op.
- (c) `open_counts(identity, repositories: Vec<String>) -> Vec<RepositoryCount { repository, open }>`,
  `#[http(verb = "POST", path = "/review/merge-requests/open-counts", auth = "player", success = 200)]`,
  `#[retry_safe]` (a read). Order of checks: the count (more than `MAX_COUNTED_REPOSITORIES` is Invalid), then each
  id's shape (`check_lore_id`, as `list`'s `repository`; malformed is Invalid), both before authz. An empty list
  answers empty with no authz call and no query. Duplicate ids are answered once; the answer is sorted by
  `repository`. Authz once through `readable_repositories`: under `All` the statement binds the asked ids, under a
  readable set it binds the asked ids intersected with that set; ids the caller cannot read are left out, never an
  error (the same signal as `list`'s NotFound). One statement: `SELECT repository, count(*) FROM
  review.merge_requests WHERE state = 'open' AND repository = ANY($1) GROUP BY repository`
  (`merge_requests_state_idx` serves it); a bound id with no open merge request answers `open: 0`.
  Portal: `open_counts` in `browse_pages.rs` becomes ONE `review.open_counts` call with the ids of the rows
  `pages::matching` kept, under `COUNT_BUDGET` (fix its doc, which names only the tab count); the portal keeps its
  own copy of the cap with a `const` assert `LISTING_CAP <=` it. An id missing from the answer, a failure or a
  timeout shows "—", with at most one warn per page. Public-only rows a signed-in player's listing appends
  (`portal/src/lore/browse.rs`) are usually unreadable to the player, so they show "—". Signed out: no call, "—".
  Delete the per-row path: the `join_all` fan-out over `open_merge_requests` in `browse_pages.rs` and the tests
  `the_repositories_list_counts_the_open_merge_requests_one_call_per_row` and
  `a_failed_count_shows_a_dash_for_its_repository_only`, plus the fake's `review_status_when` if nothing else uses it.
  The repo page's tab count keeps its `list(limit 1)` read. If the single call is too slow on the host the column
  drops (owner check in Step 16).
- (d) `[opus]` core-implementer. Tests: module — counts per id, an unreadable id left out, a readable id with none
  at 0, `Resources::All`, an empty list with no authz call, duplicates answered once, authz unreachable is
  Unavailable (`conformance.rs`'s `DownAuthz` or the tests' double), over the cap and a malformed id Invalid;
  portal — exactly one `review.openCounts` call per page carrying exactly the filtered ids (`?q=`), an id left out
  shows "—", a public-only row shows "—", failure shows "—", a slow service renders within about `COUNT_BUDGET` plus a
  margin, no call signed out. Crates to test: `review`, `reviewapi`, `reviewrpc` (`api/review/*`), `portal`,
  `opscatalog`, `conformance`, `apikeys`, `apikeysctl`. Step 14's splitproof covers `open_counts` through gateway-svc.

### Step 9a: Merge request conversation

- (a) `portal/src/review_pages.rs`, `templates/merge-request.html`, `portal/src/review_pages_tests.rs`.
- (b) After the lists; files changed (Step 10) reuses its header.
- (c) `/r/{id}/mr/{mr}`: `get` (comments paged by `cursor`), threads grouped by `thread_root`; forms (CSRF, re-render
  with a banner on refusal): comment, reply, resolve, review (approve / request changes + body), close, reopen, ready,
  set reviewers (handles, comma-separated, resolved by the review op as today), edit (shown only when
  `author_id == Session.player_id` and open).
- (d) `[opus]` core-implementer. Tests: each form's success and refusal render; edit hidden for a non-author.

### Step 9b: Merge box

- (a) As 9a.
- (b) After 9a; needs Step 5's `lore.locks`.
- (c) State from `state`, `draft`, the reviewers and mergeability (I8): `Repo::diff(target head, source head)` →
  clean / conflicts (listed by path) / unknown (cut or failed). Merged shows merged-by (empty → no name) and the merge
  revision link; closed shows closed-by and Reopen. The merge commands (`lore` CLI lines for this source and target)
  in a `<pre>`. Locks other players hold on the source branch, read-only, from `lore.locks(branch = source)`.
- (d) `[opus]` core-implementer. Tests: each merge box state, unknown on a cut diff, locks Unavailable.
- Errata (2026-12-10, implementation): review stores no merge commit, so the merged box links the merge request's
  `source_head` (the revision merge detection found in the target) as the merged revision. The target head is read
  from the target branch at page time, not `base_head` (the head at creation). Locks are one `lore.locks` page
  (`LOCK_PAGE`, 100) with a note when the branch holds more. The Reopen form moved from the conversation foot into
  the box.

### Step 10: Files changed and revisions

- (a) `portal/src/review_pages.rs`, `templates/merge-request-files.html`, `portal/src/pages_history.rs` (a thread
  slot per `DiffRow`), tests.
- (b) Needs Step 2's `side` and Step 9a's header.
- (c) `/r/{id}/mr/{mr}/files`: `diff(base, source head)` where base is the target head's fork point (as
  `divergence`); per file `line_diff`; threads attached by `(file, side, line)` where `revision` equals the
  rendered source head, threads on older revisions listed above the file as "outdated". A line's "comment" link is
  `?line=N&side=old|new#c` and renders a comment form under that row (no script). "Viewed" is a form per file
  (`viewed` with the source head); a file viewed at an older revision shows as changed since. "Comment on file"
  posts with `line 0`. `/r/{id}/mr/{mr}/revisions`: `history(source head → fork point)`, each linking to
  `/r/{id}/rev/{sig}`; the walk's `more` renders "N+".
- (d) `[opus]` core-implementer. Tests: a thread on an added line, on a deleted line (`side old`), an outdated thread,
  the line form, viewed toggling, cut diff note.
- Errata (2026-12-10): one agent cannot hold this step, so it runs as three sub-steps, each its own implementer and
  review:
  - **10a** the Revisions page and the page tabs.
  - **10b** the Files changed page read-only (diff from the fork point, `line_diff`, threads attached by
    `(file, side, line, revision)`, outdated threads, cut note).
  - **10c** the forms (line comment via `?line=N&side=`, comment on file with line 0, Viewed per file and changed
    since).

### Step 11: Compare and new merge request

- (a) `portal/src/review_pages.rs`, `templates/compare.html`, `new-merge-request.html`, tests.
- (b) After Step 10: the compare page reuses its file and revision rendering.
- (c) `/r/{id}/compare?base=&head=` resolves both branch names to `Branch.latest` (portal-local; the wire keeps
  `RevisionRef::Signature`), renders mergeability (I8), files and revisions; Swap is a link. "Create merge request"
  links to `/r/{id}/mr/new?base=&head=`; the form posts `create` (title, description, draft, labels, reviewers by
  handle) and on success re-renders the new merge request's page; a Conflict (an open one exists) links to it.
- (d) `[opus]` core-implementer. Tests: compare of two branches, unknown branch, create success, create Conflict,
  Invalid reviewer banner.
- Errata (2026-12-10): split so one agent holds each sub-step; each its own implementer and review:
  - **11a** the compare page: `/r/{id}/compare?base=&head=`, both names resolved to `Branch.latest`, mergeability through
    `merge_box::Mergeability::of`, files and revisions reusing 10a/10b rendering, Swap link; tests: two branches, unknown branch.
  - **11b** the new merge request form: `/r/{id}/mr/new?base=&head=` posting `create`, 303 to the new page on success,
    Conflict linking the open one, Invalid reviewer banner; drops the last `#[expect(dead_code)]` reason on `mod review`.
  - **11c** (added after the 11b review) branch ids: review stores `source_branch`/`target_branch` as Lore branch ids
    (32 hex, `check_lore_id`), the portal sent and read names. The portal sends ids (names resolved from the branch
    listing), reads branches by `BranchQuery::Id`, and every page shows the branch name, never the id; the fake review
    `create` refuses a non-id branch. Also one shared comma-only list parser for labels and reviewers, and a test for a
    POST to an unreadable repository.
    Errata (2026-12-10, implementation): the merge box reads the source branch's name from Lore for the `lore.locks`
    read, so with Lore unreachable the box says the locks could not be read instead of listing them.

### Step 12: Locks screens

- (a) `portal/src/review_pages.rs` (or `locks_pages.rs`), `templates/repo-locks.html`, `my-locks.html`, tests.
- (b) Needs Step 5's ops and Step 7a's player id.
- (c) `/r/{id}/locks?filter=all|mine|stale&cursor=` from `lore.locks` (mine/stale filtered on the page rows; no counts
  on the filter tabs); `/locks` from `my_locks`, the Merge request column from the caller's open merge requests
  (`list(author_id = Session.player_id, state = open)`) matched by repository and source branch (decision 7). Unavailable renders the
  "locks unknown" state.
- (d) `[opus]` core-implementer. Tests: filters, MR column match and no match, Unavailable state.
- Errata (2026-12-10): split so one agent holds each sub-step; each its own implementer and review:
  - **12a** the repository locks page `/r/{id}/locks` (filters all/mine/stale, cursor, Unavailable state, stale badge).
  - **12b** `/locks` from `my_locks` with the Merge request column (one `list` of the caller's open merge requests,
    matched by repository and source branch); tests: match, no match, Unavailable.

### Step 13: Notifications

- (a) `portal/src/notifications_pages.rs` (new), `templates/notifications.html`, `templates/shell.html` (bell with
  the unread count), tests.
- (b) Needs Step 7c; independent of Steps 8-12 except the links it renders.
- (c) `/notifications?tab=unread|all&cursor=` calls `list`; Mark as read and Mark all as read (`up_to` = the page's
  newest) are forms. The bell reads `list(limit 1, unread_only)`'s unread count on every signed-in page; its failure
  hides the count, never the page. Review notifications link to `/r/{repository}/mr/{subject}` (plus `#file` when
  `file` is set).
- (d) `[opus]` core-implementer. Tests: tabs, both forms, bell count, bell failure.
- Errata (2026-12-10): split so one agent holds each sub-step; each its own implementer and review:
  - **13a** the notifications page and its two forms (Mark as read, Mark all as read up to the page's newest); tests: tabs, both forms, links.
  - **13b** the bell in `templates/shell.html` on every signed-in page (one `list(limit 1, unread_only)`), failure hides
    the count; tests: count, failure.
- Errata (2026-12-10): a review notification with a `file` links to `/r/{repository}/mr/{subject}/files` (the
  Files changed tab); no page renders a per-file id and that tab targets a file only with a line, so the file is shown in
  the row text, not scrolled to.

- Errata (2026-12-10, owner): order after Step 13 is Step 16 (Hetzner deploy, owner looks at the portal) first, then the
  workspace suite, Step 14 (splitproof), Step 15.

- Errata (2026-12-11, owner live test): 13c added the entry points to open a merge request (header button, branches
  page Compare / New merge request, branch name suggestions in the form); review fixes styled the behind and ahead cell,
  named the merge commit by branch and title instead of the merge request id, and diffed lines without their CR with a
  note when the line endings changed. Steps 17-19 were added after the live test; each lands, deploys and is checked by
  the owner before the workspace suite, Step 14 and Step 15.

### Step 14: Split proof of the new ops

- (a) `tools/splitproof/src/review_checks.rs`, `tools/splitproof/src/lore_player_checks.rs`.
- (b) After Steps 2-5 have landed; the portal is not part of the proof fleet.
- (c) Through gateway-svc in the split: cross-repository `list` with an unreadable repository excluded from items
  and counts; `edit` by author and by another reader (403); `comment` with `side`; `lore.locks` and
  `lore.myLocks` over the FakeLore's locks (`lore_bridge_checks.rs` already serves `LockService`), including NotFound
  for an unreadable repository; `open_counts` (Step 8c) with a readable and an unreadable repository, the unreadable
  one left out.
- (d) `[test-author]` opus. Each assertion must fail against the pre-plan code (named in the step's report).
- Errata (2026-12-10): split so one agent holds each sub-step; each its own implementer and review:
  - **14a** `review_checks.rs`: cross-repository `list` (unreadable excluded), `edit` by author and other reader, `comment` with `side`, `open_counts`.
  - **14b** `lore_player_checks.rs`: `lore.locks` and `lore.myLocks` over the FakeLore's locks, NotFound for an unreadable repository.

### Step 15: Docs

- (a) `.claude/rules/domain-modules.md` (review: fourteen ops, `open_counts` added, cross list, edit, side; lore: no longer "no player op"
  wording if still present, lock ops), `docs/reference/lore.md` (portal review screens, installer policy with `review.openCounts`),
  `docs/roadmap/feature-tracker.md`, `docs/plans/2026-11-24-0004-lore-integration-roadmap-plan.md` (Step 13 status),
  `docs/todo/review.md`, `docs/todo/lore.md` (close items this plan finished).
- (b) Regenerate the contract golden, `tools/conformance/input-fields.golden.tsv` and the public-api baselines once on
  the finished code, check the diff by hand against Steps 6-14, and run verifyctl once (contract-golden, conformance,
  public-api, topiccheck, archcheck).
- (d) `[docs]` docs-writer for (a); (b) on the main session or a core-implementer.
- Errata (2026-12-10): split so one agent holds each sub-step; each its own implementer and review:
  - **15a** the docs of (a), docs-writer.
  - **15b** the goldens, baselines and the one verifyctl run of (b).

### Step 16: Deploy and owner check

- Redeploy the Hetzner host with its own profile (`SWAROG_FEATURES`, profile-lore), re-run the installer for the
  policy, DROP SCHEMA review CASCADE and lore's if their added-column checks refuse. Owner checks in the browser:
  lists and counts, a full review round, inline thread on a deleted line, compare and create, locks pages, the
  notifications page and bell, and the repository list's open-count column speed.
- `[inline]` deploy by the main session; the checks are the owner's.

### Step 17: Account names instead of ids (added 2026-12-11, approved by the owner 2026-12-11)

- (a) Lore: a new player op `lore.users(repository, ids)` in `api/lore/api` (needs `read` on the repository, at most
  256 ids, unknown ids left out) answered from one `accountsapi::Directory::players_by_id` call, the
  `modules/lore/src/locks.rs:151` pattern; `scripts/lib/portal.sh:129` policy entry. Portal: one call per page for
  the distinct revision `created_by` ids, one helper beside `views.rs:33` `initials`, used at
  `pages_history.rs:157-158, 598-599, 717-718`, `pages.rs:306-307`, `merge_request_revisions.rs:104-105` and the
  lock owner fallback `locks_pages.rs:109`; a miss or a failed call shows an 8-character id prefix, never the page
  error. Lore CLI: `modules/lore/src/grpc.rs:222` answers `UserGet` with the handle in `display_name` (owner
  decision D1).
- (b) Independent of Steps 18-19. Gateway op + policy: the Hetzner `lore-portal` key needs `apikeysctl set-policy` at
  deploy.
- (c) Why not `lore.user.v1.UserGet` from the portal: the portal's exchanged token only passes lore's gRPC audience
  check when a resource server is declared (`modules/lore/src/lib.rs:362`), and the portal has no channel to Swarog's
  gRPC today; why not a public `accounts.handles`: `Directory` is wire-only by design
  (`api/accounts/api/src/lib.rs:275-277`).
- (d) 17a `[opus]` core-implementer: the lore op, contract lists, conformance case, policy entry; tests in
  `modules/lore`, `api/lore/api`. 17b `[opus]` core-implementer: the portal helper and the six sites; tests: names
  shown, prefix on a miss and on a failed call, one call per page.

### Step 18: Draft merge request on the first push of a new branch (added 2026-12-11, approved by the owner 2026-12-11)

- (a) Lore contract, additive: `pushed_by: Option<String>` with `#[serde(default)]` on `BranchCreated`
  (`api/lore/events/src/lib.rs:47-52`), filled at `modules/lore/src/reconcile.rs:187` from the same stream hint the push
  path matches at `:211`; a `Revisions` method that returns the repository's default branch (id, name). Review: a
  subscription `review.branch-created.v1` on `lore.branch_created` (AfterRegistration) that, in the delivery
  transaction under `lock_repository_tx`, skips a purged repository, a missing pusher and a source branch that ever had a
  merge request, else inserts an `auto_opens` row (new table, UNIQUE (repository, source_branch), ON CONFLICT DO
  NOTHING). A leased worker shaped like `merge_checks` (`modules/review/src/lib.rs:115-128`) drains it: drops the row for
  the default branch itself or a deleted branch, checks `may_read(pusher)`, re-checks under the lock and opens a draft
  through `create`'s transaction body split into an internal function (`service.rs:356-454`); a unique violation is
  done.
- (b) Owner decisions D2-D5 below. Needs a split proof in Step 14 (the new `Revisions` method over the lore stub to
  `review-svc`, the new subscription).
- (c) Redelivery is safe: the effect is in the delivery transaction plus the UNIQUE row, and the worker re-checks
  "any merge request for this source" under the repository lock. A rebuilt lore schema re-emits `BranchCreated` for
  every branch with no pusher, so it opens nothing.
- (d) 18a `[opus]` core-implementer: the lore event field, its wire sample, the `Revisions` method and stub; tests in
  `modules/lore`, `api/lore/events`, `api/lore/api`. 18b `[opus]` core-implementer: review subscription, table,
  worker, `create` split; tests in `modules/review` (opens once, redelivery, default branch, earlier MR, no pusher,
  deleted branch).
- (e) Errata (2026-12-11, owner live test, approved by the owner): on the real loreserver a branch is made by a
  separate `BranchCreate` whose event names no user, and a push's `BranchPushed` event reaches the stream before
  loreserver's `BranchList` shows the pushed revision (measured on Hetzner: event at 06:48:19.63, list still on the old
  head at 06:48:19.64, new head at 06:48:22). Two changes:
  - Lore: a held push hint is dropped only when a reconcile used it (its branch's listed head equals its revision) or
    the listed head moved past it to another revision after it was heard; an unmatched hint stays held (bounded age,
    e.g. 5 minutes) and its stream asks for one more reconcile after a short delay (about 1 s, a few tries, doubling) so
    the push is attributed without waiting for the sweep. Today every push on the host lands with `pushed_by` null.
  - Review: the draft opens on the first push of a new branch, not at its creation. `lore.branch_created` with a
    pusher queues the `auto_opens` row as today; without one it records the branch as awaiting its first push (a new
    table keyed by repository and branch id, rows older than 7 days dropped). The existing `lore.branch_pushed`
    subscription, for a branch awaiting its first push, removes that record and queues the `auto_opens` row when the
    push names a pusher (D4: no pusher, nothing). D2, D3 and D5 unchanged; a branch that existed before this change and
    never had a `branch_created` delivery gets no draft.
- (f) Errata (2026-12-11, review of (e), approved by the owner "przerob"): (e)'s review side cannot tell a new branch
  from one lore saw for the first time after a schema rebuild (both are `branch_created` with no pusher), and its
  "first push" spans two subscriptions with no order between them. Lore decides both instead:
  - Lore: `lore.branch_created` gains `seeded: bool` (serde default false): true when the repository had never been reconciled
    before (recorded in a new table `lore.reconciled_repositories`; a first sighting or a rebuild, not merely a repository
    with no branches). A branch created unseeded with no
    pusher is recorded in a new table `lore.first_pushes` (repository, branch id; a new table, so no drop of the
    `lore` schema); the reconcile that first lists it at another head removes the record in the same transaction and
    emits that `lore.branch_pushed` with `first_push: true` (serde default false). A deleted branch drops its record.
  - Lore hold rule: a held hint is dropped only when a reconcile used it or it is older than 5 minutes; the "listed
    head moved past it" drop goes (matching is by exact revision, so holding cannot misattribute, and the drop lost the
    real flow absent → creation head → pushed head). `Activity::pushes()` hands the sweep only hints younger than 5
    minutes.
  - Review: the draft is queued from `lore.branch_created` naming a pusher with `seeded` false, or from
    `lore.branch_pushed` with `first_push` and a pusher; `review.awaiting_pushes` and its purge and 7-day drop go
    (no DROP in migrate: migrate is create-only; (e) was never deployed, a leftover local table is dropped by hand). D2-D5 unchanged. (c)'s promise holds again: a rebuild or first sighting opens nothing.

### Step 20: Drafts tab and merge request buttons on Branches (added 2026-12-11, asked by the owner 2026-12-11)

Owner, after the live test of Step 18: "przydalaby sie albo zakladka drafts w glownych tabach, albo kategoria drafts w
zakladce merge requests, oprocz tego ze trzeba te przyciski naprawic". Chosen: a category inside Merge requests.

- (a) Drafts: `reviewapi::Player::list` (`api/review/api/src/lib.rs:246-257`) takes `state` `"draft"` as well:
  open merge requests with the draft flag; `"open"` becomes open and not a draft. `StateCounts` gains `draft`
  (`#[serde(default)]`), `open` counts open non-drafts; `Store::list`/`Store::counts` (`modules/review/src/store.rs:597-657`)
  follow. `open_counts` (the repository tab badge) still counts every open merge request, drafts included. The portal
  `TABS` (`portal/src/review_pages.rs:31`) become Open, Drafts, Merged, Closed on both `/merge-requests` and
  `/r/{id}/merge-requests`, with the draft count. An unknown state stays Invalid.
- (b) Branches: `portal/src/history_pages.rs` reads the repository's open merge requests through the portal's review
  client (one `list` call, state open and draft, up to the op's page limit) and `BranchRow`
  (`portal/src/pages_history.rs:688`) gets the merge request whose source is that branch; `branches.html:44` shows
  "Open draft" (a draft) or "View merge request" linking to it instead of "New merge request". A branch with none, or
  past the page limit, keeps "New merge request". A review outage leaves the page as today (no button change), never
  an error page.
  Errata (2026-12-11, implementation): (b) reads two `list` pages, state `open` and state `draft`, up to
  `MAX_PAGE_LIMIT` each, since (a) makes `open` exclude drafts; the two run together within a 1 s budget.
- (c) Contract: one string value and one additive count field; the review contract/public-api baselines change at Step 15.
- (d) 20 `[opus]` core-implementer, two commits (Drafts; Branches). Tests: `cargo test -p review`, `-p reviewapi` crate
  if separate, `-p portal`; list and counts by draft, the tab links, a branch row with a draft, with a ready MR, with
  none, review unavailable.

### Step 19: Branch switcher on Files and History (added 2026-12-11, approved by the owner 2026-12-11)

- (a) `/r/{id}`, `/r/{id}/tree/*`, `/r/{id}/blob/*` (`browse_pages.rs:36-38`) and `/r/{id}/history`
  (`history_pages.rs:55`) take `?branch=<name>` and read that branch's head; no parameter is the default branch. The
  "Branch" chip (`repo-files.html:6`, `file-text.html:5`, `file-asset.html:5`, `history.html:16`) becomes a dropdown
  of the listed branches (default first) linking the same page on that branch; every folder, file, crumb and paging link
  on those pages keeps the parameter, built with `query_value`. A name the listing does not have, past a cut listing
  too, is resolved by name like `branch_names.rs` `name_past_the_cut`; an unknown name is the not-found page with a link
  to the default branch.
- (b) Portal only; independent of Steps 17-18.
- (d) 19a `[opus]` core-implementer: browse pages and the dropdown; 19b: history. Tests: each page on a non-default
  branch, links keep the branch, unknown branch, escaping of a name with `&` and `/`.


Owner decisions for Steps 17-18 (decided 2026-12-11, "ok mozesz tak zrobic, narazie zacznij od kroku 17"):
- D1: the Lore CLI shows the handle `Name#1234` (unique), not the plain display name.
- D2: the draft's title is the branch name.
- D3: a source branch that ever had a merge request (closed or merged) never gets an automatic one again.
- D4: a push with no known pusher opens nothing.
- D5: a repository with no default branch opens nothing.

## Verification

Per step: `cargo test` of every crate the step's commit touches (`git show --stat`), contract crates included, one
rollout at a time; no verifyctl stage. After Step 13: the workspace suite. After Step 14: splitproof. Step 15: goldens
and baselines regenerated and verifyctl run once (owner, 2026-12-10; Steps 2-5 re-blessed per step).

### Step 21: Short merge request numbers (added 2026-12-11, approved by the owner 2026-12-11)

Users see `!<uuid>` beside a merge request's title, in crumbs, on the lists, in the sidebar's Id and in My locks; names, never ids. Each merge request gets a number per repository, `!1`, `!2`…, shown wherever the id is shown today. URLs keep the uuid (no lookup by number).

a. **review** [opus] — `review.merge_requests` gains `number bigint NOT NULL` with `UNIQUE (repository_id, number)` in its CREATE (modules/review/src/lib.rs:63) and a row in `ADDED_COLUMNS`; create-only DDL, so an existing schema is refused and rolls out by `DROP SCHEMA review CASCADE` and a fresh boot (Hetzner: owner approved). Every insert (`create` and the auto-open worker) assigns `max(number)+1` for the repository inside its transaction, under the repository advisory lock it already takes. `reviewapi::MergeRequest` gains `number: i64`. The seven `reviewevents` payloads gain `number` (`#[serde(default)]`). Tests: sequential numbers per repository, separate sequences per repository, a concurrent create and auto-open get distinct numbers, the events carry it. Crates: review, reviewapi, reviewevents, audit (store tests that build review payloads), notifications.
b. **notifications** [opus] — a review row stores the number (a new column on the inbox table, `ADDED_COLUMNS` or the module's equivalent; rolls out by DROP of the notifications schema), returned by `list` beside `subject`. Crates: notifications, notificationsapi.
c. **portal** [opus] — show `!{number}` instead of the uuid: merge-request.html (crumb, h1, sidebar Id), merge-request-files.html, merge-request-revisions.html, merge-request-lists.html, my-locks.html, and the notification rows; the fake gateway carries the number. Crates: portal.

Errata (owner ruling 2026-12-11): the number is a plain global increment, not per repository. `number` is `bigint GENERATED ALWAYS AS IDENTITY` with `UNIQUE (number)`, one sequence for every repository, never reused (a per-repository `max+1` gave a purged highest number to the next merge request while inbox rows still showed it); an existing `review` schema whose `number` is not an identity column is refused at `migrate` (`DROP SCHEMA review CASCADE`). Only the open-pair unique index maps to Conflict `OPEN_EXISTS`; the portal prints no `!0` for a notification row without a number.

No golden bless or verifyctl here; contracts.txt and the public-api baseline (reviewapi, notificationsapi) are blessed at Step 15.
