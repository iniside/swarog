# Lore portal

The Lore portal is a server-rendered web front (a backend for the browser) where a signed-in user browses the Lore
repositories they may read: the repositories list, Explore, a repository's files and folders, a file (text, or metadata for
anything else), history, a revision with its diff, and branches. Source: `portal/` (`portal/src/main.rs` and the
modules it names). The plan it landed under:
[lore-portal-login-browse](../plans/2026-12-08-1539-lore-portal-login-browse-plan.md).

## What it is

- A standalone binary (crate `portal`). devctl, verifyctl, the installer and the Swarog fleets never start it or
  know it; it runs on its own.
- It reaches Swarog only over the public OIDC endpoints and loreserver only over gRPC. archcheck rule 24
  (`tools/archcheck/src/isolation.rs`) holds it to that, with `tools/tracker-cli`, in its `ISOLATED` table: the portal
  depends on no workspace crate but `lore-wire` and the `shared/` crates (`lorefragment`, the fragment leaf decoder it
  shares with the lorehub module; normal, build or dev dependency), the CLI on none, nothing depends on either, a
  `shared/` crate depends at normal or build kind on no workspace crate but another `shared/` crate and on no tokio,
  tonic or sqlx, and the rule fails when no workspace member is at `portal/Cargo.toml` or `tools/tracker-cli/Cargo.toml`.
- The browser never holds a token. Pages are minijinja templates rendered by the portal; the CSS and `boot.js` are
  embedded at build time from `UILayout/` (`portal/src/assets.rs`).
- Routes: `GET /healthz` (liveness only; it checks neither the issuer nor loreserver), `GET`/`POST /login`,
  `GET /callback`, `POST /logout`, `/assets/*`, and behind a session: `/`, `/r/{id}`, `/r/{id}/tree/{*path}`,
  `/r/{id}/blob/{*path}`, `/r/{id}/history`, `/r/{id}/rev/{signature}`, `/r/{id}/branches`. A request without a
  live session is redirected to `/login`, unless the anonymous client is configured (below). Signed in only:
  `GET`/`POST /new` (New repository), `GET /r/{id}/settings`, `POST /r/{id}/members`, `/r/{id}/members/change`,
  `/r/{id}/members/remove`, `/r/{id}/protect`, `/r/{id}/visibility`, `/r/{id}/code-owners`, `/r/{id}/required-checks`, `/r/{id}/branch-cleanup`
  and `/r/{id}/delete`,
  each a lorehub user op through the gateway (`portal/src/manage_pages.rs`); `GET /agents` with `POST /agents/create`,
  `/agents/disable`, `/agents/enable` and `/agents/delete` (My agents, below); the review screens: `/merge-requests`,
  `/r/{id}/merge-requests`, `/r/{id}/compare`, `/r/{id}/mr/new`, `/r/{id}/mr/{mr}` with `/files`, `/revisions` and
  their forms, `GET`/`POST` of `/r/{id}/edit/{*path}`, `/r/{id}/delete/{*path}`, `/r/{id}/new` and `/r/{id}/new/{*folder}` (Changing files, below), `/r/{id}/locks`, `/locks` and `/notifications`; and the tracker screens (Tracker, below): unconditionally
  behind `optional_session` + `anonymous_limiter`, `GET /tracker`, `/t/{key}`, `/t/{key}/items`, `/t/{key}/i/{item}`,
  `/t/{key}/docs` and `/t/{key}/docs/{slug}`, and under a linked repository `/r/{id}/issues`, `/r/{id}/issues/{n}`,
  `/r/{id}/docs` and `/r/{id}/docs/{slug}`, and the Roadmap `/r/{id}/roadmap`, `/r/{id}/roadmaps/{roadmap}` and
  `/r/{id}/roadmap/{milestone}`; signed in only, `GET`/`POST /tracker/new`, `GET /tracker/my-agents`,
  `POST /tracker/my-agents/release`, `GET`/`POST /t/{key}/items/new`, `POST /t/{key}/i/{item}/fields`, `/state`,
  `/comment`, `/decision`, `/link`, `/unlink` and `/unclaim`, `GET /t/{key}/settings` with `POST /t/{key}/settings/visibility`,
  `/repository`, `/members`, `/members/change`, `/members/remove`, `/areas`, `/areas/rename`, `/areas/archive` and
  `/delete`, and `POST /t/{key}/docs/{slug}/decision` and `/status`; the item forms, the settings routes and the document decision and status are
  also served under `/r/{id}/issues/{n}`, `/r/{id}/issues/new`, `/r/{id}/settings/tracker` and
  `/r/{id}/docs/{slug}/decision` and `/status`, plus `POST /r/{id}/settings/tracker/create` and `POST /r/{id}/details` (`portal/src/manage_pages.rs`); `POST /t/{key}/i/{item}/milestone` and `/r/{id}/issues/{n}/milestone`;
  `POST /t/{key}/views` and `/r/{id}/views` with `/edit`, `/delete` and `/share` (saved views, below);
  `GET`/`POST /r/{id}/roadmap/new` and `/r/{id}/roadmap/{milestone}/edit`, `POST` `.../close`, `/reopen` and `/delete`;
  `GET`/`POST /r/{id}/roadmaps/new` and `/r/{id}/roadmaps/{roadmap}/edit`, `POST` `.../archive`, `/reopen` and `/delete`; and `GET /r/{id}/settings/tracker/duplicates` with `POST` `/merge`, `/dismiss` and `/later`. On `/r/{id}`,
  `repo.html` adds conditional **Issues**, **Roadmap** and **Docs** tabs when a readable linked tracker project is found.

