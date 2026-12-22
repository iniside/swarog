# Repository languages, stars and watching
Version: 2

Priority: next
Area: lore

## Context

The rest of milestone "LoreHub 5: Repository page and Explore": SWG-641 (Languages bar) and SWG-651 (Watch and star). Owner, 2026-12-22: "wwez
kolejny element z roadmpy zrob plan i zacznij implementacje, masz moj approve z gory". The same message puts deploys and the final test
of several plans off to one combined run.

Outcome: the repository page shows which languages the code is in, how many people starred and watch the repository, and lets a signed-in
user star it or watch it. A watcher gets an inbox row when a merge request is opened there and when its default branch is pushed.

Excluded: a list of stargazers or watchers, sorting Explore by stars, email, watch levels, parsing file contents, vendored or generated file rules,
any change to `lorehub.branch_pushed` or the `review.*` payloads.

### What exists

- Pins (`modules/lorehub/src/pins.rs`, tables and functions in `lib.rs`): one row per user and repository, private to the user, with a per-user lock
  and a tombstone table written on `user.deleted`. A pin is a private shortcut capped at 20, so it cannot carry a public count; stars and watches reuse its lock and tombstone.
- `notifications` turns events that name their recipients into inbox rows and calls no other module. Asking for watchers inside its delivery
  would be a remote call in a transaction, so the recipients have to arrive in an event.
- authz answers what one principal may do. Its `holders` leaves out global roles, so it cannot replace that question. Checking many watchers takes
  many calls, which cannot run inside the reconcile transaction that emits a push.
- Review has a leased worker over a queue table (`merge_checks.rs`), the shape to follow.
- Lore streams the whole tree of a revision with file sizes in one call when no depth is given; the portal asks one level today.

## Decisions

- **D1 Stars and watches** are two tables in `lorehub`, one row per user and repository, gone with the repository and with the user. New tables only, no migration.
- **D2 Who.** Any signed-in user who can read the repository, also a public one they are no member of: read is the caller's own, else the anonymous client's. Else NotFound. Both writes are idempotent. Undoing never
  needs read.
