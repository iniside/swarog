# Lore portal: portal-only gaps (bucket B)

Status: approved by the owner 2026-12-12 ("ok to zaczynaj")

Erratum (2026-12-14, before Step 12b runs): the lore → lorehub rename landed after this plan's other steps, so its names are one rename behind — `api/lore/api` is `api/lorehub/api`, `modules/lore` is `modules/lorehub`, the `lore.list`, `lore.myLocks` and `lore.locks` ops are `lorehub.*` (and `lore.locks` as a table is `lorehub.locks`), and `docs/todo/lore.md` is `docs/todo/lorehub.md`; see [the rename plan](2026-12-14-0918-lore-to-lorehub-rename-plan.md).

Parent: `docs/design/2026-12-12-0000-lore-portal-mockup-inventory.md`, section "Classification (2026-12-12)", bucket B.
Follows `docs/plans/2026-12-12-0945-lore-portal-visual-fidelity-plan.md` (bucket A, done).

## Context

**Requested outcome (owner, 2026-12-12):** "ok to teraz zbadaj kolejna serie, czyli tylko te ktore da sie zrobic w
portalu bez zmian w backendzie." The next series closes the inventory's B rows: gaps between `UILayout/portal/*.html`
and the portal that need only portal Rust, templates and `boot.js`, over Swarog ops the portal key already reaches and
Lore RPCs loreserver already answers. No Swarog module, contract or key-policy change.

**Owner decisions (2026-12-12):**
1. Locks: the portal may lock and release as the user, and later do other thin-client CLI operations once they are
   needed ("tak powwinien byc w stanie. i robic inne operacje CLI ktore da sie robic. (kiedy zdecydujemy ze sa
   potrzebne)"). This replaces decision 3 of the review-screens plan (2026-12-10, "locks are read-only in the
   portal"). The All/Mine counts, the Holder chip and the exact-path lookup use loreserver's `LockService.Query` with
   the user's token. No lock id is shown (it is the resource hash; users see names, never ids).
2. Display name: moved to backend work (`docs/todo/accounts.md`, "Profile fields beyond the handle", 8cb7c7d8). The
   sidebar foot keeps the handle.
3. Profile waits for roadmap Step 12c; "this browser" on sessions waits for the accounts own-session ops.
4. Sign-in h1: an optional `PORTAL_DISPLAY_NAME` env var, falling back to the deployment name.
5. Syntax colours: out of this series.

**Exclusions:** every C and D row; Profile; "this browser"; display name; syntax colours; the "14 d" literal rule
text (it would be a second copy of `STALE_LOCK_DAYS`, `api/lore/api/src/lib.rs:53`); and these B rows, too costly
for what they show: Go to file and folder file counts (whole-tree walks), per-row files changed on History and Compare
(one RevisionDiff per row), the Home Merge column (one merge-box diff per row), per-row reviewers on lists (one
`review.get` per row). The C#-client, Weles, admindiff and admincheck are untouched.

### Overlap (why extend, not build)

- **Repository listing:** `ListedRepository` (`portal/src/lore/mod.rs:119-152`) already carries `actions` and
  `locks`; `RepoView` (`portal/src/pages.rs:231-256`) drops them. Step 1 copies them; no second catalog call.
- **Review lists:** `ListFilter` (`gateway/review.rs:125-131`) already sends `reviewer_id`,
  `author_id`, repository and state filters; `MergeRequestPage.counts` (`StateCounts`, :43-58) carries the per-state
  numbers. Home, the shell counts and the list filters reuse it.
- **Inbox:** `gateway/inbox.rs:41-64` (`InboxFilter`, `list`) already filters by repository and kind; the bell
  raises the limit of the shell's existing call (`browse_pages.rs:44-57`).
- **Merge-box lock logic:** `merge_box.rs:84-115,151-188` (`HeldRow` :197-203) is extracted and reused by Compare,
  New MR and the MR files page, not copied.