**Description, topics and the About panel.** A repository's description is lorehub's; loreserver's record is shown only
while lorehub has none set (an empty one means cleared and shows as none), whether or not lorehub keeps a default branch.
The About panel on the root Files page (`portal/src/about.rs`, signed in or not) names the description, the topics
(links to `/explore?topic=`), the root README and license file (`LICENSE`, `LICENCE` or `COPYING`, any case and
extension, among the listed entries), the latest revision and at most 8 recent contributors (both from one read of the
newest history page of the shown branch, within the page's read budget), the branches and the date lorehub registered the
repository, above the default branch, size and access rows. A part with nothing to show or a failed read is left out. An
empty repository's page shows description, topics and the date only. The Settings **Details** panel
(`POST /r/{id}/details`, `lorehub.updateDetails`, admin or owner) saves description and topics (separated by spaces or
commas) together against the stored values the form was drawn from: changed ones answer a Conflict that shows the stored
values and writes nothing. Its limits are copies of `lorehubapi`'s (`portal/src/limits.rs`, pinned by a lorehubapi test).

**Languages bar.** The About panel of the root Files page ends with the languages of the shown revision
(`portal/src/languages.rs`): the six largest by bytes and **Other**, shares to one decimal that add up to 100.0. A fixed
table maps extensions and a few whole names (`Dockerfile`, `Makefile`, `CMakeLists.txt`, ...), in any case; every other
file, links and what lies under them are not counted. One whole-tree `RevisionTree` (no depth, no last revisions) with
the page's own token reads it, after the page's read of the same revision's root succeeded. One scan per repository and
revision is shared by the requests that want it, at most two scans run at once (a third is not queued), and a scan reads
at most 200,000 stream messages for at most 20 s. The page waits 500 ms; a slower scan finishes in the background and
shows on a later view. The last 1,000 results are kept in memory; a failure that is no limit is remembered for 60 s.

loreserver walks the whole tree before it answers and does not notice a cancelled call, so the limits also pace the
scans. A revision past the message cap stays "too large" while its result is kept; one that ran out of time is forgotten
after 10 minutes. After either, the repository starts no new scan for 10 minutes, whatever the revision. A page pinned
with `?rev=` shows a kept bar and never starts a scan. So a view of a root page costs one extra call at most, and none
when the revision is cached, the page is pinned or the repository is paused. Without a result the bar is left out and the
page is not marked partial.

**Explore.** `GET /explore` (`portal/src/explore_pages.rs`, in the navigation for everyone, mounted as the browse
routes are) lists the public repositories that match `q` and `topic`, latest push first, with Next paging: one
`lorehub.publicSearch` page of at most 100 rows with the API key alone, so a visitor's view can name no private
repository. A refused query, topic or cursor answers 400 and a failed search 503 or 500 in the results panel, never "no
match". A signed-in user with a query also sees, on the first page, up to 5 private matches of their own, from the list the
Repositories page reads (up to 1,000, merged with the public list, under one read budget): its filter (name, description
or topic) and the topic; a public one is left to the public results, and a row is marked Private only when the public list
was read. A failed read says so in that panel. Every page's header has a "Search repositories"
form to it. A visitor who asks for `/` or `/repositories` is sent there with `q`, and visitor pages link to Explore, not
to Repositories. No page of the portal sets cache or crawler headers, Explore included. Both tables have a Stars column
from the list rows' counts.

**Star and Watch.** The root Files page's head, an empty repository's included, has Star and Watch with their counts
beside Pin (`portal/src/mark_pages.rs`). The forms (`POST /r/{id}/star`, `POST /r/{id}/watch`; CSRF-checked) send the
wanted state to `lorehub.setStar` and `lorehub.setWatch`, so a second click changes nothing, and go back to the page they
were pressed on under the pin forms' `back` rule. The caller's own state is one `lorehub.marks` read on the session's
token, so a signed-in non-member of a public repository has both buttons (and no Pin). A failed or late read draws the
counts alone and leaves the page unmarked; a visitor gets the counts as links to sign-in. No page names who starred or
watches.

**Watch notices.** `repository.pushed` and `repository.merge_request_opened` rows hold parts (a push: the branch as
title, the new head as subject); the Notifications page and the bell word them, with or without a known actor, and the
page links the pushed revision or the merge request.
Both name the repository: one the user's own list does not hold (a watched public repository they have no grant on) is
read by id, and one neither they nor the anonymous client may read shows as "unknown repository". The bell reads names
only when its popover holds a watch row. The Reason chip offers both kinds.

**Anonymous browsing.** With `PORTAL_PUBLIC_CLIENT_ID` and `PORTAL_PUBLIC_CLIENT_SECRET` set, the Lore browse routes above
also serve a visitor without a session, who sees only the public repositories (those the anonymous client holds
`public-viewer` on in Swarog; the portal never decides visibility). The shell shows a Sign in button instead of the account
menu; Explore stands where the repositories page does (a signed-in list shows a Public badge on the public ones, read
from `lorehub.publicList`, beside the Private ones); a repository that is private or unknown answers the same "Not found — sign in to see private
repositories" page. A visitor is limited per client address (`anonymous_limiter`); over the limit the answer is a plain-text 429. A
visibility change can take up to 60 s to show, because the anonymous tokens are cached for at most 60 s. The same holds for a public repository's Locks page, its merge request list, a merge request page and its Revisions and Files pages
(`GET /r/{id}/locks`, `/r/{id}/merge-requests`, `/r/{id}/mr/{mr}`, `/revisions`, `/files`): read-only, through `lorehub.publicLocks` and
the `review.public*` ops with the API key alone, with no form, no CSRF token and a Sign in line where the comment box sits; people are named by
handle, an unnamed one is "unknown user", never an id. A signed-in user with no grant on the repository reads the same public view. Their writes, `/merge-requests`, `/locks`, `/r/{id}/compare` and `/r/{id}/mr/new` stay
signed-in. Without the two variables, Lore repository browsing and these pages require a session as before.

Public tracker browsing (`GET /tracker`, `/t/{key}`, `/t/{key}/items`, `/t/{key}/i/{item}`, `/t/{key}/docs`,
`/t/{key}/docs/{slug}`, and the `/r/{id}/issues`, `/r/{id}/docs`, `/r/{id}/roadmap` and `/r/{id}/roadmaps/{roadmap}` pages) is mounted unconditionally behind `optional_session` + `anonymous_limiter` (`portal/src/main.rs`),
independent of `PORTAL_PUBLIC_CLIENT_ID`: anonymous visitors call the `auth = "none"` `tracker.public*` ops with
`PORTAL_API_KEY` alone, and private or unknown projects, items, and documents answer identical Not found pages.

**My agents.** The nav entry "My agents" (`GET /agents`, `portal/src/agents_pages.rs`) lists the agent accounts the
signed-in user owns with "n of 32" (`accounts.listAgents`), a Create form (`accounts.createAgent`), and per agent its
handle, creation time and status. Active has Disable; disabled by the owner has Enable; suspended by an operator, or
held because the owner's own account is suspended, has no button. A row's Delete opens a panel that deletes only when
the typed text equals the agent's handle, read from the caller's own list. Each row shows the command
`tracker agent session <id> --profile agent-<first 8 hex of the id>` (the agent's id and a default profile name, so it needs no quoting in any shell), to run where the
agent works ([tracker-cli](tracker-cli.md)); the portal never issues a session and shows no token. Every op is the
signed-in user's own (`GET /accounts/agents` lists; `POST /accounts/agents`, `/disable`, `/enable`, `/delete`;
`api/accounts/api/src/lib.rs`), none retried. A 403 is told apart: an
agent caller ("an agent cannot own agents"), the API key's policy lacking the op (rerun the installer), or an operator's
suspension on Enable. At 32 agents Create is disabled and a refused create shows the limit.

**Review screens.** A merge request is shown as `!number` (one sequence for every repository) in its crumb,
heading and Id, on the lists, on My locks and on a notification row that has one. `/merge-requests` (Review
requested, Mine, All) and a repository's list have Open, Drafts, Merged and Closed tabs; Open holds the open merge
requests that are not drafts. The repositories list's open merge request count comes from one `review.openCounts`
call per page, drafts included. Files, folders, a file and History take `?branch=<name>` (the default branch without
it) with a branch switcher; a name the repository lacks shows a page linking the default branch. On Branches a branch
that is the source of an open merge request shows its number with an open or draft badge in the Merge request column
and an Open button to it instead of New merge request.
A merge request page's side panel shows the source and target branches and the source head revision ("Head", linking the
revision) under Details, and an Implements block listing the tracker items linked to the merge request
(`tracker.itemsLinkedTo` / `publicItemsLinkedTo`, `portal/src/merge_request_panel.rs`); the head and the block are left out
when their read failed, missed its budget or found nothing.
**Files changed** and its count compare the merge base of the target and the source with the source head
(`portal/src/merge_request_base.rs`), so a target merged into the source adds none of its files. The target is its latest
revision; for a merged request the first parent of the merge revision; and when the branch cannot be read (the page says
so), already holds the source or was fast-forwarded to it, the target head the request was opened on. The base can move with the target, while
comments and viewed marks stay tied to the source head. The Revisions list and its count go back to the fork point.
Review opens a draft into the default branch on the first push of a new branch, titled with the branch name and
authored by the pusher if they read the repository; none when the pusher is unknown, the branch ever had a merge
request or the repository has no default branch.

