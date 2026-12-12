# Review TODO

Last updated: 2026-12-12

## In progress

_None._

## Open

### Known limits (lore-portal-review step 19)

- [ ] **Revision page crumbs drop the branch**
  On a revision page opened from a non-default branch's History, the repository and History crumbs (portal/src/templates/revision.html:9) lead to the default branch; the page does not know which branch the revision came from.

### Known limits (lore-portal-review step 20)

- [ ] **Branches row links only the newest merge request**
  A branch that is the source of several open merge requests (different targets) shows a button for the newest one only (portal/src/pages_history.rs).

### Known limits (lore-portal-review step 18)

- [ ] **Auto-open runs inside the merge-checks loop**
  The auto-open pass shares the merge-checks worker and its readiness check (modules/review/src/merge_checks.rs:385-390); when merge checks stall, no drafts open. Give it its own worker.
- [ ] **Branch deleted mid-run still gets a draft**
  A branch deleted between the worker's read and its commit still gets a draft merge request (the same race exists in create).
- [ ] **User purge lifts the one-draft-per-branch rule**
  A user purge deletes the merge requests they authored, so a branch whose only merge request was purged can get an automatic draft again.
- [ ] **Admin branches list shows the actor only for pushes**
  `BRANCHES_SQL` (modules/lore/src/admin_reads.rs:286-288) shows an actor only for branch_pushed rows, though created rows now carry one too.
- [ ] **Auto-open lost-claim paths untested**
  No test covers a claim lost to another worker, a generation moved between read and commit, or that the lease is renewed after each call.
- [ ] **Lore branches planner test fails**
  `tests::admin::the_branches_read_dates_each_row_through_the_branch_dated_index` fails locally (EXPLAIN does not pick the branch-dated index); not caused by step 18.

### Known limits (lore-portal-review step 17)

- [ ] **Account names hidden from visitors**
  Pages opened with the anonymous token (visitors, and signed-in users with no grant on a public repository) make no lore.users call and show 8-character id prefixes; names there need a public op.
- [ ] **My locks shows the viewer's own id prefix**
  A lock with no handle on My locks shows the viewer's id prefix (portal/src/locks_pages.rs:322) though the session knows their handle.
- [ ] **Lock owner name lookup almost never finds a name**
  lore.users reads the same accounts directory that already fills owner_handle (portal/src/locks_pages.rs:141), so the call only helps when lore's own handle lookup failed.
- [ ] **No test for the anonymous names path**
  No test checks that an anonymous page makes no lore.users call and shows the prefix (portal/src/views.rs:63).
- [ ] **One malformed id blanks a page's names**
  lore.users refuses the whole batch when one id is over 64 bytes; the portal drops only empty ids (portal/src/views.rs:62).
- [ ] **Conformance input golden red since step 8c hides new drift**
  The golden misses the review.openCounts row; until the end-of-plan bless any new input key fails with the same message. Before blessing, diff the regenerated golden and accept only planned rows.

### Known limits (lore-portal-review step 13c)

