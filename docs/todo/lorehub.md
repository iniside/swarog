# LoreHub

Last updated: 2026-12-17

## In progress

_None._

## Owner checks

- [ ] **Lore events on the hetzner host**
  After the planned redeploy with the bridge variables set (`docs/reference/lorehub.md`, event bridge), run a `lore push`
  and take a lock on a registered repository; both must appear as `lorehub.*` rows (`lorehub.branch_pushed`,
  `lorehub.lock_changed`) in the audit table, and `/readyz` must show `lorehub-bridge` green.
- [ ] **Portal visual fidelity on the deployed portal**
  After the next Hetzner redeploy, check that Copy (clone URL, path, revision id) copies on the deployed portal, both
  themes still switch, and the account menu still opens.
- [ ] **Portal locks, bell and Home on the deployed portal**
  After the next Hetzner redeploy (lore-portal-portal-only step 11), sign in to the portal as a writer, lock a file
  from its page and release it, and check that `lore` on the CLI shows the same lock state each time (this also
  proves the portal's exchanged repository token carries write). Then open the bell (`boot.js` is not covered by any
  test) and check that Home loads with its counts.
- [ ] **Live Lore run against the split topology**
  Run the 2026-12-01 sequence (device-code login, repository create, push as a writer, reader clone allowed and
  push refused) with Swarog as `cmd/*-svc` processes behind gateway-svc. Only the monolith run has been done.

## Open

- [ ] **Member handle field has no suggestions**
  The Add member form on a repository's Settings page (`portal/src/templates/repo-settings.html`) takes a raw handle
  (`Name#1234`) and suggests nothing as you type: neither users nor agents. The owner had to copy the agent handles
  from My agents by hand (2026-12-15). Suggest matching users and agents by name or handle while typing.

### Known limits (lore-portal-review step 18)

- [ ] **Ask Lore to publish a push only once the branch list shows it**
  loreserver sends `BranchPushed` right after a successful push, before `BranchList` shows the new revision (measured
  on Hetzner 2026-12-11: the event at 06:48:19.63, the list still on the old head at 06:48:19.64, the new head at
  06:48:22). No event says the list caught up, so the bridge holds the push hint and reconciles again about every
  second until the list matches. Raise it with Lore: publish `BranchPushed` after the head is visible to
  `BranchList`, or add an event for it; then the re-reconcile loop can go.

### Known limits (lore-portal-review step 7a)

### Known limits (lore-portal-review step 5)

- [ ] **User lock reads live in admin-named files**
  `modules/lorehub/src/locks.rs` (user `locks`/`myLocks`) imports the shared lock query from `admin_reads.rs` and
  the cursor codec from `admin.rs`. Move `LockScope`, `locks`, `lock_count` and the cursor codec into a neutral
  lock-reads file both import; while there, build the SQL `STALE` interval from `lorehubapi::STALE_LOCK_DAYS` instead of
  pinning the two by a test.

### Known limits (lore-portal-review step 4)

- [ ] **`repository.changed` kinds are free text with catch-all consumers**
  `lorehubevents::RepositoryChanged.change` is a `String` compared with `CHANGE_REGISTERED`/`CHANGE_UNREGISTERED`/
  `CHANGE_RENAMED`, and consumers such as `modules/review/src/purge.rs` end their `match` in `_`, so a new kind is
  ignored silently with every gate green (today `renamed` is ignored on purpose, but nothing says so). Fix: an enum
  serialised under the same strings (JSON unchanged), exhaustive matches, as `reviewevents::Updated.change` got in
  this step. Owner, 2026-12-10: later.

### Known limits (lore-my-repositories step 10)

- [ ] **A description changed with Lore's CLI never reaches the portal**
  Swarog keeps the description written at create in `lorehub.repositories` and is its source of truth (owner,
  2026-12-10). `lore repository metadata set description` (`RepositoryMetadataSet`) changes loreserver's copy and
  sends no notification, so the portal keeps showing the old text. Fix: a description edit in the portal, or a
  refresh from loreserver.
- [ ] **A repository created from the admin page has no description or default branch**
  The admin create (`modules/lorehub/src/admin.rs`) writes no `lorehub.repository_intents` row, so `register` copies
  nothing and `lorehub.repositories.description`/`default_branch` stay NULL; the portal shows "—" although the admin
  form sent both to loreserver. Writing an intent from the admin path would change who is recorded as the creator.
  Owner 2026-12-10: leave it for now.