**Tracker.** The sidebar's Tracker section (`portal/src/templates/shell.html`) links `Projects` (`/tracker`, visible to
all visitors) and, when signed in, `My active agents` (`/tracker/my-agents`, `tracker.myClaims` with one-click Release
via `tracker.unclaim`; `claim` and `renew` remain CLI-only). A project page (`/t/{key}`, `portal/src/tracker_items_pages.rs`)
shows **Items**, **Docs**, and (for project admins) **Settings** tabs; `POST /t/{key}/items/new` surfaces structured
`DuplicatesFound` candidates inline with `distinct_because` override. Item detail (`/t/{key}/i/{item}`,
`portal/src/tracker_item_detail.rs`) shows provenance (`model`, `on_behalf_of`), active claim + Release, decisions,
grouped links (`item`, `document`, `lore-revision` to `/r/{repo}/rev/{sig}`, `lore-review` to `/r/{repo}/mr/{id}` when
signed in with a linked repository, else plain text), paged comments/links/decisions/history (`"a deleted user"` for
`on_behalf_of_deleted`, `"operator"` for `item_history.operator`, `"system"` on `purge`), markdown rendered with
`markdown::render_plain`, and signed-in mutation forms forwarding `expected_version` and CSRF tokens. Project settings
(`/t/{key}/settings`, `portal/src/tracker_settings_pages.rs`) manage visibility, linked Lore repository, members, areas,
and deletion. Docs (`/t/{key}/docs` and `/t/{key}/docs/{slug}`, `portal/src/tracker_docs_pages.rs`) render read-only
document lists (`steps_done`/`steps_total`) and details (markdown via `markdown::render_plain`, steps, addressed items,
decisions, commits, revision history) plus signed-in `POST /t/{key}/docs/{slug}/decision` (`tracker.documentDecision`);
document authoring is file-first (`tracker doc sync`) until approval, then `tracker plan`, `set-fields` or the portal Edit plan panel, then `doc export`. A signed-in caller with project write sees a status select with a
Set button (`POST /t/{key}/docs/{slug}/status`, `tracker.setDocumentStatus` with the shown status as `from_status`, so a
change made meanwhile is a Conflict banner), and Provenance shows "Status set by" for the last status change; a plan file has no
status, so this page or `tracker doc status` is where it is set.

**Roadmap.** A repository's project has one tab bar (Issues, Roadmap, Docs; a signed-in project admin also gets the Issues & Docs
settings tab and its Duplicates sub-tab, `link_project` in `portal/src/pages.rs`), with no tracker sub-head. A project has many
roadmaps, each grouping milestones; a milestone is on at most one, or on none. The Roadmap tab (`/r/{id}/roadmap`,
`portal/src/tracker_roadmap_pages.rs`) lists the roadmaps (open first, then archived) and the milestones under "Not on a
roadmap", from one `tracker.listRoadmaps` answer (`publicRoadmaps` when signed out). A roadmap page
(`/r/{id}/roadmaps/{roadmap}`, `tracker_roadmap_detail.rs`; `?view=timeline` for the timeline) shows its milestones from one
`getRoadmap` answer (`publicRoadmap`). Counts cover only items the caller reads; next due is the earliest due date among
the roadmap's open milestones. A milestone page (`/r/{id}/roadmap/{milestone}`, the milestone's id in the path,
`tracker_milestone_pages.rs`) reads `getMilestone` (`publicMilestone`) and names its roadmap. A caller with project write
also gets New, Edit, Archive, Reopen and Delete for roadmaps (`tracker_roadmap_forms.rs`) and New, Edit, Close, Reopen and
Delete for milestones (`tracker_milestone_forms.rs`); the API enforces `write`. Deleting a roadmap leaves its milestones on
no roadmap. The milestone form's Roadmap select offers the open roadmaps, the milestone's own roadmap when archived, and "Not
on a roadmap". An item page shows the item's milestone and a picker, grouped by roadmap, that posts `setItemMilestone` at the
shown `expected_version`; the Items list filters with `milestone:"<title>"` and `no:milestone` ([tracker-cli](tracker-cli.md)).
The Roadmap tab, the roadmap and milestone pages and their forms exist only under `/r/{id}`; the item's milestone POST is also
under `/t/{key}`. The Duplicates page
(`/r/{id}/settings/tracker/duplicates`, `tracker_duplicates_pages.rs`) is for a project admin; anyone else gets the tracker's not-found
page. It lists up to 20 `pending` pairs (`tracker.duplicatePairs`, most alike first) with the project's last and next scan; a pair offers
"Merge into" the older item (a `<dialog>` opened by `?confirm=<pair>`, also server-rendered without JavaScript, with a link for the other
direction, `confirm_dialog.rs`), "Not duplicates" (`dismissed`) and "Later" (hidden until the next scan). The merge needs both items at the
versions the list showed and is described in `.claude/rules/modules/tracker.md`.

**Issues list.** `/t/{key}`, `/t/{key}/items` and `/r/{id}/issues` draw one list (`portal/src/tracker_items_pages.rs`,
`tracker_items_query.rs`), whose state is all in the URL. `q` is the filter ([tracker-cli](tracker-cli.md) has its grammar).
Without `q` the page lists with `-state:obsolete -state:duplicate` and shows that text in the filter box; `?q=` lists
everything, and Clear goes there. This default is the portal's own: the module and the CLI have none. Filter chips add and
clear tokens of `q`; the plan chip offers Any plan, No plan and up to 20 plan documents. The Sort menu (Newest, Recently
updated, Priority) writes the `sort:` token. `cols` names the columns, comma-separated or repeated: Type, Priority, Flags, Area, State, Milestone,
Plan, Owner, Delegate, Claimed for, Created and Updated, always in this order. Key and Title always show. Without `cols` all but
Plan, Claimed for and Created show; `cols=` shows Key and Title alone; an unknown name is dropped. The Plan cell links to
the plan's Docs page.

