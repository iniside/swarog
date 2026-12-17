# LoreHub home: recent activity, pinned repositories and reviewer columns
Version: 3

Priority: next
Area: lore

## Context

Owner, 2026-12-17: "Nasz panel home wyglada teraz mega pusto. brakuje chociazby recent activiets i pinned
repositoeries. [...] W repo pracuja glownie agenci teraz, wiec przydaloby sie pewnie pokazac ich aktywnosc na home."

Outcome: the portal home (`portal/src/home_pages.rs`, `portal/src/templates/home.html`) gains the panels its mockup
`UILayout/portal/index.html` already draws: **Recent activity in your repositories** and **Pinned repositories**. It
also gains the **Other reviewers** column (review panel) and the **Reviewers** and **Merge** columns (own merge
requests panel). Activity rows say when the actor is an agent and whose agent it is, and the panel filters All /
Agents / People.

Owner decisions (2026-12-17, closed):
- **No new `activity` module** ("troche to smierdzi jakims overengeering"). The feed reads the two stores that
  already hold the facts: `lorehub.events` (pushes and branches; `modules/lorehub/src/lib.rs:187`, 90-day prune) and
  `review.timeline_events` (merge request events; `modules/review/src/lib.rs:203`). Each owner adds one user op; the
  portal merges the two by time.
- **Every agent with its owner** is labelled, other people's agents included, with an Agents/People filter.
- **Pins are a lorehub table** with pin and unpin ops. With no pins, the panel shows the recently pushed repositories.
- **`review.list` rows are extended** with reviewers and merge readiness. There is no `review.get` per row.

Excluded: a new module, any column added to an existing table (see below), the reviewer and merge columns on the
`/merge-requests` and repository list pages (`Row` carries the fields, but only `home.html` renders them), revision
sizes ("412 MB" in the mockup: no event carries a size), lock and repository-registration events in the feed, the C#
client, Weles, admindiff and admincheck.

### Mechanism change against what the owner was shown

The owner was told that agent attribution would be an `on_behalf_of` column written at ingest. Research found that
an added column on `lorehub.events` or `review.timeline_events` trips `ADDED_COLUMNS` / `refuse_stale_tables`
(`modules/lorehub/src/lib.rs:577`, `modules/review/src/lib.rs:230`). The live host would then refuse to boot, and
module `migrate` may not alter tables (`.agents/shared/core-rules.md` **No Dual-Write, No Topology Branch, Wipe**;
archcheck flags `ALTER TABLE … ADD COLUMN`, `tools/archcheck/src/tests.rs:1605`). Resolving at write time would
also put an accounts call in front of every bridge reconcile, which holds a repository row lock
(`modules/lorehub/src/reconcile.rs:206`).

This plan therefore resolves agents **at read time**. Each activity op calls `accountsapi::Agents::parents_of`
(`api/accounts/api/src/lib.rs:373`, wire-only, `#[retry_safe]`, at most `MAX_LOOKUP_IDS` = 256) once per page for
the page's actor ids, and resolves handles once through `Directory::users_by_id`. The label is always current,
nothing is added to existing tables, and the write path is untouched. The owner's shape (every agent plus its owner,
and the filter) is unchanged.

There is one difference from write time. `parents_of` leaves out ids that are no longer users, and a parent's delete
deletes its agents. So once an agent (or its owner) is deleted, its old rows cannot be labelled any more. Such rows,
and every row while accounts is unreachable, carry the actor kind `unknown`, never `person` (invariant 3).

Agents push under their own user: `tracker agent session … --lore-client` mints the agent's own Lore session
(`docs/reference/tracker-cli.md:60-64,415`). So `lorehub.events.actor` is the agent's id, and `parents_of` labels it. The only new schema is one new table and new indexes, all create-only through
`lifecycle::Ddl` (`core/lifecycle/src/ddl.rs`). **This plan needs no forward migration.**