- [ ] **Signed-in list: Access filter chip and Access column**
  `UILayout/portal` draws an "Access: any" filter chip and an Access column (the user's role per repository) on the
  signed-in repositories list. Not drawn (`41c04c89`): `lorehub.list` returns no per-row role for the caller.
- [ ] **Signed-in list: "Has my locks" chip and the "(N mine)" lock note**
  The mockup counts the user's own locks per repository. Not drawn: lorehub keeps only the lock count per repository, with
  no per-user count.
- [ ] **Repository name in the signed-out not-found head**
  The mockup's not-found panel head names the repository ("ashfall-art"). The page has only the hex id from the URL,
  and a missing or private repository's name must not leak, so the head shows "Repository" alone.

### Known limits (lore-my-repositories step 4)

- [ ] **A branch that vanishes during protect answers Unavailable**
  The user op `lorehub.protect` (`modules/lorehub/src/user.rs`) looks the branch up, then calls loreserver; when
  loreserver answers NOT_FOUND because the branch was removed in between, lorehub answers Unavailable instead of Invalid
  `NO_SUCH_BRANCH`, so the portal shows "Protection is unavailable right now" for a missing branch. Owner 2026-12-10:
  leave it for now.

- [ ] **Page the user members list**
  The `lorehub.members` user op returns every user holder of a repository in one answer. Owner deferred paging
  (2026-12-09); add a cursor when repositories grow large member lists.
- [ ] **A separate catalog action for managing members**
  Today adding, changing and removing a repository's members needs the `admin` or `owner` action
  (`modules/lorehub/src/members.rs`). Owner idea (2026-12-09): a dedicated action (e.g. `manage-members`) in the
  `lorehub` kind, held by the presets that should manage members, so the right can be given without `admin`.
- [ ] **Two managers demoting each other at once both succeed**
  Since 4b3b (`1d207b95`) lorehub checks the caller's right to change or remove a member (`covers` in
  `modules/lorehub/src/members.rs` `target()`) before authz's checked write, outside authz's transaction; authz compares
  only the target's role. Two admins changing each other admin→viewer at the same time both commit, which no serial
  order allows (the last owner is still kept by authz). Owner (2026-12-10): leave it for now, investigate later; one
  option is authz checking the acting principal's answered actions in its own transaction.

### Portal merge

- [ ] **Merge button in the portal on Lore v0.16.0**
  Owner decision 2026-12-06: build the portal Merge (and Squash) on the v0.15.0 low-level revision tree and revision
  graph APIs, replacing the 2026-11-23 review-only decision. The tracked Lore version is v0.16.0 on axum 0.8 (done,
  `lorehub-done.md`); the feasibility research is done (2026-12-06, six owner decisions listed there); next is a plan. The worker builds the merge revision itself
  (`revision_tree_commit` with `parent_other`, `revision_graph_branch_push`, no `force`), checks locks, and leaves
  conflicts to the author. Never a bare `BranchPush` of A's head with `fast_forward_merge`: it merges only A's last
  revision. Research: [portal merge feasibility](../research/2026-12-06-0739-lore-portal-merge-feasibility-summary.md),
  [Lore v0.15.0 merge building blocks](../research/2026-12-06-0732-lore-v0-15-merge-building-blocks-summary.md),
  [server-side merge research](../research/2026-11-23-2325-lore-server-side-merge-summary.md).

### User profile

- [ ] **Show a user's repositories, roles and commits on their profile**
  The user entity page in the portal has no Lore tab: the Lore tabs sit on the repository page only
  (`modules/lorehub/src/admin.rs:1278`), and the authz Grants tab filters a kind's grants, not one user's. Wanted on the
  user's profile: the repositories they can reach, with the role they hold on each (direct grant or global role), and
  a list of their commits to each repository. Swarog records only pushes (`BranchPushed` carries the old and new head,
  see "No commit count, message or size in the push summary" below), so a commit list needs commit data from loreserver
  or a richer push event; that is a design decision.

### Repository import