**Saved views** (`portal/src/tracker_views_pages.rs`). The bar above the list holds the built-in Default (no `q`) and All
(`?q=`), the project's shared views, then "My views", the reader's private ones (`tracker.listViews`; signed out
`tracker.publicViews`, shared ones only). A view stores the filter, its sort included, and the columns; its link writes them
into the URL with `view=<id>`. When the list differs from the open view, the bar shows "modified". Save view stores the list
shown. A caller with project write may share it on saving. The open view's menu has Rename, Save changes and Delete (a confirmation dialog),
for the owner of a private view and, on a shared view, for a caller with project write; an owner with write also gets Share with project, which
cannot be undone. A refused write draws the list the form was on with a banner. When the views cannot be
read, the bar keeps the built-ins and says "stale: saved views could not be read"; the list still shows.

A project linked to a repository is also shown under it: `/r/{id}/issues` (list, `/new`, `/{n}` item page and its forms),
`/r/{id}/docs` (list, `/{slug}`, decision) and `/r/{id}/settings/tracker` (the project settings) draw the repository's head
and tabs (`repo-tracker.html`); the `/t/{key}` pages remain. A caller needs the repository listing and tracker `read`;
repository roles grant no tracker access, so a repository with no project the caller reads answers the tracker's Not
found. A link to another project's item or document keeps `/t/{other}`; only the page's own project uses `/r/{id}`. On
`/r/{id}`, `portal/src/browse_pages.rs` calls `tracker.projectByRepository` / `tracker.publicProjectByRepository` under
`COUNT_BUDGET` to show conditional **Issues** (`/r/{id}/issues`), **Roadmap** (`/r/{id}/roadmap`) and **Docs** (`/r/{id}/docs`) tabs, hiding them if the
lookup returns Not found, fails, or times out.

A repository without a project gets one from its **Settings** page: the "Issues & Docs" panel (`repo-settings.html`)
holds a key field and a Create project button (`POST /r/{id}/settings/tracker/create`), for a repository `admin` or
`owner`. The project takes the repository's name and is public only when the repository's visibility is known and public,
else private; success redirects to `/r/{id}/issues`. The Issues tab offers no Enable action. A Lore link on an item page
shows the commit subject or `!<n> <title>`, not the raw id; a target the caller cannot read shows "commit" or "merge request"
with "not available to you" and no id.

**Build checks** (`portal/src/checks.rs`). A merge request's Conversation page draws a Checks panel over the statuses of
its source head, which `review.get` and `review.publicGet` answer inside the view, above the merge box; the revision
page reads them on its own (`review.revisionStatuses`, or `review.publicRevisionStatuses` when the page was opened with
the anonymous token), and a failed read is "Checks are unavailable", with no check shown. A required check with no
report is Missing; on a merged or closed request nothing is marked required. The merge box decides from
`required_checks`, `statuses` and `review_blocked`, never from the text of `merge_blockers`. A read without a session
that may write (signed out, or signed in with no grant on a public repository) shows the check's name, state and time
only. A status URL is a link only when it starts with `http://` or `https://`, opened with
`rel="noopener noreferrer"` and `referrerpolicy="no-referrer"`. Settings has a **Required checks** form of its own
(`POST /r/{id}/required-checks`, `review.setRequiredChecks`, lorehub admin or owner): one name per line, sent with the
list it showed and its revision; a refused save keeps what was typed and both, and only a Conflict moves to the stored
list, shown under the box, and merges as Approvals per branch does (`portal/src/manage_pages/merged.rs`). The profile
page's Create token form has "Report build statuses", off by default, refused without one repository. From a gateway
without checks (no new fields, no status op) the pages draw no panel; a "not found" of the revision page's status read
counts as that only when the page reads publicly or review answered its comments read, and otherwise is "Checks are
unavailable".

**Source branches** (`portal/src/source_branch.rs`). A merged or closed request still takes a reply and a resolve in a
thread that is there. An open request whose `source_deleted_at` is set shows "source branch deleted", a merge box that
says so and the `lore branch create <name> --id <id>` that brings it back; a closed one offers no Reopen, and a reopen
review refuses says the same. A deleted branch is named by review's `source_branch_name`, on the request and in the
lists; one deleted before review kept names shows "unknown branch". The timeline words the branch kinds, says "asked for
by" and never "deleted by" where the delete's answer was lost, and draws a kind it does not know as "Updated the merge
request".

A merged request offers **Delete source branch** (`POST /r/{id}/mr/{mr}/delete-source-branch`,
`review.deleteSourceBranches`) to a caller with `write` while the branch is at the merged revision, is not the default
and no open request uses it (`review.mergedBySource`). The Branches page shows the merged request of each branch of the
page from one such read (`review.publicMergedBySource` without a session) and offers **Delete merged branches**
(`POST /r/{id}/branches/delete-merged`) over at most 50 of them, with a result for each. A refusal is shown with its
reason; a lost answer is "Could not confirm the delete", never "nothing was deleted". Settings has a **Branch cleanup**
form of its own (`POST /r/{id}/branch-cleanup`, `review.setBranchCleanup`, lorehub admin or owner) with its own
revision, as Required checks. It does not say whether the server may delete branches: that is the answer of a delete and
the timeline line of the rule. From a gateway without these ops the pages draw none of it.

**Review drafts** (`portal/src/merge_request_drafts.rs`, `merge_request_review.rs`). On an open request a new line comment
and a reply offer **Add to review** and **Comment now** (`POST /r/{id}/mr/{mr}/drafts`, `review.saveDraft`). A draft
shows to its author only: in place on Files changed and in the list of the **Finish your review** popover, with edit
(body only) and delete (`/drafts/edit`, `/drafts/delete`). **Submit review** posts `draft_ids` with exactly the listed
ids, the head the page showed and the stored texts; its verdicts are Approve, Request changes and Comment, the last one
alone for the request's author. A refused review keeps the summary, the choice and the drafts. Every page drawn again
with the popover's text keeps the head the reviewer was shown and says when the source branch has moved; only the refusal of
a review for its old head gives the form the new one. A closed or merged request
has no popover; the Conversation page lists the reader's drafts there with delete only. The read (`review.drafts`) has a
2 s budget of its own: unreadable or late, the page says so and a review sends no drafts. From a gateway without the
draft ops the pages are as without drafts.