- **Diff and history:** `Repo::divergence` (`lore/browse.rs:236`), `Mergeability::of`, `pages_history::line_diff`
  and `day_label` (`pages_history.rs:85-89`) are reused.
- **Content:** `Lore::content` (`lore/content.rs:74`) streams Raw and Download.
- **Locks in Lore:** Swarog's bridge reads Query and keeps its `description` as `lore.locks.path`
  (`modules/lore/src/reconcile.rs:47-55`); its Unlock (`modules/lore/src/client.rs:173-188`) sends the resource it is
  given. The portal builds the same calls in its own client; it does not depend on `modules/lore` (archcheck rule 24).
  `vendor/lore-wire` already compiles `urc.lock` (`lock_service_client`, `QueryRequest`, `urc.lock.rs:103-109,234`).
  Lore's rules (`lore-server/src/grpc/lock_service.rs`): Query has no action check (:509-523), Lock needs `write`
  (:465), Unlock needs `write`, or owner/admin for another user's lock (:555-566).
- **File-page lock lookup:** `file_locks` (`browse_pages.rs:536-561`) walks up to 10 pages of `lore.locks`. Step 9b
  replaces it with an exact Query; the `lore.locks` walk is kept only as the fallback.

## Rules for every step

- Only `portal/` and `UILayout/portal/assets/boot.js` change, plus the todo and inventory docs the lead ticks. CSP stays
  `script-src 'self'` (`portal/src/main.rs:170-173`): no inline handlers.
- The mockup is the spec for elements, place and data. A row that turns out to need a Swarog op the portal key does not
  reach, or a Lore RPC that does not exist, stops and goes back to the lead (reclassified C or D, not built).
- Users see names, never guids or hashes.
- Every new count that costs extra calls runs under a time budget like `COUNT_BUDGET` (`browse_pages.rs:217`); a count
  past its cap shows "100+", a count that misses the budget is left out of the page, never a wrong number.
- Tests in the same step: the step's `portal/src/*_tests.rs` assert every element and branch it adds, to the bar "revert
  the change and the test fails"; `fake_gateway.rs` and the fake Lore gain what the step calls.
- Verification per step: `cargo test -p portal` only (`safe-verification`, one rollout at a time). No golden or
  verifyctl stage covers portal pages.
- Mockups: the steps build what the mockups already show, so no mockup changes. A step that must differ from a mockup
  updates it in the same commit and the lead republishes the "Lore Portal mockups" artifact.
- Step size: about eight files each; Steps 5 and 9 are split for that.
- Each step: its lane, then one core-reviewer pass [opus, medium] on the commit; local findings in one review-fix
  commit. After each step the lead ticks the inventory rows and the "Portal mockup fidelity" todo rows
  (`docs/todo/lore.md`, `docs/todo/review.md`, `docs/todo/notifications.md` where present), moving an item to its
  done file only when all its rows are closed.

## Steps

### Step 1 — Repository access and lock counts [mockup-implementer, opus, medium]

- (a) `portal/src/pages.rs:231-256` `RepoView` gains `access` (label from `ListedRepository.actions`,
  `lore/mod.rs:138-146`: owner, admin, write or read, highest wins; `owner` gets its own label) and
  `locks: Option<u32>` (`lore/mod.rs:134`; `None` without the bridge hides the count).
  Templates: header access badge, About "Your access" (signed in only), read-only chip when the caller lacks write,
  Locks tab count. Repository locks foot "Showing N of M" from `listed.locks`. My locks subtitle "across the N repositories you can read"
  (`my-locks.html:97`): one new `lore.list` call in `locks_pages.rs:310-330`, run beside the page's calls under the
  count budget; a miss leaves the subtitle out. About "Size on <branch>": sum of the root level's `TreeNode.size`
  (`thin_client/v1/model.proto:139`, directory sizes are cumulative) the files page already reads, for the branch the
  page shows, formatted like the asset sizes; hidden when the root listing is cut (`LISTING_CAP`, `lore/mod.rs:52`).