### Overlap (why not extend / depend on X)

- **notifications inbox** (`modules/notifications`, `portal/src/gateway/inbox.rs:64`): it is per recipient (only
  merge requests the caller takes part in, never the actor) and has no push or branch rows. It cannot be a
  repository-wide feed. The portal reuses only its day grouping (`portal/src/notifications_pages.rs:173-180,278-290`,
  `day_label` in `portal/src/pages_history.rs:98`).
- **audit** (`modules/audit`, `audit.log`): it holds every payload, but it is an operator ledger with no per-user
  readability filter. A user-facing read is not its job.
- **tracker.commits** (`modules/tracker/src/commits.rs`): it has agent trailers, but it is scoped per project, it is
  declared metadata, and it needs N calls. `lorehub.events` holds the verified pusher.
- **`review.timeline`** (`portal/src/gateway/review.rs:464`): it reads one merge request. The new op reads the same
  table across the readable repositories.
- **accounts per-user state** (`accounts.users.profile_name`): repository ids would leak a lorehub concept into
  identity. lorehub owns the repository and its readable listing (`api/lorehub/api/src/lib.rs:295`), and a pin row
  cascades with the repository row.

### Verified against the code (2026-12-17)

- `lorehub.events` is written only by `event_log::record` (`modules/lorehub/src/event_log.rs:35`), in the transaction
  that emits the event.
  - `actor` is an accounts user id or `client:<id>`, never a handle (`reconcile.rs:502,543,561,634`,
    `service.rs:453`).
  - `summary` is the whole event payload (`api/lorehub/events/src/lib.rs:185-201`). `revisions[].committed_by` and
    `created_by` are declared Lore metadata and must not be shown as the actor.
  - Indexes: `events_at_idx(at)`, `events_repository_at_idx(repository, at)` and a partial branch index
    (`lib.rs:292-297`).
  - The table has no FK to `repositories`. Admin reads add `EXISTS (… r.granted)` (`admin_reads.rs:17`).
- lorehub's readable set, paged to the end: `readable_repositories` (`modules/lorehub/src/locks.rs:120`, used by
  `my_locks`). It returns `None` for "every repository" and otherwise the ids, which are bound as `= ANY(bytea[])`
  (`LockScope.repositories`). `Service::readable` (`service.rs:280`) reads one page only and is not used here.
- lorehub `requires()` is `["authz","accounts"]` (`lib.rs:270`). `init` already requires `Directory`.
  `cmd/lorehub-svc/src/lib.rs:20-28` stubs accounts with `accountsrpc::remote_factories()`, which includes
  `agents_rpc` (`api/accounts/rpc/src/lib.rs:54-61`).
- lorehub has no `user.deleted` subscription. Pins would make it the twelfth domain subscriber. Party's pattern
  (delete in the delivery tx plus a permanent tombstone, `modules/party/src/lib.rs:187,326`) fits a small table.
  `unregister` deletes the repository row, and child tables cascade (`lib.rs:157-178`).
- `review.timeline_events` has no `repository` column. Its only index is `(merge_request_id, created_at, id)`
  (`modules/review/src/lib.rs:404`).
  - Insert sites: `modules/review/src/timeline_store.rs:29,52,72`.
  - `pushed` rows carry an empty `actor_handle` (`store_merge_checks.rs:141`).
  - User purge nulls `actor_id` and blanks the handle (`store_purge.rs:139,202`).
- `review.list` with an empty repository reads every readable repository through `readable_repositories`
  (`modules/review/src/service_helpers.rs:71`, `public_reads.rs:20`, `store.rs:36`). `None` means every repository.
  An unregistered repository's merge requests stay until the `user-purge` fire drains them. Until then
  `review.purged_repositories` (`modules/review/src/lib.rs:172`, checked at `store.rs:265`) marks them.
