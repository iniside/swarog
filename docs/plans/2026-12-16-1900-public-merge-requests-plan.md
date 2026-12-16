# Public merge requests and locks for signed-out visitors
Version: 2

Priority: next
Area: portal

## Context

Owner, 2026-12-16: "Merge requests i Locks przekierowują niezalogowanego widza na logowanie. Najmocniejszy dowód,
czyli review między agentami, nadal wymaga nagrania po zalogowaniu", then "niezalogowany uzytkownik jak repo jest
publiczne powinien widziec MR".

Outcome: on a public repository (the anonymous client `LOREHUB_PUBLIC_CLIENT_ID` holds `public-viewer` there) a
visitor with no session reads the repository's merge request list, a merge request page (description, reviewers and
their verdicts, comments, timeline, merge box), its revisions and files pages, and the repository Locks page. A signed-in user with no grant on a public repository reads the same pages the same way. A
private or unknown repository answers the one not-found page it answers today.

Excluded: every write (comment, review, resolve, close, reopen, ready, edit, reviewers, viewed marks, lock and
release, new merge request, compare), the cross-repository `/merge-requests` page (its tabs are Review requested,
Mine and All of the caller's repositories, no meaning without a user), `/locks` (My locks), the open-MR count on
the repository tab for visitors, comments on a revision outside a merge request (`review.revisionComments`; the
revision page stays without them for visitors), `review.byMergeRevisions` (the "merged via !n" links on history), account names
for visitors (open item "Account names hidden from visitors", `docs/todo/review.md`), the C# client, Weles,
admindiff and admincheck.

### What exists (research 2026-12-16)

- **Portal mounts.** `portal/src/main.rs:196-225` puts `review_pages`, `revision_comments`, `merge_request_pages`,
  `merge_request_revisions`, `merge_request_files`, `compare_pages`, `merge_request_new` and `locks_pages` behind
  `auth::routes::require_session` (`auth/routes.rs:218-247`, redirect to `/login?next=`). The precedent for public
  pages is the tracker split: each of `tracker_pages`, `tracker_items_pages`, `tracker_item_detail`,
  `tracker_docs_pages` has a GET-only `public_routes()` on `optional_session` (`auth/routes.rs:250-286`, per-IP
  `anonymous_limiter`, `None::<Arc<Session>>` in the extensions) and a `routes()` on `require_session`
  (`main.rs:152-185`). `locks_pages::routes()` (`locks_pages.rs:42-47`) and `merge_request_pages::routes()`
  (`merge_request_pages.rs:47-57`) mix their GET with POSTs.
- **Token choice.** `Repo::open(portal, Option<&Session>, ..)` (`portal/src/lore/browse.rs:168-185`) exchanges the
  user's token and falls back to the anonymous client's on NotFound or with no session; `opened_publicly()`
  (`:189`). `Opened::bearer` (`browse_pages.rs:467-472`) is `None` for a public open, and `Opened::accounts` then
  reads no names (`views.rs:117-134`). `signed_in(portal, None)` renders the signed-out shell (Sign in, no account
  menu, `browse_anonymous_tests.rs:135-144`); `shell::counting` skips a request with no session
  (`shell.rs:89-100`).
- **Locks are ready below the portal.** `Gateway::locks(bearer: Option<&str>, ..)` (`gateway.rs:406-418`) calls
  `lorehub.publicLocks` (`auth = "none"`) for `None`; lorehub asks authz as the anonymous client and clears
  `owner_id` (`modules/lorehub/src/user.rs:406-414`). The locks page already reads that way for a signed-in user
  with no grant (`locks_pages_tests.rs:300-308`). What remains is session use in the handler:
  `row(lock, &session.user_id, ..)`, `holds(held, &session.user_id)` (the Mine tab) and the mount.
- **Merge requests are not.** Every review op is `auth = "user"` (`api/review/api/src/lib.rs:428-699`).
  `Service::readable` / `may_read` (`modules/review/src/service_helpers.rs:27-40,129-137`) ask
  `AuthzQuery::actions` for a `PrincipalKind::User`. Review reads no env var and does not know the anonymous
  client; it `requires` authz, lorehub and accounts (`modules/review/src/lib.rs:326,415-417`) and holds the
  `lorehubapi::Revisions` stub (wire-only, `api/lorehub/api/src/lib.rs:240-270`). The portal's
  `Review<'a> { bearer: &'a str }` (`portal/src/gateway/review.rs:266-275`) cannot call without a bearer;
  `Tracker { bearer: Option<&str> }` with its `public*` route table (`gateway/tracker.rs:21-132`) is the model.
- **What the review reads carry.** User ids: `MergeRequest.author_id`, `Reviewer.user_id`, `ReviewComment.author_id`,
  `MergeRequestView.override_by`, `TimelineEvent.actor_id`, `RevisionComment.author_id`
  (`api/review/api/src/lib.rs:166-392`). Handles are snapshots on the rows, so pages name people without
  `lorehub.users`. Public ops elsewhere drop ids and keep handles (`publicLocks` clears `owner_id`, `publicList`
  sets `last_push_by = None`, tracker `project_for` clears `repository` for `None`).
- **Pages and their reads** (`researcher` map): the MR page reads `review.get`, `review.timeline`, branch heads
  (`Ends::read`, `branch_names.rs:53`), history and diff through `Repo` (`counts`, `merge_box::read` with
  `held`, `lock_rows.rs:85`) and `read_implements` (already `Option` bearer, tracker public op). Revisions reads
  `review.get` and history; files reads `review.get`, the diff, `review.viewedFiles` (per user; the page already
  degrades through `viewed_failed`) and `held`. The repository list reads `review.list` with `Who::All`
  (`review_pages.rs:576-613`). The revision page reads `review.revisionComments` only with a session
  (`revision_comments.rs:64`). Each takes `&Session` today.

Owner, 2026-12-16, after step 3's review: add steps 3b and 3c; no splitproof run at the end (step 9 dropped);
verifyctl only at its basic level (`--fast`).

### Why not extend X

- **Why not open the user ops to `auth = "optional"`.** The rpc macro has `user` and `none`; an op with
  `auth = "none"` takes no identity (`tools/rpc-macro/tests/compile_fail/identity_with_auth_none.rs`). Separate
  `public*` twins are the lorehub and tracker precedent and keep the user ops' contracts untouched.
- **Why not a review-side `public` flag (tracker's shape).** Tracker owns its project row; review owns no
  repository row, and a second flag beside lorehub's `public-viewer` grant would be a second source of truth.
- **Why not review reading `LOREHUB_PUBLIC_CLIENT_ID`.** A second parser of lorehub's config, set on review-svc in
  every profile, and review asking authz about lorehub's client by name. lorehub already answers this question
  inside `repository_locks` (`locks.rs:63-70`).
- **Why not reading `lorehub.*` tables.** Cross-schema read; banned.

### Decisions (proposed, for approval)

1. **lorehub answers "may the anonymous client read this repository"** through one new wire-only method on the
   existing `lorehubapi::Revisions` (`#[retry_safe]`, no `#[http]`): `public_read(repository) -> bool`. Same
   checks as `repository_locks` minus the bridge: malformed id Invalid, no anonymous client `false`, no granted
   row `false`, else authz `actions(Client anonymous, "lorehub", repo)` holds `read`; authz unreachable is
   Unavailable, never `true`. Extending `Revisions` (review's existing lorehub stub, already on lorehub's internal
   edge face) needs no new registry key, stub or `cmd/review-svc` wiring.
2. **Three review twins, `auth = "none"`, read only:** `publicList(repository, state, cursor, limit)` (repository
   required, no author or reviewer filter, `counts` kept), `publicGet(merge_request_id, cursor, limit)`,
   `publicTimeline(merge_request_id, cursor, limit)`; paths under `/review/public/...`. Each runs the user op's own checks and store reads with the access check
   replaced by `Revisions::public_read`; `false` is NotFound with the user op's message, so private and unknown
   answer alike. Each answer clears every user id listed above and keeps handles, bodies, verdicts and the merge
   gate. A `reviewers` timeline row's `detail` names a removed reviewer with no handle by user id
   (`modules/review/src/service.rs:343-344`); live rows hold such ids, so the twin replaces each id token there with
   "unknown user" on read (the write side and the signed-in answer stay as they are). No twin for `viewedFiles`,
   `openCounts`, `rules`, `byMergeRevisions` or `revisionComments`.
3. **The portal picks the op from the token, not from the session.** A page opens the repository with
   `Repo::open(portal, session, ..)` first; `opened_publicly()` selects the public twin and `None` bearer, else
   the user op with the session's token. A signed-in user with no grant on a public repository therefore reads
   through the public ops, as locks and browse do today.
4. **Routes.** Each module gets a GET-only `public_routes()` on `optional_session` (mounted only when
   `config.public_client` is set, else on `require_session`, as browse is in `main.rs:140-146`); its POSTs stay in
   `routes()` on `require_session`. Public GETs: `/r/{id}/merge-requests`, `/r/{id}/mr/{mr}`,
   `/r/{id}/mr/{mr}/revisions`, `/r/{id}/mr/{mr}/files`, `/r/{id}/locks`. Every per-repository read a page makes
   (locks through `lock_rows::held`, `viewedFiles`) also follows `opened_publicly()`, so a signed-in user with no
   grant never gets a partial page from a user op's NotFound.
5. **Signed-out rendering** draws no form and no CSRF token: no comment boxes, review, close, reopen, ready, edit,
   reviewers, override, viewed toggles, lock or release, and no Mine tab on Locks. The signed-out shell shows Sign in.
   People are named by the handle snapshot; an empty handle is "unknown user", never an id prefix. With no session
   nothing compares an id with an empty viewer id: no lock is "(you)", the visitor is never the author (`may()`,
   `merge_request_pages.rs:606-608`; `is_mine`, `lock_rows.rs:93`).
6. **Mockups.** One new `UILayout/portal/merge-request-anon.html` (the MR page signed out: Sign in in the shell, no
   forms, a "Sign in to review" line where the review box sits); the list, revisions, files and locks pages reuse their
   signed-in mockups without write actions, the precedent of the docs page (mockup inventory line 67). Republished to
   its claude-artifacts copy.

## Steps

### Step 1 (SWG-114): lorehub Revisions::public_read [core-implementer, opus, medium]

(a) `api/lorehub/api/src/lib.rs` (`Revisions`), `modules/lorehub/src/revisions.rs` (`LorehubRevisions` gains the store,
`AuthzQuery` and `public_client`), `modules/lorehub/src/lib.rs` (`wire()`, `:369`), `modules/lorehub/src/locks.rs`
(share the access check), `modules/lorehub/src/conformance.rs` and `tools/conformance/src/policy.rs` (a
`lorehub.publicRead repository` row, CapCase and probe as `lorehub.defaultBranch`, `policy.rs:293,2568`),
`modules/review/src/tests.rs` (`FakeLore` implements the new method, `:303`), lorehub tests. (b) Review's public ops
depend on it. (c) Decision 1; the access check of `repository_locks` (`locks.rs:45-71`, on `LorehubUser`) becomes
one free helper both call, so the two answers cannot drift. Tests in `modules/lorehub/src/tests`:
true for a granted public repository; false for a private one, an ungranted (pending) row, an unknown id and no
anonymous client configured; Invalid for a malformed id; Unavailable when authz is down (a stub answering Unavailable).
Verification: `cargo test -p lorehub`, `cargo test -p review --no-run`, `cargo build -p review-svc -p lorehub-svc -p server`.

### Step 2 (SWG-115): review public read ops [core-implementer, opus, medium]

(a) `api/review/api/src/lib.rs` (three ops, Decision 2), `modules/review/src/service.rs`, `service_helpers.rs`
(`readable`/`may_read` gain a public variant over `Revisions::public_read`), `timeline_store.rs` callers, a new
`public_reads_tests.rs`. (b) The portal steps call these ops. (c) The
user op and its twin share one body with an access enum (user principal or public), so checks and paging never fork;
the id clearing is one function applied to each answer type. `list` with an empty repository is Invalid on the twin.
Tests: each twin answers a public repository's data with every user id empty and handles kept; a reviewer removed
after their handle was cleared, read through `publicTimeline`, leaves no id in `detail`; NotFound for a private
and an unknown repository with the same message; `publicList` with an empty repository Invalid; a Revisions stub
answering Unavailable makes each twin Unavailable. Verification: `cargo test -p review`, build `review-svc` and
`server`.

### Step 3 (SWG-116): register the public review ops [core-implementer, sonnet, medium]

(a) `modules/apikeys/src/lib.rs` `DEV_CLIENT_POLICY`, `scripts/lib/portal.sh` `SWAROG_PORTAL_API_POLICY`,
`tools/splitproof/src/tracker_checks.rs` `PORTAL_POLICY`, `opscatalog/src/generated.rs` (regenerated),
`tools/conformance/src/policy.rs` entries for every input field of the three ops with `review::conformance` probes
(`modules/review/src/conformance.rs`, driven with no identity, as lorehub's `conformance_public_locks_*`; the probe
`Service` gets a `Revisions` answering every call Unavailable beside `DownAuthz`, since `Service::revisions()`
panics unset, `service.rs:56-58`). (b) The
gateway refuses an op no key policy names; conformance is red for an unlisted field. (c) Each new op sits beside its
user twin in every list. Goldens and baselines are not blessed here (final step). Verification:
`cargo test -p apikeys -p review`, `cargo run -p conformancecheck` reading only the new rows' outcome.

### Step 3b (SWG-125): apikeysctl CLI-routes test covers signed-in ops only [core-implementer, sonnet, medium]

(a) `tools/apikeysctl/src/tests.rs` (`the_tracker_cli_routes_match_the_contract_bindings`, ~:454). (b) Red since step 2: the
test requires `tools/tracker-cli/src/routes.rs` to route every `reviewapi::User` op, and the three public twins are not
routed (owner, 2026-12-16: the CLI always signs in and has no use for them). (c) The test compares only the ops bound
with `auth != "none"`; the public ops stay out of the CLI. The test must still fail when a user op is missing from the CLI
routes. Verification: `cargo test -p apikeysctl`.

### Step 3c (SWG-126): splitproof reads the portal policy from portal.sh [core-implementer, sonnet, medium]

(a) `tools/splitproof/src/tracker_checks.rs` (`PORTAL_POLICY`, ~:51-58), its use at ~:436. (b) The hand copy of
`SWAROG_PORTAL_API_POLICY` (`scripts/lib/portal.sh:150`) has drifted (8 tracker ops missing) and nothing checks it
(owner, 2026-12-16). (c) splitproof reads the value from `scripts/lib/portal.sh` at build time (`include_str!` plus the
one-line shell-assignment parse the apikeysctl test uses; one shared parser, not a second copy), and the hand list is
deleted. A unit test pins that the parsed list is non-empty and holds a known op from each module prefix. No splitproof run
(owner: no splitproof at the end of this plan). Verification: `cargo test -p splitproof` (unit tests only), `cargo build -p splitproof`.

### Step 4 (SWG-117): portal Locks page for visitors [core-implementer, sonnet, medium]

(a) `portal/src/locks_pages.rs` (split `public_routes()` with GET `/r/{id}/locks`; `routes()` keeps the two POSTs and
`/locks`), `portal/src/main.rs`, `portal/src/locks_pages_tests.rs`. (b) Needs no backend change; independent of
steps 1-3. (c) The handler takes `Extension<Option<Arc<Session>>>`, passes `session.as_deref()` to `open_counting`
and `bearer`; with no session there is no Mine tab and no release control. Tests: a visitor on a public repository
gets 200 with locks read through `lorehub.publicLocks`, no `/locks/release` or `/locks/lock` form, no owner id and no
"(you)" on any row;
private and unknown give the one not-found page; `/locks` and both POSTs still redirect to `/login`; with no
anonymous client configured `/r/{id}/locks` redirects. Verification: `cargo test -p portal locks`.

### Step 5 (SWG-118): portal review client without a bearer [core-implementer, sonnet, medium]

(a) `portal/src/gateway/review.rs` (`Review { bearer: Option<&str> }` with a public route table for the three ops, as
`gateway/tracker.rs`; write ops with `None` answer Unauthorized before any call), every `gateway.review(..)` caller
(`Some(token)`), `portal/src/fake_gateway/review.rs` (the four public routes recording bearer and path). (b) Steps
7-8 call it. (c) Tests in `gateway/review` tests: `None` reaches `/review/public/...` with no Authorization header,
`Some` the user path; a write with `None` makes no call. Verification: `cargo test -p portal gateway`.

### Step 6 (SWG-119): signed-out merge request mockup [mockup-implementer, sonnet, medium]

(a) `UILayout/portal/merge-request-anon.html`, `UILayout/portal/README.md`,
`docs/design/2026-12-12-0000-lore-portal-mockup-inventory.md`, the claude-artifacts copy of the Lore portal
mockups. (b) Step 7 implements against it. (c) Decision 6; copied from `merge-request.html` with the signed-out shell of
`repo-files-anon.html`. Verification: opens in a browser; the artifact republished.

### Step 7 (SWG-120): merge request page for visitors [core-implementer, opus, medium]

(a) `portal/src/merge_request_pages.rs` (`public_routes()` with GET `/r/{id}/mr/{mr}`; `read_merge_request`,
`view`), `portal/src/branch_names.rs` (`Ends::read`), `portal/src/merge_box.rs` (`read`), `portal/src/lock_rows.rs`
(`held` takes the opened repository's bearer, `:90`), `portal/src/merge_request_panel.rs`,
`portal/src/templates/merge-request.html`, `portal/src/main.rs`,
`portal/src/merge_request_pages_tests.rs` (or a new `merge_request_anonymous_tests.rs`). (b) Needs steps 2, 5 and 6.
(c) Decisions 3-5: `&Session` parameters become `Option<&Session>`; the repository opens first and its
`opened_publicly()` picks `publicGet`/`publicTimeline`. Tests: a visitor reads a public MR (title, description,
reviewer verdicts, comments, timeline) through the public ops with no bearer and the page holds no `<form` and no
`csrf`, and the visitor is not taken for the author; a signed-in user with no grant reads it the same way, with no
partial-page mark; private and unknown give the one not-found page; the
POST routes still redirect. Verification: `cargo test -p portal merge_request`.

### Step 8a (SWG-121): revisions and files pages for visitors [core-implementer, sonnet, medium]

(a) `portal/src/merge_request_revisions.rs`, `portal/src/merge_request_files.rs` (`public_routes()` with their GETs;
`viewedFiles` and the viewed toggles only for a repository not opened publicly; `held` with the opened bearer),
`portal/src/main.rs`, their tests. (b) Same pattern as step 7, which lands `read_merge_request` with
`Option<&Session>`. (c) Tests per page: a visitor gets 200 through `review.publicGet` with no bearer and no form; a
signed-in user with no grant makes no `review.viewedFiles` call and the page is not marked partial; private and unknown
give the not-found page. Verification: `cargo test -p portal merge_request`.

### Step 8b (SWG-122): repository merge request list for visitors [core-implementer, sonnet, medium]

(a) `portal/src/review_pages.rs` (`public_routes()` with `/r/{id}/merge-requests` only; `in_repository` and its row
rendering without `me`), `portal/src/main.rs`, the `review_pages` tests. (b) Last portal page; `/merge-requests`
stays behind the session. (c) The list reads `review.publicList` when the repository opened publicly. Tests: a visitor
gets the open and merged lists through `review.publicList` with no bearer and no New merge request button; private and
unknown give the not-found page; `/merge-requests` still redirects. Verification: `cargo test -p portal review_pages`.

### Step 10 (SWG-124): goldens, docs and gates [core-implementer, sonnet, medium]

(a) `docs/reference/public-api-baseline/reviewapi.txt` and `lorehubapi.txt`,
`docs/reference/contract-golden/contracts.txt`, `tools/conformance/input-fields.golden.tsv` (bless, diffing that
only the planned rows changed), `.claude/rules/domain-modules.md` (review: the public twins; lorehub:
`public_read`), `docs/reference/lorehub.md` and the portal reference (signed-out pages), `docs/todo/review.md`. (b)
Once, at the plan's end. (c) Reviewed by `proof-auditor`. Verification: `cargo run -p verifyctl -- --fast`.