- (b) First: Steps 3, 4 and 9 read `access` and `locks` from `RepoView`.
- (c) Only the My locks subtitle adds a call; `browse_pages.rs:172-215` passes what it has.
- Tests: `browse_pages_tests.rs`, `pages_tests.rs`, `locks_pages_tests.rs` (read, write and admin labels; no bridge
  hides the tab count; read-only chip only without write).

### Step 2 — Notifications page and bell [mockup-implementer, opus, medium]

- (a) `notifications_pages.rs:76-101`: Repository and Reason chips as links over `InboxFilter`
  (`gateway/inbox.rs:41-48`); rows grouped by day with `day_label`; `Row` gains `kind` for the per-kind icon and
  a "Start review" action on review-requested rows linking to the MR. Shell bell: the inbox call in
  `browse_pages.rs:44-57` (`unread_only: true`, kept) asks for 4 rows instead of 1; the bell opens a popover with them and "See all"; one toggle
  handler in `boot.js` delegated on a data attribute, like the copy handler.
- (b) Independent; before Step 3 because Home reuses the shell frame it touches.
- Tests: `notifications_pages_tests.rs`, `browse_pages_tests.rs` (filter chips keep the other filter in the URL; day
  groups; bell lists up to 4).

### Step 3 — Home and shell counts [core-implementer, opus, medium]

- (a) `/` serves the repositories list today (`browse_pages.rs:36`). It moves to `/repositories`; every link and crumb
  to the list (templates and `crumbs` roots) moves with it, and `/` becomes Home, as the mockup's two nav items
  (`index.html:30-31`). Signed out, `/` redirects to `/repositories` (the public list stays reachable). New
  `portal/src/home_pages.rs` and `home.html` from `UILayout/portal/index.html`: crumb, h1,
  "across your N repositories", panels Review requested (`review.list` with `reviewer_id` = caller), Your merge
  requests (`author_id` = caller), Your locks (`lore.myLocks`, `stale` shown). Shell nav: Home item; Review requested, Mine and My locks counts on every signed-in page, fetched together
  under the count budget, capped at 100 ("100+"); a count that misses the budget is not shown.
- (b) After Step 2 (shell frame); its counts reuse Step 1's patterns.
- (c) The three shell calls run concurrently with the page's own calls; one failure drops that count, not the page.
- Tests: new `home_pages_tests.rs`; `browse_pages_tests.rs` (`/repositories` lists, signed-out `/` redirects, count
  caps, budget miss hides the count, failed call hides only its count).

### Step 4 — Shared lock helper for merge box, Compare, New MR and files [core-implementer, opus, medium]

- (a) Move the lock lookup and `HeldRow` (`merge_box.rs:84-115,151-188,197-203`) into `portal/src/lock_rows.rs`;
  `merge_box.rs` calls it. `HeldRow` gains `stale`. Merge box: "1 by others, 1 by you" split; closed MR "source
  branch still exists". Compare: Locked badge. New MR: locked panel and the mergeable badge (`merge_diff` +
  `Mergeability::of`, as the merge box does). MR files page: lock icon per file.
- (b) Before Steps 5, 6 and 9, which render these rows.
- (c) A move, not a copy: the old functions in `merge_box.rs` are deleted.
- Tests: `merge_box_tests.rs` keeps passing unchanged in meaning; new cases in `compare_pages_tests.rs`,
  `merge_request_new_tests.rs`, `merge_request_files_tests.rs`.

### Step 5a — Compare [mockup-implementer, opus, medium]

- (a) `compare_pages.rs`, `compare.html`: ahead/behind from `Repo::divergence` (erratum 2026-12-12, Step 5a review: "ahead" reuses the head history count the Revisions panel already reads; only "behind" walks, under `COUNT_BUDGET`); base picker over the branch names
  already loaded (free text when the listing is cut, as in visual-fidelity Step 2); binary files' ± sizes;
  contributors from the compare rows' authors (the implementer reads the row type first; if it has no author the row
  goes back to the lead).
