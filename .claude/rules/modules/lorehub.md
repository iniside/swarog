---
paths:
  - "modules/lorehub/**"
  - "api/lorehub/**"
  - "cmd/lorehub-svc/**"
---

# lorehub

- **lorehub** — the Swarog side of a Lore server (`modules/lorehub`, `cmd/lorehub-svc`, schema `lorehub`); the user ops below; an
  admin provider in `PROVIDER_SLOT`; it serves the registry and user lookups as `lore.user.v1` gRPC on its router
  (`modules/lorehub/src/grpc.rs`), each caller's bearer token checked by accounts' `TokenVerifier`. `UserGet` and `UserFind` are scoped by the request's `partition`: a repository id answers any user to a caller that reads that repository (or to anyone when it is public), else PERMISSION_DENIED; an empty or all-zero partition answers only the caller's own user. `start` declares kind
  `lorehub` (eleven actions, `set-protected` and `review` among them, `modules/lorehub/src/catalog.rs`) plus the five preset roles (viewer/reviewer/developer/lead/admin; developer, lead and admin also hold `review`),
  the global `repo-creator` and `public-viewer` (read, presign; never offered in a role choice) via `declare_roles`, each only when absent (a deleted one returns), with authz in the
  background, retrying with a backoff capped at 30 s; the `/readyz` check `lorehub-catalog` is red until both the
  kind and the roles land and `start` never waits. A
  repository is Lore's 16-byte id (authz resource: 32 lowercase hex) plus a name; lorehub keeps no permission
  table. `register` needs the global `create-repo`, inserts the row first and grants the creator role only
  to the inserting caller, then marks the row `granted`; it answers Ok only for a granted row (an id under
  another name is Conflict, another caller's repeat while the grant is pending is Unavailable
  `REGISTRATION_PENDING`, the inserting caller's repeat finishes the grant). `unregister` needs `owner`
  (global or on the resource), deletes the row, then `drop_resource`; a pending row answers Unavailable unless the
  caller holds global `owner`; an id with no row and no holder is unknown and Ok. `rename` needs `owner` too, checked
  before the name, and never conflicts (names are not unique; Lore owns that): unknown id NotFound, pending row
  Unavailable, the stored name a no-op. Marking a row granted, renaming a granted one and deleting a granted one each
  emit durable `lorehub.repository_changed` (`registered`/`renamed`/`unregistered`) in the same transaction. `list`
  pages the granted rows on which the caller holds `read`, each with what lorehub's own tables keep of it (one query): the
  description and default branch the create intent carried (copied by the registering insert; NULL for a CLI or admin
  create), the last push the bridge's stream wrote from loreserver's push event (the latest event's user, written
  with now() before the stream's next reconcile, the last write wins; never the reconcile, so a first sighting or a push made while the stream was down leaves it; the
  admin page reads the same columns), with the pusher's handle from one accounts lookup per page (a failed lookup leaves the handles `None`, the
  list still answers), and the lock count (`None` without the bridge). The user ops (`lorehubapi::User`, through the
  gateway with a user token; `modules/lorehub/src/user.rs`, `members.rs`) are `list`, `create`, `delete`, `members`,
  `addMember`, `changeMember`, `removeMember` (these four need `admin` or `owner`, the `lorehubapi::ADMIN_ACTION` and `OWNER_ACTION` names tracker's link check also reads; without `read` NotFound), `protect` (`set-protected`),
  `reviewerCandidates` (`write`, a reader Forbidden; `modules/lorehub/src/reviewer_candidates.rs`: the handles alone of the other users holding `write` or `review` through a role on the repository, one page of 500 holders, at most 100 by name with a `more` mark, any authz or accounts failure Unavailable `REVIEWERS_UNREADABLE`),
  `updateDetails` (`admin` or `owner`; `modules/lorehub/src/details.rs`: sets `description` and `topics` together, Conflict `DETAILS_CHANGED` when the stored ones are not the ones shown, compared in the UPDATE itself; at most 10 topics, lowered and without repeats; line endings become LF; loreserver's own description stays),
  `commitChange` (`write`, no agent; `modules/lorehub/src/commit.rs`: files of a branch changed at the head the caller saw with their own repository token, 700 KiB as base64, or content stored on loreserver before, 20 files, 100 MiB each and 500 MiB together, which `core/loreclient/src/stored.rs` checks to be there whole; no row is kept, the branch's head and history settle an unclear push, else `unknown`),
  `setVisibility` (`owner`), `locks` (`read`; a repository's locks as the bridge last saw them, one branch or all), `myLocks` (the caller's locks in the repositories they read; both Unavailable without the bridge), `users` (`read`; at most 256 user ids to `{id, handle, display_name}` from one accounts lookup, unknown ids left out) and `publicList` (`auth = "none"`: the rows `LOREHUB_PUBLIC_CLIENT_ID` reads, an empty page
  when unset), with `publicSearch` (`modules/lorehub/src/search.rs`: the same rows filtered by a part of the name, stored description or a topic, ignoring case and with `%` and `_` literal, and by one whole topic; latest push first, keyset cursor, authz asked on every call), `publicLocks` and `publicUsers` beside it (a repository that client reads, else NotFound; `publicUsers` answers one handle per id sent, `""` for an unknown id). `pin` and `unpin` (`pin` needs `read`, else NotFound; Ok when already pinned; at most `MAX_PINS` = 20 per user, counted under a per-user advisory lock, and pins on repositories the caller no longer reads do not count) write `lorehub.pinned_repositories`, a row that cascades with its repository; `pinned` answers the pins the caller still reads, newest first, with the `list` fields but empty `actions`. `setStar`, `setWatch` (each with the wanted state) and `marks` (the caller's own two states; `modules/lorehub/src/marks.rs`) need `read`, the caller's own or the anonymous client's, else NotFound, but undoing never does; they keep `lorehub.repository_stars` and `lorehub.repository_watches`, which cascade with the repository, and every `Repository` row carries the plain counts `stars` and `watchers`, never who. Watch notices (`modules/lorehub/src/watch_notices.rs`): the reconcile that emits a default-branch push, and the deliveries of `review.opened`/`review.updated` for a merge request opened or made ready (`lorehub.review-opened.v1`, `lorehub.review-updated.v1`, `AfterRegistration`), queue a `lorehub.watch_notices` row when the repository is watched; a leased worker (`/readyz` `lorehub-watch-notices`) asks authz who reads it at send time and emits the private `lorehub.watch_notified` (no `lorehub.events` row, no webhook, not in audit), a page of 100 watchers per event and transaction, never the actor, the author or a named reviewer; an unreachable authz keeps the row, dropped after 24 h. `activity` pages the branch events of `lorehub.events` (pushed, branch created, branch deleted; a seeded creation left out) in the repositories the caller reads now, newest first by keyset cursor (`limit` 0 Invalid, over `MAX_ACTIVITY_LIMIT` = 50 clamped), each actor labelled agent (with its owner's handle), person or unknown from one `accountsapi::Agents::parents_of` and one `Directory` lookup per page; a failed lookup labels `unknown` and never fails the page, so `init` requires `Agents` as well as `Directory`. lorehub subscribes `lorehub.user-deleted.v1` to `user.deleted`: the delivery tx deletes the user's pins, stars and watches and writes a permanent `lorehub.purged_users` tombstone, after which `pin`, `setStar` and `setWatch` for that id are NotFound. `create` (global `create-repo`) and `delete` (`owner`) write a `lorehub.repository_intents` row, then call
  loreserver with the bridge's service token; the bridge client's register or unregister then acts as that intent's
  user. The admin Access tab shows a repository's holders by name
  with their role and its actions, never a global role; Add User… / Change role… / Remove write the grant through
  `AuthzWrite`'s checked grant and revoke and work with no loreserver: Add refuses a user who already holds a role
  there (the role asked for too), and Change role and Remove act only while the holder's role is the one the row showed
  (else, a holder already gone or already at the new role included, the operator is asked to reload); and lorehub also resolves accounts' `ClientDirectory` to name client holders. A user's page has a
  Repositories tab listing the user's lorehub grants by repository name (`urc-*` or an id with no granted row shows as
  an unknown repository), with Add Repository… / Change role… / Remove through the same checked writes, and a
  "Can create repositories" switch showing the user's global role on `lorehub` (yes for `repo-creator`, no for none,
  another global role by name, never replaced) that grants or revokes the global `repo-creator` through `AuthzWrite`'s
  checked global grant and revoke against the state the form showed (else the operator reloads). The Access tab's
  Visibility panel makes a repository public or private by granting or revoking `public-viewer` of the anonymous client
  `LOREHUB_PUBLIC_CLIENT_ID` (optional, format-only check at `init`) through the same checked writes, refusing Make public
  while that role is missing or holds an action beyond read and presign; that client is
  never shown as a holder, and the Repositories table shows each repository's visibility.
  `LOREHUB_DEFAULT_GLOBAL_ROLE` (optional) is the global role on `lorehub` a user gets at a non-guest registration or a
  guest's promotion unless they hold one there (`default_role.rs`); `/readyz` `lorehub-default-role` is red while the
  kind lacks it.
  Every authz error passes through (an unreachable authz is Unavailable, never allow); a caller is a user
  or a service client, each authorized as itself. `LORE_LOGIN_AUDIENCE` (the token audience of the Lore CLI's
  login client; the portal's uses `swarog`) is required: unset fails `migrate`; blank, malformed, web or `swarog` fails `init`
  (setup: `docs/reference/lorehub.md`). lorehub
  requires `accounts` and resolves its `TokenVerifier`, `Directory`, `ClientDirectory` and (with the bridge) the
  `ServiceTokens` mint at `init` (lorehub-svc dials accounts-svc). A configured resource server declares the wildcard `urc-*`
  (`modules/lorehub/src/catalog.rs`), the `resource_id` of a service token for the whole server; `LORE_ROOT_DOMAINS` gives that server's tokens
  their `root_domains`. `migrate` refuses a `lorehub.repositories`, `lorehub.repository_intents` or `lorehub.locks` without a column
  added after its first release (`ADDED_COLUMNS`, `modules/lorehub/src/lib.rs`): a local database is dropped and rebooted; the live host needs a forward migration with the owner's go. `topics` is such a one (`REPOSITORY_MIGRATIONS`), so it is not in `ADDED_COLUMNS`. `scheduler.fired{lorehub-events-prune}` (daily) deletes `lorehub.events` rows older than
  90 days. The event bridge (`bridge.rs`, `leader.rs`, `reconcile.rs`, `streams.rs`) turns loreserver's
  lossy `Subscribe` hints into durable `lorehub.branch_pushed/branch_created/branch_deleted/lock_changed`: a reconcile
  reads `BranchList` and lock `Query` with no pool connection held, diffs against `lorehub.branch_heads`/`lorehub.locks` and
  `emit_tx`s the differences in one transaction, so A→B→C between reads is one push A→C. That transaction bumps the
  row's generation only from the value read before Lore; a moved generation reads Lore again, at most 3 times, then
  fails for the backoff. The streams and the sweep share one `Semaphore` of 4 permits (`CONCURRENT_RECONCILES`). It runs only when `LORE_GRPC_URL`,
  `LOREHUB_BRIDGE_CLIENT_ID` and `LOREHUB_BRIDGE_CLIENT_SECRET` are all set (a partial set, or one without
  `LORE_AUDIENCE`, fails `init`); `LORE_GRPC_CA_FILE` (`https` only) and `LOREHUB_BRIDGE_SWEEP_SECS` (1 to 86400,
  default 60) need them too. One replica leads at a time: a session advisory lock `pg_try_advisory_lock(0x6c6f7265,
  1)` on a dedicated connection with `idle_session_timeout` 30 s, so **PostgreSQL 14+** is required; correctness
  never rests on it. `/readyz` check `lorehub-bridge` exists only with the bridge: red when the loop died, or when this
  process leads and its last complete sweep is older than 3 sweep periods; a follower is green. Setup:
  `docs/reference/lorehub.md`. Open limits: `docs/todo/lorehub.md`.
  `init` also serves `lorehubapi::Revisions` (wire-only, `modules/lorehub/src/revisions.rs`) on lorehub's internal edge face:
  `branch_head`, `merged_heads` (at most 100 candidates; the walk is `modules/lorehub/src/ancestry.rs`) and
  `default_branch` (loreserver's `RepositoryGet`; `None` for an unknown repository or one naming no default branch) and `public_read` (true when the anonymous client holds `read` on the repository, false with no anonymous client or no granted row, Invalid for a malformed id, Unavailable when authz is unreachable),
  `touched_patterns` (`modules/lorehub/src/touched.rs`: which of at most 50 path patterns a merge of two heads touches, matched while `RevisionDiff` streams, from the merge base when both heads moved; its own 45 s deadline, never NotFound, a diff not read to its end is an error),
  and the one write, `archive_branch` (`modules/lorehub/src/archive.rs`: Lore's `BranchDelete` at an expected head; it checks no user permission, the
  caller does; refusals are the typed `ArchiveRefusal`, and Unavailable may hide a delete that went through). It refuses a repository with no granted row, sends no delete
  unless the default branch is known, asks loreserver for the
  branch's locks, never `lorehub.locks`, needs `write` on the service client, and its refusal words are pinned by `scripts/lore-live-test/loreserver.sh`.
  `others_may_review` (`other_reviewers.rs`) says from authz's holders whether another user may review a repository,
  `true` when the lists were not read whole.
  Without a configured loreserver every method but `public_read` and `others_may_review` answers Unavailable. `init` serves `lorehubapi::Merges` beside it (wire-only, `modules/lorehub/src/merges.rs`): `build_merge` and
  `push_merge` run over `core/loreclient` with the caller's own repository token, checked by `TokenVerifier` for `LORE_AUDIENCE` and for being that
  person's, never with the service token; no authz check, the caller owes its rules; every refusal is typed, and only an Invalid error or `not_sent`
  says that a push cannot land; one build per person at once, 6 s each; `build_update` and `push_update` merge a branch's target into it, held to the head of the branch that moves and to the locks on it alone; `LORE_GRPC_CA_FILE` refuses both. The same value serves `lorehubapi::Changes` (`modules/lorehub/src/changes.rs`): `create_branch` (caller-chosen id, repeatable, start on the parent's first-parent line), `build_change` (also for a branch to come, by its `parent` and start) and `push_change`, 8 s each (a build with stored content 10 s), and `build_suggestion` (`suggest.rs`, 6 s: one line followed from an older revision to the head and replaced; the branch's messages above that revision tell whether it was applied already, and an unread history refuses), with the person's token alike and never for an agent or while accounts cannot say. `lorehub.branch_created` carries `pushed_by` when the stream
  heard that branch's push before the reconcile that first saw it, and `seeded` when that reconcile is the
  repository's first committed one (`lorehub.reconciled_repositories`, written in its transaction; a first reconcile
  listing no branch counts, a branch after every branch was deleted is unseeded); a branch created unseeded with no pusher waits in
  `lorehub.first_pushes`, and its first head change is emitted as `lorehub.branch_pushed` with `first_push`. Both events also carry `revisions` (first-parent
  line from the new head to the old head or fork point, at most 50, each with `message`, `committed_at`, `committed_by`, `created_by` and `metadata_read`; a message over 1024 bytes keeps
  its last paragraph when that is at most half the limit; none for a seeded branch), `revisions_truncated` and `on_default_branch`
  (`docs/reference/lorehub.md`).