- **D3 Ops:** `setStar`, `setWatch` (each with the wanted state) and `marks` (the caller's own two states for one repository), all with a user token.
- **D4 Counts** `stars` and `watchers` are new fields of `lorehubapi::Repository` with a serde default, so every list carries them. They are plain counts and may include
  a user who lost read since; no answer ever names who starred or watches.
- **D5 What a watcher hears:** a merge request opened or made ready (never a draft), and a push to the default branch. Not the actor, the author or a named
  reviewer, who hear of the merge request already. There is no "merged" notice: landing it on the default branch is a push there. Pushes and merges to other branches
  give none; this narrows the issue's "pushes and merge requests" to keep the inbox quiet, chosen by the lead and reported to the owner. A push with no known
  pusher notifies every watcher and names no actor. A push whose default branch could not be read gives no notice.
- **D6 How.** The transaction that records a default-branch push also queues a notice row, only when the repository has a watcher. lorehub subscribes to `review.opened` and
  `review.updated` (made ready) and queues the same way. A leased worker reads the watchers, drops those who cannot read the repository now, and emits
  `lorehub.watch_notified` with at most 100 recipients per event, deleting the queue row in the same transaction. No remote call runs in a transaction.
  The anonymous client is asked first: when it reads the repository, all watchers pass on that one call. Else each watcher is asked, with the lease renewed between calls; a lost
  claim emits nothing. Both subscriptions are `AfterRegistration`, so retained events are not replayed as news; the queue row cascades with its repository.
  Payload: `kind`, `repository`, `repository_name`, `actor_handle` (looked up by the worker, empty when unknown), `subject` (merge request id or new head), `number`,
  `title`, `branch_name`, `recipient_ids`; `MinRetention{30}`. It is emitted directly, not through `event_log::record`, so it reaches neither `lorehub.events` nor webhooks.
- **D7 Failure.** authz unreachable: the notice stays queued and is retried with a backoff, never sent unchecked. A notice older than 24 hours is dropped with a log line.
- **D8 Inbox.** `notifications` subscribes from registration on and writes one row per recipient, kinds `repository.pushed` and `repository.merge_request_opened`, with its usual dedup key.
- **D9 Languages are the portal's**, from file names and sizes at the shown revision, links left out. A fixed table maps extensions and a few whole names to a language; the rest is not counted.
  The six largest and "Other", as shares of the counted bytes.
- **D10 Cost of a scan.** One scan per repository and revision, shared by the requests that want it, at most 200,000 stream messages (linked entries count too) and 20 seconds. While two scans run
  a further one is not queued and the bar is left out. The page waits
  at most 500 ms; a slower scan finishes in the background and shows on the next view. A finished result is kept in a bounded cache, and so is "too large", a scan over the
  message cap. Changed 2026-12-22 (review of !258), because loreserver walks the whole tree before it answers and does not notice a cancelled call: a scan out of time is forgotten after 10 minutes, after either
  limit the repository starts no scan for 10 minutes whatever the revision, and a page pinned with `?rev=` shows a cached bar but never starts a scan. Any other failure is remembered for 60 seconds. Without a result the bar is left out, never shown partial.

## Invariants

- Every recipient held read at a check made during the claim that emitted the notice.
- One push or merge request gives a watcher at most one row, also after a worker crash or a second replica.
- A cached language result is served only on a page whose own read of that repository was allowed.
- The languages scan and the marks read never fail or mark stale the repository page: they log and do not go through `read_budget`, whose helpers mark a page partial.

## Steps

### Step 1 (SWG-675): Mockups of stars, watching and the Languages bar [mockup-implementer, sonnet, medium]

`UILayout/portal`: Star and Watch buttons with counts in the repository head beside Pin (off, on, signed out as links to sign-in), the Languages bar with its legend in the About panel of
`repo-files.html` and `repo-files-anon.html` and its absent state, a stars column in `explore.html` and `explore-anon.html`, two new rows in `notifications.html`, the README table.

Done when the pages render in both themes and show D4, D5 and D9.

### Step 2 (SWG-676): Stars and watches in lorehub [core-implementer, opus, medium]

D1 to D4 in `api/lorehub` and `modules/lorehub`, the purge on `user.deleted`, and every place a user op is registered, as the previous plan's step 2 did.
Starts after that step (lorehub topics and search) is merged.

Tests:

- Star and watch, repeat, undo, and undo after read was lost; a stranger to a private repository gets NotFound; a non-member stars a public one.
- Counts follow in `list`, `publicList`, `publicSearch` and `pinned`; no answer holds a user id.
- A deleted user's rows go, and a late `setStar` with their token leaves none. A deleted repository's rows go.
- `Repository` parses without the new fields.
- splitproof gets one star and one `marks` read through gateway-svc, written here and run in step 6.

Done when `verifyctl test` is green for the touched crates and `archcheck` is clean.

### Step 3 (SWG-677): Watch notices from lorehub to the inbox [core-implementer, opus, medium]

D5 to D8: the queue, the subscription to the review events, the worker with its readiness check, the new event in `api/lorehub`, the two kinds in `notifications`, `topiccheck`, module docs. The new topic
joins `NOT_LOGGED` in `modules/audit/src/tests.rs`: its recipients are private and stay out of the ledger.

Tests:

- A default-branch push and a merge request made ready each give one row per watcher; a draft, another branch and a repository with no watcher give none.
- The actor, the author and a named reviewer get no watch row.
- A watcher who lost read gets nothing; with authz unavailable nothing is sent and the retry sends it once.
- A push with no known pusher reaches every watcher; a lost lease emits nothing.
- A crash between the emit and the commit, and two workers at once, still give one row.
- 101 watchers give two events and 101 rows.
- splitproof gets one push seen in a watcher's inbox across processes, written here and run in step 6.

Done when `verifyctl test` is green for the touched crates and `archcheck` and `topiccheck` are clean.

### Step 4 (SWG-678): Star and Watch in the portal [core-implementer, sonnet, medium]

The two buttons and counts on the repository page, the stars column on Explore, the two notification kinds on the page and in the bell, the gateway, its fake and `policy_tests.rs`, `docs/reference/lore-portal.md`.
The three ops send the session's own token, never `Opened::bearer`, which is empty for a signed-in non-member of a public repository. Starts after steps 2 and 3 and after the previous plan's portal steps are merged.

Tests: each button changes state and count and needs the CSRF token; a signed-in non-member stars a public repository; signed out they lead to sign-in; a failed `marks` read leaves the page at 200, not marked stale, and draws no
on or off state, never "off"; both kinds render with a link to the push or the merge request.

Done when `verifyctl test` is green for `portal` and the pages match the mockups.

### Step 5 (SWG-679): The Languages bar [core-implementer, sonnet, medium]

D9 and D10 in a new portal module, the bar in the About panel, `docs/reference/lore-portal.md`. The whole-tree read is a new streaming method in `portal/src/lore` with its own 20-second bound (the shared request
timeout is 10), no depth and no last revisions, summing sizes as it reads. Starts after the previous plan's About panel step is merged.

Tests:

- Shares, the six and Other, unknown extensions, whole names such as `Dockerfile`, linked entries, a repository with no known file.
- Ten requests at once make one scan; a second view reads the cache; a new revision scans again.
- A slow scan leaves the page fast and shows later; one past the entry limit shows no bar and is not scanned again at once.
- A failed scan is tried again after 60 seconds, a timed-out one after 10 minutes, and until then no revision of that repository is scanned; a pinned page starts no scan; neither marks the page stale. A third scan at once is refused.

Done when `verifyctl test` is green for `portal` and the page matches the mockup.

### Step 6 (SWG-680): Deploy, live test, gates [main, opus, medium]

Waits for the combined run with the other plans of this night: deploy, the API key policy on the host, the owner's look at the pages, then one bless of the goldens, `conformancecheck`, splitproof and `verifyctl --fast`.

Done when the owner has seen it on `lore.arcx.dev` and the run is green.