- (b) After Step 4 (lock rows).
- Tests: `compare_pages_tests.rs`.

### Step 5b — New merge request and repository picker [mockup-implementer, opus, medium]

- (a) `merge_request_new.rs`, `merge-request-new.html`: banner "An open merge request already exists" (`review.list`
  repository + source branch + open) linking it; Write/Preview tabs as a POST preview that renders through
  `markdown::render` and re-renders the form. Cross-repository MR list (`review_pages.rs`): "New" opens a repository
  picker over `lore.list` rows with write.
- (b) After Step 5a (same base/head handling).
- Tests: `merge_request_new_tests.rs`, `review_pages_tests.rs`.

### Step 6 — Merge request page and files changed [mockup-implementer, opus, medium]

Split by the lead (2026-12-12) to fit one agent each:

- **Step 6a** — the merge request page: revision and tab counts, Details Revisions and Binary, conflict kinds.
- **Step 6b** — files changed: Edit and Review buttons, binary total, "N of M viewed", folder tree.

- (a) `merge_request_pages.rs`, `merge_request_files.rs` (`FilesPage` :130): revision and tab counts; Details
  Revisions and Binary lines; Edit and Review buttons on the files page; binary total; "N of M viewed"; folder tree over
  the changed paths; the kind of each conflicting file from one `ContentDiff` per conflict, capped at 20 conflicts and
  run under the count budget (past the cap or the budget the kind is left out).
- (b) After Step 4.
- Tests: `merge_request_pages_tests.rs`, `merge_request_files_tests.rs`.

### Step 7 — Lists and paging [mockup-implementer, opus, medium]

