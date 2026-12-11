# Lore portal: mockup fidelity inventory

Date: 2026-12-12

## Method

Four read-only passes (2026-12-11) compared each mockup in `UILayout/portal/*.html` with the page the portal
crate draws (`portal/src/templates/*.html` and the Rust that fills them). Each row names the mockup line and
the portal line; "none" means the portal draws nothing for it. Lines are in the page's mockup file and in the
page's template unless a row names another file. On 2026-12-12 every missing or differing row that was not yet
in `docs/todo/` was spot-checked at both anchors; rows found false were dropped or corrected (see
[Corrections](#corrections)). The open work is in `docs/todo/lore.md`, `docs/todo/review.md`,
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
| Home nav item | 30 | none (the first item is Repositories, 29) | missing |
| Repositories nav item | 31 | 29 (always marked active) | ok |
| Repository sub-items under Repositories | 32-34 | none | missing |
| Merge requests section, Review requested / Mine | 36-39 | 33-37 | ok |
| Counts on Review requested / Mine | 38-39 | none | missing (recorded) |
| My locks count (warn) | 42 | 39, no count | missing |
| Notifications unread count | 43 | 40 | ok |
| Sidebar foot: display name + login | 47-50 | 46-49, handle only | differs |
| Breadcrumbs | 55 | 54 | ok |
| Search trigger "Search repositories, files, merge requests, people", Ctrl K | 56 | none | missing |
| Bell with pip | 57, a button that opens the bell menu (`notifications.html:128-140`) | 56, a link to `/notifications` | differs |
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
| Caller's access badge in the h1 ("write"; "admin" at `repo-settings.html:78`) | 78 | none | missing |
| N branches button, New merge request button | 81-82 | `repo.html:28-31` (New merge request for any signed-in user) | ok |
| Tabs Files, History, Branches (count), Merge requests (count) | 84-88 | `repo.html:33-37` | ok |
| Locks tab count | 89 | `repo.html:38`, no count | missing |
| Settings tab by level | none | `repo.html:39-41` | extra (allowed by the README) |

## Home

`UILayout/portal/index.html`. No route: `/` is the Repositories list (`portal/src/browse_pages.rs:36`).

| Element | Mockup | Portal | Status |
|---|---|---|---|
| `/` opens Home | 30, 55 | `/` opens Repositories | differs |
| Crumb "Home", h1, "Reviews, merge requests and locks across your N repositories" | 55, 71-76 | none | missing |
| Review requested from you panel (Merge request, Branches, Author, Other reviewers, Updated; View all) | 80-103 | none | missing |
| Your open merge requests panel (Repository, Reviewers, Merge) | 105-128 | none | missing |
| Recent activity in your repositories timeline | 130-145 | none | missing |
| Your locks panel (Manage, stale badge) | 149-160 | none | missing |
| Pinned repositories panel | 162-173 | none | missing |

Pieces exist elsewhere (`/merge-requests`, `/locks`); no page puts them together.

## Repositories

`UILayout/portal/repositories.html`, `repositories-anon.html`. Route `/` (`portal/src/browse_pages.rs:36`),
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
| Copy button on the clone command | 144 | none | missing |
| "Connect a device" link | 145 | 57, the text without the link | missing |
| About: Default branch | 152 | 64 | ok |
| About: Size on main, Revisions, Lead, Protected branches | 153-154, 156-157 | none | missing |
| About: Your access (signed in) | 155 | only signed out, 65-67 | missing |
| Open merge requests side panel | 161-173 | none | missing |
| Anon: "Your access: none — sign in" | anon 129 | 66 | ok |
| Anon: author names | anon 85-91 | id prefixes | differs (recorded) |
| Cut banner, link rows, empty-repo Quick start (`repo-empty.html`) | none | various | extra |

## Repository folder

`UILayout/portal/repo-folder.html`. Route `/r/{id}/tree/{*path}`, template `portal/src/templates/repo-folder.html`
(extends `repo-files.html`, so the files page's sidebar gaps apply too).

| Element | Mockup | Portal | Status |
|---|---|---|---|
| Top crumbs with each folder segment | 61 | `repo.html:21` ends at the branch (`repo-folder.html` does not override `crumb_tail`) | differs |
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
| Language label ("C++") | 94 | none | missing |
| Show attribution toggle + attribution column | 96, 104-131 | none | missing (recorded) |
| Code/Raw switch | 97 | none | missing |
| Copy path, Download | 98-99 | none | missing |
| Syntax colours (`tk-*` spans) | 104-132 | plain text, 31 | missing |
| Lines changed in the latest revision highlighted, with the footer legend | 122-124, 135 | none | missing |
| "No revision is recorded for this file." | none | 19 | extra |

## File asset

`UILayout/portal/file-asset.html`. Route `/r/{id}/blob/{*path}`, template `portal/src/templates/file-asset.html`.
The "Lock states of this card" panel (131-159) is a gallery of lockbox states, not a panel of the page.

| Element | Mockup | Portal | Status |
|---|---|---|---|
| Two-column grid with a right sidebar | 85, 130 | one column, 10 | differs |
| Copy path, Download | 81-82 | none (a History button instead, 8) | missing; History is extra |
| Thumbnail | 89-92 | "No preview", 13-16 | differs (recorded) |
| Type line ("Unreal level · binary, not diffable as text") | 96 | `reason`, 20 | differs |
| Size, Content hash, Last revision | 99-101 | 23-27 | ok |
| Lockable, Revisions ("27 revisions · 2.3 GB stored") | 102-103 | none | missing |
| Lockbox "Locked by you" | 105-108 | 34 | ok |
| Lock id, machine and branch in the lockbox | 107 | only "Since", 34 | missing |
| Stale lockbox state (badge and the 14 d limit text) | 147-149 (gallery) | none | missing |
| Lock button, read-only text | 138, 155 (gallery) | none | missing (recorded) |
| History of this file panel (Size, Change columns, Show N older) | 113-127 | none | missing |
| Referenced in panel | 161-167 | none | missing |
| "Lock state unavailable" | none | 31-32 | extra |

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
| MR id (!37) on merge rows | 92, 95 | only "· merge" (25) | missing |
| "N files changed · +MB / −MB" meta | 91-100 | none | missing |
| Copy (revision id) button per row | 91 | none | missing |
| Browse files button per row | 91 | none | missing |
| Foot "Showing 8 of 18 422 revisions" | 103 | "Showing N revisions; older revisions follow", no total (32) | differs |
| Pager Newer / Older | 103 | 32; Newer links the newest page, not the previous one | differs |
| Path banner, "Times are UTC", "No revisions." row | none | 12, 18, 28 | extra |

## Revision

`UILayout/portal/revision.html`. Route `GET /r/{id}/rev/{signature}` (`portal/src/history_pages.rs`), template
`portal/src/templates/revision.html` (with `file-row.html`, `file-diff.html`).

| Element | Mockup | Portal | Status |
|---|---|---|---|
| Crumbs ... / History / rev:id | 55 | 9 | ok (the lost branch is recorded) |
| rev id line, h1 headline, author | 72-74 | 13-15 | ok |
| "committed yesterday at 16:04" | 74 | "committed <ago> · <date time UTC>" (15) | differs |
| "merge of !38 into main" | 75 | only "merge" (15) | differs |
| "Browse files at this revision" button | 77 | none | missing |
| "Copy id" button | 78 | none | missing |
| Body paragraph | 82 | 21 | ok |
| Parents with branch names "(main)" | 84 | 24, no branch names | differs |
| Changes: files · ±MB · ±lines | 85 | 25: files and lines, no binary MB (link count is extra) | differs |
| "Contained in main · not in release/0.9" | 86 | none | missing |
| Changed files panel head + count, file rows | 92-93 | 39, `file-row.html:2` | ok |
| Selected-file marker (`fl-row on`) in Changed files | 93 | rows have no selected state | missing |
| "35 more files" note | 94 | all files listed, with cut/undiffed banners | ok |
| Text diff table | 97-117 | `file-diff.html:29-44` | ok |
| Line comment threads on the revision page | 105, 114 | none | missing |
| Asset Before/After size + hash | 118 | `file-diff.html:49-52` | ok |
| Asset thumbnails + engine metadata | 118 | none | missing (recorded) |
| Size delta in the asset file head (+4.1 MB) | 118 | none | missing |
| File comment thread | 119 | none | missing |
| Cut/late/undiffed banners, "L" link rows, first-revision text | none | 25, 29-36, 43 | extra |

## Branches

`UILayout/portal/branches.html`. Route `GET /r/{id}/branches` (`portal/src/history_pages.rs`), template
`portal/src/templates/branches.html`. Header: [Repository header](#repository-header).

| Element | Mockup | Portal | Status |
|---|---|---|---|
| "Filter branches" input | 87 | none | missing |
| Segments All / Mine / Active / Stale / Protected with counts | 88 | none | missing |
| "Behind / ahead of main" caption | 90 | 28 (adds ", since fork") | ok (recorded) |
| Branch name + default badge | 94 | 35 | ok |
| "protected" badge | 94 | none | missing (recorded: protection cannot be read back) |
| Head rev + message, Pushed by, Updated, behind · ahead bars | 94 | 37-43 | ok |
| "Merge request" column (!42 + open/draft badge) | 93-94 | folded into the row button (44) | differs (recorded) |
| Row action "Open" / "New merge request" | 94 | "Compare" + MR button (44) | differs (recorded) |
| Foot "Showing 7 of 23 branches. Protected branches accept changes only through a merge request." | 96 | "Showing N branches." | differs |
| Pager Previous / Next | 96 | none (full list up to a cap) | missing |
| Cut/detail/late banners, Compare button, "No branches." row | none | 16-24, 44, 47 | extra |

## Compare

`UILayout/portal/compare.html`. Route `GET /r/{id}/compare` (`portal/src/compare_pages.rs`), template
`portal/src/templates/compare.html` (with `mergeability.html`, `file-row.html`, `file-diff.html`,
`revision-row.html`).

| Element | Mockup | Portal | Status |
|---|---|---|---|
| Crumbs Repositories / repo / Compare | 58 | 18, no "Repositories" root | differs |
| h1 "Compare changes" + subtitle | 75-76 | "Compare <head> into <base>", no subtitle (22) | differs |
| Base / Head refpickers in a compare bar | 81-83 | none; a "Pick a branch" list panel for the head only (36-47) | missing (recorded) |
| Swap (ghost, in the bar) | 84 | page-head button (25) | differs |
| "Can merge without conflicts" badge | 86 | a merge-box check "No conflicts with main" (`mergeability.html`) | differs |
| "1 file locked by diego.r" badge | 87 | none | missing |
| Create merge request (in the bar) | 88 | page-head button (28) | differs |
| Summary strip (ahead, behind, files, binary ±, lines, contributors) | 90-98 | none (files and lines in the Changed files head, 70; revision count, 89) | missing |
| "This branch already has an open merge request !42" banner | 100 | none | missing |
| Revisions as a table (Revision, Message, Author, Files, When) above the diffs | 101-103 | a `rev-row` list below the diffs, no Files column (88-95) | differs |
| "Show all 18" foot | 104 | none | missing |
| Text diff, asset Before/After size + hash | 106-115 | `file-diff.html` | ok |
| Asset thumbnails + lightmap metadata | 115 | none | missing (recorded) |
| "7 more files. Show all files" | 116 | max-diffs banner (66) | ok |
| Changed files sidebar, branch picker panel, missing/failed/same banners, fork-unknown banner, conflict file list | none | 33-77; `mergeability.html` | extra |

## Merge request lists

`UILayout/portal/merge-requests.html` and `repo-merge-requests.html`. Routes `GET /merge-requests` and
`GET /r/{id}/merge-requests` (`portal/src/review_pages.rs`), templates `merge-requests.html`,
`repo-merge-requests.html` (extends `repo.html`; header: [Repository header](#repository-header)) and
`merge-request-lists.html` ("lists" below). Mockup lines are from `merge-requests.html` unless marked "repo".

| Element | Mockup | Portal | Status |
|---|---|---|---|
| Heading and "Across the N repositories…" line | 98-102 | `merge-requests.html:19-23` | ok |
| New merge request button on the cross-repository list | 103 | none | missing |
| Tabs Open / Merged / Closed with counts | 106-110; repo 122-126 | lists 2-6 | ok (a Drafts tab is extra) |
| Review requested / Mine / All open with counts | 112 | lists 9 | ok |
| Filter chips (Repository, Author, Reviewer, Label, Target branch) and the title / !id box | 113-119; repo 128-133 | none | missing (recorded) |
| Merge request column: title, labels, draft, !id and branches | 123-128 | lists 18 (the repository name before !id is extra) | ok |
| Reviewers column | 123; repo 137 | none | missing (recorded) |
| Author, Comments, Updated columns | 123 | lists 15 | ok |
| Footer "Showing 4 of 6 open in ashfall-game. The other 2 are in …" | 132 | lists 26, no per-repository breakdown | differs |
| Repo footer "4 open in ashfall-game." | repo 146 | "Showing 4 of 4 open in …" (lists 26) | differs |
| Pager Previous / Next | 132; repo 146 | lists 26, labelled Newer / Older | differs |
| Empty state "No open merge requests" | none | lists 23 | extra |
| Recently merged panel (Merged by, Source revision, Merged) | 135-146 | lists 28-46 | ok |

## New merge request

`UILayout/portal/new-merge-request.html`. Route `GET/POST /r/{id}/mr/new` (`portal/src/merge_request_new.rs`),
template `portal/src/templates/merge-request-new.html`.

| Element | Mockup | Portal | Status |
|---|---|---|---|
| Breadcrumbs "Merge requests / New" | 83 | 2, "repo / Merge requests / New" | differs |
| Heading "New merge request" | 100 | 6 | ok |
| Line "Into ashfall-game" | 101 | none | missing |
| Into / From branch pickers | 105-107 | 14-18, free-text inputs with a datalist, order reversed | differs (recorded) |
| Badge "Can merge without conflicts" | 108 | none | missing |
| "Open full compare" link | 110 | none | missing |
| Two-column layout, form with field labels | 112-117 | 12, one stacked form, placeholders only | differs (partly recorded) |
| Write / Preview switch and markdown preview | 120-130 | 20, plain textarea | missing |
| Description help text | 131 | none | missing |
| Reviewer chips and "Add reviewer" | 133-138 | 22, comma-separated handles | differs |
| Label chips and "Add label" | 139-140 | 21, comma-separated text | differs |
| Draft toggle and its help text | 141-142 | 23, a checkbox, no help | differs |
| Cancel button | 144 | none | missing |
| Create merge request button | 145 | 24 | ok |
| Change summary panel (ahead/behind, files, lines, binary, file list) | 151-167 | none | missing |
| "1 file is locked by someone else" panel | 168-171 | none | missing |
| Refusal / already-open banner with link | none | 9-11 | extra |

## Merge request

`UILayout/portal/merge-request.html` (Conversation). Route `GET /r/{id}/mr/{mr}` and its POST endpoints
(`portal/src/merge_request_pages.rs`), templates `merge-request.html`, `merge-request-tabs.html`; merge box from
`portal/src/merge_box.rs` (its states: [Merge box states](#merge-box-states)).

| Element | Mockup | Portal | Status |
|---|---|---|---|
| Breadcrumbs, title and !id | 86, 104 | 30, 34 | ok |
| State badge, author, "opened 2 d ago" | 106-108 | 36-38 | ok |
| "wants to merge **18 revisions** from X into Y" | 107 | 37, no revision count | differs |
| Edit button and popover | 111 | 44-57 | ok |
| Review button and popover (summary, Approve / Request changes, Submit) | 112-125 | 58-73 | ok |
| Cancel in the review popover | 124 | none | missing |
| Mark ready button | none | 41-43 | extra |
| Conversation tab count | 114 | `merge-request-tabs.html:1` | ok |
| Files changed (9) and Revisions (18) tab counts | 114 | `merge-request-tabs.html:1`, no counts | missing |
| Description comment | 130-136 | 82-85 | ok |
| Timeline rows (review requests, pushes, approved) | 138-141 | none | missing (recorded) |
| Resolved thread header "Resolved by jonas.l · file" | 140 | 91, no "by" | differs |
| Thread header with file and line, reply box and Resolve thread | 140-143 | 93-102 | ok |
| First / later comments paging | none | 86-88, 106-108 | extra |
| Comment box, "Markdown supported", Close, Comment | 144-149 | 109-117 | ok |
| Merge box title and icon | 150 | 118-137 | ok |
| Locked detail names the holder ("diego.r holds a lock… Ask them to release it") | 150 | 133, "Others hold locks on <source>…", no names | differs |
| Checks: no conflicts, "1 approval", no changes requested | 150 | 139-146 | ok |
| Pending reviewer chips in the approvals row | 150 | 141, approved reviewers only | missing |
| Lock row "Frostreach_P.umap locked by diego.r · 6 h" | 150 | 147-152, a count check plus a list with path, holder and age | ok (layout differs) |
| Lore client commands | 150-153 | 155-158 | ok |
| Sidebar: Reviewers with Edit, rows, "1 approval"; Labels | 156-161 | 170-176 | ok |
| Sidebar: "Locks in this merge request" | 162-165 | none | missing |
| Details: Id `mr:42` | 168 | 179, shows `!42` | differs |
| Details: Revisions and Binary rows | 169-170 | none | missing |
| Details: Participants | 171 | 180 | ok |
| Error banners | none | 77-79 | extra |

## Merge request files

`UILayout/portal/merge-request-files.html`. Route `GET /r/{id}/mr/{mr}/files`, plus `/files/comment` and
`/files/viewed` (`portal/src/merge_request_files.rs`), templates `merge-request-files.html`, `file-diff.html`,
`file-row.html`.

| Element | Mockup | Portal | Status |
|---|---|---|---|
| Breadcrumbs ending "!42" | 83 | 34, adds a "Files changed" crumb | differs |
| Title, badge, author, opened | 100-104 | 38-42 | ok |
| "18 revisions" in the header | 103 | none | missing |
| Edit and Review buttons in the header | 107-108 | none | missing |
| Files changed / Revisions tab counts | 110 | none | missing |
| Summary "9 files · +27 −6 lines · binary +212 MB −4.7 MB" | 112 | 82, in the list's head, no binary total | differs |
| "3 of 9 viewed" | 114 | none | missing |
| Review button in the summary row | 115 | none | missing |
| "Filter changed files" box | 119 | none | missing |
| File tree grouped by folder, selected row marked | 120-135 | 80-89, a flat list of full paths | differs |
| Viewed check and lock icon per file in the list | 124-130 | `file-row.html:2`, ± instead | missing |
| File header: status, path, ± | 138 | `file-diff.html:4` | ok |
| "Comment on file" button | 138 | `file-diff.html:5`, a plain link | differs |
| Mark viewed button (POST) | 138, 149 | `file-diff.html:6-9` | ok |
| Viewed state: a "Viewed" button with a check | 148 | `file-diff.html:7`, a badge plus "Unmark viewed" | differs |
| "Changed since viewed" badge | none | `file-diff.html:8` | extra |
| Line diff table, hunks, inline thread | 138-147 | `file-diff.html:29-44` | ok |
| Size change in the asset file head ("93.3 MB → 96.4 MB", "new · 184.2 MB") | 148-150 | none | missing |
| Asset before/after thumbnails, asset facts, new-file strip | 148, 150 | `file-diff.html:49-53`, size and content hash | missing (recorded) |
| Binary note "Locked by you, lock:L-2290" | 148 | `file-diff.html:53`, no lock info | missing |
| File banner "Locked by diego.r · lock:L-2291 · 6 h. Ask before merging." | 149 | none | missing |
| "5 more files below…" | 151 | 59-63, a banner about the first N diffs | differs |
| Fork-unknown, cut, late, viewed and more-comments banners; threads-elsewhere panel; outdated / whole-file / unplaced sections | none | 50-79, `file-diff.html:12-23` | extra |

## Merge box states

`UILayout/portal/merge-box-states.html` is a reference sheet with no route. Its states are drawn in
`portal/src/templates/merge-request.html:118-167` (lines below), chosen in `portal/src/merge_box.rs`.

| Element | Mockup | Portal | Status |
|---|---|---|---|
| Ready: title, checks, commands | 105-108 | 135 | ok |
| "No files locked by others" | 105 | "No changed files locked by others" (`merge_box.rs`) | differs (wording) |
| Changes requested: title, no commands | 108 | 128-129 | ok |
| Changes detail quoting the reviewer's comment | 108 | 129, names only | differs |
| Pending reviewer chips in the approvals row | 108 | none | missing |
| Foot "Push a fix and ask jonas.l to review again." | 108 | none | missing |
| Conflicts: title, file list, commands | 108-112 | 126-127, `mergeability.html` | ok |
| Conflicts detail "2 files changed on both sides" | 108 | 127, no count | differs |
| Kind per conflicting file ("text · 2 hunks", "binary · both sides changed") | 108 | paths only | missing |
| Locked: title, list of holders with age | 112 | 132-133, 151 | ok |
| Check "1 file locked by others, 1 by you" and your own locks in the list | 112 | others only | missing |
| Stale badge | 112 | none | missing (recorded) |
| "You cannot push to main" (protected target) state | 115 | none | missing |
| Merged: title, detail | 115 | 120-121 | ok |
| Merged foot "View merge revision" | 115 | 165, "View merged revision", links the source head | ok (the README renamed it) |
| Closed: title, Reopen | 115 | 122-123, 159-163 | ok |
| Closed detail "The source branch … still exists." | 115 | none | missing |
| Draft and Mergeability unknown states, locks-unreadable check, linked-content conflicts | none | 124-125, 130-131 | extra |

## Repository locks

`UILayout/portal/repo-locks.html`. Route `GET /r/{id}/locks` (`portal/src/locks_pages.rs`), template
`portal/src/templates/repo-locks.html`. Header: [Repository header](#repository-header).

| Element | Mockup | Portal | Status |
|---|---|---|---|
| Crumbs Repositories / name / Locks | 62 | `repo.html:21`, 11 | ok |
| All / Mine / Stale only buttons | 95, with counts (14 / 2 / 3) | 15, no counts; Mine and Stale filter only the page already read | differs |
| Holder and Path filter chips | 96-97 | none | missing |
| Path filter input | 99 | none | missing |
| Columns File / Held by / Branch / Since, stale row and badge, holder cell | 103-112 | 22-25 | ok |
| Lock id under the path | 105-112 | none | missing |
| Footer "Showing 8 of 14 locks" | 116 | 37, "Showing N locks", no total | differs |
| Footer "A lock is stale after 14 d. Only a lead can force-unlock it in Swarog Admin." | 116 | none | missing |
| Pager Previous / Next | 116 | 37, First / Next | differs |
| "Locks unknown", filter-empty and "No locks" states | none | 19, 30, 32, 34 | extra |

## My locks

`UILayout/portal/my-locks.html`. Route `GET /locks` (`portal/src/locks_pages.rs`), template
`portal/src/templates/my-locks.html`.

| Element | Mockup | Portal | Status |
|---|---|---|---|
| Crumbs, heading, Browse files button | 79, 96, 99 | shell, 16, 19 | ok |
| Subtitle "across the 6 repositories you can read. A lock older than 14 d is stale." | 97 | 17, no repository count, no 14 d rule | differs |
| Stale banner names the file and its age (16 d) | 101 | 22, only "N of your locks are stale" | differs |
| Tab "Held by me" with count | 104 | 26 (no count when paged) | ok |
| Columns File / Branch / Merge request / Locked, stale tint, repository under the path | 108-112 | 33-36 | ok |
| Lock id under the path (`lock:L-2252`) | 110-112 | none | missing |
| Workstation in the Locked cell ("· WS-AIKO-01") | 110-112 | relative time only | missing |
| Footer "3 locks." | 116 | 44 | ok |
| Footer "Releasing a lock does not discard your local changes." | 116 | none | missing (not classified: it may have gone with the removed Release control) |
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
| Repository and Reason filter chips | 108-109 | none | missing |
| "Newest first" note | 111 | 51 | ok |
| Day groups Today / Yesterday | 114, 119 | none | missing |
| Unread dot, actor, verb, `!N` and title link, quoted body, meta, per-row Mark as read | 115-122 | 57 | ok |
| Icon per kind (lock, branch, @, comment, merge, check) | 115-122 | 57 always draws a bell; only the colour tone varies | differs |
| Lock notification kinds ("asked you to release", "released the lock") | 115, 121 | none | missing (recorded) |
| "Start review" primary button | 116 | none | missing |
| Merged row: "into main" and "as rev:9b31e07" | 120 | the verb "merged" only | missing |
| Footer "4 unread", "Show older" | 124 | 63 | ok |
| Bell menu popover (rows, Mark all, See all), opened from the topbar bell | 127-140 (the side column holds only this demo) | none; the bell is a link (`shell.html:56`) | missing |
| Refusal banner, "Inbox could not be read", empty states, "Newest" pager button | none | 42-44, 54, 60, 63 | extra |

## Profile

`UILayout/portal/profile.html`. No route and no template: nothing in `portal/src` handles profile, devices or
tokens. Roadmap Step 12c (`docs/plans/2026-11-24-0004-lore-integration-roadmap-plan.md`) plans this page.

| Element | Mockup | Portal | Status |
|---|---|---|---|
| Crumbs "Profile and devices", heading and subtitle, "Open Swarog account" button | 79, 96-99 | none | missing |
| Identity card: avatar, name, handle | 103-108 | none | missing |
| Properties Identity (Swarog OIDC, user id), Groups, Theme switch | 110-112 | none | missing |
| Devices and CLI sessions panel (Device, Kind, Last used), Revoke per session (disabled for this browser), panel foot | 119-132 | none | missing |
| Personal access tokens panel (Name, Scope, Expires, Last used, Revoke), Create token | 135-146 | none | missing |
| Create token dialog (name, repositories, read/write, expiry) | 150-162 | none | missing |
| "Token created" dialog (shown once, Copy) and "Revoke session" confirm | 164-178 | none | missing |

## Sign-in

`UILayout/portal/sign-in.html`. Route `/login` (`portal/src/auth/routes.rs`), template `portal/src/templates/sign-in.html`.

| Element | Mockup | Portal | Status |
|---|---|---|---|
| Brand + deployment | 24-27 | 20-23 | ok |
| h1 names the deployment ("Sign in to Emberline") | 29 | 25, "Sign in to Lore" | differs |
| Intro text names reviews and locks | 30 | 26, browsing only | differs |
| Continue with Swarog, issuer note, error banner + Try again | 32-33, 58 | 28-35 | ok |
| "Finishing sign-in" screen after the redirect | 38-55 | none | missing |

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
| Error with status code and request id | 105 | "Lore is not answering" / "Could not load this page" + Retry | differs |
| Denied ("You have no access to this repository", Maintainers list) | 105 | the generic not-found state | differs |
| Loading | 105 | none (server-rendered pages) | missing |
| Stale banner + Retry on a panel | 105 | none | missing |
| Read-only chip, disabled action with its reason | 105 | none (New merge request shows for any signed-in user, `repo.html:29-31`) | missing |
| "Folder too large to search"; "Branch not found" + Open default branch; repo-empty Quick start | none | `pages.rs` | extra |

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
