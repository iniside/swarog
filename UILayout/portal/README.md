# LoreHub mockups

Static mockups of LoreHub, the studio web app for Lore repositories and code
review. It is a sibling of Swarog Admin: the same design system and dense
layout, signed in through Swarog, with no tenant switcher. The portal shows
read-only facts about locks; operator actions such as force-unlock stay in
Swarog Admin.

Brief: `docs/design/2026-11-23-2205-lore-portal-mockup-brief-summary.md`.

## Serve

```
python -m http.server 8765 --directory UILayout
```

Open `http://localhost:8765/portal/`. The pages link
`../design-system/tokens.css` and `../design-system/components/bundle.css`, so
serve `UILayout/`, not this folder. Change the design system, not copies here.

## Theme

`?theme=light` or `?theme=dark` forces the theme. Otherwise the topbar button
switches it and the choice is saved; the first visit follows the OS setting.

## Screens

| Screen | File |
| --- | --- |
| Sign in with Swarog | `sign-in.html` |
| Device approval for the desktop client | `device-approval.html` |
| Home: review requested (Other reviewers column), your open merge requests (Reviewers and Merge columns), your locks, Recent activity in your repositories (last 30 pushes, branches and merge request events merged by time, grouped under `day_label` headings such as "Today · 17 Dec 2026"; an agent row shows its handle, an `agent` badge and "of" its owner's handle, other people's agents included; a deleted or unlabelled actor is "unknown user"; an All / Agents / People control where Agents and People leave out unknown rows and say so in the foot), Pinned repositories (an Unpin form per row; with no pins the panel is "Recently pushed"). The page ends with the panel states: filtered, partial (one source failed), empty, empty under a filter, unknown (a failed read shows that panel's own state and never fails the page), the Recently pushed fallback and its empty state. Revision sizes are not shown (no event carries one). Spec for plan 2026-12-17-0955 home-activity-and-pins steps 6 and 7 | `index.html` |
| Repositories (the `ashfall-trailers` row is Public with no grant, Access "—"; its files page shows "Your access: none (public)") | `repositories.html` |
| Repository files (root, with the root README). The repository head carries a Pin / Unpin form beside "N branches" (drawn as Unpin: `ashfall-game` is pinned on Home); the signed-out `repo-files-anon.html` has none. Beside it Star and Watch with their counts (on: Unstar with a filled star, Unwatch; drawn as Star off, Watch on), for any signed-in reader, also with no grant on a public repository (no Pin there); signed out they are links to sign-in; when the caller's own state cannot be read, the counts only. No list of who stars or watches. The head states are drawn under the page | `repo-files.html` |
| New repository (name, description, Public/Private, Create; error states); reached from the New repository button on Repositories | `repo-new.html` |
| Repository settings tab: Members, Add member, Branch protection, Visibility, Merge rules, Approvals per branch (empty, filled, deleted and unreadable branch, conflict, out of range, too many, missing branch, forbidden, unavailable), Required checks (one name per line, up to 20; errors, conflict, forbidden, unavailable), Branch cleanup (off by default; conflict, forbidden, unavailable), Danger zone, error states. `repo-settings.html` is the admin/owner view (the mockup user holds `admin`); the other repository pages are drawn as a non-admin viewer, so they omit the Settings tab. The real views render the Settings tab on every repository page by the caller's level (holders of `admin` or `owner` only). "Approvals per branch" is new and is built in step 5 of the open-merge-request-approvals plan | `repo-settings.html` |
| Explore (`/explore`, in the navigation for everyone): search box, topic filter, Next paging, public repositories by latest push, with a Stars column in both lists (no sorting by stars). A signed-in user with a query first sees "Your repositories" (up to 5 matches of their own, first page only, ones known to be public left out, "All matches" to `/repositories?q=`). States: topic filter, nothing found, unavailable | `explore.html`, `explore-anon.html` (signed out) |
| Repository files signed out: Sign in in the header, public repositories only. Signed out, Explore replaces Repositories in the navigation, and `/` and `/repositories` send the visitor to Explore | `repo-files-anon.html` |
| About panel on the root Files page: description, topics (link to Explore), README, License, latest revision, branches, Added, recent contributors, then default branch, size and access; a row with nothing to show is left out. Under them the Languages bar and legend (names and percentages in bar order: the six largest and "Other", shares of the counted bytes); without a scan result it is left out, never shown partial. An empty repository shows description, topics and Added only. The Settings Details panel edits description and topics (field errors, Conflict). The header of the shell is a plain "Search repositories" form to Explore | `repo-files.html`, `repo-files-anon.html`, `repo-settings.html` |
| Repository folder (`Content/Maps/Frostreach`) | `repo-folder.html` |
| Repository merge requests | `repo-merge-requests.html` |
| Repository locks (every holder) | `repo-locks.html` |
| Text file | `file-text.html` |
| Binary asset with lock states. Download takes any size. The thumbnail and the engine rows are for later plans and stay | `file-asset.html` |
| File page with media: image, audio and video players, a large file with Download, "No preview" per reason, the refused pages of today (obliterated or Oodle; damaged or missing) and the busy page. Only the preview box differs from the file page | `file-media.html` |
| History | `history.html` |
| Revision, with the build checks reported on it (state, check, description and link, reporter, time) the state with none reported, the signed-out panel on a public repository (state, check and time only) and "Checks are unavailable" (the read failed; nothing shown as passed). Images in the diff: changed, added, deleted, a side past 32 MiB or unreadable, past the 20 pairs. Engine rows and thumbnails of binary assets are for later plans | `revision.html` |
| Branches, with each branch's merged request and, for a caller with write, "Delete merged branches" (confirmation listing them with their ids, never the default branch, mixed result with a reason per branch, nothing to delete); a branch that moved after its merge is not offered and keeps "New merge request" | `branches.html` |
| Compare, with images in the diff (as on `revision.html`) | `compare.html` |
| Merge requests | `merge-requests.html` |
| New merge request: branch selects with "Update" (keeps every value), reviewers as check boxes in a list that opens plus a text field (cut, unavailable, a pick no longer listed, refused handle, more than 16), the line "main needs 2 approvals" with the round limit, change summary full, cut and unavailable. New in the open-merge-request-approvals plan: the page (Update, the reviewer list, the change summary) is built in step 4; the approvals line comes with step 5 | `new-merge-request.html` |
| Merge request, conversation (the description ends with a Closes line and an `## Out of scope` bullet list as `step submit` writes it: warn lists "- `path`", enforce lists "- path `X`: why" and "- area `Name`: why"). A Checks panel sits above the merge box: per check the state (a word and an icon, never colour alone: Passed, Failed, Error, Pending, Missing), the "required" mark, description, link, reporter's handle and time; a required check with no report for the head is Missing, not Pending. States under the page: failed, pending, one missing, just pushed (every required check missing), none reported, unavailable (the read failed; nothing shown as passed). "Merged, and the source branch" under the page: replies and Resolve on a merged or closed request, "Delete source branch" with its confirmation, deleted by a user or by the rule, each refusal with its own reason (moved head, another open request, locks, protected, default branch, server not set up, a plain refusal), the server not reachable, the rule giving up (refusal, not set up, 7 days away), the branch id and restore command on deleted-branch states, a request whose source branch was deleted (mark and timeline row) and its refused reopen, and no delete controls signed out or without write | `merge-request.html` |
| Pending review on a merge request (plan review-drafts): a comment form or reply on an open request has "Add to review" (first) and "Comment now"; pending comments are marked "Pending, only you see it" with Edit and Delete, in place on Files changed (also a reply and one on an older revision) and in the list of the "Finish your review" popover, which says how many go out and adds "Comment" (the author gets only that). Popover states (none, 50, author, unreadable, conflict, moved head) are under the conversation page; in-place states (edit, saved, deleted, push, unreadable, closed) under the files page. The popover at the top of the conversation page is drawn as a reviewer sees it | `merge-request.html`, `merge-request-files.html` |
| Merge request, conversation signed out (public repository only; no forms, no "(you)" marks, "Sign in to comment or review" where the comment box was, unknown users shown as "unknown user"; spec for public-merge-requests step 7). The Checks panel shows state, check name (with the "required" mark) and time only: no description, link or reporter | `merge-request-anon.html` |
| Merge request, files, with images in the diff (as on `revision.html`). Engine rows and thumbnails of binary assets are for later plans | `merge-request-files.html` |
| Merge box states (MergeBox: the portal shows merge status and Lore client commands and never merges), including the required-check blockers: failed, error, pending, missing, and that neither override nor "review not required" lifts them; source branch deleted (open, and closed with no reopen); the target branch's own approvals number (more, none, round limit reached). The target branch's own approvals number is new and is built in step 5 of the open-merge-request-approvals plan | `merge-box-states.html` |
| My locks | `my-locks.html` |
| Notifications, including the two a watcher gets: a merge request opened or made ready, and a push to the default branch (a push with no known pusher reads "New push to `main`") | `notifications.html` |
| Profile; the Create token form has "Report build statuses", off by default (the create form is drawn with the box clear), which needs one repository chosen (refusal drawn, box checked), and the token's scope says so | `profile.html` |
| Tracker projects (ASH public, TOOLS private; New project; cursor paging with Next only) | `tracker-projects.html` |
| New project (key, name, description, visibility; error states) | `tracker-project-new.html` |
| Tracker items: filter box (`field:value`, `no:`/`has:`, `linked:KEY-n`, text), field chips, cursor paging | `tracker-items.html` |
| Tracker item: fields, state, owner, delegate, provenance (model, on behalf of), claim box, decisions, history, links by kind, comments, Step log panel (time, command, actor, model, exit code, state, expandable detail), edit/state/decide forms with `expected_version` Conflict text | `tracker-item.html` |
| New tracker item with the DuplicatesFound state and the "distinct because" field | `tracker-item-new.html` |
| Tracker documents: type filter chips, search query, document table with `done/total` step counts, version, cursor paging | `tracker-docs.html` |
| Tracker document: header/provenance, rendered markdown body, steps table (order, step id, tags, "edited after approval" badge, removed steps last), Edit plan panel (shown only to users who can write the project; conflict banner, set/remove section, add step with id and after/first, set tags, move up/down and remove with only step id, expected version and op, expected version), writer status select, addressed items, decisions + record-decision form, recent commits, revision history | `tracker-doc.html` |
| My agents (own agents: Create at 32 limit, status active/disabled/suspended by an operator, Enable/Disable, typed-handle Delete, `tracker agent session` command, refusal banners) | `my-agents.html` |
| My active agents (model, lease expiry, renew, release) | `tracker-my-agents.html` |
| Tracker project settings: members, areas with archive and a Paths column (edit form per area, globs with literal separator, trailing / is a directory, no excludes, backslash refused), step scope check panel (off/warn/enforce, default warn), visibility, danger zone | `tracker-project-settings.html` |
| Tracker items signed out (public project only; a private project is not found) | `tracker-items-anon.html` |
| Repository pages gain Issues, Roadmap and Docs tabs (after Merge requests; Roadmap is a repository tab like Docs, on for the roadmap and milestone pages); the repository settings page gains an "Issues & Docs" panel drawn in both states (not linked: key + Create project; linked: key, name, visibility, Tracker settings link). The panel's Create project form draws its error states (invalid key, key taken, `REPOSITORY_TAKEN`, Forbidden). Spec for the repository-layout tracker (plan 2026-12-15-1040, one repository = one project) | `repo-files.html`, `repo-files-anon.html`, `repo-folder.html`, `repo-locks.html`, `repo-merge-requests.html`, `branches.html`, `history.html`, `repo-settings.html` |
| Repository-layout tracker (repo head and tabs, no tracker sub-head; ashfall-game linked to ASH; served under `/r/{id}/issues`, `/issues/new`, `/issues/{n}`, `/docs`, `/docs/{slug}`, `/settings/tracker`). The `tracker-*.html` pages stay for the `/t` routes. No tracker sub-head (owner 2026-12-18): Issues, Roadmap and Docs are repository tabs, New item is a button on the Issues list, and the tracker settings are Settings sub-tabs (General · Issues & Docs · Duplicates); the `tracker-*.html` pages keep their own tabs for `/t` projects with no repository. | `repo-issues.html`, `repo-issues-anon.html` (signed out), `repo-issue.html` (also the Step log panel), `repo-issue-new.html`, `repo-docs.html`, `repo-doc.html` (same Steps table, Edit plan panel and writer status view as `tracker-doc.html`), `repo-tracker-settings.html` (Settings tab on, admin view; Paths column and Step scope check as in `tracker-project-settings.html`). A public project's Docs under the repository use the same `repo-docs.html` and `repo-doc.html` for signed-out visitors, without write actions (no separate anon docs page). `repo-issues.html` and `repo-docs.html` end with the layout states: repository with no project (not found, plus for a repo admin a link to Settings, Issues & Docs), no tracker read (not found, never a 403), tracker unavailable (error panel). Links to another project's item or doc keep `/t/{other}` (`repo-issue.html` Links, `repo-doc.html` Addressed items, TOOLS-12 to `tracker-item.html`) |
| Roadmap tab (`/r/{id}/roadmap`, repository tab after Issues; the mockup draws a count of the open roadmaps; the portal tab shows none): a project has many roadmaps, each grouping many milestones; a milestone is on at most one roadmap. One row per roadmap (name, first line of its description, open/archived badge, milestone count with open/closed split, progress bar over all its milestones "24 of 36 done", next due open milestone), open first by name with an Archived group last; New roadmap for project writers. A "Not on a roadmap" panel lists the milestones on no roadmap with the milestone columns (existing milestones start there) and the "No milestone" row linking to Items filtered `no:milestone`. The page ends with the states: empty (writer gets "Create the first roadmap"), loading, error with request id and Retry, repository has no project (not found, Settings link for repo admins). Done counts items in state `done`; obsolete and duplicate items are left out of the total; counts cover only items the viewer can read | `repo-roadmap.html` |
| Roadmap page (`/r/{id}/roadmaps/{roadmap}`): name, state, milestone count, progress, next due, markdown description, Edit and Archive for writers; one row per milestone of this roadmap (title, due date or "no due date", open/closed badge, progress bar, not-done breakdown by state, top priorities), open first by due date with undated last and a Closed group; "New milestone on this roadmap" for writers. List is the default; a Timeline toggle draws a Nov 2026 to Mar 2027 strip with this roadmap's milestones placed by due date and today marked (undated ones listed under it). The page ends with the states: archived (banner with Reopen; not offered in the milestone form), empty for a writer and for a reader, loading, error, unknown roadmap (not found; deleting a roadmap moves its milestones to "Not on a roadmap") | `repo-roadmap-view.html` |
| New and edit roadmap (name unique in the project, markdown description; edit posts `expected_version`; state and the milestone count are shown, a milestone moves between roadmaps from its own Edit form); Delete roadmap keeps its milestones and moves them to "Not on a roadmap"; error states: empty name, name taken in this project, Conflict, Forbidden | `repo-roadmap-new.html` |
| Milestone page (`/r/{id}/roadmap/{milestone}`; breadcrumbs Roadmap / its roadmap / the milestone): title, state, its roadmap (link),  due date, progress bar, markdown description; the items table (Items list columns, owner and delegate in one cell) grouped In progress, Blocked/needs-decision/needs-check, Open, Done (collapsed), with obsolete items named in the foot; side panels Linked plans (Docs of type plan addressing these items, done/total steps), Recent activity, and for writers Edit, Close/Reopen, Delete | `repo-milestone.html` |
| New and edit milestone (title, markdown description, Roadmap select with the open roadmaps and "Not on a roadmap", preset to the roadmap the form was opened from, due date; edit posts `expected_version`, changing the roadmap moves the milestone and keeps its items); error states: roadmap archived or deleted meanwhile, empty title, title taken in this project, Conflict "someone changed this milestone, reload", Forbidden | `repo-milestone-new.html` |
| Roadmap tab (roadmap list and Not on a roadmap), roadmap page header and milestone page signed out (public project only, no write controls, a deleted actor shown as "unknown user") | `repo-roadmap-anon.html` |
| Duplicate review (admins, repository Settings, Duplicates sub-tab after General and Issues & Docs): pairs from the weekly job side by side (key, title, state, similarity score), Merge into ASH-n, Not duplicates, Later; the merge confirmation (the other item becomes duplicate, its links and comments move onto ASH-n); the job never merges on its own; empty, merged and conflict states | `repo-tracker-duplicates.html` |
| Repository webhooks (repository Settings, Webhooks sub-tab after Duplicates; plan outbound-webhooks step 6): list with endpoint, event types, state (active, or disabled with its reason: failing, creator_lost_access, creator_deleted, manager, gone), last delivery and creator; per-row Ping, Edit, Rotate secret, Disable or Re-enable, Delete, Deliveries; the one-time `whsec_` secret box after create and after rotate; ping result (answered and no response); Add and Edit forms with the event types from `sources` (lorehub branch.pushed, branch.created, branch.deleted, lock.changed, repository.changed; review merge_request.opened, .updated, .commented, .reviewed, .closed, .reopened, .merged); delete confirmation; empty list; error states (Forbidden for a type whose read action the caller lacks, NotFound). Data sources: creator handles come from the portal's `lorehub.users` op, one call per page as for authors, "unknown user" when an id does not resolve; the disabled reason is the portal's fixed sentence per `DISABLED_*` constant plus that handle | `repo-webhooks.html` |
| Webhook deliveries (opened from a row's Deliveries): delivery list newest first (pending, delivered, parked), one parked delivery in full (envelope as sent, attempts with status, transport error and response body cut, 20 KiB request cut), the Redeliver form with its queued and Conflict states | `repo-webhook-deliveries.html` |
| Milestone on items: Items list filter chip and syntax (`milestone:"Ashfall Alpha"`, `no:milestone`, `has:milestone`), the Milestone column after State, the chip menu and the issue page's Milestone picker grouped by roadmap with "Not on a roadmap" last, the writer's picker (open milestones only, No milestone) and the reader view, the History line. `repo-issues.html` and `repo-issue.html` carry the column and the field too | `repo-milestone-snippets.html` |
| Issues list saved views, columns and filters: views bar (Default `-state:obsolete -state:duplicate`, All `?q=`, shared views, My views), Save view, Clear to `?q=`, negated chips ("not state: obsolete ×"), plan chip (Any plan, No plan, plan documents), Any milestone, Sort menu (Newest, Recently updated, Priority), column chooser and Plan column (off by default); signed out shows built-ins and a public project's shared views, no forms (plan issues-views) | `repo-issues.html`, `repo-issues-anon.html`, `tracker-items.html`, `tracker-items-anon.html` |
| Saved view states: Save view with and without "Share with project", the active view menu (Rename, Save changes, Share, Delete), delete confirmation, "modified", errors (name taken, cap reached, Conflict, saved views unread, a view whose plan was deleted) | `repo-issues-views-snippets.html` |
| Panel states (ok, loading, empty, stale, error, read-only, denied; plus not found for a signed-out visitor) | `states.html` |

## Fake data

Tenant `emberline-prod`, studio Emberline, game Ashfall. The signed-in user is
Aiko Tanaka (login `aiko.tanaka`, handle `Aiko Tanaka#2260`). Public repositories (Public badge, browsable without signing in): `ashfall-game`, `tools-pipeline`, `marketing-capture`, `ashfall-trailers`; the others are Private. Tracker projects `ASH` (Ashfall, Public, linked to `ashfall-game`) and `TOOLS` (Studio tools, Private); items `ASH-33` to `ASH-60`. People are shown by `Name#1234` handle (`Jonas Lind#4821`); agents by handle with an `agent` badge and their model (`reviewer#7031`, `claude-opus-5-5`; `implementer#6669`, `claude-sonnet-5-5`). Item vocabulary: states open, in-progress, needs-decision, needs-check, blocked, done, obsolete, duplicate; types bug, feature, limit, perf, test-gap, debt, chore, task; priorities now, next, later; areas lore, portal, tracker. Roadmaps of ASH: Ashfall 1.0 (open; Vertical slice, Ashfall Alpha, Frostreach map polish; 24 of 36 done), Live ops (open, no milestones), Prototype 2026 (archived, no milestones); Tools pipeline v2 is on no roadmap. Milestones: Ashfall Alpha (due 2027-01-31, 7 of 12 done), Frostreach map polish (due 2027-02-28, 2 of 9), Tools pipeline v2 (no due date, 0 of 4), Vertical slice (closed, 15 of 15). Ids are shown as `kind:id`, for example
`rev:3fe88a1` and `lock:L-2290`.

## Review screens scope (2026-12-10)

Edited for `docs/plans/2026-12-10-1300-lore-portal-review-plan.md` Step 1, so the
review, lock and notification mockups show only what that plan builds. ~~Locks are
read-only in the portal~~ (no longer true, see the 2026-12-12 line below); there is no live push; notification preferences,
unsubscribe and required approvals are deferred.

- Removed: the pending-review batch ("3 pending comments" in the review popover,
  the pending comment in the files diff); Unsubscribe; Release lock, bulk release,
  the selection checkboxes, the release dialog, Ask to release, Lock it now and the
  "Your lock" button; the "Held by others on my files" tab and panel; the footer
  "Merging a merge request releases its author's locks"; the "Notify me about"
  panel; the Sort buttons (merge request lists are newest first, the repository
  locks list is oldest first, with no control); the Unified/Split toggle (unified
  only); the count on the notifications "All" tab and the total in its footer
  (only Unread keeps a count).
- Replaced: "Copy merge commands" and "Copy commands" by the commands in the
  `<pre>` alone, with no clipboard script; the per-file "Viewed" checkbox by a
  small POST form button ("Mark viewed", or "Viewed" with a check once viewed)
  that reloads the page.
- Back on 2026-12-22 (owner, review-drafts plan): the pending-review batch and the "Comment" verdict.
- Removed on 2026-12-10 (owner): the "Comment" verdict in the review popover (the
  review op takes only Approve or Request changes; a plain comment goes in the
  conversation's comment box) and "counts toward the 2 expected"; every approval
  threshold ("2 approvals expected", "Approvals: N of 2 expected", "Waiting for 1
  more approval", "1 of 2 approvals", "Main needs 2 approvals") and the "Missing
  approvals" merge box state, since review stores no required count (approvals show
  as a plain count, e.g. "1 approval"); the remaining "Release lock" buttons on the
  overview's "Your locks" panel and the file page's lock box (lock info stays as
  text). "Ask them to release it" stays.
- Renamed on 2026-12-10 (owner): the Recently merged panel's "Merge revision"
  column to "Source revision". Review records the source branch head it saw merge
  (`source_head`), not the merge revision Lore made, and a merge can be a fast
  forward with no merge revision at all.
- Back on 2026-12-12 (owner): Release, as a small POST form button in a last
  column, on the Repository locks rows the viewer may release (a writer their own
  locks, an admin or owner with write every lock) and on every My locks row; the portal locks and releases as the signed-in user.
  The Repository locks Holder chip opens a menu of holder names. Bulk release, the
  selection checkboxes, the release dialog and Ask to release stay removed.