- [ ] **Proper UI for opening a merge request**
  The step 13c entry points work but the owner judged the UI poor (2026-12-11 live test): a header button that lands on the compare picker, per-row Compare / New merge request buttons on the branches page, and free-text branch inputs with a datalist. Redesign the flow properly (mockup first), e.g. a branch picker in the new-merge-request form. The branches page already links a branch's open merge request instead of "New merge request" (step 20). The form's Into/From are selects over the branch names, free-text inputs when the listing is cut. Open mockup gaps (B): the right column (Change summary, "1 file is locked by someone else") has no data in `NewPage`, and the "Can merge without conflicts" badge needs a merge read. Mockup gaps of the current form: [New merge request](../design/2026-12-12-0000-lore-portal-mockup-inventory.md#new-merge-request).

- [ ] **File diff: mixed line endings misreported**
  `line_ending` (portal/src/pages_history.rs) calls a file CRLF when any line ends in CRLF, so a mixed file whose endings flip shows "No line changes." with no note, and an LF file gaining one CRLF line gets an "LF to CRLF" note.
- [ ] **File diff: lone CR line endings not normalized**
  A change from CR to LF still shows the whole file replaced, with no note.
- [ ] **File diff: no "no newline at end of file" marker**
  Adding or removing only the final newline shows the last line removed and re-added with identical text.

### Known limits (lore-portal-review step 11)

- [ ] **Compare page: no test for a branch name read past a cut listing**
  The compare page reads a branch by name when the Lore branch listing is cut; no test covers that path.
- [ ] **Compare page: no test for a failed file or merge diff**
  A failed file diff or merge diff must show as unknown (I8); no test drives either failure.
- [ ] **Compare page: no test for "No revisions on <head>"**
- [ ] **Compare page: Swap shown when both branches are the same and the base is missing**
- [ ] **Diff banners copied in three pages**
  The timeout and "first N diffs" banners are duplicated across three pages; move them into one shared partial.
- [ ] **Compare page: two separate by-name branch reads**
  `portal/src/compare_pages.rs:150-151` reads base and head in two calls; make it one read.
- [ ] **New merge request: Forbidden on create would show the author-only text**
  Latent: review create never answers Forbidden today. The create refusal mapping should get its own wording.
- [ ] **New merge request: form unusable when the default branch can't be read**
  `portal/src/browse_pages.rs:191`: an unreadable default branch blocks the form; let the user pick both branches.
- [ ] **New merge request: unreachable repository id check**
  `portal/src/merge_request_new.rs:138-140` parses a repository id that routing already checked; remove it.
- [ ] **Fake gateway: create accepts a repository that is not an id**
  The real review module refuses it; the fake should too.

### Known limits (review-module step 10i)

- [ ] **Merge detection follows parent links only**
  A squash merge or a cherry-pick makes no link from the target to the source head, so the merge request stays
  open. Detection reference: `docs/reference/lore.md` (Merge detection).
- [ ] **A long or wide history is not fully walked**
  `merged_heads` stops at `MAX_WALK` (500 revisions) or `MAX_CALLS` (32 calls) and answers `truncated`; review
  marks what was reached, logs a warning and leaves the rest open. Spending `WALK_DEADLINE` (30 s) is Unavailable and
  retried.
- [ ] **No bridge means no detection**
  Merged detection and source-head tracking run on `lore.branch_pushed`; without `LORE_GRPC_URL` and the bridge
  client no event arrives and no merge request becomes merged.
- [ ] **A deleted source branch leaves the merge request open**
  review does not subscribe to `lore.branch_deleted`; the request keeps its last source head.
- [ ] **A merge check dropped after 7 days is a lost detection**
  A check that keeps failing (Unavailable or Internal, for example a state whose blake3 does not match) is retried
  with a backoff up to 5 min and dropped with a warning after 7 days; the merge it would have found is not marked.

### Known limits (review-notifications step 11a)

- [ ] **Access revoked after naming still notifies**
  `reviewer_ids` and `mentioned_ids` held `read` when review named them. A reviewer whose access is revoked
  later stays in `reviewer_ids` and keeps getting `review.commented` rows (title and comment text) of that
  merge request until `set_reviewers` replaces them.
- [ ] **Naming a reviewer tells the author whether the user can read the repository**
  `create` and `set_reviewers` answer Invalid for an unknown handle and for a user without `read` alike, but a
  call that succeeds shows every named user holds `read`, so an author can probe who may read a repository.
- [ ] **A display name with whitespace cannot be mentioned**
  A mention is `@`, then a whitespace-free run ending in `#` and four digits, so `@Some Name#1234` is not one.

### Known limits (review-module step 10d2)

- [ ] **Walk-in reviewers are not capped**
  `MAX_REVIEWERS` (16) bounds only the list the author names in `create` and `set_reviewers`. A user with
  `read` who sends `review` is added as a reviewer without a cap, so `get` can return more than 16 reviewers,
  unpaged. Their number is bounded by the repository's readers. Owner decision (2026-12-02): no Conflict on
  `review`; page the reviewer list in `get` if it ever matters.

### Known limits (lore-portal-review step 10b)

- [ ] **The Files changed page places only the first 50 comments' threads**
  The page makes one `review.get` (one comment page); threads in later pages are not placed and a banner says more
  exist (`portal/src/merge_request_files.rs`). Placing all of them needs one more `review.get` per 50 comments.

### Known limits (lore-portal-review step 9b)

- [ ] **The merge box reads the diff on every page view**
  Each view of an open merge request's Conversation page streams the whole `RevisionDiff` (up to 1,000 entries) to
  decide mergeability. A cache keyed by the two heads, or a conflicts-only read, would spare loreserver.
- [ ] **No stale badge on the merge box's locks**
  The portal's `Lock` carries the stale flag, but the merge box (`portal/src/merge_box.rs`) does not show it, so a stale
  lock counts like a live one.
- [ ] **The merge box's conflict list is not capped**
  Every conflicting path is listed, up to the diff's 1,000 entries; a long list has no "show more".
- [ ] **The paths hidden in linked content are not capped**
  `Diff::other_paths` (portal/src/lore/history.rs) and `hidden_conflicts` do not count against the diff's 1,000
  entry cap, so a large diff touching only linked content makes the list long.
- [ ] **A lock on a folder does not count when a file inside it changes**
  The merge box keeps a lock only at or under a changed path (`portal/src/merge_box.rs` `Held::on`); a lock held on a
  parent folder of a changed file is not warned about.

### Known limits (lore-portal-review step 9a)

- [ ] **The portal fake's refusal reasons are not pinned to review**
  `portal/src/fake_gateway/review.rs` copies the review service's reason texts and check order by hand. A pin test in
  `api/review/api` needs the reasons made public in `reviewapi`; until then a changed reason drifts silently.
- [ ] **No timeline events on the merge request page**
  The mockup's pushes, reviewer changes, close and reopen rows are not drawn: review has no read op for its events.
- [ ] **A write through a mismatched repository URL still runs**
  The conversation forms post to `/r/{repo}/mr/{mr}/<op>`; a write whose `{repo}` is not the
  merge request's repository reaches the op, and only the page it redirects to answers 404. Nothing leaks (the op checks
  `read` itself), but the write lands.

