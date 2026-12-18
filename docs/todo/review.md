# Review TODO

Last updated: 2026-12-18

## In progress

_None._

## Open

### Known limits (lore-portal-review step 18)

- [ ] **Auto-open runs inside the merge-checks loop**
  The auto-open pass shares the merge-checks worker and its readiness check (modules/review/src/merge_checks.rs:385-390); when merge checks stall, no drafts open. Give it its own worker.
- [ ] **Auto-open lost-claim paths untested**
  No test covers a claim lost to another worker, a generation moved between read and commit, or that the lease is renewed after each call.
- [ ] **Lore branches planner test fails**
  `tests::admin::the_branches_read_dates_each_row_through_the_branch_dated_index` fails locally (EXPLAIN does not pick the branch-dated index); not caused by step 18.

### Known limits (lore-portal-review step 17)

- [ ] **Lock owner name lookup almost never finds a name**
  lorehub.users reads the same accounts directory that already fills owner_handle (portal/src/locks_pages.rs:141), so the call only helps when lorehub's own handle lookup failed.

### Known limits (lore-portal-review step 11)

- [ ] **Compare page: no test for a branch name read past a cut listing**
  The compare page reads a branch by name when the Lore branch listing is cut; no test covers that path.
- [ ] **Compare page: no test for a failed file or merge diff**
  A failed file diff or merge diff must show as unknown (I8); no test drives either failure.
- [ ] **Compare page: no test for "No revisions on <head>"**
- [ ] **Diff banners copied in three pages**
  The timeout and "first N diffs" banners are duplicated across three pages; move them into one shared partial.
- [ ] **Compare page: two separate by-name branch reads**
  `portal/src/compare_pages.rs:150-151` reads base and head in two calls; make it one read.
- [ ] **New merge request: unreachable repository id check**
  `portal/src/merge_request_new.rs:138-140` parses a repository id that routing already checked; remove it.
- [ ] **Fake gateway: create accepts a repository that is not an id**
  The real review module refuses it; the fake should too.

### Known limits (lore-portal-review step 9b)

- [ ] **The merge box reads the diff on every page view**
  Each view of an open merge request's Conversation page streams the whole `RevisionDiff` (up to 1,000 entries) to
  decide mergeability. A cache keyed by the two heads, or a conflicts-only read, would spare loreserver.

### Known limits (lore-portal-review step 9a)

- [ ] **The portal fake's refusal reasons are not pinned to review**
  `portal/src/fake_gateway/review.rs` copies the review service's reason texts and check order by hand. A pin test in
  `api/review/api` needs the reasons made public in `reviewapi`; until then a changed reason drifts silently.
- [ ] **A write through a mismatched repository URL still runs**
  The conversation forms post to `/r/{repo}/mr/{mr}/<op>`; a write whose `{repo}` is not the
  merge request's repository reaches the op, and only the page it redirects to answers 404. Nothing leaks (the op checks
  `read` itself), but the write lands.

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
  test reads the same list, so a new column left out of it boots on an old table unnoticed. lorehub's `ADDED_COLUMNS`
  has the same shape. Fix: freeze each table's first-release column set and compare it with `information_schema`
  after `migrate`.
- [ ] **The event-sample exception is value-based**
  The `review.merged` golden sample with no merger is skipped for the merger fields by value, so a future field that
  no sample populates passes unseen. Fix: a per-topic check that every key is populated in at least one sample.
- [ ] **The purge test helper copies production SQL**
  `handle_repositories` in `modules/review/src/purge_tests.rs` repeats the store's query instead of calling
  `store.handle_repositories_tx`, so a change to the store query is not tested there.

## Notes