**Approvals per branch** (`portal/src/manage_pages/branch_approvals.rs`). Settings has an **Approvals per branch**
form (`POST /r/{id}/branch-approvals`, `review.setBranchApprovals`, lorehub admin or owner): the listed branches with
their number and a remove box, and one branch to add. A save sends the whole list the form holds with the revision it
showed, and the form carries the number each row was drawn with (`shown-<id>`). A refused save keeps what was typed and
those numbers. On a Conflict nothing is written and the form is drawn again at the stored revision with both changes: a
row the user left alone takes the stored number or goes away, a stored row the form lacks is added, and a row the user
changed, added or removed stays the user's, with a note when somebody else changed it too. The banner names what
changed meanwhile and says when the merge holds more than 50 branches. A posted shown number that is no number of
approvals makes the row count as typed, so no change is lost unseen. A listed branch is named from the listing or read
by id, and is called deleted only on Lore's `deleted` flag: a read that fails shows the id as unknown. The merge box of
an open request says "given of required approvals for target" from the view's `approvals_required`, and that the round
limit lifted the number when review asks for more than given and no longer blocks, or blocks on changes requested
without the sentence about missing approvals; an override shows no number. With `approvals_waived` the box says instead
that nobody but the author can review in the repository. From a gateway without the fields none of
this is drawn.

**Code owners** (`portal/src/manage_pages/path_owners.rs`). Settings has a **Code owners** form (`POST
/r/{id}/code-owners`, `review.setPathOwners`, lorehub admin or owner): a pattern, its owners as handles separated by
commas and a remove box for each rule, and one rule to add. A comma ends a handle only after its `#1234`, since a
display name may hold one. A save sends the whole list with the revision the page showed; review checks patterns and
owners, and its "rule <n>: " refusal is shown at that rule, numbered as the form numbers it. A refused save keeps what
was typed. On a Conflict nothing is written: the form takes the stored revision and shows the stored list under the
entries, so a second save replaces it. A pattern with no wildcard and no trailing `/` carries a hint that it names one
file. An owner who lost the right to review, and a rule nobody can meet, are marked from `may_review` and kept by a
save. An owner with `right_unread` is only said to be unread, never to have lost the right. When the rules cannot be read there is no form, so that an empty list is never saved over the rules; from a
gateway without the field there is no panel.

**Code owners in the merge box** (`portal/src/merge_box_owners.rs`). The box draws `code_owners` of the view: a line per
touched rule (met, waiting with its owners, nobody can meet it, or not awaited once the override, the round limit or
"Review required" off lifted it), or that the changed files are still being read or could not be read. While no missing
approval holds the review beside them, the head says what is awaited. An owner is marked "may no longer review" only on
`may_review: false`. The author, and nobody else, has **Ask the owners for a review** (`POST /r/{id}/mr/{mr}/ask-owners`,
`review.askOwners`, CSRF) while a waiting rule has an owner who is not a reviewer yet and may be asked; the page is
answered directly, not redirected, with a banner naming who was asked and who was not and why, and when nobody is named
it takes from `code_owners.awaited` whether the merge still waits. A visitor or a public reader is told only that code
owners are awaited: no pattern, no name, no button. From a gateway without `code_owners` the box is as without owners.