- (a) MR lists (`review_pages.rs`, `gateway/review.rs:125-131`): Repository, Author and Reviewer filter selects
  (authors and reviewers from the page's rows plus the caller); footer per-state breakdown from `MergeRequestPage.counts` (already read at `review_pages.rs:181`);
  Previous through a cursor trail carried in the URL. History: Newer from the carried source (`history.html:32`,
  `lore/history.rs:203-222`). Branches: `?q=` filter (pattern of `browse_pages.rs:118`); segments All, Mine
  (`Branch.creator`), Active and Stale (head timestamp, the stale age the page already uses), each with its count;
  foot "Showing N of M"; pager over the streamed list (`LISTING_CAP`, `lore/mod.rs:52`); MR column from one
  `review.list` (open, this repository) mapped by source branch.
- (b) Independent of Steps 4-6.
- Tests: `review_pages_tests.rs`, `history_pages_tests.rs`, `browse_pages_tests.rs`.

Split by the lead (2026-12-12) to fit one agent each:

- **Step 7a** — MR lists: the Repository, Author and Reviewer filters, the footer breakdown, Previous through a cursor trail. Erratum 2026-12-12 (Step 7a): the footer follows the mockup, a breakdown by repository, not by state.
- **Step 7b** — History: Newer from the carried source.
- **Step 7c** — Branches: `?q=`, the segments with counts, the foot, the pager and the MR column. Erratum 2026-12-12 (Step 7c review): no page had a stale age, so Stale is new: a head older than 30 days (`STALE_AFTER_MS`). Active/Stale read a head per branch, so past 200 branches after `?q=` (`HEAD_SCAN_CAP`) they are not offered and their counts are not read. The MR column keeps two `review.list` calls (open and draft).

### Step 8 — Revision-aware file routes [core-implementer, opus, medium]

- (a) `browse_pages.rs:310,335-353`: the file, folder and asset routes accept `?rev=<id>` and read that revision instead
  of the branch head; with both `?rev=` and `?branch=`, `rev` wins and `branch` names the branch for links back. A
  pinned page shows no lock actions or lockbox (locks belong to a branch, not a revision); "Browse files" on History rows and the Revision page link there. New Raw and Download routes stream
  `Lore::content` (`text/plain; charset=utf-8` for text, `Content-Disposition: attachment` for Download); the file page's
  Code/Raw switch and the asset Download button use them. Language label (text) and type line (asset) from one
  extension table in `portal/src/file_types.rs`. Changed-line highlight: read the file at the revision and at its
  `parent_self`, diff with `similar` (two extra content reads, skipped past the text cap).
- (b) Independent; before Step 9, whose file-page lock actions sit beside these buttons.
- Tests: `browse_pages_tests.rs`, `pages_tests.rs` (revision pinned, Raw content type, Download disposition, unknown
  revision 404, highlight lines).

Split by the lead (2026-12-12) to fit one agent each:

- **Step 8a** — `?rev=` on the file, folder and asset routes; rev wins over branch; pinned pages show no lock actions or lockbox; "Browse files" links from History rows and the Revision page.
- **Step 8b** — Raw and Download routes, the Code/Raw switch and the asset Download button; `portal/src/file_types.rs` language label and type line.
- **Step 8c** — changed-line highlight on a pinned file page via `similar` against `parent_self`.

### Step 9a — Lore lock client [core-implementer, opus, medium]

- (a) New `portal/src/lore/locks.rs` on the session's Lore channel and token: `query(repo, branch_id, description?)`,
  `query_repo(repo)`, `lock(repo, branch_id, path)`, `release(repo, branch_id, path)`. The resource is built as Lore's
  CLI builds it: `hash = blake3(path bytes)` (`lore-storage/src/hash.rs:75-78`), `description = path`
  (`lore-revision/src/lock/util.rs:90-98`, called with `RelativePath::as_str` at `lock/file/acquire.rs:159`); the
  bridge stores that description as `lore.locks.path` and the file page already compares it to the route path
  exactly (`browse_pages.rs:554`), so the forms agree. A leading `/` is trimmed as `merge_box.rs:106` does. Release
  is Query{branch, description} then Unlock with the resource Query returned. Branch names on the pages become
  `BranchId`s through the repository's branch listing the portal already reads; a name not found answers NotFound.
  "Mine" is not `Query{owner}` (exact match, while `is_mine`, `gateway.rs:145-147`, compares ignoring case): it is
  `query_repo` filtered with `is_mine`.
  Erratum (lead, 2026-12-12, step 9a review): names become ids through BranchGet
  (`repo.branch(BranchQuery::Name(..))`), not the capped branch listing, which answers NotFound past 1000 branches.
- (b) After Steps 1 and 4; before 9b.
- (c) `lore/fake_lore.rs` gains a `LockService` (Lock, Query, Unlock) whose `Seen` (:40-45) also records the
  `Resource` each call received.
- Tests: `lore/tests.rs` (lock sends blake3 of the path and the path as description; release sends the resource Query
  returned; unknown branch name is NotFound; Mine ignores owner case).

### Step 9b — Lock and release on the pages [core-implementer, opus, medium]

- (a) Release on Repository locks, My locks (footer "Releasing a lock does not discard your local changes") and the file
  asset lockbox; Lock on the asset lockbox when unlocked and the caller has write (Step 1 `access`), on the branch head
  page only (Step 8). `file_locks` (`browse_pages.rs:536-561`) is replaced by `query(branch, path)`; the `lore.locks`
  walk stays only as the fallback when Query fails. Repository locks All/Mine counts and the Holder chip from
  `query_repo`; a failed Query falls back to today's `lore.locks` view. Forms are POST with `csrf_ok`
  (`manage_pages.rs:198`), then redirect; loreserver's refusal (no write, not owner) shows the refused banner. After a
  write the redirect target reads that lock from Query, not `lore.locks` (which lags until the bridge reconciles,
  60 s by default): a released lock is dropped from the list rows and a new lock is shown on the asset page.
- (b) After Steps 8 and 9a.
- Docs: in `docs/todo/lore.md`, split "Lock and release from the portal" (:192-203): the lock/release part moves to the
  done file, "Ask to release" stays open as C: lore. "File page lock state past 1000 locks" (:35) moves to done.
- Tests: `locks_pages_tests.rs`, `pages_tests.rs` (release and lock forms; refused write shows the banner; missing CSRF
  refused; Query failure falls back; released row gone right after the redirect; no lock actions on a pinned page).
- Split (lead, 2026-12-12), so each part fits one agent:
  - **Step 9b1**: the lock list pages. Release on Repository locks and My locks (with the footer), Repository locks
    All/Mine counts and the Holder chip from `query_repo` with the `lore.locks` fallback, the POST + `csrf_ok` +
    redirect form, the refused banner, the released row gone after the redirect. Tests in `locks_pages_tests.rs`.
  - **Step 9b2**: the file asset lockbox. Lock and Release there (write access, branch head only, none on a pinned
    page), `file_locks` replaced by `query(branch, path)` with the `lore.locks` walk as fallback, the new lock shown
    after the redirect, and the two `expect(dead_code)` markers from 9a removed. Tests in `pages_tests.rs`.

### Step 10 — Sign-in and page states [mockup-implementer, opus, medium]

- (a) `auth/routes.rs:137-169`: a "Finishing sign-in" interim page before the session redirect. `config.rs:39,66`:
  optional `PORTAL_DISPLAY_NAME`; the sign-in h1 uses it, else the deployment name. Error pages
  (`browse_pages.rs:75-80`) show the status code and the portal request id. Stale-data banner with a Retry link where
  a page falls back to cached or partial data (the count-budget miss of Step 3, the Query fallback of Step 9b).
- (b) Last: the stale banner covers Steps 3 and 9b.
- Docs: `PORTAL_DISPLAY_NAME` in `scripts/lib/portal.sh` env docs and `docs/reference` where portal env vars are listed.
- Tests: `auth/tests.rs`, `browse_pages_tests.rs`.
- **Step 10 split (2026-12-12).** The portal has no request id yet (no `x-request-id` anywhere in `portal/src`), so
  the error part is its own mechanism. Order: 10a, 10b, 10c, 10d1, 10d2, 10d3.
- **Step 10a** — sign-in: the "Finishing sign-in" interim page (mockup `sign-in.html:38-55`) between the callback
  and the redirect, and optional `PORTAL_DISPLAY_NAME` for the sign-in h1 (else the deployment name), with its
  env docs. Tests in `auth/tests.rs`.
- **Step 10b** — error pages: a per-request id (made by the portal, logged with the request's error lines, and
  shown on the page) plus the status code on every error page (`states.html` Error panel, "Error names the status
  code and request id"). Tests in `browse_pages_tests.rs`.
- **Step 10c** — the stale banner with a Retry link where a page shows partial data: the count-budget miss of Step 3
  and the Query fallback of Step 9b (`states.html` stale panel). Tests beside the pages it touches.
- **Step 10d** (added 2026-12-12, owner: "dopisz 10d i zrob") — every read the portal leaves out or replaces when it
  fails or misses `COUNT_BUDGET` (or another read budget) marks the page partial, so the 10c banner shows for any
  partial page. One shared helper for budgeted reads calls `request_id::left_out` on a miss; the reads move to it
  instead of a call added by hand at each site. Sites (10c report): `browse_pages.rs` repository open counts, MR state
  counts and the bell's inbox read; `compare_pages.rs`; `history_pages.rs` (counts and the head-count deadline);
  `lock_rows.rs`; `locks_pages.rs`; `merge_box.rs`; `merge_request_new.rs`; `merge_request_pages.rs`;
  `merge_request_revisions.rs`; `merge_request_files.rs`; `file_highlight.rs` (`READS_BUDGET`). A definite
  NotFound is an answer, not a miss. Tests: one per page family, banner on a miss and none when read. Split by file
  count:
  - **Step 10d1** — the helper, then `browse_pages.rs`, `lock_rows.rs`, `locks_pages.rs`, `compare_pages.rs`,
    `history_pages.rs`.
  - **Step 10d2** — `merge_box.rs`, `merge_request_new.rs`, `merge_request_pages.rs`, `merge_request_revisions.rs`,
    `merge_request_files.rs`, `file_highlight.rs`.
  - **Step 10d3** (added 2026-12-12 after the 10d2 review: the 10d site list came from the 10c report, not from the
    source) — the sweep from the source: every read fallback in `portal/src` that logs and leaves data out
    (`tracing::warn!`, and silent `.ok()` / `unwrap_or_default` on a read) either marks through `read_budget` or is a
    definite answer. Known sites: `lore/browse.rs:108` (public repositories left out), `notifications_pages.rs:344,356`,
    `review_pages.rs:487,501`, `views.rs:118` (account names), `browse_pages.rs:793`. A mark Retry can never clear
    (a repository past the first page of names, 10d2 review-fix) is no transient miss: a name lookup by id, or no
    mark and a todo.

### Step 11 — Close-out [lead, inline docs]

- Tick the inventory rows; reclassify any row a step sent back; add a `## Owner checks` item in `docs/todo/lore.md`:
  on the deployed portal, lock and release a file and see the CLI agree; the bell opens; Home loads.
- Republish the "Lore Portal mockups" artifact because Step 2 changes `boot.js`.
- Redeploy to Hetzner only if the owner asks.

### Step 12 — Owner's close-out fixes [opus]

Owner decision 2026-12-12: fix leftovers 1, 3, 5, 6 and 7 of the Step 11 report, check 8 and 9, write the rest to
`docs/todo/lore.md`. Order: 12a, 12b, then 12c only if 12v finds a bug.

- **12a — four small bugs and the Retry button.**
  - A template render failure answers a state page with the status code and request id, not a bare 500
    (`views.rs` render path; keep a last-resort plain body if the error page itself cannot render).
  - "unknown repository" is lower case everywhere (notifications Repository chip).
  - A user whose name `lore.users` cannot give shows as "unknown user", never an id prefix (`views.rs`), and the
    read failure marks the page (`read_budget`); a user missing from a good answer does not mark.
  - An answer missing its revision or branch (`lore/history.rs:124`, `lore/mod.rs:324`) is a failure (Failed state
    with code and id), not a 404.
  - Retry is a `<button class="btn sm">` as in `UILayout/portal/states.html`: a GET form whose action is the
    retry path and whose hidden inputs carry its query pairs (CSP stays `script-src 'self'`).
  - Tests for each, to the revert bar; `cargo test -p portal`.
- **12b — the stale banner inside the panel that missed.** As `states.html` shows: the panel whose read failed or
  ran late shows the banner at the top of its body; a miss with no panel (shell counts, the bell) keeps the page-top
  banner. Scope from the 12b scout's site map; split if it passes about 8 files.
- **12v — check leftovers 8 and 9** (read-only): `branch_names.rs:166-170` NotFound from `Repo::open` marking a
  review `who=all` page for good; `locks_pages.rs:418-420` NotFound giving "can't tell" instead of "no MR".
- **12c — fix what 12v confirmed**, same rules as 12a.

## Risks

- Whether the portal's exchanged repository token (`auth/exchange.rs:49-50`) carries `write` for a user who has it is
  not read in code. Query needs no action, so reads work; a Lock or Release the token cannot do shows loreserver's
  refusal banner. The Step 11 Owner check proves it live.
- `boot.js` is shared with every mockup; no test runs JS (`portal/src/tests.rs:127,147`), so Step 11's Owner check
  covers the bell.
- The shell counts add three calls to every signed-in page; the budget keeps page time bounded.
