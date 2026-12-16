# Lore portal: mockup fidelity inventory

Date: 2026-12-12

## Method

Four read-only passes (2026-12-11) compared each mockup in `UILayout/portal/*.html` with the page the portal
crate draws (`portal/src/templates/*.html` and the Rust that fills them). Each row names the mockup line and
the portal line; "none" means the portal draws nothing for it. Lines are in the page's mockup file and in the
page's template unless a row names another file. On 2026-12-12 every missing or differing row that was not yet
in `docs/todo/` was spot-checked at both anchors; rows found false were dropped or corrected (see
[Corrections](#corrections)). The open work is in `docs/todo/lorehub.md`, `docs/todo/review.md`,
`docs/todo/notifications.md` and `docs/todo/accounts.md`, under "Portal mockup fidelity" subsections. A status
marked "(recorded)" was already a TODO item before this inventory.

Not gaps: what `UILayout/portal/README.md` "Review screens scope (2026-12-10)" removed or replaced (Release,
Ask to release, bulk release and their checkboxes and dialogs; the "Held by others on my files" tab; "Notify me
about"; Unsubscribe; the Sort buttons; the Unified/Split toggle; the count on the notifications "All" tab;
approval thresholds; the pending-review batch). Mockup-only demo parts (state switchers, theme switch,
galleries such as the `repo-new.html` error panel) are not counted either.

Status values: ok, differs, missing, extra (the portal draws something the mockup does not).

## Shell frame

Every signed-in page. Template `portal/src/templates/shell.html`; mockup lines from `UILayout/portal/index.html`
(the other mockups carry the same frame at shifted lines).

| Element | Mockup | Portal | Status |
|---|---|---|---|
| Brand + deployment name | 21-27 | 22-25 | ok |
| Home nav item | 30 | `shell.html` Home item (lore-portal-portal-only step 3) | ok |
| Repositories nav item | 31 | `shell.html`, active only on pages with no other nav entry | ok |
| Repository sub-items under Repositories | 32-34 | none | missing |
| Merge requests section, Review requested / Mine | 36-39 | 33-37 | ok |
| Counts on Review requested / Mine | 38-39 | `shell.html`, open non-draft counts under the count budget, "100+" cap (lore-portal-portal-only step 3) | ok |
| My locks count (warn) | 42 | `shell.html`, up to 100 locks read, "100+" cap (lore-portal-portal-only step 3) | ok |
| Notifications unread count | 43 | 40 | ok |
| Sidebar foot: display name + login | 47-50 | `shell.html`, `profile_name` + `handle` linked to `/profile` (falls back to `handle` when unset) | ok (accounts-schema-wave step 7) |
| Breadcrumbs | 55 | 54 | ok |
| Search trigger "Search repositories, files, merge requests, people", Ctrl K | 56 | none | missing |
| Bell with pip | 57, a button that opens the bell menu (`notifications.html:128-140`) | `shell.html`, a popover (plain link on the notifications page) (lore-portal-portal-only step 2) | ok |
| Account menu, Signed in as, Sign out | 58-66 | 57-68 (sign-out is a POST form) | ok |
| Signed-out Sign in button | `repositories-anon.html:40` | 70 | ok |

## Repository header

Pages that extend `portal/src/templates/repo.html` (files, folder, file text, file asset, history, branches,
repository merge requests, repository locks, repository settings). Mockup lines from
`UILayout/portal/repo-files.html`.

| Element | Mockup | Portal | Status |
|---|---|---|---|
| Crumbs Repositories / repo / branch | 61 | `repo.html:21` | ok |
| h1 name + Public badge + description | 78-79 | `repo.html:25-26` | ok |
| Caller's access badge in the h1 ("write"; "admin" at `repo-settings.html:78`) | 78 | `repo.html` | ok (lore-portal-portal-only step 1) |
| N branches button, New merge request button | 81-82 | `repo.html:28-31` (New merge request for any signed-in user) | ok |
| Tabs Files, History, Branches (count), Merge requests (count) | 84-88 | `repo.html:33-37` | ok |
| Locks tab count | 89 | `repo.html:38`, count when the bridge has one | ok (lore-portal-portal-only step 1) |
| Settings tab by level | none | `repo.html:39-41` | extra (allowed by the README) |

## Home

`UILayout/portal/index.html`. Route `/` (`portal/src/home_pages.rs`), template `portal/src/templates/home.html`;
a signed-out `/` redirects to `/repositories`.

| Element | Mockup | Portal | Status |
|---|---|---|---|
| `/` opens Home | 30, 55 | `/` opens Home (lore-portal-portal-only step 3) | ok |
| Crumb "Home", h1, "Reviews, merge requests and locks across your N repositories" | 55, 71-76 | `home.html` (lore-portal-portal-only step 3) | ok |
| Review requested from you panel (Merge request, Branches, Author, Other reviewers, Updated; View all) | 80-103 | `home.html`, no Other reviewers column (lore-portal-portal-only step 3) | differs |
| Your open merge requests panel (Repository, Reviewers, Merge) | 105-128 | `home.html`, no Reviewers or Merge column (lore-portal-portal-only step 3) | differs |
| Recent activity in your repositories timeline | 130-145 | none | missing |
| Your locks panel (Manage, stale badge) | 149-160 | `home.html`, no "limit 14 d" (no stale age in the lock data) (lore-portal-portal-only step 3) | ok |
| Pinned repositories panel | 162-173 | none | missing |


## Repositories

`UILayout/portal/repositories.html`, `repositories-anon.html`. Route `/repositories` (`portal/src/browse_pages.rs:39`),
template `portal/src/templates/repositories.html`.

| Element | Mockup | Portal | Status |
|---|---|---|---|
| Crumbs, h1, subtitle (signed in and out) | 54, 71-72 / anon 47 | 12-13 | ok |
| New repository button | 74 | 16 | ok |
| Filter input, "Sorted by last push" | 78, 82 | 23-27 (server-side `?q=`) | ok |
| Chip "Access: any" and the Access column | 79, 86, 88 | none | missing (recorded) |
| Chip "Has my locks" and "(2 mine)" in the Locks cell | 80, 88 | none | missing (recorded) |
| Columns Name, Description, Default branch, Last push, Visibility, Open merge requests, Locks | 86 | 31, 34 | ok |
| Panel foot | 98 / anon 66 | 44 | ok |
| Cut banner; empty and no-match states | none | 19-21, 38-42 | extra |

## Repository files

`UILayout/portal/repo-files.html`, `repo-files-anon.html`. Route `/r/{id}` (`portal/src/browse_pages.rs:37`),
templates `repo.html` + `repo-files.html`. Header and tabs: [Repository header](#repository-header).

| Element | Mockup | Portal | Status |
|---|---|---|---|
| Branch picker | 95 | `branch-picker.html` (the dropdown menu is extra) | ok |
| Path label | 96 | 8 | ok |
| Go to file button | 98 | none | missing |
| Last-revision bar + History | 102-109 | 17-25 | ok |
| Tree rows: name, message, rev, author, when | 111-117 | 31-41 | ok |
| Folder size as a file count ("42 files") | 111-114 | a byte size, `portal/src/pages.rs:486` | differs |
| README panel + View file | 121-137 | 45-50 | ok |
| Clone command | 144 | 56 | ok |
| Copy button on the clone command | 144 | 56 | ok |
| "Connect a device" link | 145 | 57, drawn when the issuer's device page is known | ok |
| About: Default branch | 152 | 64 | ok |
| About: Size on main, Revisions, Lead, Protected branches | 153-154, 156-157 | Size on the shown branch (files page only, hidden when cut) (lore-portal-portal-only step 1); the rest none | differs |
| About: Your access (signed in) | 155 | `repo-files.html` | ok (lore-portal-portal-only step 1) |
| Open merge requests side panel | 161-173 | none | missing |
| Anon: "Your access: none — sign in" | anon 129 | 66 | ok |
| Anon: author names | anon 85-91 | id prefixes | differs (recorded) |
| Cut banner, link rows, empty-repo Quick start (`repo-empty.html`) | none | various | extra |

## Repository folder

`UILayout/portal/repo-folder.html`. Route `/r/{id}/tree/{*path}`, template `portal/src/templates/repo-folder.html`
(extends `repo-files.html`, so the files page's sidebar gaps apply too).

| Element | Mockup | Portal | Status |
|---|---|---|---|
| Top crumbs with each folder segment | 61 | 2 (overrides `crumb_tail`) | ok |
| Path label with segments, History of this folder | 96, 99 | 2-8 | ok |
| Go to file | 98 | none | missing |
| `..` row, rows, last-revision bar | 111-120 | `repo-files.html` | ok |
| Lock chips on files (diego.r / you / marta.k) | 115-117 | none | missing |
| Folder sizes as file counts ("14 files") | 113-114 | bytes | differs |
| Footer "· 38 files in this folder and below" | 122 | `repo-files.html:43`, no recursive count | differs |
| "No README in this folder." | 122 | `repo-files.html:43` | ok |

## File text

`UILayout/portal/file-text.html`. Route `/r/{id}/blob/{*path}`, template `portal/src/templates/file-text.html`.

| Element | Mockup | Portal | Status |
|---|---|---|---|
| Crumbs branch / path | 53 | 2 | ok |
| Path label, History button | 79, 81 | 6, 8 | ok |
| Author, message, rev, when | 85-91 | 11-21 | ok |
| File name, lines, size | 93-94 | 23-24 | ok |
| Language label ("C++") | 94 | 24, from `portal/src/file_types.rs` | ok |
| Show attribution toggle + attribution column | 96, 104-131 | none | missing (recorded) |
| Code/Raw switch | 97 | 26, links to the Raw route | ok |
| Copy path | 98 | 26 | ok |
| Download | 99 | 28, the Download route | ok |
| Syntax colours (`tk-*` spans) | 104-132 | plain text, 32 | missing |
| Lines changed in the latest revision highlighted, with the footer legend | 122-124, 135 | `hl` rows and the footer, from `portal/src/file_highlight.rs` | ok (no "Lines N to M are below": the page shows the whole file) |
| "No revision is recorded for this file." | none | 19 | extra |

## File asset

`UILayout/portal/file-asset.html`. Route `/r/{id}/blob/{*path}`, template `portal/src/templates/file-asset.html`.
The "Lock states of this card" panel (131-159) is a gallery of lockbox states, not a panel of the page.

| Element | Mockup | Portal | Status |
|---|---|---|---|
| Two-column grid with a right sidebar | 85, 130 | 11-43, the right column empty (42) | differs — right column empty until Referenced in exists; the owner keeps the grid (2026-12-12) |
| Copy path | 81 | 9 | ok |
| Download | 82 | 10-14, disabled past 1 MiB or for an undecodable codec (drawn in the mockup) | ok |
| History button | none | 8 | extra |
| Thumbnail | 89-92 | "No preview", 15-18 | differs (recorded) |
| Type line ("Unreal level · binary, not diffable as text") | 96 | `reason`, 22, from `portal/src/file_types.rs` | ok |
| Size, Content hash, Last revision | 99-101 | 25-28 | ok |
| Lockable, Revisions ("27 revisions · 2.3 GB stored") | 102-103 | none | missing |
| Lockbox "Locked by you" | 105-108 | 36 | ok |
| Lock id, machine and branch in the lockbox | 107 | only "Since", 36 | missing (no lock id by owner 2026-12-12; machine is D) |
| Stale lockbox state (badge and the 14 d limit text) | 147-149 (gallery) | none | missing |
| Lock button, Release, read-only text | 138, 155 (gallery) | lockbox forms, POST `/r/{id}/locks/lock` and `/locks/release`, state from LockService.Query (lore-portal-portal-only step 9b2) | ok |
| History of this file panel (Size, Change columns, Show N older) | 113-127 | none | missing |
| Referenced in panel | 161-167 | none | missing |
| "Lock state unavailable" | none | 33-34 | extra |

## New repository

`UILayout/portal/repo-new.html`. Route `/new` (`portal/src/manage_pages.rs:37`), template
`portal/src/templates/repo-new.html`. Everything matches: crumbs, h1 and subtitle, Name and help text,
Description, both Visibility radios, Cancel, Create. The error texts are in `portal/src/manage_pages.rs`, shown as
one banner above the form (the mockup's right-hand panel is a gallery). No gaps.

## Repository settings

`UILayout/portal/repo-settings.html`. Route `/r/{id}/settings`, template `portal/src/templates/repo-settings.html`.
Header: [Repository header](#repository-header) (the access badge there reads "admin").

| Element | Mockup | Portal | Status |
|---|---|---|---|
| Members table, count, "you" badge, Change role, Remove, foot | 95-111 | 6-22 | ok |
| Add member placeholder | 117 ("Elena#3307") | 32 ("elena.p") | differs (recorded) |
| Role select + help, Branch protection, Visibility, Danger zone | 118-172 | 33-93 | ok |
| The 7 error texts | 127-133 | `portal/src/manage_pages.rs`, shown in each panel | ok |
| "Visibility changed since you loaded" banner; panels shown by level | none | `manage_pages.rs`; 41, 58, 77 | extra |

## History

`UILayout/portal/history.html`. Route `GET /r/{id}/history` (`portal/src/history_pages.rs`), template
`portal/src/templates/history.html`. Header: [Repository header](#repository-header).

| Element | Mockup | Portal | Status |
|---|---|---|---|
| Crumbs Repositories / repo / History | 55 | `repo.html:21` + 9 | ok |
| Branch picker | 81 | 16 (`branch-picker.html`, extra "All branches") | ok |
| Path filter input | 82 | none; a banner says the path is not applied (12) | missing |
| Author select | 83 | none | missing |
| "Merges only" chip | 84 | none | missing |
| "18 422 revisions on main" total | 86 | "Times are UTC" instead (18) | differs |
| Day group headings | 90, 94, 98 | 23 | ok |
| Row time + commit/merge icon, message link, "head of main" badge, author, rev link | 91-100 | 25 | ok |
| MR id (!37) on merge rows | 92, 95 | `history.html`, `!N` link via `review.byMergeRevisions` (signed-in) | ok (review-schema-wave step 7) |
| "N files changed · +MB / −MB" meta | 91-100 | none | missing |
| Copy (revision id) button per row | 91 | 25 | ok |
| Browse files button per row | 91 | the pinned root `?rev=`, keeping the branch (lore-portal-portal-only step 8a) | ok |
| Foot "Showing 8 of 18 422 revisions" | 103 | "Showing N revisions; older revisions follow", no total (32) | differs |
| Pager Newer / Older | 103 | 32; Newer goes back one page through a `trail=` of the last 50 page sources, then to the newest page (lore-portal-portal-only step 7b) | ok |
| Path banner, "Times are UTC", "No revisions." row | none | 12, 18, 28 | extra |

## Revision

`UILayout/portal/revision.html`. Route `GET /r/{id}/rev/{signature}` (`portal/src/history_pages.rs`), template
`portal/src/templates/revision.html` (with `file-row.html`, `file-diff.html`).

| Element | Mockup | Portal | Status |
|---|---|---|---|
| Crumbs ... / History / rev:id | 55 | 10 | ok (the lost branch is recorded) |
| rev id line, h1 headline, author | 72-74 | 14-16 | ok |
| "committed yesterday at 16:04" | 74 | 16 | ok |
| "merge of !38 into main" | 75 | `revision.html`, `merge of !N into <branch>` link via `review.byMergeRevisions` (signed-in) | ok (review-schema-wave step 7) |
| "Browse files at this revision" button | 77 | an `a.btn` to the pinned root on the default branch (lore-portal-portal-only step 8a) | ok |
| "Copy id" button | 78 | 18 | ok |
| Body paragraph | 82 | 23 | ok |
| Parents with branch names "(main)" | 84 | 26, no branch names | differs |
| Changes: files · ±MB · ±lines | 85 | 27: files and lines, no binary MB (link count is extra) | differs |
| "Contained in main · not in release/0.9" | 86 | none | missing |
| Changed files panel head + count, file rows | 92-93 | 41, `file-row.html:4` | ok |
| Selected-file marker (`fl-row on`) in Changed files | 93 | `file-row.html:4` anchors, `:target` rule (7) | ok |
| "35 more files" note | 94 | all files listed, with cut/undiffed banners | ok |
| Text diff table | 97-117 | `file-diff.html:34-49` | ok |
| Line comment threads on the revision page | 105, 114 | `revision.html` / `file-diff.html`, `review.revisionComments` + `POST /r/{id}/rev/{sig}/comment` (signed-in) | ok (review-schema-wave step 9) |
| Asset Before/After size + hash | 118 | `file-diff.html:54-57` | ok |
| Asset thumbnails + engine metadata | 118 | none | missing (recorded) |
| Size delta in the asset file head (+4.1 MB) | 118 | none | missing |
| File comment thread | 119 | `revision.html` / `file-diff.html`, `review.revisionComments` + `POST /r/{id}/rev/{sig}/comment` (signed-in) | ok (review-schema-wave step 9) |
| Cut/late/undiffed banners, "L" link rows, first-revision text | none | 27, 31-38, 46 | extra |

## Branches

`UILayout/portal/branches.html`. Route `GET /r/{id}/branches` (`portal/src/history_pages.rs`), template
`portal/src/templates/branches.html`. Header: [Repository header](#repository-header).

| Element | Mockup | Portal | Status |
|---|---|---|---|
| "Filter branches" input | 87 | `?q=`, name contains, case ignored (lore-portal-portal-only step 7c) | ok |
| Segments All / Mine / Active / Stale / Protected with counts | 88 | All / Mine / Active / Stale with counts; Stale = head older than 30 days; Active/Stale not offered past 200 branches (`HEAD_SCAN_CAP`); Protected dropped (no read-back) (lore-portal-portal-only step 7c) | differs (recorded) |
| "Behind / ahead of main" caption | 90 | 28 (adds ", since fork") | ok (recorded) |
| Branch name + default badge | 94 | 35 | ok |
| "protected" badge | 94 | none | missing (recorded: protection cannot be read back) |
| Head rev + message, Pushed by, Updated, behind · ahead bars | 94 | 37-43 | ok |
| "Merge request" column (!42 + open/draft badge) | 93-94 | number with an open/draft badge, "none" only after a full read, left out past the budget (lore-portal-portal-only step 7c) | ok |
| Row action "Open" / "New merge request" | 94 | "Open" for a branch with a merge request, else "New merge request"; Compare kept as an extra (lore-portal-portal-only step 7c) | ok |
| Foot "Showing 7 of 23 branches. Protected branches accept changes only through a merge request." | 96 | "Showing N of M branches." ("M+" when cut or heads unread); the protected sentence dropped (lore-portal-portal-only step 7c) | ok (recorded) |
| Pager Previous / Next | 96 | Previous / Next, 50 a page (`?from=`) (lore-portal-portal-only step 7c) | ok |
| Cut/detail/late banners, Compare button, "No branches." row | none | 16-24, 44, 47 | extra |

## Compare

`UILayout/portal/compare.html`. Route `GET /r/{id}/compare` (`portal/src/compare_pages.rs`), template
`portal/src/templates/compare.html` (with `mergeability.html`, `file-row.html`, `file-diff.html`,
`revision-row.html`).

| Element | Mockup | Portal | Status |
|---|---|---|---|
| Crumbs Repositories / repo / Compare | 58 | 19 | ok |
| h1 "Compare changes" + subtitle | 75-76 | 24-25 | ok |
| Base / Head refpickers in a compare bar | 81-83 | `compare.html` GET form with Base and Head selects (free text when the listing is cut) and a Compare button, shared `branch-select.html` (lore-portal-portal-only step 5a) | ok |
| Swap (ghost, in the bar) | 84 | 36 | ok |
| "Can merge without conflicts" badge | 86 | 39 (`mergeability-text.html`) | ok |
| "1 file locked by diego.r" badge | 87 | `compare.html`, the head branch's locks on changed files under the count budget (lore-portal-portal-only step 4) | ok |
| Create merge request (in the bar) | 88 | 42 | ok |
| Summary strip (ahead, behind, files, binary ±, lines, contributors) | 90-98 | `compare.html`: ahead (the revisions count), behind under the count budget, files, binary added/removed (hidden when any size is unknown), lines, contributors (lore-portal-portal-only step 5a) | ok |
| "This branch already has an open merge request !42" banner | 100 | none | missing |
| Revisions as a table (Revision, Message, Author, Files, When) above the diffs | 101-103 | 77-88, no Files column | differs |
| "Show all 18" foot | 104 | none | missing |
| Text diff, asset Before/After size + hash | 106-115 | `file-diff.html` | ok |
| Asset thumbnails + lightmap metadata | 115 | none | missing (recorded) |
| "7 more files. Show all files" | 116 | max-diffs banner (99) | ok |
| Changed files sidebar, branch picker panel, missing/failed/same banners, fork-unknown banner, conflict file list | none | 12-18, 30-32, 55-73, 101-110 | extra |

## Merge request lists

`UILayout/portal/merge-requests.html` and `repo-merge-requests.html`. Routes `GET /merge-requests` and
`GET /r/{id}/merge-requests` (`portal/src/review_pages.rs`), templates `merge-requests.html`,
`repo-merge-requests.html` (extends `repo.html`; header: [Repository header](#repository-header)) and
`merge-request-lists.html` ("lists" below). Mockup lines are from `merge-requests.html` unless marked "repo".

| Element | Mockup | Portal | Status |
|---|---|---|---|
| Heading and "Across the N repositories…" line | 98-102 | `merge-requests.html:19-23` | ok |
| New merge request button on the cross-repository list | 103 | `merge-requests.html` page head, opens the repository picker `GET /merge-requests/new` (`merge-request-pick.html`, mockup `merge-request-pick.html`) (lore-portal-portal-only step 5b) | ok |
| Tabs Open / Merged / Closed with counts | 106-110; repo 122-126 | lists 2-6 | ok (a Drafts tab is extra) |
| Review requested / Mine / All open with counts | 112 | lists 9 | ok |
| Filter chips (Repository, Author, Reviewer, Label, Target branch) and the title / !id box | 113-119; repo 128-133 | Repository, Author and Reviewer selects with a Filter button (GET form, no script); Reviewer options are the caller and the page's authors (rows carry no reviewers); Label, Target branch and the title box not built (lore-portal-portal-only step 7a) | differs |
| Merge request column: title, labels, draft, !id and branches | 123-128 | lists 18 (the repository name before !id is extra) | ok |
| Reviewers column | 123; repo 137 | none | missing (recorded) |
| Author, Comments, Updated columns | 123 | lists 15 | ok |
| Footer "Showing 4 of 6 open in ashfall-game. The other 2 are in …" | 132 | lists 26, with a Repository filter: "Showing N of M … The other K are in other repositories." (past one page: "K more are in other repositories."); the other repositories are not named (needs per-repository counts with filters) (lore-portal-portal-only step 7a) | differs |
| Repo footer "4 open in ashfall-game." | repo 146 | lists 26 | ok |
| Pager Previous / Next | 132; repo 146 | lists 26; Previous through a cursor trail carried in `trail=` (lore-portal-portal-only step 7a) | ok |
| Empty state "No open merge requests" | none | lists 23 | extra |
| Recently merged panel (Merged by, Source revision, Merged) | 135-146 | lists 28-46 | ok |

## New merge request

`UILayout/portal/new-merge-request.html`. Route `GET/POST /r/{id}/mr/new` (`portal/src/merge_request_new.rs`),
template `portal/src/templates/merge-request-new.html`.

| Element | Mockup | Portal | Status |
|---|---|---|---|
| Breadcrumbs "Merge requests / New" | 83 | 10 | ok |
| Heading "New merge request" | 100 | 14 | ok |
| Line "Into ashfall-game" | 101 | 15 | ok |
| Into / From branch pickers | 105-107 | 24-26, selects over the branch names; free-text inputs when the listing is cut | ok |
| Badge "Can merge without conflicts" | 108 | `merge-request-new.html`, after the From picker (lore-portal-portal-only step 4) | ok |
| "Open full compare" link | 110 | 28 | ok |
| Two-column layout, form with field labels | 112-117 | 30-55, labelled fields in one column; no right column | differs (the right column is the Change summary, B) |
| Write / Preview switch and markdown preview | 120-130 | `merge-request-new.html`: Write/Preview submit buttons, server-side preview through `markdown::render` (lore-portal-portal-only step 5b) | ok |
| "An open merge request already exists" banner | under the head | `merge-request-new.html:15-17`, same source and target, open or draft, under the count budget (lore-portal-portal-only step 5b) | ok |
| Description help text | 131 | 38, "Markdown supported." | differs (no mention syntax) |
| Reviewer chips and "Add reviewer" | 133-138 | 41, comma-separated handles | differs |
| Label chips and "Add label" | 139-140 | 44-45, chips and "Add label" over the comma-separated input | ok |
| Draft toggle and its help text | 141-142 | 47-48, a checkbox; help reworded | differs |
| Cancel button | 144 | 50 | ok |
| Create merge request button | 145 | 51 | ok |
| Change summary panel (ahead/behind, files, lines, binary, file list) | 151-167 | none | missing (B: no data in `NewPage`) |
| "1 file is locked by someone else" panel | 168-171 | `merge-request-new.html`, under the form (no right column yet), no lock id (lore-portal-portal-only step 4) | differs |
| Refusal / already-open banner with link | none | 18-20 | extra |

## Merge request

`UILayout/portal/merge-request.html` (Conversation). Route `GET /r/{id}/mr/{mr}` and its POST endpoints
(`portal/src/merge_request_pages.rs`), templates `merge-request.html`, `merge-request-tabs.html`; merge box from
`portal/src/merge_box.rs` (its states: [Merge box states](#merge-box-states)).

| Element | Mockup | Portal | Status |
|---|---|---|---|
| Breadcrumbs, title and !id | 86, 104 | 30, 34 | ok |
| State badge, author, "opened 2 d ago" | 106-108 | 36-38 | ok |
| "wants to merge **18 revisions** from X into Y" | 107 | `merge-request.html`, revisions to the fork point ("100+"; left out with no fork point or past the count budget) (lore-portal-portal-only step 6a) | ok |
| Edit button and popover | 111 | 44-57 | ok |
| Review button and popover (summary, Approve / Request changes, Submit) | 112-125 | 58-73 | ok |
| Cancel in the review popover | 124 | 71 | ok |
| Mark ready button | none | 41-43 | extra |
| Conversation tab count | 114 | `merge-request-tabs.html:1` | ok |
| Files changed (9) and Revisions (18) tab counts | 114 | `merge-request-tabs.html`, on every merge request page (lore-portal-portal-only steps 6a, 6b) | ok |
| Description comment | 130-136 | 82-85 | ok |
| Timeline rows (review requests, pushes, approved) | 138-141 | `merge-request.html`, `review.timeline` rows | ok (review-schema-wave step 8) |
| Resolved thread header "Resolved by jonas.l · file" | 140 | `merge-request.html` / `merge-request-files.html`, `Resolved by <handle>` when set | ok (review-schema-wave step 7) |
| Thread header with file and line, reply box and Resolve thread | 140-143 | 93-102 | ok |
| First / later comments paging | none | 86-88, 106-108 | extra |
| Comment box, "Markdown supported", Close, Comment | 144-149 | 109-117 | ok |
| Merge box title and icon | 150 | 118-137 | ok |
| Locked detail names the holder ("diego.r holds a lock… Ask them to release it") | 150 | 133, the holders by name (`merge_box.rs:362`) | ok |
| Checks: no conflicts, "1 approval", no changes requested | 150 | 139-146 | ok |
| Pending reviewer chips in the approvals row | 150 | 141 | ok |
| Lock row "Frostreach_P.umap locked by diego.r · 6 h" | 150 | 147-152, a count check plus a list with path, holder and age | ok (layout differs) |
| Lore client commands | 150-153 | 155-158 | ok |
| Sidebar: Reviewers with Edit, rows, "1 approval"; Labels | 156-161 | 172-178 | ok |
| Sidebar: "Locks in this merge request" | 162-165 | 179-187, your own locks as "you", others with holder and age | ok |
| Details: Id `mr:42` | 168 | 191 | ok |
| Details: Revisions and Binary rows | 169-170 | `merge-request.html` Details, Binary left out with no asset or an unread size (lore-portal-portal-only step 6a) | ok |
| Details: Participants | 171 | 192 | ok |
| Error banners | none | 77-79 | extra |
| Signed out (public repository): `merge-request-anon.html`, the conversation with the Sign in header, no Edit/Review buttons, no reply, resolve or comment forms, no "(you)" marks, "Sign in to comment or review" link in place of the comment box, "unknown user" for unresolved authors | `merge-request-anon.html` | `merge-request.html` 100 for the Sign in link with no user; the forms sit behind `may`, all false when the repository opened publicly; `/r/{id}/mr/{mr}` in `merge_request_pages::public_routes()` (public-merge-requests step 7) | ok |

## Merge request files

`UILayout/portal/merge-request-files.html`. Route `GET /r/{id}/mr/{mr}/files`, plus `/files/comment` and
`/files/viewed` (`portal/src/merge_request_files.rs`), templates `merge-request-files.html`, `file-diff.html`,
`file-row.html`.

| Element | Mockup | Portal | Status |
|---|---|---|---|
| Breadcrumbs ending "!42" | 83 | 35 | ok |
| Title, badge, author, opened | 100-104 | 38-42 | ok |
| "18 revisions" in the header | 103 | "wants to merge N revisions", shared with the Conversation page (lore-portal-portal-only step 6b) | ok |
| Edit and Review buttons in the header | 107-108 | `merge-request-actions.html`; the author sees Edit, others Review (lore-portal-portal-only step 6b) | ok |
| Files changed / Revisions tab counts | 110 | `merge-request-tabs.html` (lore-portal-portal-only step 6b) | ok |
| Summary "9 files · +27 −6 lines · binary +212 MB −4.7 MB" | 112 | files, ± lines and binary total (lore-portal-portal-only step 6b) | ok |
| "3 of 9 viewed" | 114 | left out when the marks are unread or the diff is cut (lore-portal-portal-only step 6b) | ok |
| Review button in the summary row | 115 | `merge-request-actions.html` (lore-portal-portal-only step 6b) | ok |
| "Filter changed files" box | 119 | none | missing |
| File tree grouped by folder, selected row marked | 120-135 | `tree()` in `merge_request_files.rs`: root files first, then each folder once in diff order; rows through `file-row.html` (lore-portal-portal-only step 6b) | ok |
| Viewed check and lock icon per file in the list | 124-130 | `file-row.html:2`, ± instead; the lock shows on each file's diff head (see the banner rows) | missing |
| File header: status, path, ± | 138 | `file-diff.html:6` | ok |
| "Comment on file" button | 138 | `file-diff.html:10` | ok |
| Mark viewed button (POST) | 138, 149 | `file-diff.html:11-14` | ok |
| Viewed state: a "Viewed" button with a check | 148 | `file-diff.html:12` | ok |
| "Changed since viewed" badge | none | `file-diff.html:13` | extra |
| Line diff table, hunks, inline thread | 138-147 | `file-diff.html:34-49` | ok |
| Size change in the asset file head ("93.3 MB → 96.4 MB", "new · 184.2 MB") | 148-150 | `file-diff.html:7-8` | ok |
| Asset before/after thumbnails, asset facts, new-file strip | 148, 150 | `file-diff.html:54-58`, size and content hash | missing (recorded) |
| Binary note "Locked by you, lock:L-2290" | 148 | `file-diff.html`, "Locked by you.", no lock id (lore-portal-portal-only step 4) | ok |
| File banner "Locked by diego.r · lock:L-2291 · 6 h. Ask before merging." | 149 | `file-diff.html`, holder, age and stale badge, no lock id (lore-portal-portal-only step 4) | ok |
| "5 more files below…" | 151 | 94-96 | ok |
| Fork-unknown, cut, late, viewed and more-comments banners; threads-elsewhere panel; outdated / whole-file / unplaced sections | none | 48-78, `file-diff.html:17-28` | extra |

## Merge box states

`UILayout/portal/merge-box-states.html` is a reference sheet with no route. Its states are drawn in
`portal/src/templates/merge-request.html:118-167` (lines below), chosen in `portal/src/merge_box.rs`.

| Element | Mockup | Portal | Status |
|---|---|---|---|
| Ready: title, checks, commands | 105-108 | 135 | ok |
| "No files locked by others" | 105 | `merge_box.rs:467` in the whole-branch case; "No changed files locked by others" otherwise (469) | differs (wording, on purpose) |
| Changes requested: title, no commands | 108 | 128-129 | ok |
| Changes detail quoting the reviewer's comment | 108 | `merge-request.html`, quotes `verdict_comment` when non-empty | ok (review-schema-wave step 7) |
| Pending reviewer chips in the approvals row | 108 | 141 | ok |
| Foot "Push a fix and ask jonas.l to review again." | 108 | 165 | ok |
| Conflicts: title, file list, commands | 108-112 | 126-127, `mergeability.html` | ok |
| Conflicts detail "2 files changed on both sides" | 108 | 127 | ok |
| Kind per conflicting file ("text · 2 hunks", "binary · both sides changed") | 108 | `mergeability.html`, one header-only ContentDiff per conflict, first 20, under the count budget (lore-portal-portal-only step 6a) | ok |
| Locked: title, list of holders with age | 112 | 132-133, 151 | ok |
| Check "1 file locked by others, 1 by you" and your own locks in the list | 112 | `merge_box.rs`, the split and your own locks after the others' (lore-portal-portal-only step 4) | ok |
| Stale badge | 112 | lock rows carry a stale badge (lore-portal-portal-only step 4) | ok |
| "You cannot push to main" (protected target) state | 115 | none | missing |
| Merged: title, detail | 115 | 120-121 | ok |
| Merged foot "View merge revision" | 115 | 167, "View merged revision", links the source head | ok (the README renamed it) |
| Closed: title, Reopen | 115 | 122-123, 159-163 | ok |
| Closed detail "The source branch … still exists." | 115 | shown when the source branch was read (lore-portal-portal-only step 4) | ok |
| Draft and Mergeability unknown states, locks-unreadable check, linked-content conflicts | none | 124-125, 130-131 | extra |

## Repository locks

`UILayout/portal/repo-locks.html`. Route `GET /r/{id}/locks` (`portal/src/locks_pages.rs`), template
`portal/src/templates/repo-locks.html`. Header: [Repository header](#repository-header).

| Element | Mockup | Portal | Status |
|---|---|---|---|
| Crumbs Repositories / name / Locks | 62 | `repo.html:21`, 11 | ok |
| All / Mine / Stale only buttons | 95, with counts (14 / 2 / 3) | 15, All and Mine counted from LockService.Query (lore-portal-portal-only step 9b1); no Stale count; none when Query fails | differs |
| Holder and Path filter chips | 96-97 | Holder: a menu of holder names from Query, filtering the page read (step 9b1); no Path chip | differs |
| Path filter input | 99 | none | missing |
| Columns File / Held by / Branch / Since, stale row and badge, holder cell | 103-112 | 22-25 | ok |
| Lock id under the path | removed from the mockup (step 9b1) | none | ok (owner 2026-12-12: no lock id) |
| Footer "Showing 8 of 14 locks" | 116 | 37, "Showing N of M" when the bridge total is not below the rows (lore-portal-portal-only step 1); no pager | differs |
| Footer "A lock is stale after 14 d. Only a lead can force-unlock it in Swarog Admin." | 116 | none | missing |
| Pager Previous / Next | 116 | 37, First / Next | differs |
| "Locks unknown", filter-empty and "No locks" states | none | 19, 30, 32, 34 | extra |
| Release on the rows the viewer may release, refused banner | 103-112 (step 9b1) | `act` column, POST `/r/{id}/locks/release` | ok |

## My locks

`UILayout/portal/my-locks.html`. Route `GET /locks` (`portal/src/locks_pages.rs`), template
`portal/src/templates/my-locks.html`.

| Element | Mockup | Portal | Status |
|---|---|---|---|
| Crumbs, heading, Browse files button | 79, 96, 99 | shell, 16, 19 | ok |
| Subtitle "across the 6 repositories you can read. A lock older than 14 d is stale." | 97 | 17, repository count (lore-portal-portal-only step 1); no 14 d rule | differs |
| Stale banner names the file and its age (16 d) | 101 | 22, the oldest stale lock's file and age on this page | ok |
| Tab "Held by me" with count | 104 | 26 (no count when paged) | ok |
| Columns File / Branch / Merge request / Locked, stale tint, repository under the path | 108-112 | 33-36 | ok |
| Lock id under the path | removed from the mockup (step 9b1) | none | ok (owner 2026-12-12: no lock id) |
| Workstation in the Locked cell ("· WS-AIKO-01") | 110-112 | relative time only | missing |
| Footer "3 locks." | 116 | 44 | ok |
| Footer "Releasing a lock does not discard your local changes." | 116 | with the Release forms (step 9b1) | ok |
| Release on every row, refused banner | 108-112 (step 9b1) | `act` column, POST `/r/{id}/locks/release` | ok |
| First / Next pager, "Locks unknown" and "No locks" states | none | 30, 41, 44 | extra |

## Notifications

`UILayout/portal/notifications.html`. Routes `GET /notifications`, `POST /notifications/read`,
`POST /notifications/{id}/read` (`portal/src/notifications_pages.rs`), template
`portal/src/templates/notifications.html`.

| Element | Mockup | Portal | Status |
|---|---|---|---|
| Crumbs and heading | 79, 96 | shell, 30 | ok |
| Subtitle "…merge requests, reviews and locks. Kept for 90 d." | 97 | 31, no locks, no 90 d note | differs |
| Mark all as read | 99 | 33-40, hidden when nothing is unread | ok |
| Tabs Unread with count, All | 103-106 | 46-50 | ok |
| Repository and Reason filter chips | 108-109 | `notifications.html` (lore-portal-portal-only step 2) | ok |
| "Newest first" note | 111 | 51 | ok |
| Day groups Today / Yesterday | 114, 119 | `day_label` headings ("Today · 23 Nov 2026") (lore-portal-portal-only step 2) | ok |
| Unread dot, actor, verb, `!N` and title link, quoted body, meta, per-row Mark as read | 115-122 | 57 | ok |
| Icon per kind (lock, branch, @, comment, merge, check) | 115-122 | `notification-icon.html`; lock kinds have no notification kind and keep the bell (lore-portal-portal-only step 2) | ok |
| Lock notification kinds ("asked you to release", "released the lock") | 115, 121 | none | missing (recorded) |
| "Start review" primary button | 116 | `notifications.html` (lore-portal-portal-only step 2) | ok |
| Merged row: "into main" and "as rev:9b31e07" | 120 | the verb "merged" only | missing |
| Footer "4 unread", "Show older" | 124 | 63 | ok |
| Bell menu popover (rows, Mark all, See all), opened from the topbar bell | 127-140 (the side column holds only this demo) | `shell.html` (lore-portal-portal-only step 2) | ok |
| Refusal banner, "Inbox could not be read", empty states, "Newest" pager button | none | 42-44, 54, 60, 63 | extra |

## Profile

`UILayout/portal/profile.html`. Routes `GET`/`POST /profile`, `POST /profile/sessions/revoke`,
`POST /profile/pats`, `POST /profile/pats/revoke` (`portal/src/profile_pages.rs`), template
`portal/src/templates/profile.html` (`accounts-schema-wave` step 8).

| Element | Mockup | Portal | Status |
|---|---|---|---|
| Crumbs "Profile and devices", heading and subtitle, "Open Swarog account" button | 79, 96-99 | `profile.html` (`Open Swarog account` when issuer configured) | ok (accounts-schema-wave step 8) |
| Identity card: avatar, name, handle | 103-108 | `profile.html` (+ inline Display name / `Show as` edit form) | ok (accounts-schema-wave step 8) |
| Properties Identity (Swarog OIDC, user id), Groups, Theme switch | 110-112 | `profile.html` (`Identity` + `Theme` `.seg` controls; no `Groups` row, blocked on future `authz` groups) | differs (accounts-schema-wave step 8) |
| Devices and CLI sessions panel (Device, Kind, Last used), Revoke per session (disabled for this browser), panel foot | 119-132 | `profile.html`, `accounts.listSessions` + `IdClaims.sid` (`this browser` disabled Revoke; Lore CLI sends no hostname/OS) | ok (accounts-schema-wave step 8) |
| Personal access tokens panel (Name, Scope, Expires, Last used, Revoke), Create token | 135-146 | `profile.html`, `accounts.listPats` / `createPat` / `revokePat` | ok (accounts-schema-wave step 8) |
| Create token dialog (name, repositories, read/write, expiry) | 150-162 | `profile.html`, `#create-pat` modal (`urc-<id>` repo selector, `read`/`write`, expiry) | ok (accounts-schema-wave step 8) |
| "Token created" dialog (shown once, Copy) and "Revoke session" confirm | 164-178 | `profile.html`, show-once `"Token created"` banner with `Copy` + `#revoke-session-*` confirm modal | ok (accounts-schema-wave step 8) |

## Sign-in

`UILayout/portal/sign-in.html`. Route `/login` (`portal/src/auth/routes.rs`), template `portal/src/templates/sign-in.html`.

| Element | Mockup | Portal | Status |
|---|---|---|---|
| Brand + deployment | 24-27 | 20-23 | ok |
| h1 names the deployment ("Sign in to Emberline") | 29 | 25, `PORTAL_DISPLAY_NAME`, else the deployment name (lore-portal-portal-only step 10a) | ok |
| Intro text names reviews and locks | 30 | 26, "see your locks" for "manage your locks" | differs (wording) |
| Continue with Swarog, issuer note, error banner + Try again | 32-33, 58 | 28-35 | ok |
| "Finishing sign-in" screen after the redirect | 38-55 | `finishing-sign-in.html`, a 200 with a meta refresh and a link; no repository name for `/r/...` targets (lore-portal-portal-only step 10a) | ok |

## Device approval

`UILayout/portal/device-approval.html`. Not served by the portal: accounts serves it at `/accounts/oidc/device`
(`modules/accounts/src/web/templates/device_enter.html.tmpl`, `device_confirm.html.tmpl`,
`device_result.html.tmpl`).

| Element | Mockup | Accounts | Status |
|---|---|---|---|
| Connect a device h1, 8 code boxes, Continue | 27, 30-41 | enter | ok |
| Subtitle "Enter the code shown in your terminal after `lore login`" | 28 | `device_enter.html.tmpl:5`, "shown on your device" | differs |
| Expiry "expires in 9 min 40 s" | 41 | `device_enter.html.tmpl:19`, "at most {ttl}" | differs (recorded) |
| Confirm icon, h1, Code, Requested from, Deny, Allow | 48-59 | confirm | ok |
| Scope text (clone, push, lock and release files) | 51 | `device_confirm.html.tmpl:6`, "every service that accepts your account" | differs |
| Device line with OS and lore version | 55 | `device_confirm.html.tmpl:11`, name only, "(reported by the device)" | differs |
| Session lasts "…revoke any time in Profile" | 57 | duration only | differs |
| Approved screen: device name in the title, "Return to your terminal", View devices | 66-71 | `device_result.html.tmpl:7-8`, "Return to your device", View devices disabled | differs |
| Denied screen | 78-82 | result | ok |

## States

`UILayout/portal/states.html` (states per panel, line 105) against `portal/src/templates/state.html` and
`portal/src/pages.rs`, which draw whole-page states. The state switcher, theme switch, Rules panel and dark copy
(99-110) are demo-only.

| Element | Mockup | Portal | Status |
|---|---|---|---|
| Not found, signed out (lock icon, "Repository" head, Sign in) | 105 | `state.html:4-12` | ok |
| Repository name in that panel head | 105 | none (on purpose) | missing (recorded) |
| Empty | 105 | per page (`repositories.html:41`, `repo-empty.html`) | ok |
| Error with status code and request id | 105 | `state.html`: "The request failed with 503. Request id req:…" + Retry (`browse_pages.rs` `state_page`, `request_id.rs`) | ok |
| Denied ("You have no access to this repository", Maintainers list) | 105 | the generic not-found state | differs |
| Loading | 105 | none (server-rendered pages) | missing |
| Stale banner + Retry on a panel | 105 | `shell.html` banner + Retry (GET only) when any read the page leaves out failed or missed its budget (`read_budget`) | ok |
| Read-only chip, disabled action with its reason | 105 | none (New merge request shows for any signed-in user, `repo.html:29-31`) | missing |
| "Folder too large to search"; "Branch not found" + Open default branch; repo-empty Quick start | none | `pages.rs` | extra |

## Classification (2026-12-12)

Three read-only passes (2026-12-12) put every gap of the page tables above into one bucket: **A** visual
(template/CSS only, the data is already in the template), **B** portal (portal Rust only, using existing Swarog ops
and Lore calls), **C** swarog (a change in a Swarog module or contract) or **D** blocked by Lore (Lore has no API for
it). Rows marked "hypothesis" were not confirmed in code. The portal reads trees, content, revisions, diffs and
branches straight from loreserver (`portal/src/lore/mod.rs:1-9`), so one more Lore read RPC is B; Lore's
thin-client service has four RPCs, none for search, blame, per-path history or previews
(`G:/References/lore/lore-proto/proto/lore/thin_client/v1/thin_client.proto:12-23`). Repositories and Repository
settings hold only rows recorded before this inventory and were not classified; New repository has no gaps.

### Shell frame

| Item | Bucket | What it takes | Evidence |
|---|---|---|---|
| Home nav item | B | A `/` Home route (see Home) | `portal/src/browse_pages.rs:36` |
| Repository sub-items | C | Stored pins (module: owner's call); B fallback: first N rows of `lorehub.list` (hypothesis: meaning) | `UILayout/portal/index.html:32-34` |
| Review requested / Mine counts | B | Two `review.list` calls with `reviewer_id` / `author_id` | `api/review/api/src/lib.rs:259-268` |
| My locks count | B | Walk the `lorehub.myLocks` pages (C for a count op) | `portal/src/gateway.rs:381` |
| Display name + login | done (accounts-schema-wave steps 2–3, 7) | Editable `profile_name` + `show_profile_name` (`accounts.updateProfile`), exposed on `MeView`, `UserSummary`, `lorehubapi::UserProfile`, and portal 2-line sidebar foot | `api/accounts/api/src/lib.rs`, `portal/src/templates/shell.html` |
| Search | D | No search RPC in Lore; MR text query and people lookup would be C | `thin_client.proto:12-23` |
| Bell menu | B | Newest `notifications.list` rows in a dropdown | `portal/src/browse_pages.rs:44-57` |

### Repository header

| Item | Bucket | What it takes | Evidence |
|---|---|---|---|
| Access badge | B | Map `ListedRepository.actions` to a label in `RepoView` | `portal/src/lore/mod.rs:127-140`, `portal/src/pages.rs:231-249` |
| Locks tab count | B | Copy `ListedRepository.locks` into `RepoView` (`None` without the bridge) | `portal/src/lore/mod.rs:136` |

### Home

| Item | Bucket | What it takes | Evidence |
|---|---|---|---|
| `/` opens Home; crumb, h1, repository count | B | New route and view over `lorehub.list` | `portal/src/browse_pages.rs:36` |
| Review requested panel | B | `review.list` by `reviewer_id`; Other reviewers needs one `review.get` per row, or C (reviewers on list items) | `api/review/api/src/lib.rs:226,259` |
| Your open merge requests panel | B | `review.list` by `author_id`; the Merge column needs a merge-box diff per row (cost: hypothesis) | `portal/src/merge_box.rs` |
| Recent activity | C: lore | A user op reading `lorehub.events` for readable repositories (hypothesis) | `modules/lorehub/src/event_log.rs` |
| Your locks panel | B | `lorehub.myLocks`; `stale` is in the DTO | `api/lorehub/api/src/lib.rs:175,380` |
| Pinned repositories | C | Stored pins plus ops | none exists |

### Repository files

| Item | Bucket | What it takes | Evidence |
|---|---|---|---|
| Go to file | B (costly) | Whole-tree RevisionTree walk filtered in the portal; a cheap version needs a Lore path search (D) | `thin_client.proto` `max_depth` |
| Folder size as a file count | B (costly) | Subtree walk; `TreeNode.size` is bytes | `thin_client/v1/model.proto:138-139` |
| Copy on clone command | A | `clone` field plus clipboard JS | `portal/src/pages.rs:239` |
| "Connect a device" link | A | Link the existing text (hypothesis: target URL) | `portal/src/templates/repo-files.html:57` |
| About: Size on main | B | Sum the root's `TreeNode.size` | `model.proto:139` |
| About: Revisions | D | No count RPC; the tip `Revision.number` only approximates | `portal/src/pages.rs:325` |
| About: Lead | C: lore | `lorehub.members` needs admin or owner; a reader-callable read | `api/lorehub/api/src/lib.rs:299` |
| About: Protected branches | D | No protection read-back, only BranchProtect/Unprotect; owner 2026-12-01: leave as is | `G:/References/lore/lore-server/src/legacy/proto/revision.proto:26-27` |
| About: Your access | B | As the header access badge | `portal/src/lore/mod.rs:127` |
| Open merge requests panel | B | `review.list` by repository, open | `api/review/api/src/lib.rs:259` |
| Anonymous author names | C | A public names op (recorded) | |

### Repository folder

| Item | Bucket | What it takes | Evidence |
|---|---|---|---|
| Crumbs per folder segment | A | Override `crumb_tail`; `crumbs` is in the context | `portal/src/pages.rs:434,527` |
| Go to file | B (costly) | As on Repository files | |
| Lock chips on files | B | Page `lorehub.locks` as the file page does (1000 cap); a path filter on `lorehub.locks` is C | `api/lorehub/api/src/lib.rs:367` |
| Folder file counts, footer recursive count | B (costly) | Subtree walks | `model.proto:139` |

### File text

| Item | Bucket | What it takes | Evidence |
|---|---|---|---|
| Language label | B | Extension-to-language map | `portal/src/pages.rs:588` |
| Attribution + column | D | No blame RPC (recorded) | `thin_client.proto:12-23` |
| Code/Raw, Download | B | Raw and download routes streaming `Lore::content` | `portal/src/lore/content.rs:74` |
| Copy path | A | `path` field plus clipboard JS | `portal/src/pages.rs:589` |
| Syntax colours | B | A highlighter crate in the portal | `portal/src/pages.rs:592` |
| Lines changed in the latest revision | B | Read the file at the last revision and its `parent_self`, diff with `similar` | `thin_client/v1/model.proto:181-182` |

### File asset

| Item | Bucket | What it takes | Evidence |
|---|---|---|---|
| Two-column grid with sidebar | A | Template/CSS | `portal/src/templates/file-asset.html:10` |
| Copy path / Download | A / B | Copy is A; Download is the File text route | `portal/src/pages.rs:603` |
| Thumbnail | D | No preview RPC; previews owner-deferred 2026-11-23 | |
| Type line | B | Extension-to-type table plus the binary flag | `portal/src/pages.rs:606-607` |
| Lockable | D | No lockable attribute in Lore (hypothesis: grep lower bound) | |
| Revisions count and stored size | D | No path-filtered revision list; one RevisionDiff per revision is O(history) | `G:/References/lore/lore-proto/proto/model.proto:248-253` |
| Lock id, machine, branch | C: lore / D / B | Lock id: the stored hash (see Repository locks); machine: Lore's `Lock` is resource, owner, `locked_at`; branch: `lorehubapi::Lock.branch` | `G:/References/lore/lore-proto/proto/lock.proto:21-31`; `api/lorehub/api/src/lib.rs:159` |
| Stale lockbox state | B | Keep `Lock.stale` in `LockView`; 14 d is `STALE_LOCK_DAYS` | `portal/src/pages.rs:556-561`; `api/lorehub/api/src/lib.rs:53` |
| Lock button, read-only text | B (owner, 2026-12-12) | Lore's `LockService.Lock` exists; see the decision below | `lock.proto:39` |
| History of this file panel | D | As Revisions | `model.proto:248-253` |
| Referenced in panel | D | No asset dependency graph in Lore (hypothesis) | |

### History

| Item | Bucket | What it takes | Evidence |
|---|---|---|---|
| Path filter, Author select, Merges only | D | `BranchRevisionListRequest` has only branch, limit, source, target; client-side filters break paging | `model.proto:248-253` |
| Revision total, foot "of N" | D | No count; the tip `number` approximates | |
| MR id on merge rows | C: review | Record the merge revision; B workaround matches `parent_other` to `source_head`, missing fast-forwards (hypothesis) | `portal/src/gateway/review.rs:22` |
| Files changed and size per row | B (costly) | One RevisionDiff per row; sizes need tree lookups | `G:/References/lore/lore-proto/proto/lore/model/v1/model.proto:17-22` |
| Copy revision id | A | The row has its signature | `portal/src/templates/history.html:25` |
| Browse files per row | B | Revision-aware file pages | `portal/src/browse_pages.rs:310,335-353` |
| Pager Newer | B | Carry the previous page's source in the URL | `portal/src/lore/history.rs:203-222` |

### Revision

| Item | Bucket | What it takes | Evidence |
|---|---|---|---|
| Committed time wording | A | Format `timestamp` | `portal/src/templates/revision.html:15` |
| "merge of !38 into main" | C: review / B | `!38` as the MR id on History; "into main" from `identifier.branch_id` (hypothesis) | |
| Browse files at this revision | B | Revision-aware file pages | `portal/src/browse_pages.rs:310` |
| Copy id; selected-file marker | A | Signature on the page; `:target` CSS | `portal/src/templates/revision.html:13`; `file-row.html:2` |
| Parents with branch names; ±MB; size delta | B | `Parent.identifier.branch_id` through BranchList; sums of the asset diffs' sizes | `thin_client/v1/model.proto:189-196`; `file-diff.html:49-52` |
| "Contained in main · not in …" | C: lore | A user op over the ancestry check (`Revisions::merged_heads` is wire-only); B fallback: capped walks (hypothesis) | `api/lorehub/api/src/lib.rs:235` |
| Line and file comment threads | C | Revision comments: new storage and ops, module decided in the plan (decision 1); review comments belong to a merge request today | `api/review/api/src/lib.rs:358` |
| Asset thumbnails, engine metadata | D | Previews owner-deferred | |

### Branches

| Item | Bucket | What it takes | Evidence |
|---|---|---|---|
| Filter branches | B | Server-side `?q=` | `portal/src/templates/repositories.html:23-27` |
| Segments with counts | B; Protected D | Mine from `Branch.creator`, Active/Stale from head times; protection cannot be read back | `lore/model/v1/model.proto:136` |
| "protected" badge | D | No protection read | |
| MR column / Open action | B | Map `review.list` to branch names (recorded) | `api/review/api/src/lib.rs:259` |
| Foot count / protected sentence | B / dropped | Total from the listing; the protected sentence is dropped: protection cannot be read back and review does not enforce it, so it may be false | `portal/src/lore/mod.rs:52` |
| Pager | B | Page the streamed list (1000 cap) | `portal/src/lore/mod.rs:52` |

### Compare

| Item | Bucket | What it takes | Evidence |
|---|---|---|---|
| Crumbs, h1, subtitle, Swap/Create placement, mergeable badge, files/lines summary | A | All in `ComparePage` | `portal/src/compare_pages.rs:54,61`; `templates/compare.html:18` |
| Base picker | B | A base picker from the same branch list | `portal/src/compare_pages.rs:47,61` |
| Locked-file badge | B | The merge box locks helper on the head branch | `portal/src/merge_box.rs:145-161` |
| Ahead / behind | B | Call `Repo::divergence` | `portal/src/lore/browse.rs:236` |
| Binary ±, contributors | B | Sum asset sizes; distinct authors (hypothesis) | `file-diff.html:50-51` |
| "Already has an open MR" banner | B | `review.list` (repository, open), match the branches | `portal/src/locks_pages.rs:227-240` |
| Revisions table with Files, "Show all" | B | Layout A; Files is one diff per revision (hypothesis) | |
| Asset thumbnails, metadata | D | No preview or metadata RPC | |

### Merge request lists

| Item | Bucket | What it takes | Evidence |
|---|---|---|---|
| New MR on the cross-repo list | B | A pick-a-repository step from `lorehub.list` | `portal/src/merge_request_new.rs` |
| Repository / Author / Reviewer filters | B | `list` already takes them | `api/review/api/src/lib.rs:259-268` |
| Label / Target branch / text filters | C: review | New `list` parameters | same signature |
| Reviewers column | C: review | Reviewers on list items; B workaround: one `get` per row | |
| Footer breakdowns | B / A | `open_counts`; the repo footer is wording | `api/review/api/src/lib.rs:276`; `portal/src/review_pages.rs:134-136` |
| Pager labels | A (B for a real Previous) | Relabel; a cursor trail for Previous | `portal/src/review_pages.rs:274-275` |

### New merge request

| Item | Bucket | What it takes | Evidence |
|---|---|---|---|
| Crumbs, "Into" line, pickers, full-compare link, columns, labels, Cancel, help | A | All in `NewPage` | `portal/src/merge_request_new.rs:58` |
| Mergeable badge | B | `merge_box::merge_diff` plus `Mergeability::of` | `portal/src/merge_box.rs:49,139` |
| Write / Preview | B | Server-side render through `portal/src/markdown.rs` (hypothesis) | |
| Reviewer chips + Add reviewer | C: lore | A readers list a reader may call (hypothesis) | |
| Label chips | A | Free-text labels, no catalog (hypothesis) | |
| Change summary, locked-file panel | B | Compare's diff and divergence reads; the locks helper | `portal/src/merge_box.rs:145` |

### Merge request

| Item | Bucket | What it takes | Evidence |
|---|---|---|---|
| "wants to merge N revisions", tab counts, Details Revisions/Binary | B | The revisions tab's walk and the files diff on this page | `portal/src/merge_request_revisions.rs` |
| Popover Cancel, lock holder names, pending reviewer chips, Locks sidebar, Id | A | Template over `merge.held`, `reviewers`, `head.number` (chips: hypothesis) | `portal/src/merge_box.rs:191,348-351` |
| Timeline rows | C: review | A timeline read (pushes, reviewer changes, verdict times) | `api/review/api/src/lib.rs` `MergeRequestView` |
| "Resolved by" | C: review | Store and return `resolved_by` | `modules/review/src/store.rs:330` |

### Merge request files

| Item | Bucket | What it takes | Evidence |
|---|---|---|---|
| Crumbs, Comment on file, Viewed state, asset size change, "N more files" | A | Template; sizes are in the context | `portal/src/templates/file-diff.html:50-51` |
| Revision count, tab counts | B | Revision walk | |
| Edit / Review buttons | B | Add `May` and its forms to `FilesPage` | `portal/src/merge_request_pages.rs:172` |
| Binary total, viewed count, filter box, folder tree, per-file viewed and lock icons | B | View-model work; locks via the locks helper (filter box: hypothesis) | `portal/src/merge_request_files.rs`; `portal/src/pages_history.rs:266` |
| Lock id in the lock banners | C: lore | Lock state is B; the id needs lore's stored hash | `api/lorehub/api/src/lib.rs:159-176` |
| Asset thumbnails, facts | D | No preview RPC | |

### Merge box states

| Item | Bucket | What it takes | Evidence |
|---|---|---|---|
| "No files locked by others", pending chips, push-a-fix foot, conflicts count | A | Strings and context already there | `portal/src/merge_box.rs:232,348,404-406` |
| Changes detail quoting the verdict comment | C: review | Return the verdict's comment on `Reviewer` | `modules/review/src/service.rs:702-718` |
| Kind per conflicting file | B | `node_type` of the halves; hunk counts need a 3-way read (hypothesis) | |
| "1 by others, 1 by you", stale badge | B | Keep own locks; add `stale` to `HeldRow` | `portal/src/merge_box.rs:153,191` |
| Protected target | D | No protection read-back (metadata decode workaround: hypothesis) | `G:/References/lore/lore-proto/proto/model.proto:162-168` |
| Closed "source branch still exists" | B | Expose `ends.source.is_some()` | `portal/src/merge_box.rs:356,382-386` |

### Repository locks

| Item | Bucket | What it takes | Evidence |
|---|---|---|---|
| Counts on All / Mine / Stale | C: lore | Counts on `lorehub.locks`; All alone is B via `ListedRepository.locks` | `portal/src/lore/mod.rs:136` |
| Holder and Path chips, path input | C: lore | Owner and path-prefix parameters on `lorehub.locks` | `modules/lorehub/src/locks.rs:72-75`; `modules/lorehub/src/admin_reads.rs:414` |
| Lock id | C: lore | Return the stored `hash` as the id; an "L-2290" number does not exist in Lore (D for that form) | `modules/lorehub/src/lib.rs:176-184` |
| "Showing 8 of 14", pager | B | Total from `ListedRepository.locks` (hypothesis); a cursor trail | `portal/src/locks_pages.rs:148-152` |
| Footer stale rule | B | The lock ops answer the rule: the portal sees only a `stale` bool, and a literal 14 d would copy `STALE_LOCK_DAYS` | `portal/src/gateway.rs:139-141`; `api/lorehub/api/src/lib.rs:53` |

### My locks

| Item | Bucket | What it takes | Evidence |
|---|---|---|---|
| Subtitle repository count + 14 d rule | B | Count readable repositories (hypothesis); the rule as on Repository locks | `portal/src/locks_pages.rs:287-335` |
| Stale banner names file and age | A | Rows carry `stale` and `since`; a lock on another page needs B | `portal/src/locks_pages.rs:64,333` |
| Lock id | C: lore | As Repository locks | |
| Workstation | D | Lore's `Lock` has no machine | `lock.proto:21-31` |
| Footer "Releasing a lock does not discard…" | B (owner, 2026-12-12) | Goes with release from the portal; see the decision below | |

### Notifications

| Item | Bucket | What it takes | Evidence |
|---|---|---|---|
| Subtitle "…and locks" | C: notifications | True once lock notifications exist | `modules/notifications/src/review.rs` |
| Subtitle "Kept for 90 d." | C: notifications | Retention is module env; a field on `Page` or an op (fixed text would drift from it) | `modules/notifications/src/projection.rs:93-115` |
| Repository and Reason chips | B | Pass `repository` and `kind` to `InboxFilter` | `api/notifications/api/src/lib.rs:117-132` |
| Day groups, icon per kind, Start review | B | Group by `created_at` (UTC); carry `kind` in `Row` | `portal/src/notifications_pages.rs:72-101,147` |
| Lock kind "asked you to release" | C | A new ask-to-release op (likely modules/lorehub) with a durable event, plus a notifications kind; Lore has no such RPC | `lock.proto:38-51` |
| Lock kind "released… You asked" | C: notifications | Subscribe to `lorehub.lock_changed` joined with the stored ask | `api/lorehub/events/src/lib.rs:85-92` |
| Lock meta `lock:L-2290` | D | Lore's `Lock` has no id; the stored hash is the C alternative | `lock.proto:21-31` |
| Merged row "into main", "as rev:…" | C: notifications (B workaround) | New `Notification` fields from `reviewevents::Merged`; `target_head` is not the merge revision | `modules/notifications/src/review.rs:254-263`; `api/review/events/src/lib.rs:159-179` |
| Bell popover | B | Raise the shell's inbox read to about 4 rows; toggle in `boot.js` (hypothesis) | `portal/src/browse_pages.rs:44-57` |

### Profile

| Item | Bucket | What it takes | Evidence |
|---|---|---|---|
| Route, crumbs, heading, "Open Swarog account", display name, identity | done (accounts-schema-wave steps 2–3, 8) | `/profile` + `accounts.me` + `accounts.updateProfile` + `config.issuer` | `portal/src/profile_pages.rs`, `portal/src/templates/profile.html` |
| Avatar, handle, theme switch | done (accounts-schema-wave step 8) | Rendered in `profile.html` (`boot.js` theme `.seg`) | `portal/src/templates/profile.html` |
| Groups row | C: authz (future) | Studio teams as authz principals (decision 4) | `UILayout/portal/profile.html:111` |
| Devices list, Revoke, Kind, Last used, revoke confirm | done (accounts-schema-wave steps 4, 8) | `accounts.listSessions` / `accounts.revokeSession` + `#revoke-session-*` | `modules/accounts/src/store/sessions.rs`, `portal/src/profile_pages.rs` |
| Device name, version, IP | done (accounts-schema-wave step 4) | Copies `User-Agent` and `requested_ip` from `oidc_codes`/`device_codes` onto `token_families` | `modules/accounts/src/codes.rs`, `modules/accounts/src/device_codes.rs` |
| Device hostname, OS | D | Lore's CLI sends neither | `G:/References/lore/lore-transport/src/lib.rs:88-93` |
| "this browser" | done (accounts-schema-wave steps 3, 7–8) | `IdClaims.sid` stored on `Session` and matched to `SessionSummary.id` | `modules/accounts/src/jwt.rs`, `portal/src/session.rs` |
| PAT panel and dialogs | done (accounts-schema-wave steps 5, 8) | `accounts.personal_access_tokens`, `createPat`/`listPats`/`revokePat`, OIDC PAT exchange | `modules/accounts/src/service_pats.rs`, `portal/src/templates/profile.html` |

### Sign-in

| Item | Bucket | What it takes | Evidence |
|---|---|---|---|
| h1 names the deployment; intro copy | A | `deployment` is in the template | `portal/src/templates/sign-in.html:22,25-26` |
| "Finishing sign-in" screen | B | An interim page before the 303 | `portal/src/auth/routes.rs:137-169` |

### Device approval

The templates are in `modules/accounts/src/web/templates/`, so even A here changes modules/accounts.

| Item | Bucket | What it takes | Evidence |
|---|---|---|---|
| Subtitle "after `lore login`", approved copy | A (accounts) | Copy; the enter view knows no client, so "lore login" is an owner choice | `modules/accounts/src/web/device.rs:124-127` |
| Expiry countdown, scope text, Lore version | C: accounts | View fields: age and TTL, per-client wording, `lore/{version}` parsed from the User-Agent (countdown place: hypothesis) | `modules/accounts/src/web/device.rs:105,129-139` |
| Device OS | D | Lore sends no OS | `G:/References/lore/lore-transport/src/auth/oidc/device.rs:68-70` |
| "revoke in Profile", View devices | C: accounts | Own-sessions ops and `/profile` landed (`accounts-schema-wave`); `device_result.html.tmpl` polish remains in non-schema wave | `device_result.html.tmpl:8` |

### States

| Item | Bucket | What it takes | Evidence |
|---|---|---|---|
| Repository name in the signed-out head | owner decision (recorded) | Left out: it reveals the repository exists | `portal/src/templates/state.html:4-6` |
| Error status code; request id | done (lore-portal-portal-only step 10b) | The portal mints its own id per request; Unavailable and Failed pages name code and id | `portal/src/request_id.rs` |
| Denied with Maintainers list | C: lore, review | A signed-in caller without read gets a denied answer; a public read of the maintainers (decision 2) | `.claude/rules/domain-modules.md` (lore, review) |
| Loading | A, or drop | Server-rendered pages show no skeleton | |
| Stale banner + Retry | done (lore-portal-portal-only steps 10c, 10d) | Every read fallback marks through `read_budget`; no "N min ago" (no portal cache or as-of time) | `portal/src/request_id.rs` |
| Read-only chip | B | `Repository.actions` without `write` | `portal/src/lore/mod.rs:126-152` |
| New merge request disabled | C: review | `review.create` requires `write`; the portal disables the button with "Needs write access" (decision 3) | `portal/src/templates/repo.html:29-31` |

### Cross-cutting prerequisites

- **`RepoView` actions and locks (B):** copying `ListedRepository.actions` and `.locks` gives the access badge, Your
  access, the read-only chip and the Locks tab count.
- **The merge box locks helper (B):** `gateway.locks(branch)` filtered to changed paths (`portal/src/merge_box.rs:145-181`),
  own locks kept, `stale` carried; serves Compare, New merge request, the MR sidebar, MR files and the merge box.
- **Revision walk and divergence on more pages (B):** `merge_request_revisions.rs` and `Repo::divergence` give the
  revision counts and Compare's ahead/behind.
- **One revision-aware file route (B):** Browse files on History and Revision, Raw, Download, the changed-line highlight.
- **Existing `review.list` filters (B):** shell counts, both Home panels, the files-page panel, the Branches MR column.
- **Accounts own-sessions ops (done, accounts-schema-wave steps 4, 8):** list and revoke own refresh families (`accounts.listSessions`, `accounts.revokeSession`), with client, `grant_kind`, `user_agent`, `ip`, and `last_used_at` on `accounts.token_families`; serves Profile devices (device-approval template polish remains in the non-schema wave).
- **Lock id from the stored hash (C: lore):** one additive `lorehubapi::Lock` field for every lock id on the pages.
- **`lorehub.locks` parameters (C: lore):** path prefix, owner and per-filter counts.
- **Review read-model additions (C: review):** `resolved_by`, the verdict comment on `Reviewer`, reviewers on list
  items, label/target/text filters, a timeline read.
- **Merge revision recording (C: review):** the MR id on History rows and "merge of !N" on Revision.
- **Pins storage (C):** the shell sub-items and Home pinned repositories.
- **Lock notifications (C: lore, notifications):** an ask-to-release op and a `lorehub.lock_changed` subscription.
- **Lore has no API (D):** per-path history and counts, search, blame, protection read-back, lock id and machine,
  lockable, previews and metadata, client OS and hostname.

### Owner decisions (2026-12-12)

1. Revision comments (line and file comments on a revision outside a merge request): do it. Bucket C. Which
   module stores them is decided in the plan.
2. Denied state with a Maintainers list: do it. This changes the rule that lore and review answer NotFound to a
   caller without read: a signed-in caller without read gets a denied answer, and readers need a public read of
   the maintainers. Bucket C (lore, review).
3. New merge request needs write: do it. `review.create` must require write (review policy change, bucket C),
   and the portal disables the button with "Needs write access".
4. Profile "Groups" row: keep it in the mockup. It means studio teams that grant repository access. Today
   `modules/groups` is game-side social groups (guilds, chat; `api/groups/api/src/lib.rs:136,144`) and authz has
   no group principal: access is granted per user. Future feature: "Teams for repository access"
   (`docs/todo/authz.md`).

Decided (owner, 2026-12-12, after this classification): the portal locks and releases through Lore's LockService
(Lock/Unlock) with the user's exchanged token, replacing the 2026-12-10 read-only ruling. This covers the asset
page's Lock button and the My locks footer "Releasing a lock does not discard your local changes". It goes in
`docs/todo/lorehub.md` "Lock and release from the portal".

## Corrections

Rows of the 2026-12-11 passes changed on 2026-12-12 after checking both anchors:

- Notifications "Two-column layout (list plus side stack)": dropped. The mockup's side column
  (`notifications.html:127-140`) holds only the bell-menu demo; the "Notify me about" panel that shared it is
  removed by the README. The gap is the bell popover row.
- Shell "Bell with pip": three passes called it ok, one differs. It differs: the mockup's bell is a button that
  opens the bell menu, the portal's a link (`shell.html:56`).
- Revision "Selected / linked file row": the mockup's Changed files rows are not links either
  (`revision.html:93`); only the selected-row marker is missing.
- File text "Footer 'Lines 30 to 142 are below…'": dropped as a gap of its own. The mockup elides the file body
  for length; its second sentence, the legend for the changed-line highlight, is part of that row.
- Merge request "Lock row … a count plus a list": the portal's list carries path, holder and age
  (`merge-request.html:151`); only the layout differs, so it is not a gap.
- File asset "Stale badge": the anchor is the lock-state gallery (`file-asset.html:147-149`), not a page panel;
  the row stays as the stale lockbox state.
- References to TODO line numbers are replaced by "(recorded)"; the items are found by title in the topic files.

Classification rows changed by `docs/plans/2026-12-12-0945-lore-portal-visual-fidelity-plan.md`:

- Repository locks "Footer stale rule" and My locks "Subtitle … 14 d rule": A to B. The portal sees only a
  `stale` bool (`portal/src/gateway.rs:139-141`); a literal 14 d would be a second copy of `STALE_LOCK_DAYS`.
- Branches "protected sentence": dropped. Protection cannot be read back and review does not enforce it.
- Notifications "Kept for 90 d.": no A for fixed text; it would drift from the retention setting.