**Merging from the portal** (`portal/src/merge_action.rs`, `merge_request_merge.rs`; states and texts in
`UILayout/portal/merge-box-states.html`). On a ready request the box offers **Merge** (`Merge with override` while the
author's override is active) to a signed-in caller with `write` while the view's `merge_allowed` holds; a visitor, a
public reader and a caller without `write` see no button, and the Lore client commands stay. The portal cannot read
branch protection: on a protected target a caller without push right is offered the button too, and review's refusal
says who can merge. **Squash** is the second button, with its own confirmation (`?confirm=squash`): the changes become one revision on the
target, and the dialog and the merged box say that the source branch should not be used further. It is not shown when an
item linked to the request is a plan step or gives the source branch its name, since `step finish` needs the merge form, nor when
the linked items could not be read or are more than one page; the box says which. A project the caller cannot read answers as
none, so Squash is offered then. A server that does not squash refuses it, and the box offers the merge.
Each button opens its confirmation (`?confirm=merge` without script), and `POST /r/{id}/mr/{mr}/merge`
(CSRF) sends one `review.mergeNow` with the person's own repository token, which no page and no log holds. Review takes
one merge of a request at a time, so a second press finds it running or done. While `running_merge` is set the box says
who is merging, the request has no button and no Close, and the page reads itself again unless it holds typed text. `last_refusal` draws "The last
merge did not go through" with its files and lock owners after a reload, on a box that is still ready: conflicts, locks,
a deleted source branch or a closed gate read since are shown instead. A lost or failed answer (a timeout, a 5xx)
says the merge may have happened or may still run, offers Reload and no second press, and never says nothing was
merged. A refused press that could be tried again, on a box that is no longer ready, is said in a banner over the box as it is
now, such as conflicts the moved target brought. A gateway without the op leaves the page as it is and, after a press, says merging from the page is not
available. Agents merge through the tracker; review refuses them here.

**Update branch** (`portal/src/merge_request_update.rs`). On an open request whose target has something new, a
signed-in user with `write` gets an Update branch button in the merge box, also while the merge is blocked. Both the
target's head and the source's head must differ from their merge base: a source that is its own merge base was merged
outside the portal and not yet seen as merged. It is not offered while a merge runs, for a deleted source branch, while
review has another source head than the branch, or when a read failed. The hint counts the target's revisions the
source does not hold (only for a source forked from the target; else it names no number). The button opens a
confirmation (`?confirm=update` without script) and `POST /r/{id}/mr/{mr}/update` (CSRF) sends one
`review.updateBranch` with the head the page showed and the person's own repository token. Approvals and check results
lapse, as after any push. After an update the page says so (`?updated=<rev>`, shown only if the branches bear it out)
and reads itself again until review has the new head. A refusal is told in the box; a refused push is never said to be
unable to land, and an unanswered press names the source branch's current head.

**New merge request** (`portal/src/merge_request_new.rs`). Under Reviewers a line says what the target branch shown asks
for, from `review.rules`, read within 1 s; there is none while review is not required or the rules or the target are not
read. Reviewers are check boxes over
`lorehub.reviewerCandidates` (read within 1 s) plus one text field for a handle not on the list. When the list is not
read (a gateway or key without the op, Forbidden, a failure or a late answer) the field stands alone, with no error
banner. A pick the list no longer holds, or cannot show, moves into the field; ticked and typed handles are sent once
each, and more than 16 are refused on the form. An **Update** button draws the form again for the branches chosen,
keeping every value and the Write or Preview side; like Write and Preview it sends nothing to review, and Enter
creates. Beside the form stands a Change summary (`portal/src/change_summary.rs`, which the compare page reads too):
revisions ahead and behind, files, lines, asset sizes and the first 10 files, under one deadline of 3 seconds. The files, here and on the compare page, are
those changed from the merge base of the two branches; "behind" counts the base branch's revisions the head branch does
not hold. What was
not read is left out or marked "+", never shown as zero, and opening the request does not depend on it.

## Configuration

Read once from the environment at startup (`portal/src/config.rs`); a missing required variable or an unusable value
fails startup. A blank value counts as unset.

| Variable | Meaning |
|---|---|
| `PORTAL_OIDC_ISSUER` | **Required.** Swarog's issuer URL (`.../accounts/oidc`), `http` or `https`. |
| `PORTAL_OIDC_CLIENT_ID` | **Required.** The portal's client id at the issuer. |
| `PORTAL_OIDC_CLIENT_SECRET` | **Required.** The client secret, from the environment only; never logged. |
| `PORTAL_OIDC_REDIRECT_URI` | **Required.** `http` or `https`; its path must be `/callback`. Registered on the client byte for byte. |
| `PORTAL_LORE_GRPC_URL` | **Required.** loreserver's gRPC URL; `http` is h2c, `https` is TLS. |
| `PORTAL_LORE_GRPC_CA_FILE` | Optional. A PEM file whose certificates replace the system roots; needs an `https` gRPC URL. |
| `PORTAL_LORE_RESOURCE_TEMPLATE` | **Required.** A repository's resource URL with `{id}` where its hex id goes, the same value as Swarog's `LORE_RESOURCE_TEMPLATE` (e.g. `https://swarog.example/lore/repo/{id}`). It holds `{id}` exactly once and is an `http` or `https` URL, else startup fails. A value that differs from Swarog's makes every exchange `invalid_target`, so every repository page is Not found; the portal logs "the token exchange for repository ... failed". |
| `PORTAL_CLONE_HOST` | **Required.** The host shown in a repository's clone command. |
| `PORTAL_LISTEN_ADDR` | **Required.** The socket address to listen on (`ip:port`). |
| `PORTAL_COOKIE_SECURE` | Optional, default on. `0`, `false` or `off` drops the cookies' `Secure` flag (local development; logged as a warning); `1`, `true`, `on` keep it; anything else fails startup. |
| `PORTAL_TRUSTED_PROXIES` | Optional. Comma-separated CIDRs or IPs of the proxies whose `X-Forwarded-For` names the client. Unset: none. |
| `PORTAL_PUBLIC_CLIENT_ID`, `PORTAL_PUBLIC_CLIENT_SECRET` | Optional, both or neither (one alone fails startup). The anonymous client's id and secret at the issuer (`client_credentials`); set, they open browsing to visitors without a session. The secret comes from the environment only; never logged. |
| `PORTAL_DEPLOYMENT_NAME` | Optional. The deployment's name on the sign-in page and in the shell; unset shows "—". |
| `PORTAL_DISPLAY_NAME` | Optional. The name the sign-in heading signs in to ("Sign in to <name>"); unset uses `PORTAL_DEPLOYMENT_NAME`, then "Lore". The brand line under "Lore Portal" keeps the deployment name. |
| `PORTAL_GATEWAY_URL` | **Required.** The base URL of Swarog's gateway, whose lorehub and review user ops (`POST /lorehub/...`, `api/lorehub/api/src/lib.rs`; `POST /review/...`, `api/review/api/src/lib.rs`), tracker user and `public*` ops (`POST /tracker/...`, `api/tracker/api/src/{lib.rs,items.rs}`), inbox user ops (`portal/src/gateway/inbox.rs`) and agent account ops (`GET`/`POST /accounts/agents...`, `api/accounts/api/src/lib.rs`) the portal calls (`portal/src/gateway/tracker.rs` holds the tracker route table). |
| `PORTAL_API_KEY` | **Required.** The API key the portal sends as `X-Api-Key` on every gateway call; its role's policy (`SWAROG_PORTAL_API_POLICY` in `scripts/lib/portal.sh`, pinned by `tools/apikeysctl/src/tests.rs`) names every `lorehubapi::User` op (twenty-six: `lorehub.list`, `lorehub.publicList`, `lorehub.create`, `lorehub.delete`, `lorehub.members`, `lorehub.reviewerCandidates`, `lorehub.addMember`, `lorehub.changeMember`, `lorehub.removeMember`, `lorehub.protect`, `lorehub.setVisibility`, `lorehub.locks`, `lorehub.myLocks`, `lorehub.publicLocks`, `lorehub.users`, `lorehub.publicUsers`, `lorehub.pin`, `lorehub.unpin`, `lorehub.pinned`, `lorehub.activity`, `lorehub.updateDetails`, `lorehub.commitChange`, `lorehub.publicSearch`, `lorehub.setStar`, `lorehub.setWatch`, `lorehub.marks`), every `reviewapi::User` op but `review.reportStatus` (thirty-six, `review.openCounts`, `review.activity` and the `public*` reads among them), `notifications.list`, `notifications.markRead`, `notifications.markAllRead` (not `delete`), `accounts.me`, every `accountsapi::Profile` op (`accounts.updateProfile`, `accounts.listSessions`, `accounts.revokeSession`, `accounts.createPat`, `accounts.listPats`, `accounts.revokePat`), the agent ops `accounts.listAgents`, `accounts.createAgent`, `accounts.disableAgent`, `accounts.enableAgent`, `accounts.deleteAgent` (not `accounts.issueAgentSession`), and every `trackerapi` op (both `auth = "user"` and `auth = "none"` `public*`) except the five CLI-only ops (`tracker.claim`, `tracker.renew`, `tracker.ready`, `tracker.syncDocument`, `tracker.recordStepEvent`), and every `webhooksapi::User` op (ten, `webhooks.sources` to `webhooks.redeliver`; [webhooks](webhooks.md)); `portal/src/gateway/policy_tests.rs` checks that it names every op the portal's gateway client calls. From the environment only; never logged. |

## Client registration

Create the portal's client in the admin's Clients page ([accounts-oidc](accounts-oidc.md)):

- confidential (it gets a secret);
- grants `authorization_code`, `refresh_token` and `token-exchange`;
- audience `swarog` (the default), so the gateway accepts the login token on the lorehub user ops; not
  `LORE_LOGIN_AUDIENCE`, which the gateway refuses;
- redirect URI = `PORTAL_OIDC_REDIRECT_URI`;
- scope `openid` (the only scope the portal asks for).

`scripts/lore-install.sh` creates this client with `accountsctl create-client`, and the API key with `apikeysctl`
(role `lore-portal`), the operator CLI of apikeys: `create-role --name <r> --policy <p>` (an existing role keeps its
stored policy), `set-policy --name <r> --from <shown> --policy <p>` (only while the role still holds `<shown>`) and `create-key --name <k> --role <r> --out <file>` ([lore-deploy](lore-deploy.md)).
The same script also creates the tracker CLI's public client (`ensure_client TRACKER_CLI`) and API key (role
`tracker`, written alone to `/etc/swarog/tracker-cli.key`): [tracker-cli](tracker-cli.md).

Sign-in is the authorization code grant with PKCE S256, `state` and `nonce`; the ID token is checked against the
issuer's JWKS (ES256, issuer, audience = the client id, nonce). The repositories list calls the gateway's `lorehub.list`
with the login access token and `PORTAL_API_KEY`, merged with `lorehub.publicList` when the anonymous client is set (a
failing public list leaves a signed-in user their own list); every loreserver call uses a token exchanged per repository with
`resource` = `PORTAL_LORE_RESOURCE_TEMPLATE` with the repository's hex id in `{id}` (Swarog refuses any
other resource with `invalid_target`), cached per repository id in the session until it or the login token
expires.