- `merge_allowed` is computed only in `get_as` (`public_reads.rs:70`). It needs a `may_write` authz check per reviewer
  (`writing_reviewers`, `:124`), plus `approvals_at_head` and `merge_blockers` (`rules.rs:74,95`, pure functions).
  `override_head` is not in `MR_COLUMNS`.
- The `MergeRequest` struct (`api/review/api/src/lib.rs:167`) is shared by `list`, `publicList`, `create` and
  others. The public twins clear user ids in `without_user_ids` (`public_reads.rs:133-173`). Additive fields use
  `#[serde(default)]` (precedent `merge_revision`).
- Portal:
  - `home()` is one `tokio::join!` and a failed read is `None` (`portal/src/home_pages.rs:96-135`).
  - Tests are string checks against `FakeGateway` (`portal/src/home_pages_tests.rs`).
  - The badge mapping is `reviewer_row` (`portal/src/merge_request_pages.rs:361-368`, private).
  - The repository head is shared by every repository tab (`portal/src/templates/repo.html:30-40`).
  - Small POST plus back redirect: `portal/src/lock_release.rs:37-146`.
  - CSRF check: `csrf_ok` (`portal/src/manage_pages.rs:247`).
  - The agent label markup is in `portal/src/templates/tracker-item.html:102`.
  - The fake route `/review/merge-requests/{id}/{op}` (`portal/src/fake_gateway/review.rs:717`) swallows paths of that
    shape.

## Invariants

1. An activity row is shown only for a repository the caller may `read` now. A row of an unregistered repository
   never shows: lorehub checks for a granted row, and review checks for no `review.purged_repositories` row.
2. An activity op returns a fixed view, never the raw `summary` and never Lore's declared `committed_by` or
   `created_by` as the actor. The actor is the verified pusher (lorehub) or the op caller (review).
3. Each activity row carries `actor_kind`:
   - `agent`, with the owner's handle;
   - `person`;
   - `unknown`, when the accounts lookup failed or the actor is no longer a user.

   A failed lookup never fails the op. A row is never marked `person` without a successful lookup. The portal's Agents
   and People filters leave out `unknown` rows (All shows them) and note when the window holds any.
4. The review state on a list row and `get` come from one function in `modules/review` (writers, approvals,
   blockers, override), so they cannot disagree. The shared `MergeRequest` struct gains no field.
5. `publicList` never computes or carries the review state.
6. A pin needs `read` on the repository. The pinned list shows only repositories the caller still reads. A user has
   at most `MAX_PINS` = 20 pins, counted under a per-user advisory transaction lock.
7. A deleted user's pins are gone in the `user.deleted` delivery tx, and a permanent tombstone makes a later `pin` by
   that id NotFound. An unregistered repository's pins cascade with its row.
8. Every new table and index is create-only through `Ddl`. No existing table gains a column. lorehub gets no new
   index: the activity read walks `events_at_idx(at)` backwards, with `id` as the tiebreak.
9. A home panel whose read fails shows its own "unknown" state and never fails the page.

## Steps

### Step 1 (SWG-174): Mockups for agent activity, pins and the home states [mockup-implementer, opus]

(a) Files:
- `UILayout/portal/index.html`:
  - Activity rows with the agent label (`<b>handle</b> <span class="badge plain">agent</span> <span class="dim small">of
    owner</span>`, the `tracker-item.html:102` vocabulary). At least one agent push, one agent approval and one agent
    merge.
  - An All / Agents / People segmented control in the activity panel head.
  - An Unpin control on pinned rows.
  - A "Recently pushed" variant of the pinned panel for a user with no pins.
  - The empty and unknown states of both new panels.
- `UILayout/portal/repo-files.html` (the shared repository head): a Pin / Unpin button beside "N branches". The
  signed-out page `repo-files-anon.html` has none.
- `UILayout/portal/README.md`: the Home and repository-head rows.

(b) The mockup is the spec for steps 6 and 7 (`mockup-implementation` skill), so it goes first.