### Known limits (lore-portal-review step 8a)

- [ ] **No reviewers column in the merge request lists**
  The mockup's Reviewers column (who reviews and their state) is not drawn: `review.list` rows carry no reviewers.
  Needs reviewers on the list row (contract change) or one extra read per row.
- [ ] **No repository, label or target-branch filters, no title search in the lists**
  The mockup's filter chips (Repository, Author, Reviewer, Label, Target branch) and the title/!id search box are
  not drawn; only who=review/mine/all exists. Needs these filters in `review.list`.
- [ ] **No Review requested / Mine counts in the portal sidebar**
  Drawing them costs two extra `review.list` reads on every signed-in page.

### Known limits (lore-portal-review step 3)

- [ ] **The unfiltered cross list sorts the whole table**
  A caller with global `read` and no other filter lists with no WHERE and `ORDER BY created_at DESC, id DESC`; no
  index starts with `created_at`, so every page scans and sorts `review.merge_requests` (the state counts scan the
  filtered set on every call anyway). Fix if it matters: an index on `(created_at DESC, id DESC)`. Owner,
  2026-12-10: leave it.
- [ ] **The readable-repository set is not capped**
  An empty `repository` in `list` pages `resources_for` to the end and binds the whole set as one
  `repository = ANY($1)` array (`modules/review/src/service.rs`, `readable_repositories`), so a user with grants
  on very many repositories (no global `read`) gets a slower list. A cap needs a decision on what to answer past
  it. Owner, 2026-12-10: leave it.

### Known limits (lore-portal-review step 2)

- [ ] **The added-column list is kept by hand**
  `ADDED_COLUMNS` (`modules/review/src/lib.rs`) names every column added after a table's first release, and its
  test reads the same list, so a new column left out of it boots on an old table unnoticed. lore's `ADDED_COLUMNS`
  has the same shape. Fix: freeze each table's first-release column set and compare it with `information_schema`
  after `migrate`.
- [ ] **The event-sample exception is value-based**
  The `review.merged` golden sample with no merger is skipped for the merger fields by value, so a future field that
  no sample populates passes unseen. Fix: a per-topic check that every key is populated in at least one sample.
- [ ] **The purge test helper copies production SQL**
  `handle_repositories` in `modules/review/src/purge_tests.rs` repeats the store's query instead of calling
  `store.handle_repositories_tx`, so a change to the store query is not tested there.

### Portal mockup fidelity

Mockup lines are in `UILayout/portal/`, portal lines in `portal/src/templates/`.

- [ ] **Compare page layout and details**
  Lock badge, the summary strip's ahead/behind, binary and contributors, already-open banner, the revisions
  table's Files column, Show all: mockup `compare.html:87,90-104`; portal `compare.html:34-88`. [Compare](../design/2026-12-12-0000-lore-portal-mockup-inventory.md#compare).