## Deploy requirements on loreserver

- `jwt_audience` contains `LORE_AUDIENCE`, the audience of the exchanged tokens ([lorehub](lorehub.md), loreserver
  settings; the Lore CLI also needs `LORE_LOGIN_AUDIENCE` there).
- `[environment.endpoint] user_url` is set, so loreserver answers `RepositoryList` through Swarog's
  `lore.user.v1`.

## Sessions

- The session cookie `portal_session` and the pre-login cookie `portal_login` are `HttpOnly`, `SameSite=Lax`,
  `Path=/`, and `Secure` unless `PORTAL_COOKIE_SECURE` turns it off.
- Sessions live in memory: a restart signs everyone out. Each map (sign-ins in flight, sessions) holds at most
  10,000 entries; a sign-in in flight lives 10 minutes, a session 12 hours idle (`portal/src/session.rs`).
- The access token is refreshed 60 s before it expires. A refresh the issuer refuses with an OAuth error, or answers
  unusably, ends the session; a timeout, an outage, a 5xx, a 429, a 4xx with no OAuth error, or
  `temporarily_unavailable`/`slow_down` keeps it.
- A form sent without a live session is not replayed (the forms that change a file are shown again, Changing files below): after the sign-in the user lands on the form's `back` page when
  the pin forms' check allows it (home or the repository's page), else on the repository's page, else on home
  (`return_page` in `portal/src/auth/routes.rs`).
- Sign-out is a `POST /logout` with the session's CSRF token; it revokes the refresh token and drops the session.
- Every issuer and loreserver call is bounded: 5 s to connect, 10 s for the call.

**Changing files** (`portal/src/browse_edit.rs`, `browse_edit_send.rs`; texts in `edit_action.rs`). On a branch, a signed-in
user with `write` gets New file on a folder, Delete on a file and Edit on a text file of at most 700 KiB; a pinned
revision and a visitor get none. The form names the branch the page read and its head, and its `POST` (CSRF) is held to
both, whatever the default branch is by then.

- **Where it goes.** A new branch with a merge request, the default, is one `review.proposeChange`; the branch being
  viewed is one `lorehub.commitChange`. Both carry the person's own repository token and wait up to 30 s. The id of the
  new branch is made when the form is shown. It stays after a lost answer, "running" and a refusal that is not lasting,
  so the same form sent again goes on with the same change; after a lasting refusal the form shows a new one. A new
  branch starts at the head the person saw, even when the viewed branch has moved since. The suggested branch name is
  free among the listed branches; a new file's empty message, branch name and title are filled at the press, and
  after a refusal follow a changed path unless the person changed them.
- **Edit.** The typed text is laid line by line against the original (`portal/src/line_ends.rs`): a line that stayed keeps
  its own line end, a changed or new one takes the end of the line before it, and the byte order mark stays. A file with
  a carriage return alone is refused, since a browser would change it, and so is a change of a file with mixed line ends
  that moves over 2000 of its lines. Text that was not changed is answered "Nothing to save" and not sent.
- **New and delete.** A new file is saved with LF line ends and may be empty. Delete says which file goes and whether its
  folder is left empty.
- **The branch moved** (a change to the viewed branch). Nothing is sent. The form takes the new head when the file is
  the same there, or for a new file, so a second press never writes over somebody's change.
- **What is typed stays.** Every refusal shows the form again as typed. So does a form sent after the session ended, or
  with the CSRF token of an earlier sign-in, when the browser's `Sec-Fetch-Site` says a page of the portal sent it; it is
  never sent without a new press. The text is only in that answer: the portal stores and logs none of it. Any other form
  without a session goes to the sign-in page. The routes take forms up to 8 MiB, since a form writes a line end with six
  bytes; a larger one is refused without its text. Of the forms without a live session, over all clients, 8 are read at
  once (64 MiB) and each for at most 20 s (a text at the limit, about 2 MiB escaped, at under 1 Mbit/s); past either
  the answer is that of a form that did not arrive.

## Security behaviour

- **Headers.** Every response carries `Referrer-Policy: same-origin` and
  `Content-Security-Policy: default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self'
  https:; object-src 'none'; base-uri 'none'; frame-ancestors 'none'` (`portal/src/main.rs`). A file served by the
  media route has a policy of its own in its place.
- **Sign-in limit.** `POST /login` is limited per client: a token bucket of 5 a second with a burst of 20. Over
  the limit it answers 429 and stores no pre-login entry. An IPv4 address (a v4-mapped one included) is its own
  bucket; an IPv6 address is keyed by its /64 (`portal/src/limiter.rs`).
- **Client address.** The client is the TCP peer unless the peer is in `PORTAL_TRUSTED_PROXIES`. Then the
  `X-Forwarded-For` hops are walked from the right past trusted proxies, and the first untrusted hop is the client;
  when that hop does not parse, or its line is not visible ASCII, the client is the peer. `X-Real-IP` is never
  read.
- **A file's bytes.** `/r/{id}/raw/{*path}` and `/r/{id}/download/{*path}` never serve a type a browser renders or
  runs: raw is `text/plain; charset=utf-8` when the first leaf of the file is UTF-8 with no NUL, else
  `application/octet-stream`, which a download always is, with `Content-Disposition: attachment`; every answer has
  `nosniff`. The right to read is checked when a request starts, and a running transfer is not cut by a sign-out. The
  content address of a path is remembered for 60 seconds (`portal/src/browse_transfer.rs`), apart for each session and
  for the anonymous client, so lost access shows up to 60 seconds later; each request still takes the caller's token,
  which loreserver checks, before a 304 as well. An empty file on a remembered address is the exception: it is
  answered without asking loreserver.
- **Images, audio, video and models.** `/r/{id}/media/{*path}` serves a file inline only when its extension and its
  first bytes both say one of PNG, JPEG, GIF, WebP, WAV, MP3, Ogg, MP4, WebM or GLB (`portal/src/media.rs`; GLB is
  `model/gltf-binary`); anything else, SVG, HTML, PDF and `.gltf` among it, is 415. The answer has that type, `nosniff`, `Cross-Origin-Resource-Policy: same-origin` and
  `Content-Security-Policy: default-src 'none'; sandbox`, a 304 and a 416 as well. Rights are checked as for Raw.
- **Errors.** A repository the user may not read and one that does not exist answer the same "Not found" page; a
  timeout or an unreachable issuer or loreserver answers a retry page. No token or error detail reaches the browser.
- **README and tracker markdown.** A folder's `README.md` (any case) is rendered with pulldown-cmark, its raw HTML escaped. A relative
  link becomes the portal's own `/r/<id>/tree/...` or `/r/<id>/blob/...` page of its target; one that climbs above
  the repository's root becomes plain text. Absolute, scheme, fragment-only and e-mail links stay as written, except
  `javascript:`, `vbscript:` and `data:`, which become `#` (`portal/src/markdown.rs`). Tracker item bodies, comments, and
  documents use `markdown::render_plain`, which keeps the same HTML escaping and script-scheme neutralisation while
  leaving relative links untouched.