(c) Design-system primitives only (`UILayout/design-system/components/bundle.css`). The day headings follow the
portal's `day_label` ("Today · 17 Dec 2026"), so the mockup and portal agree. The claude-artifacts copy is
republished only when the owner says so (no push for now, owner 2026-12-17).

### Step 2 (SWG-175): lorehub pinned repositories [core-implementer, opus]

(a) Files:
- `api/lorehub/api/src/lib.rs`: three user ops on `trait User`, each `#[http(..., auth="user")]`:
  - `pin(repository)` and `unpin(repository)`, both idempotent (`#[retry_safe]`).
  - `pinned() -> RepositoryPage`: the same row shape as `list`, pin order newest first, at most `MAX_PINS`.
- `modules/lorehub/src/lib.rs`: `SCHEMA_DDL` adds two tables:
  - `lorehub.pinned_repositories(user_id text, repository bytea REFERENCES lorehub.repositories(id) ON DELETE
    CASCADE, pinned_at timestamptz, PRIMARY KEY (user_id, repository))`;
  - `lorehub.purged_users(user_id text PRIMARY KEY)`.
- A new `modules/lorehub/src/pins.rs` plus its tests.
- The `user.deleted` subscription (Genesis, `lorehub.user-deleted.v1`) in `lib.rs`.

(b) This is the only schema step, and it stands alone. Steps 6 and 7 read it.

(c) How:
- `pin`:
  - Checks `read` through the existing authz path (without it, NotFound, as `members` does).
  - Takes `pg_advisory_xact_lock` on the user id.
  - Refuses a tombstoned user (NotFound) and a twenty-first pin (Invalid `PIN_LIMIT`).
  - Inserts `ON CONFLICT DO NOTHING`.
- `unpin` deletes and answers Ok for an absent row.
- `pinned` reads the pins joined to granted rows, keeps the ones `readable_repositories` (`locks.rs:120`) allows (all
  of them for `None`), and reuses `list`'s row builder (description, last push, pusher handle, lock count).
- The `user.deleted` handler deletes the user's pins and inserts the tombstone in the delivery tx (party shape).
- `requires()` is unchanged, since accounts is already required.
- Tests (revert-and-fail bar):
  - pin without `read` is NotFound;
  - the twenty-first pin is refused;
  - an unregister cascades the pin;
  - `user.deleted` removes pins and a later pin is refused;
  - `pinned` drops a repository the caller lost `read` on.

### Step 3 (SWG-176): lorehub.activity [core-implementer, opus]

(a) Files:
- `api/lorehub/api/src/lib.rs`:
  - `activity(cursor, limit) -> ActivityPage { items, next }` on `trait User`, `#[http(..., auth="user")]`,
    `#[retry_safe]`.
  - `ActivityEvent`, with these fields:
    - `repository`, `repository_name`;
    - `kind` (`pushed`, `branch_created`, `branch_deleted`);
    - `branch_name`, `at`;
    - `actor_id`, `actor_handle`, `actor_kind` (`agent`, `person`, `unknown`), `agent_of_handle: Option`;
    - `revision_number`, `revision_count`, `revisions_truncated`;
    - `message`: the first line of the newest revision message.
- New files `modules/lorehub/src/activity.rs` and `activity_tests.rs`.
- `modules/lorehub/src/lib.rs`:
  - `init` requires `dyn accountsapi::Agents` (`agents_rpc::REGISTRY_KEY`, the tracker shape at
    `modules/tracker/src/lib.rs:241`). There is no new index (invariant 8).

(b) This step needs nothing from step 2. Step 6 renders it.

(c) How:
- The query keeps only the three topics, filters to `readable_repositories` (`locks.rs:120`; `ANY(bytea[])`, or no
  filter for `None`) plus `EXISTS granted` (invariant 1), and uses an opaque `(at, id)` keyset cursor, newest first.