- [ ] **Register repositories that predate Swarog**
  A repository created on loreserver before Swarog became its IdP has no `lorehub.repositories` row and no authz grant, so
  every token exchanged for it lacks its resource and loreserver answers `Not authorized to access repository` (seen
  2026-12-06 on the Hetzner host with ArcGame, `019eefefc44e7bd2a7b881d5be17bf6c`). Nothing registers it: loreserver calls
  `RepositoryRegister` only when it creates a repository, and the admin page only creates new ones. ArcGame was
  registered by hand the same day (`RepositoryRegister` over the gateway with its creator's Lore CLI login token). Wanted:
  an operator import (id, name, owner) in the Repositories page, or a bridge reconcile that offers loreserver's
  unregistered repositories.
  Owner 2026-12-11: this is the case of adding Swarog to a Lore server that already holds repositories; Swarog must
  offer adding those existing repositories (the Hetzner wipe of 2026-12-11 left the old ones unregistered in
  `/mnt/depot/lorehub.bak-2026-12-11`, kept by choice).

### Portal sign-up

- [ ] **Self-registration switch for the portal**
  Owner request 2026-12-08: the portal should have a setting that turns self-registration on, so a new user can make
  an account from `https://lorehub.arcx.dev` instead of an operator creating it. Today the portal has no sign-up page
  (`portal/src` has no register route), and Swarog's password registration (`POST /accounts/register`) is gated by
  `ACCOUNTS_OPEN_REGISTRATION`, default off (`modules/accounts/src/lib.rs:580`). Not checked: whether the accounts
  OIDC sign-in page links to registration when the flag is on. Production-grade sign-up (email verification, password
  reset, throttling) is a separate tracker row (`docs/roadmap/feature-tracker.md:144`).

### Known limits (lore-deploy)

- [ ] **A separate upgrade path in the installer**
  Today a re-run of `scripts/lore-install.sh` is the only way to update a host (`docs/reference/lore-deploy.md`,
  Re-run): it rebuilds, replaces binaries and units, and since lore-my-repositories step 10b1 overwrites the
  `lore-portal` API key role policy with `SWAROG_PORTAL_API_POLICY`. Owner 2026-12-10: the installer needs a
  separate upgrade path (`install` once; `upgrade` asks nothing, rebuilds, restarts and applies what the new
  version needs, such as new ops in the portal's role policy or a schema reset).
- [ ] **Installer refuses a re-run on the Hetzner host**
  The host's `/etc/swarog/swarog.env` holds a hand-set `LOREHUB_CLONE_HOST=159.69.137.186` and
  `LORE_ROOT_DOMAINS=swarog.arcx.dev,159.69.137.186`, while `scripts/lore-install.sh` derives both from the gRPC URL's
  host (`127.0.0.1`) and refuses any difference, so a re-run there stops before building. Seen 2026-12-09 at the
  lore-anonymous-browsing deploy, whose steps were run by hand. Wanted: a clone-host answer separate from the gRPC
  URL (loreserver on the same host, reached by clients on the public address).
- [ ] **Initial file when creating a repository in the portal**
  Owner 2026-12-10 (lore-my-repositories Step 13 live check): the New repository form should offer to start the
  repository with a file, such as a README or a license, as GitHub does. The portal reads Lore content only and has no
  write path; this needs the portal (or lorehub) to create the first revision on the default branch, and first a check of
  which Lore RPC can commit a revision without a client workspace.
- [ ] **Add member field hints a handle format accounts never matches**
  The portal's Add member field (`portal/src/templates/repo-settings.html`, input `mh`) shows the placeholder
  "handle, for example elena.p", while lorehub resolves the exact `"Name#1234"` handle through
  `accountsapi::Directory::find_by_handle` (`modules/lorehub/src/members.rs:111`). Seen 2026-12-10 at the
  lore-my-repositories Step 13 live check: typing "test" for the account testuser finds nothing. Wanted: placeholder
  and help text naming the `Name#1234` form.
- [ ] **No account suggestions in Add member**
  Owner 2026-12-10 (Step 13 live check): typing part of a name in Add member shows no suggestions or drop-down.
  accounts has no search, only an exact-handle lookup, and the backend avoids handle enumeration on purpose (friends
  also resolve exact handles only). A suggestion list needs a new accounts lookup by name prefix with a bound on who
  can be listed, such as users who already share a repository with the caller.
- [ ] **Installer choice of the default repository-creation policy for existing accounts**
  `scripts/lore-install.sh` asks for `LOREHUB_DEFAULT_GLOBAL_ROLE` (`--default-global-role`, Enter takes
  `repo-creator`), but that role reaches only users registered or promoted after the deploy
  (`modules/lorehub/src/default_role.rs`, `AfterRegistration`, no backfill). Seen 2026-12-10 at the lore-my-repositories
  Step 13 deploy: the existing test accounts got 403 "You are not allowed to create repositories." from the portal.
  Owner 2026-12-10: the installer should offer the default policy as a choice, such as who may create repositories
  (new accounts only, every existing non-guest account too, or nobody), and apply it.

### Known limits (lore-portal-portal-only step 11)

- [ ] **No test that log lines carry the request id**
  `portal/src/request_id.rs` opens the `request` span with `id=req:<id>` around every request, but no test reads a
  log line and finds the id, so a change that drops the span from a handler passes every gate.
- [ ] **Stale marks without a test**
  Each of these marks the page through `read_budget` but no test reverts it: the merge box mergeability read, the new
  merge request form's branch read, the late paths of `READS_TIME` and `compare_from`, and the outer counts deadline.
  The fake Lore in the portal tests has no delay on a content read, so a late content read cannot be tested yet.
- [ ] **Three count reads on every signed-in page**
  `portal/src/shell.rs:58-60` reads the review requested count, the mine count and my locks on each signed-in GET,
  under `COUNT_BUDGET`. A cache or one combined read would cut the calls.
- [ ] **Holder names are built in two places**
  The compare badge (`portal/src/lock_rows.rs:49-61`, the lock's `owner_handle`) and the lock list's Holder chip
  (`portal/src/locks_pages.rs:290`, `name_of`) name a lock holder by separate rules; one shared helper would keep
  them the same.
- [ ] **Notifications subtitle: locks and "Kept for 90 d"**
  Mockup `UILayout/portal/notifications.html:97` says "Activity on your merge requests, reviews and locks. Kept for
  90 d."; the portal names no locks and no keep time, since no lock notification kind exists and the keep time is
  not read from notifications.
- [ ] **The deploy script does not set PORTAL_DISPLAY_NAME**
  `scripts/lib/portal.sh:165-181` writes the portal env without `PORTAL_DISPLAY_NAME`, so the sign-in heading on a
  deployed host uses the default. Decide whether the deploy takes it as an argument.

### Known limits (lore-portal-portal-only step 8c)

- [ ] **No changed-line highlight for an added file or a large revision**
  `portal/src/file_highlight.rs` marks lines only for a modify or a move; a file added in its latest revision gets
  no highlight, and neither does a file whose change lies past the first 1000 entries of the revision diff.

### Known limits (lore-portal-portal-only step 8b)

- [ ] **Download files past 1 MiB from the portal** [B]
  The Raw and Download routes read through `Lore::content`, which stops at 1 MiB (`portal/src/lore/content.rs`);
  past it, or for a codec the portal cannot decode, Download is drawn disabled and the routes answer 501. Streaming
  through `StorageService.Get` would lift the cap.

### Known limits (lore-portal-login-browse step 5)

- [ ] **No preview of Oodle-compressed content in the portal**
  The portal decodes LZ4 and Zstd only (`portal/src/lore/content.rs`); a file stored with Oodle shows "Not stored in a
  form the portal can preview (Oodle, or obliterated)." on its asset page.
- [ ] **No per-line attribution in the portal's file view**
  The text view has no attribution column: Lore has no blame RPC.
- [ ] **Ask to release a lock from the portal** [C: lorehub, notifications]
  Lock and Release landed (lore-portal-portal-only steps 9b1, 9b2). The mockups' Ask to release
  (`file-asset.html`, `repo-locks.html`, `notifications.html`) needs a Swarog op (Lore has no such RPC) with a
  durable event and a lock notification kind.

### Known limits (lore-portal-login-browse step 4c)

- [ ] **Client-address rule lives in two copies**
  `core/httpmw/src/client_ip.rs` and `portal/src/limiter.rs` hold the same X-Forwarded-For rule (the portal may not
  depend on httpmw, archcheck rule 24); only reviews keep them in step. Candidate: a tiny crate with just this rule that
  rule 24 allows, or one shared table of cases both test suites run. Source: review of fc29968d (2026-12-08).

### Known limits (lore-portal-login-browse step 4b)

- [ ] **Ahead/behind count from the fork point, not a merge base**
  Owner 2026-12-08 (plan D11 Q15): the portal's branches view counts ahead/behind from the branch's fork point
  (`stack[0]`, written once when the branch is created, never moved), labelled "since fork". After a merge either way
  the numbers stay as they were at the fork. Wanted: count from the real common ancestor (Lore has
  `find_common_ancestor_from_branch_points` in `lore-revision/src/branch.rs`; whether an RPC exposes it is unchecked).
  Branches forked from a non-default branch get no count today.

### Known limits (lore-portal-login-browse step 3a)

- [ ] **Expired portal sessions and pre-login entries are swept only at the cap**
  Owner 2026-12-08 (plan D11 Q3): `portal/src/session.rs` removes expired entries only when a map reaches its
  10,000 cap; expiry is checked on every read, so this holds memory, not access. Wanted: a periodic sweep.
- [ ] **Portal session idle time is a constant**
  Owner 2026-12-08 (plan D11 Q5): `SESSION_IDLE` is a fixed 12 h in the portal; it should be configurable.

### Known limits (lore-admin-pages step 9k)

- [ ] **No Billing page data**
  Owner 2026-12-01 deferred the Billing page: no `lorehub-billing-snapshot` schedule, no snapshot writes to
  `lorehub.billing_snapshots`, and the page's `billing.seats` panel is still a placeholder (seats tile, last
  snapshot, seats series, seat holders). Plan step 9k text before the change:
  docs/plans/2026-12-01-1545-lore-admin-pages-plan.md (git history).

### Known limits (lore-admin-pages step 9j)

- [ ] **No supervisor data for loreserver**
  `ServerInfo` carries version, features, settings and host only, and nothing supervises
  loreserver for Swarog, so the Server instance page shows no PID, uptime, restart count,
  "stock binary" badge or auth mode.
- [ ] **No Store panel**
  No source gives loreserver's store path, used and measured size or lock store, so the page has no
  Store panel (no volume bar, no "locks held in RAM" warning).
- [ ] **No process history, Restart or Logs**
  No supervisor or event source records loreserver starts, crashes, restarts or upgrades, and no
  action restarts it or fetches its logs, so the page has no Process history timeline, no Restart
  tool (or its confirm modal) and no Logs tool.
- [ ] **No stream lag**
  `Subscribe` events carry no sequence or server time lorehub reads (`modules/lorehub/src/streams.rs`), so
  the Notification streams panel shows each stream's event count, not its lag.
- [ ] **No stored probe history**
  The health check runs once per page load and nothing stores its result, so the Health checks
  panel has one "just now" row, not a probe history.

### Known limits (lore-admin-pages step 9i)

- [ ] **No protection topic**
  No `lorehub.*` topic records a branch protection change (`api/lorehub/events`), so the Events page has
  no "protect" type filter and its "Last 24 h" panel no "Protection changes" row.
- [ ] **No commit count, message or size in the push summary**
  `BranchPushed` carries the old and new head only, so a push entry reads "pushed" with no commit
  count, message or bytes, and "Last 24 h" counts pushes without a size.
- [ ] **No Force unlocks count**
  `lorehub.events` has no force-unlock row: the trail is the durable `admin.action` (actions
  `lorehub.lock.force-unlock` and `lorehub.repo.lock.force-unlock`). The "Last 24 h" panel draws no
  "Force unlocks" row. A fix is a lorehub subscription to `admin.action` counting into a lorehub-owned
  table (step 9i checklist G4).
- [ ] **An unlock entry names the former owner, not the releaser**
  The bridge records `lock_changed{locked: false}` with `actor` = the lock's owner
  (`modules/lorehub/src/reconcile.rs`), so a forced release reads as the owner's. The Events timeline
  draws a release with no actor and "held by <owner>" (step 9i checklist G3).
- [ ] **The events actor has no principal kind**
  `lorehub.events.actor` stores an id without a kind, so a service client (`client:<id>`) is drawn as a
  user cell with its raw id. A fix is an actor-kind column (DROP + boot fresh) or a lookup per row
  (step 9i checklist G5).
- [ ] **No "live" badge and no "since" foot on the Events timeline**
  The page does not stream, so the mockup's "live" badge is not drawn, and the foot says "Showing N
  events" without the oldest shown time.

### Known limits (lore-admin-pages step 9f)

- [ ] **No copy carrier for the clone URL outside a panel's code block**
  The repository header's Clone URL and the Repositories row menu's "Copy clone URL" cannot be copied:
  `Then::Copy` copies only a panel's `PropertyList::code` (`core/controlplane`), and neither place is one.
- [ ] **The Protection switch always starts off**
  loreserver has no call that reads a branch's protection back, so the repository's Protection form
  (`modules/lorehub/src/admin.rs`) cannot show the current state; its help text says so. Needs a loreserver API.
  Owner decision 2026-12-01: leave as is.
- [ ] **No row menu on the Repositories table or More menu on the repository header**
  The mockup's Open and Protected branches row actions need a per-row link carrier the portal lacks; see
  `docs/todo/admin.md` (lore-admin-pages step 9f). The name cell links to the repository instead.

### Known limits (lore-event-bridge step 4d)

- [ ] **A setup error in the stream loops warns once per repository**
  `listen` and `apply` (`modules/lorehub/src/streams.rs`) do not tell a setup error (the token refused) from any other
  failure, so each repository's stream logs its own warning with the 1 s to 30 s backoff; only the sweep waits a
  full sweep period on one.
- [ ] **Held pushes stay while the stream reconcile keeps failing**
  A push a sweep commits first stays in the repository's held pushes until a stream reconcile commits it, because the
  sweep reads a copy. While the stream's reconcile fails, the entry is not dropped.

### Known limits (lore-event-bridge step 5)

- [ ] **Stream hints are unused in the split proof**
  The fake loreserver's `Subscribe` is a stream that never yields (`lorehub_bridge_checks.rs`), so `[LB1]`-`[LB3]` prove the
  sweep path only; `pushed_by` and `revision_number` from a hint are covered by unit tests.
- [ ] **TLS to loreserver is not proven in the split**
  The fake serves h2c on loopback; the `https` path and `LORE_GRPC_CA_FILE` are unit-tested only.
- [ ] **LB checks count "exactly one" event at first arrival only**
  `poll_events` returns once `want` rows exist, then `created.len() == 1` (:369), `pushed.len() == 1` (:412) and
  `locked.len() == 1` (:425) are read once; a duplicate emitted later passes. Repeats are covered by the reconcile unit
  test.
- [ ] **LB1 reads the token claims without verifying them**
  `service_token` decodes the JWT payload without checking the signature and does not check the `resources` claim.
- [ ] **A seed_client failure in the monolith aborts the parity phase**
  `tools/splitproof/src/main.rs:288` returns with `?` from `monolith_parity` instead of recording one `[LB0m]` failure.
- [ ] **PARTITION_KEY is copied into the proof**
  `lorehub_bridge_checks.rs` repeats `"lore-partition-bin"` from `modules/lorehub/src/client.rs`; drift gives a loud `[LB1]` red.
- [ ] **An early return while the fleet starts skips the bridge client cleanup**
  A `?` before `proof_phase` (`main.rs` ~:797-820) returns before `clear_client`, as for the wallet knobs.

### Known limits (lore-event-bridge step 2)

- [ ] **topiccheck's run-wide wiring is untested**
  `main`'s `any_seam |= run_wide_seams(...)` and the `contract-golden` early return (`tools/topiccheck/src/main.rs`)
  have no test; `run_wide_seams` and `fails_run` are tested directly.
- [ ] **The audit topic drift test runs only in workspace tests**
  The `DURABLE_TOPICS`/`NOT_LOGGED` guard in `modules/audit/src/tests.rs` is not part of a verify stage.

### Known limits (lore-event-bridge step 4a)

- [ ] **A branch rename emits no event**
  The reconcile (`modules/lorehub/src/reconcile.rs`) updates a renamed branch's stored name with no event, since no
  topic covers a rename; consumers see the new name only on that branch's next event. Owner decision 2026-12-01:
  known limit, no `lorehub.branch_renamed` topic for now.

### Known limits (lore-user-service step 6b)

- [ ] **A stopped unregister whose only holder was deleted never burns the id**
  `Service::unregister` (`modules/lorehub/src/service.rs`) answers Ok for an id with no row and no authz holders.
  If an owner's unregister stopped after deleting the row and that owner has since been deleted, `holders` is
  empty, so any caller gets Ok, `drop_resource` never runs and the id can be registered again. Only a global
  owner finishes the drop.
- [ ] **A global owner's unregister of an unknown id burns it**
  A caller holding global `owner` who unregisters an id that was never registered calls `drop_resource`, so
  that id can never be registered.
- [ ] **Registry RPCs answer NOT_FOUND before the lorehub kind is declared**
  `grpc.rs` maps NotFound to NOT_FOUND; until the catalog declaration lands authz answers `UNKNOWN_KIND`, so a
  Lore client sees "unknown repository" instead of a retryable UNAVAILABLE.
- [ ] **A large repository list can hit the request timeout**
  `Service::list` makes one authz `actions` call per listed repository (up to 100 per page, an edge round trip
  each in the split), and the first page is read before the response headers, inside
  `HTTP_REQUEST_TIMEOUT_MS`. Every loreserver call also shares one per-IP rate-limit bucket.

### Known limits (lore-user-service step 6a)

- [ ] **Required boot env is copied into every launcher by hand**
  `LORE_LOGIN_AUDIENCE` is set separately in processctl, both Weles manifests, both compose files,
  `cmd/server/tests/tls_front.rs`, the verifyctl csharp `stage_env` and the install scripts; the next required
  variable can miss a launcher, which then dies at `migrate`. A launcher missed this one in 95dbb8f8.
- [ ] **Compose turns a blank LORE_LOGIN_AUDIENCE into the default**
  `compose.yaml` uses `${LORE_LOGIN_AUDIENCE:-lore-cli}`, so a blank value skips lorehub's blank refusal, and the
  install scripts' "unset refuses boot" does not hold under compose.
- [ ] **lorehub-svc's default accounts address is a second copy**
  `cmd/lorehub-svc` defaults `ACCOUNTS_EDGE_ADDR` to `127.0.0.1:9003`; no test ties it to accounts-svc's port in
  processctl.

### Known limits (admin-second-pass step 5a)

- [ ] **Audit of Lore operator actions**
  Not built: no audit topic for Lore actions and no repository audit tab.
  The mockup's repository Audit tab was removed on 2026-11-24 because no code
  declares an `entity.repository.tab` audit contribution.

### Known limits (lore-skeleton step 1)

- [ ] **A permanent authz Invalid answer to declare_kind is retried forever**
  `declare_until_done` (`modules/lorehub/src/catalog.rs`) retries every error with the same backoff, so a
  declaration authz will never accept stays red on `/readyz` and logs a warning every 30 s.
- [ ] **No per-call timeout on declare_kind**
  A call that never answers stalls the declaration loop; the check stays red with no retry.
- [ ] **The Conflict log is not asserted in tests**
  Tests assert the readiness stays red on a Conflict, not the `error`-level log that tells the operator why.
- [ ] **The abort in Lore::stop is not observed by a test**
  No test shows that `stop` ends a declaration loop that is still retrying.

### Known limits (lore-skeleton step 2)

- [ ] **A register that keeps losing answers REGISTER_RACED**
  When the row its insert lost to is gone before it is read, `register` tries the insert three times
  (`INSERT_ATTEMPTS`), then answers Unavailable `REGISTER_RACED`. A caller that keeps hitting the race has no
  other bound.

### Known limits (lore-skeleton step 2b)

- [ ] **An absent-row unregister drop can race a fresh register**
  An unregister that finds no row calls `drop_resource`; a register that inserts the same id between the
  lookup and the drop can have its grant dropped while its row stays.
- [ ] **The repeat path treats authz Internal as terminal**
  A register repeat whose `grant_creator` answers Internal deletes the pending row, as for any non-Unavailable
  error, so a transient authz Internal loses the registration.
- [ ] **A creator grant can outlive its row**
  A grant made after the row was deleted (an unregister or an undo racing the winner) is not revoked by lorehub.
- [ ] **Unregister reveals pending ids**
  A pending row answers Unavailable `REGISTRATION_PENDING` to an unregister by any caller, which tells the
  caller the id is registered.
- [ ] **The delete-then-drop re-registration window**
  Between an unregister's row delete and its `drop_resource`, the id can be registered again; its creator
  grant is then refused (`RESOURCE_DROPPED`) or dropped.
- [ ] **No test for UNREGISTER_RACED**
  The branch where the pending row a global owner went to remove was granted or gone is not exercised.

### Known limits (lore-skeleton step 3)

- [ ] **The splitproof cleanup DELETE ignores its error**
  `tools/splitproof/src/lorehub_checks.rs:105-123`: the `DELETE FROM authz.grants` result is dropped, so a
  failed cleanup leaves grant rows with no report.
- [ ] **The monolith lorehub call is not Box::pin'd**
  `tools/splitproof/src/main.rs:547` awaits `lorehub_checks::assertions` directly, unlike the neighbouring
  checks that box their futures against `run`'s stack size.
- [ ] **Actions drift was never run as a red case**
  The red experiment broke the owner; a wrong action set from the right owner (stored by authz) was not run to
  confirm `[LO1]` fails on it.
- [ ] **Red experiments leave authz.kinds residue on the reused proof database**
  A kind written by a deliberately broken declaration stays in `authz.kinds`, so the next run sees that owner
  or set. The red-proof protocol must drop the `lorehub` row (or the database) before the green run.

### Known limits (lore-token-exchange step 5)

- [ ] **The web-audience refusal is not told apart from the URL check**
  `a_pair_validate_refuses_fails_init` (modules/lorehub/src/tests.rs:340) asserts only `server.audience:`, which the URL
  check's errors share; assert the "does not start with http:// or https://" text for the `https:host` rows. Source:
  proof-auditor of a8acab72 (2026-11-29).

### Portal mockup fidelity

Mockup lines are in `UILayout/portal/`, portal lines in `portal/src/templates/` unless a path is given.

- [ ] **Shell: repository sub-items and search** [B, C: pins, D]
  The Home item landed in lore-portal-portal-only step 3.
  Lore has no search RPC (its thin-client service is ContentDiff, RevisionInfo, RevisionDiff, RevisionTree).
  Mockup `index.html:30,32-34,56`; portal `shell.html:29,53-56`. No search read is designed.
  [Shell frame](../design/2026-12-12-0000-lore-portal-mockup-inventory.md#shell-frame).
- [ ] **Home page: recent activity, pinned repositories and reviewer columns** [B, C: lorehub for recent activity, C: pins]
  Mockup `index.html:55-173`; Home (`portal/src/home_pages.rs`) landed in lore-portal-portal-only step 3 without
  Recent activity, Pinned repositories, Other reviewers, Reviewers and Merge columns. Recent activity needs a read across repositories, pinned repositories a place to keep pins. [Home](../design/2026-12-12-0000-lore-portal-mockup-inventory.md#home).
- [ ] **Repository files: sidebar and file actions** [B, C: lorehub for Lead, D]
  Lore has no revision count RPC and no branch protection read (only BranchProtect/BranchUnprotect).
  Go to file, About rows, Your access, Open merge requests panel: mockup
  `repo-files.html:98,153-157,161-173`; portal `repo-files.html:60-70`. Protected branches depends on
  "The Protection switch always starts off". [Repository files](../design/2026-12-12-0000-lore-portal-mockup-inventory.md#repository-files).
- [ ] **Folder listing: file counts and lock chips** [B]
  Mockup `repo-folder.html:113-117,122`. Folder rows show a byte size (`portal/src/pages.rs:486`). Lock chips need the folder's locks: a path-prefix filter on `lorehub.locks`, or one `LockService.Query` per row.
  [Repository folder](../design/2026-12-12-0000-lore-portal-mockup-inventory.md#repository-folder).
- [ ] **File text: syntax colours** [B]
  Syntax colours (owner-deferred 2026-12-12): mockup `file-text.html:104-132`; portal `file-text.html:22-36`. [File text](../design/2026-12-12-0000-lore-portal-mockup-inventory.md#file-text).
- [ ] **File asset: layout, lock details and file history** [B, C: lorehub for lock id, D]
  Lore has no preview RPC, no lockable attribute, no machine on `Lock`, and BranchRevisionList takes no path
  filter.
  The two-column grid has an empty right column (`file-asset.html:42`): the mockup's holds only the lock-states gallery
  and Referenced in (D); the owner keeps the grid (2026-12-12). The
  portal keeps a History button the mockup lacks.
  Mockup `file-asset.html:82-167`; portal `file-asset.html:8-43`. `lorehubapi::Lock` has no lock id and no machine
  (`api/lorehub/api/src/lib.rs:159-175`); file history needs a revision list filtered by path, which Lore's list
  cannot do. [File asset](../design/2026-12-12-0000-lore-portal-mockup-inventory.md#file-asset).
- [ ] **History: filters, totals, row details and paging** [B, D]
  BranchRevisionList takes no path, author or merge filter and Lore returns no revision count.
  Mockup `history.html:82-86,91-100,103`; portal `history.html:12-32`. Rows lack "N files changed"
  (Browse files done, lore-portal-portal-only step 8a); `!N` merge request links on merge rows landed (`0ef7bec4`).
  [History](../design/2026-12-12-0000-lore-portal-mockup-inventory.md#history).
- [ ] **Revision page details** [B, C: lorehub for "contained in", D]
  Lore has no preview RPC for asset thumbnails. Merge MR link (`merge of !N into <branch>`, `0ef7bec4`) and revision
  comments (`a532841d`; `@mention` notifications remain for Wave C) landed (`docs/todo/review-done.md`). Open:
  `"Contained in"`, parents with branch names / binary size deltas, and asset previews. Mockup
  `revision.html:84-86,118`; portal `revision.html:26-27`. [Revision](../design/2026-12-12-0000-lore-portal-mockup-inventory.md#revision).
- [ ] **Branches: Protected segment, badge and foot sentence** [D]
  Filter, segments, foot count and pager done (lore-portal-portal-only step 7c). Lore has no branch protection read (only BranchProtect/BranchUnprotect), so the foot's protected-branches
  sentence is left out: it may be false. Mockup `branches.html:87-88,96`; portal `branches.html:26-50`. [Branches](../design/2026-12-12-0000-lore-portal-mockup-inventory.md#branches).
- [ ] **Repository locks: path filter and lock ids** [B, C: lorehub]
  Mockup `repo-locks.html:95-99,105-112,116`; portal `repo-locks.html:15-37`. Needs a path filter and a lock id
  from lorehub. The footer's stale rule ("after 14 d") needs the lock ops to answer it: the portal sees only a
  `stale` bool (`portal/src/gateway.rs:139-141`), the rule is `STALE_LOCK_DAYS` (`api/lorehub/api/src/lib.rs:53`). [Repository locks](../design/2026-12-12-0000-lore-portal-mockup-inventory.md#repository-locks).
- [ ] **My locks: subtitle, lock id and machine** [B, C: lorehub for lock id, D]
  Lore's `Lock` carries no machine (resource, owner, `locked_at` only).
  Mockup `my-locks.html:97,110-112`; portal `my-locks.html:17,36`. `Lock` has no lock id or machine. The
  subtitle's repository count and 14 d rule are B, as on Repository locks. A stale lock on another page of the
  list is not named in the banner (B). [My locks](../design/2026-12-12-0000-lore-portal-mockup-inventory.md#my-locks).
- [ ] **State panels** [A/B, C: lorehub, review]
  Error status code and request id done (step 10b), stale banner on every partial read (steps 10c-10d3,
  lore-portal-portal-only); Denied, Loading and Read-only remain. Mockup `states.html:105`; portal `state.html`, `repo.html:29-31`. [States](../design/2026-12-12-0000-lore-portal-mockup-inventory.md#states).
- [ ] **Profile page: Groups row and device OS/hostname** [C: authz, D]
  `/profile` (identity & display name form, signed-in devices & CLI sessions with `"this browser"` / revoke, and
  PAT create/list/revoke with show-once banner) landed in `accounts-schema-wave` (`d02e4719`). Remaining: the
  `Groups` row (blocked on future `authz` groups: "Teams for repository access" in `docs/todo/authz.md`) and
  device OS/hostname (Lore's CLI sends neither; its User-Agent carries only `lore/{version}` after app and
  product). [Profile](../design/2026-12-12-0000-lore-portal-mockup-inventory.md#profile).
- [ ] **Denied state for a signed-in caller without read** [C: lorehub, review]
  Owner, 2026-12-12: build the mockup's Denied panel with its Maintainers list (`states.html:105`). lorehub and review
  answer NotFound to a caller without `read`; a signed-in caller without read gets a denied answer instead, and
  readers need a public read of a repository's maintainers (`lorehub.members` needs `admin` or `owner`).
  [States](../design/2026-12-12-0000-lore-portal-mockup-inventory.md#states).

### Deferred

- [ ] **Upstream server-side merge to Lore**
  Third option: add a merge RPC (or fix the merge base in
  `try_fast_forward_merge`, still the parent of the incoming revision in v0.16.0, `branch_push.rs:1598`) in Lore and send a PR upstream,
  instead of the Swarog worker. Stock `loreserver` stays unmodified locally either way.

- [ ] **Push history in the lorehub event bridge**
  Owner decision 2026-12-01 (lore-event-bridge Q5): the bridge emits state differences, so A→B→C between two reads
  is one `lorehub.branch_pushed` A→C, and A→B→A or a lock plus unlock in one window emit nothing. Option (b), to weigh
  later: apply each stream hint's revision in `revision_number` order and fill gaps with `RevisionList`
  (`revision.proto:20-35` in Lore v0.14.0). Changing the event meaning is a DROP-and-boot-fresh contract change.

- [ ] **"Held by others on my files" in My locks**
  Owner decision 2026-12-10 (lore-portal-review): the tab of `UILayout/portal/my-locks.html` listing locks other
  users hold on files the caller's open merge requests change is left out of Step 13. Composing it in the portal
  costs one loreserver diff per open merge request on every page load (a large one cut at 1000 files); it waits for
  a backend link between locks and merge requests.

- [ ] **Binary asset previews in the portal**
  Owner decision 2026-11-23: previews of maps, textures and meshes (the
  `AssetCard` thumbnails and the before/after previews in revision and merge
  request diffs) come in the second or third portal iteration. The first
  iteration shows binary metadata only: size, type, lock state, history and
  size changes. The mockups already show the preview design.

## Notes

- Owner, 2026-12-12: the portal may do any Lore CLI operation a thin client can do, with the user's exchanged
  repository token, once we decide that operation is needed. loreserver checks only the token's signature, iss,
  aud, typ and `resources` claim, never client_id or scope, so the user's role decides what the portal can call.
  Lock/Unlock and BranchCreate/Delete work as they are; BranchPush, Storage Put, commit and merge need revision
  building first (see **Merge**). A revoked role keeps working until the repository token expires (up to 15 min).

- Lore's roadmap promises a review web client for 2027 (`docs/roadmap.md:81-85`
  in the Lore repo); check each Lore release for server-side merge before
  starting either deferred item.