- [ ] **Merge request lists: New button and footer breakdown**
  Mockup `merge-requests.html:103,132`; portal lists line 26. Previous links the first page; a real one needs a
  cursor trail.
  [Merge request lists](../design/2026-12-12-0000-lore-portal-mockup-inventory.md#merge-request-lists).
- [ ] **Merge request page details**
  Revision count, tab counts, "Resolved by", Revisions/Binary details: mockup `merge-request.html:107-171`;
  portal `merge-request.html:37-195`.
  [Merge request](../design/2026-12-12-0000-lore-portal-mockup-inventory.md#merge-request).
- [ ] **Merge request files: header, summary and file tree**
  Mockup `merge-request-files.html:103-135`; portal `merge-request-files.html:37-89`.
  [Merge request files](../design/2026-12-12-0000-lore-portal-mockup-inventory.md#merge-request-files).
- [ ] **Merge request files: lock info in diffs**
  Mockup `merge-request-files.html:148-149`; portal `file-diff.html:6-58`.
  [Merge request files](../design/2026-12-12-0000-lore-portal-mockup-inventory.md#merge-request-files).
- [ ] **Merge box states**
  Mockup `merge-box-states.html:105-115`; portal `merge-request.html:118-167`. The protected-target state needs
  protection read back. Open: the changes detail quoting the verdict comment, the kind per conflicting file, "1 by
  you" in the locks check (the sidebar lists your own locks as "you"), the stale badge on lock rows, the closed
  "source branch still exists" detail. [Merge box states](../design/2026-12-12-0000-lore-portal-mockup-inventory.md#merge-box-states).
- [ ] **Revision comments** [C]
  Owner, 2026-12-12: line and file comments on a revision outside a merge request (mockup `revision.html`). Review
  comments belong to a merge request today; which module stores revision comments is decided in the plan.
  [Revision](../design/2026-12-12-0000-lore-portal-mockup-inventory.md#revision).
- [ ] **New merge request needs write** [C: review]
  Owner, 2026-12-12: `review.create` requires `write` on the repository (every op asks for `read` today), and the
  portal disables New merge request with "Needs write access" (portal `repo.html:29-31`).
  [States](../design/2026-12-12-0000-lore-portal-mockup-inventory.md#states).
- [ ] **Mentions in merge request descriptions** [C: review]
  The new merge request help says "Markdown supported." (portal `merge-request-new.html:38`); the mockup's says
  "Markdown. Mention people with @ and merge requests with !." (`new-merge-request.html:131`). `create` and `edit`
  resolve no mentions in the description (only `comment` and `review` call `resolve_mentions`,
  `modules/review/src/service.rs:627,700`), and nothing links `!N` in a body. The help text follows once both exist.
  [New merge request](../design/2026-12-12-0000-lore-portal-mockup-inventory.md#new-merge-request).

### Deferred

- [ ] **Merge from the portal**
  The merge request page has no Merge button; the merge is done in the Lore client and review detects it. Owner,
  2026-12-10: wanted later, not in the lore-portal-review plan. Research findings: Notes, Merging from the portal.
- [ ] **Unsubscribe from a merge request**
  The portal mockup (`UILayout/portal/merge-request.html`, sidebar) has an Unsubscribe control; review has no op for
  it, so a reviewer, author or mentioned user keeps getting `review.*` inbox rows until the request closes. Owner,
  2026-12-10: left out of the portal review screens (roadmap Step 13), to be added later.
- [ ] **Required approvals per target branch**
  The mockups show "Main needs 2 approvals" (`new-merge-request.html`, `merge-box-states.html`); review stores no
  required count, so `approvals` in `get` is a number with no threshold. Owner, 2026-12-10: left out of Step 13,
  to be added later.

## Notes

### Merging from the portal

Research 2026-12-10, Lore v0.15.0 (`G:\References\lore`):

- `BranchPush` with `fast_forward_merge` is not a branch merge. It re-bases a merge revision the client already
  built: the diff3 base is the pushed revision's `parent[0]` (`lore-server/src/grpc/handlers/branch_push.rs`,
  `decide_head_move` and `try_fast_forward_merge`). Pushing a raw source head of a branch with more than one commit
  applies only its last commit's delta, silently.
- The server's merge revision has `parent[0]` = old target head and `parent[1]` = pushed revision, copies the pushed
  revision's metadata and sets `merged-by="server"` when absent.
- A plain store happens only when the target head is the pushed revision's `parent[0]`, or with `force`.
  `BranchPush` has no expected-head check, so a `force` fast-forward after our own ancestry check can drop commits
  pushed in between.
- No dry-run RPC predicts conflicts; a conflicting push answers `FailedPrecondition` and leaves the branch.
- Push access: `write` on an unprotected branch, `push-protected` on a protected one; the `BranchPush` pre-hook
  can reject a push and does not treat service accounts differently.
- So a real portal merge means Swarog builds the merge revision itself (merge base, 3-way merge with
  `lore-revision`, state written to Lore's store) and then pushes it with the user's token, which keeps `pushed_by`,
  and so `merged_by`, right. Merged detection (`lore.branch_pushed`, `merge_checks`) needs no change. A conflict
  disables the button. Lore's roadmap lists a web client with code review for 2027.