- `limit` is between 1 and 50.
- The fixed view is built from `summary` (invariant 2).
- Once per page, `parents_of` runs on the distinct actor ids that are not `client:` ids, and one `users_by_id` runs for
  actors plus parents. Both failures degrade to `unknown` (invariant 3). An actor that `users_by_id` does not return
  is `unknown`.
- Tests:
  - an unreadable repository's event is absent;
  - an unregistered repository's event is absent;
  - an agent's push is `agent` with its parent's handle, and a human's push is `person`;
  - accounts down answers every row as `unknown`;
  - a deleted actor is `unknown`;
  - the cursor pages without a gap or a duplicate at an equal `at`.

### Step 4 (SWG-177): review.activity [core-implementer, opus]

(a) Files:
- `api/review/api/src/lib.rs`: `activity(cursor, limit) -> ReviewActivityPage` (`#[http]` under `/review/activity`,
  `#[retry_safe]`). `ReviewActivityEvent` carries:
  - `merge_request_id`, `number`, `title`, `repository`;
  - `kind` (`opened`, `ready`, `reviewed`, `merged`, `closed`, `reopened`, `overridden`);
  - `verdict` (from `detail` for `reviewed`);
  - `actor_id`, `actor_handle`, `actor_kind`, `agent_of_handle: Option`, `at`.
- New files `modules/review/src/activity.rs` and `activity_tests.rs`.
- `modules/review/src/lib.rs`:
  - `init` requires `Agents`. `cmd/review-svc` already stubs accounts (`cmd/review-svc/src/lib.rs:20-34`).
  - A create-only index `review.timeline_events_activity_idx (created_at DESC, id DESC)`.

(b) This step is independent of steps 2 and 3. It is the merge request half of the panel.

(c) How:
- The query joins `merge_requests` for the repository filter (from `readable_repositories`, as `list_as` does), drops
  merge requests of a repository in `review.purged_repositories` (invariant 1, also when the readable set is `None`),
  keeps
  the listed kinds (`edited`, `reviewers`, `resolved` and `pushed` are left out; pushes come from lorehub), and uses
  an `(created_at, id)` keyset, newest first.
- `limit` is between 1 and 50.
- Blank handles (a `pushed` row or a purged actor) are resolved through `Directory` on the same call as the parents.
  A purged actor stays blank.
- There is no public twin.
- Tests:
  - an unreadable repository's event is absent;
  - an unregistered repository's event is absent before the purge fire, with read on every repository;
  - an agent's approval is `agent` with its parent;
  - accounts down gives `unknown`;
  - the keyset is correct at an equal `created_at`.

### Step 4b (SWG-185): Shared actor labels in accountsapi [core-implementer, opus]

(a) Files:
- `api/accounts/api`: one pure helper in `actor_labels.rs`, re-exported from the crate root. Its input is the page's actor ids, the `parents_of` answer and the `users_by_id` answer (each `Option`, `None` = the lookup failed). Its output is one label per id, made of:
  - an `ActorKind` enum (`Agent`, `Person`, `Unknown`), with no wire strings;
  - the handle;
  - the owner's handle.
- `modules/lorehub/src/activity.rs` and `modules/review/src/activity.rs`: drop their local `Labels` / `labels` logic, call the helper, and map `ActorKind` to their own contract's `ACTOR_*` constants. Those constants stay where steps 3 and 4 put them (`api/lorehub/api`, `api/review/api`).
- `api/review/api/src/lib.rs`: the limit-0 doc names `DEFAULT_PAGE_LIMIT` (review finding 3 on !87).

(b) This step comes before step 5 and the portal steps.
- Owner, 2026-12-17, after the !87 review: "ok to tak zrob", meaning extract the duplicated invariant 3 rule into one place.
- After the !88 review the owner chose variant A ("zrobmy A"). The rule is single-sourced as an enum. The wire strings stay each contract's own vocabulary, because archcheck 5b forbids a contract crate depending on another (`tools/archcheck/src/main.rs:1204`).