- **Empty repository.** A repository whose default branch has no revision shows "This repository is empty", and no
  tree request is made.
- **Link mounts.** The portal never shows content from a linked repository and never calls loreserver with a linked
  partition. A link mounted in the browsed repository is shown as a link only: to that repository's portal page,
  named from the user's repositories list when it is there, or as "Linked from another repository" when the stream
  names no repository. A link under a mount is dropped, and a folder or file under a mount is not found
  (`portal/src/lore/linked.rs`).

## Limits

- The file page shows an image, a player or a 3D model, read at the revision the page shows, for a file the media route
  serves. An image over 32 MiB and a file whose bytes do not match its name keep the "No preview" box with the reason and
  Download.
- **GLB preview.** The page of a `.glb` has a "No preview" box with Download that the viewer script replaces; without
  script it stays. Only that page loads the script, and the page policy is the one of every page. The script asks only the
  media address of the file at that revision: the header by ranges, then the whole file. It checks the file before drawing
  it (`portal/viewer/src/check.ts`) and gives the sizes at which it loads, asks or refuses
  (`portal/viewer/src/limits.ts`). The server does not look inside the model, and its size has no limit on the route.
  The view takes the width of the page with the file's details below it. Where the browser has the Fullscreen API, a Full
  screen button puts the view and its bar on the whole screen.
- **The viewer's script.** `portal/viewer/built/viewer.js` is built from `portal/viewer` (`npm ci && npm run build`,
  committed; `portal/src/viewer_tests.rs` fails when it is stale) and embedded in the binary. It is served at
  `/assets/viewer.<hash of its bytes>.js` with `Cache-Control: public, max-age=31536000, immutable` and
  `Vary: Accept-Encoding`, as gzip to who accepts it; the address of another build is 404. Its licence is at
  `/assets/viewer.LICENSE.txt`, which the script's first line names (`portal/src/assets.rs`).
- Any other file is shown as text when it is at most 1 MiB, valid UTF-8 and has no NUL; otherwise as an asset page with its
  metadata. Fragmented content is walked to its leaves (at most 8 levels); LZ4 and Zstd are decoded; content not stored in
  a form the portal can preview (Oodle, or obliterated) shows "cannot preview".
- Raw and Download stream a file of any size (`portal/src/lore/transfer.rs`), whole or one range, with a strong ETag
  (the content hash and the size), `If-Range`, `If-None-Match` and `HEAD`. Several ranges get the whole file. A file
  obliterated or stored with Oodle, and one that claims 2^63 bytes or more, is refused (501). A read that fails in the
  middle, or a dropped transfer, closes the connection short of its `Content-Length`, so a client sees an incomplete
  download; the journal names the repository and the content address.
- Transfers at once (`Limits::TRANSFERS` in `portal/src/transfers.rs`): 8 for a user over all sessions or for a
  visitor's address (IPv6: its /64), 64 for the portal, 32 of them for visitors. A range or `HEAD` request counts while
  it runs. Another waits up to 10 seconds, at most 16 for one reader and 128 in the portal; past that the answer is 503
  with `Retry-After: 30`. A transfer that moves less than 1 MiB in 60 seconds, or lasts over 6 hours (a visitor's 1
  hour), is dropped and its connection closed. One holds at most 6 MiB of the file, beside the buffers of its
  connection.
- Images on the media route count apart (`Limits::IMAGES`), so that a page's pictures do not wait for downloads: 48 for
  one reader, 128 for the portal, 64 of them for visitors; another waits up to 30 seconds, at most 48 for one reader and
  128 in the portal. One that moves less than 64 KiB in 60 seconds, or lasts over 10 minutes, is dropped. Audio and
  video count as transfers. A visitor's media requests have a rate limit of their own beside the pages': 5 a second with
  a burst of 96 (`Limiter::media`).
- A stopping portal takes no new connection and waits at most 30 seconds for the open requests, then cuts the rest.
- **Reverse proxy.** It must stream answers, not collect them, must not compress or cut them off by a total or write
  timeout under 6 hours, and must close the client's connection when the portal closes its own early. Its stop timeout
  for the portal must be over 30 seconds. Caddy as `scripts/lib/proxy.sh` configures it does all of this with no
  setting (its own default drops a client that takes nothing for a minute, as the portal does), and systemd waits 90
  seconds; `docker stop` waits 10 unless told otherwise, so the exported `compose.yaml` sets `stop_grace_period: 40s`. For nginx: `proxy_max_temp_file_size 0` (or `proxy_buffering off`) and
  `proxy_read_timeout` over 10 seconds. A proxy in front of the portal belongs in `PORTAL_TRUSTED_PROXIES`, else all
  visitors share one address and its 8 transfers.
- Every listing (repositories, branches, one folder level) keeps at most 1,000 entries and says when it was cut. A
  cut folder shows no README past its cut, and a file past the cut answers "This folder is too large to search".
- The revision, compare and Files changed pages show an image pair (every side named PNG, JPEG, GIF or WebP) before and
  after, each at its own revision, loaded when scrolled to, at most 20 pairs a page among the diffed files; an image
  past them is a row that links its file, and a side over 32 MiB says so. No content is read for a pair: sizes come from
  one scan of each folder that holds a side (`portal/src/diff_images.rs`), at most 40 scans a page, within 1 second and
  half the time the page has left; a size not found by then is "unknown". With more than 20 changed files there is no
  binary total, so the new merge request page reads the sizes of the 10 files it names and the Conversation page none.
  Bytes that do not match the name show as a broken image whose file page gives the reason.
- A revision page diffs at most 20 files; the branches page reads ahead/behind for at most 50 branches, counted from
  the fork point and labelled "since fork".
- Lock state is shown read-only: from `lorehub.publicLocks` (the API key alone) when the page was opened with the
  anonymous token (a visitor, or a signed-in user with no grant on a public repository), else from `lorehub.locks`.
  The owner is shown by handle only (a signed-out read gets the handle, never the user id); a lock whose owner has no
  handle shows a bare "Locked".
  Lock and release and per-line attribution are not built.
- Revision authors (history, revision, branches, folder and file pages, a merge request's Revisions tab, the compare
  page) and, on the locks page, a lock owner lorehub sent no handle for are shown by handle: one `lorehub.users` call per
  page for its distinct user ids, with the signed-in user's token; a page opened with the anonymous token calls
  `lorehub.publicUsers` instead, with the API key alone. An id the call does not name, or a failed call, shows
  "unknown user"; the page never fails on it. On the Files tab (the latest-commit bar, folder rows and a file's header) a
  revision's author is its `created_by`, else its `committed_by`: loreserver's `RevisionTree` stream never fills
  `created_by` (History's rows carry it). Tracker SWG-211 asks for the `RevisionInfo` read that would drop the fallback.

Open work: [docs/todo/lorehub.md](../todo/lorehub.md).