(c) How:
- Behaviour and wire strings are unchanged.
- The helper has unit tests for every branch: agent, person, deleted user, client id, missing actor, parents lookup down and users lookup down.
- `accountsapi` holds no actor-kind strings, and there are no pinning tests or test-only `accountsapi` dependency in `lorehubapi` / `reviewapi`.
- The existing lorehub and review activity tests stay green unchanged.
- No module imports another module.
- Basic tests only (owner): `cargo test -p accountsapi -p lorehub -p lorehubapi -p review -p reviewapi` and `cargo run -p archcheck`, one at a time.

### Step 5 (SWG-178): Review state on review.list rows, on request [core-implementer, opus]

(a) Files:
- `api/review/api/src/lib.rs`:
  - `list` gains a request flag `with_review_state: bool` (`#[serde(default)]`).
  - `MergeRequestPage` gains `review_states: Vec<ListReviewState { merge_request_id, reviewers: Vec<Reviewer>,
    approvals, merge_allowed }>`, filled only when the flag is set.
  - `MergeRequest` and `MergeRequestView` are unchanged (invariant 4). The full `Reviewer` type is reused, with no
    summary twin.
- `modules/review/src/public_reads.rs`: one function, used by both `get_as` and `list_as`, that computes writers
  (today's private `writing_reviewers`, `:124`), `approvals_at_head`, `merge_blockers` and the override for a set of
  merge requests. `get_as` calls it with one merge request.
- `modules/review/src/store.rs`: one batch reviewer read for a page's ids, and `override_head` in the page query.
- Tests.

(b) This step is independent of steps 3 and 4. Step 7 renders it.

(c) How:
- Without the flag, `list` does exactly what it does today: no extra reads and no authz calls, which covers the
  `/merge-requests` pages and `tracker mr list`. Only home sets the flag.
- With the flag:
  - one `reviewers WHERE merge_request_id = ANY(…)` read;
  - the rules per distinct repository;
  - `may_write` deduplicated per `(reviewer, repository)` and buffered at 16;
  - then the shared function per row.
- `publicList` has no flag (invariant 5).
- Tests:
  - for one merge request, `list` with the flag and `get` agree on `reviewers`, `approvals` and `merge_allowed`, for a
    reviewer who lost write and for an override at the head;
  - without the flag, `review_states` is empty and no authz write check runs (counted on a fake `AuthzQuery`);
  - `tracker mr list` (`tools/tracker-cli/src/mr.rs`, by key) still parses.

### Step 6a (SWG-179): Portal gateway, fakes and the day fold [mockup-implementer, opus]

(a) Files:
- `portal/src/gateway.rs`: `activity`, `pinned`, `pin`, `unpin`.
- `portal/src/gateway/review.rs`: `Review::activity`, the `with_review_state` flag on `list`, and `review_states`
  with `#[serde(default)]`.
- `portal/src/fake_gateway.rs` and `fake_gateway/review.rs`: `/review/activity/list` is registered before the
  `{id}/{op}` catch-all (`fake_gateway/review.rs:717`), each new route has a `*_status` knob, and the fake `list`
  answers `review_states` when the flag is set.
- The `Day` / `days()` fold of `portal/src/notifications_pages.rs:173-180,278-290` is lifted into
  `portal/src/pages_history.rs` beside `day_label`, and notifications uses it from there.
- `portal/src/gateway_tests.rs`: request bodies of the new calls.

(b) The plumbing comes first so that step 6b is only the page. It depends on the contracts of steps 2 to 5.

(c) A wrapper only, with no rendering. The notifications page tests stay green unchanged, which proves the lift.

### Step 6b (SWG-180): Activity and pinned panels on home [mockup-implementer, opus]

(a) Files: `portal/src/home_pages.rs`, `portal/src/templates/home.html`, `portal/src/home_pages_tests.rs`.

(b) This step comes after 6a and before step 7, which adds forms to the same template.

(c) How:
- `home()` joins `lorehub.activity(limit 30)`, `review.activity(limit 30)` and `pinned`.
- It merges the two activity lists by time, newest first, and keeps 30 rows grouped by day.
- `?activity=agents|people` filters the merged rows. `unknown` rows stay under All only, and a note says when any are
  left out (invariant 3).
- With no pins, the panel falls back to the first page of `lorehub.list`, sorted by last push and titled "Recently
  pushed". Open counts come from one `review.openCounts` call (`open_counts`, `portal/src/browse_pages.rs:419`).
- Each read fails alone (invariant 9). One failed activity source shows the other source and marks the panel partial.
- Tests:
  - an agent row shows the agent label and its owner;
  - each filter keeps only its kind, and `unknown` shows only under All, with the note;
  - one failed source;
  - pins, and the fallback with no pins;
  - `panel_calls` filters on path, so the existing limit-10 assertions (`home_pages_tests.rs:100,140`) hold.

### Step 7 (SWG-181): Reviewer columns and Pin / Unpin forms [mockup-implementer, opus]

(a) Files:
- `portal/src/review_pages.rs` (`Row` gains optional reviewer chips, approvals and merge state from `review_states`).
- `portal/src/merge_request_pages.rs` (`reviewer_row` becomes `pub(crate)`).
- `portal/src/home_pages.rs` (sets `with_review_state` on both panels).
- `portal/src/templates/home.html`: "Other reviewers" without the caller, plus "Reviewers" and "Merge".
- `portal/src/templates/repo.html` (the Pin / Unpin form).
- A new `portal/src/pin_pages.rs` with `POST /r/{id}/pin` and `/r/{id}/unpin` in the `require_session` group.
- The repository page handler reads `pinned` for the head.
- Tests.

(b) This step comes after step 6b (shared template and fakes).

(c) How:
- Forms carry `csrf` and `back` and redirect like `lock_release`.
- The Merge column shows "Ready to merge" when `merge_allowed`, else "N approvals" (the mockup's two shapes).
- Tests:
  - a bad CSRF is 403;
  - pin redirects back and the head shows Unpin;
  - the columns render from the fake's `review_states`;
  - the signed-out repository page has no form;
  - the `/merge-requests` page sends no flag.

### Step 8 (SWG-182): Contract baselines and conformance entries [core-implementer, sonnet]

(a) Files:
- `tools/conformance/src/policy.rs`: entries and test cases for the new op fields: `lorehub.pin` / `lorehub.unpin` `repository`, `lorehub.pinned`, `lorehub.activity`, `review.activity`, and `review.list` `with_review_state`.
- `docs/reference/contract-golden/contracts.txt` and `docs/reference/public-api-baseline/{lorehubapi,reviewapi}.txt` re-blessed. After the bless, `git diff` the baselines and keep only what this plan's contracts caused.

(b) This step runs once, after the code is final (steps 2 to 7), so the baselines are blessed only once.

(c) Owner, 2026-12-17: "nie rob calego splitproof, [...] wystarcza podstawowe testy". There is no splitproof and no `verifyctl` rollout. Verification is basic tests only:
- the `cargo test` of each crate this plan touched (lorehub, lorehubapi, review, reviewapi, portal);
- the conformance and contract-golden tests whose baselines change.

Run them one at a time (`safe-verification` skill). The blessed golden diff is reviewed by `proof-auditor`.

### Step 9 (SWG-183): Docs [docs-writer, sonnet]

(a) Files:
- `.claude/rules/domain-modules.md`:
  - lorehub: `pin`, `unpin`, `pinned` and `activity`.
  - review: `activity` and the list row fields.
  - accounts: lorehub as the twelfth `user.deleted` subscriber (party-style purge).
- `docs/reference/lorehub.md`: the activity view and pins.
- `portal/src/home_pages.rs` module header.

(b) This step is last, against landed code.
