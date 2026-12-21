---
paths:
  - "modules/**"
  - "api/**"
  - "cmd/**"
  - "demos/**"
  - "core/admin/**"
---

# Domain modules

Per-module mechanics live in each `modules/<name>/src/lib.rs` header and the
`api/<name>/` traits; this file keeps cross-module contracts, seam choices and gotchas.

- **accounts** — Federated login is one op over the provider registry;
  `KNOWN_PROVIDERS` means *buildable*, so an unknown name is 400 and a
  known-but-unconfigured one is 503. Provider name constants are the contract's
  (`accountsevents::providers`), re-exported by the impl. Refresh reuse outside the
  30s grace window kills that family only, never the user's other devices. A guest
  gaining its first non-guest identity emits durable `user.promoted`. Access tokens
  are 15-minute ES256 `at+jwt` JWTs (`accountsapi::ACCESS_TTL_MINUTES`). The gateway
  verifies them locally against a snapshot of `accounts.token_state`
  (`accountsapi::TokenState`: signing keys plus family, user and client
  revocations), pulled every `accountsapi::TOKEN_STATE_PULL_INTERVAL` (5 s); with no
  snapshot pulled in the last 60 s every bearer is unavailable (503) and the `/readyz`
  `token-state` check is red. A process hosting a gateway without that capability
  FAILS STARTUP unless `GATEWAY_DEV_VERIFIER=1` (dev verifier, loud warn);
  `GATEWAY_DEV_VERIFIER` is explicit-only (default OFF); the split proof never sets
  it. `ACCOUNTS_DEV_SEED` (explicit-only, default OFF) inserts the `dev-game` client
  and the public `tracker-cli` client (device code + refresh) when absent. The hosted browser login lives under `/accounts/oidc`
  (served by accounts; the Epic and Google OAuth callbacks carry its security headers); its cookies are `Secure` unless `ACCOUNTS_COOKIE_SECURE` is
  `0`/`false`/`off` (dev/proof opt-out, loud warn), and password self-registration
  stays behind `ACCOUNTS_OPEN_REGISTRATION` (default OFF). `/token` and `/device_authorization` answer 429 (`Retry-After: 1`) when the per-IP sign-in bucket (`LoginLimiter`) is empty and charge it only for `invalid_client` and `invalid_grant`. accounts is the OIDC issuer
  (`ACCOUNTS_OIDC_ISSUER`, default `accountsapi::DEFAULT_OIDC_ISSUER`): its ES256 signing keys
  live in `accounts.signing_keys` sealed under `ACCOUNTS_SIGNING_KEK`, which is REQUIRED
  (unset, malformed, or a KEK that cannot open a stored key fails startup). It serves
  `/authorize` (code flow, PKCE S256 for every client, no consent screen), `/token`
  (`authorization_code`, `refresh_token`, device grant, `client_credentials`, token exchange),
  `/device_authorization` with its
  approval pages under `/device` (RFC 8628) and `/revoke` (RFC 7009) under the issuer path. A
  code lives 60 s, is single-use and bound to the browser session (`ON DELETE SET NULL`, so
  signing out kills it); a second redemption is refused and revokes the first one's tokens.
  A confidential client holds only `authorization_code`, `refresh_token`, `token-exchange` and `client_credentials`
  and the op path refuses it; a client refreshes only its own families. `client_credentials` mints a 15-minute service token
  (`is_service_account`, no refresh token) whose `resources` come from authz for the client principal; with an audience,
  a client that holds the action on at least one resource but no global role gets a list-only token (`resources: []`);
  deleting a client emits durable `client.deleted`; `accounts.client_directory`
  (`accountsapi::ClientDirectory`, wire-only) lets authz check a client principal; `accounts.service_tokens`
  (`accountsapi::ServiceTokens`, wire-only, no `#[http]` so the gateway never takes a client secret) mints that
  same token for a client id, secret and audience (lorehub's bridge); a wrong secret or unknown client is
  `Unauthorized`, a client without access to the audience `Forbidden`. An agent is a user row plus an
  `accounts.agents` row naming its parent (`accountsapi::AgentAccounts`: create, list, disable, enable,
  delete and issue a session, all the parent's own, at most `MAX_AGENTS_PER_PARENT` = 32; another's agent
  is `NotFound`, an agent calling them `Forbidden`); it emits no `user.registered`, holds no login
  (`link` is `Forbidden`) and a parent's delete deletes it with its own `user.deleted`. An account is
  suspended when it, or its parent, has an `accounts.suspensions` row (`suspended_sql`, one predicate):
  every mint is `Unauthorized` `ACCOUNT_SUSPENDED` and live tokens are revoked. `accounts.agents`
  (`accountsapi::Agents`, wire-only `parents_of`) lets tracker treat an agent as its parent; lorehub and review label the actors of their activity ops with it (`accountsapi::actor_labels`, `ActorKind` agent, person or unknown). The ID token is `typ=JWT`, which the
  verifiers refuse as an access token. Endpoints, errors and the Lore relying-party advice:
  `docs/reference/accounts-oidc.md`. `wallet` grants starter
  currency on `user.promoted` (and non-guest `user.registered`) when configured.
  Self-delete: `begin` mints/upserts a confirmation ticket (a repeat returns the same
  live one); `delete` consumes it and in one tx writes a user revocation and deletes
  the user's token families, reserves the handle
  PERMANENTLY (closing impersonation-by-recycling), writes a permanent receipt,
  deletes the user row and emits durable `user.deleted` (`MinRetention{90d}`). An
  unknown/expired/foreign ticket is `NotFound`, never `Forbidden`. `#[retry_safe]` on
  `delete_account` covers only the gateway→accounts internal-edge replay (the receipt
  answers it); a client re-POST is a 401 only once the gateway's next `token_state` pull
  carries the user revocation. Twelve modules
  (`characters`, `inventory`, `friends`, `groups`, `notifications`, `wallet`,
  `storage`, `authz`, `review`, `tracker`, `party`, `lorehub`) subscribe to `user.deleted` (`audit` logs it as a thirteenth
  subscriber, a sink), ten of them tombstone the user in a per-module
  table and drain it via a five-minute `user-purge` sweep (`party` and `lorehub`
  purge in the delivery tx and keep a permanent tombstone). Tracker row and open gaps:
  `docs/roadmap/feature-tracker.md` (`accounts` self-delete),
  `docs/todo/account-deletion.md`, `docs/todo/accounts.md`.
- **authz** — wire-only: `AuthzCatalog` (a module declares a kind and its actions, and
  adds the roles a kind lacks, leaving an existing role as stored; a declared role an operator
  deletes returns at the next declaration), `AuthzWrite`
  (grant/revoke, a checked grant and revoke that write only while the principal's role on the
  resource is the one the caller saw, the same checked grant and revoke of a principal's global role
  on a kind, creator grant/drop resource; the checked ops refuse strictly, a held role equal to the
  one asked for or an already absent grant included, and are not `#[retry_safe]`, so a lost answer
  is Unavailable; given `keep`, the checked grant and revoke on a resource refuse with `LAST_HOLDER` a write that
  would leave no user holding that action there where one did, counted under the resource's lock) and `AuthzQuery` (actions, resources, holders, a kind's roles, a principal's grants
  on a kind, a principal's global role on a kind) over `authz-svc`'s internal edge; editing or
  deleting a role, and an unchecked set or clear of a global role, are `Service` methods, not on the
  wire. A principal is a user or a service client (a client
  write is checked through `accountsapi::ClientDirectory`). A deleted user's grants and global roles are
  purged on the `user-purge` schedule, a deleted client's (`client.deleted`) on the same fire
  (`modules/authz/src/lib.rs` header). Operators use the
  `Access control` page (`modules/authz/src/admin.rs`, a `controlplane::Provider` served
  over `cp.*` in both topologies): a kinds table and, per kind, Roles, Global, Grants and
  Effective tabs. Viewers read; Operators create, edit and delete roles, set the creator
  role, and set, change or clear global roles and grants. Role and creator-role edits are
  compare-and-set on the revision the form showed, and the Effective tab answers what a
  user may do on a kind or resource.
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
  `setVisibility` (`owner`), `locks` (`read`; a repository's locks as the bridge last saw them, one branch or all), `myLocks` (the caller's locks in the repositories they read; both Unavailable without the bridge), `users` (`read`; at most 256 user ids to `{id, handle, display_name}` from one accounts lookup, unknown ids left out) and `publicList` (`auth = "none"`: the rows `LOREHUB_PUBLIC_CLIENT_ID` reads, an empty page
  when unset), with `publicLocks` and `publicUsers` beside it (a repository that client reads, else NotFound; `publicUsers` answers one handle per id sent, `""` for an unknown id). `pin` and `unpin` (`pin` needs `read`, else NotFound; Ok when already pinned; at most `MAX_PINS` = 20 per user, counted under a per-user advisory lock, and pins on repositories the caller no longer reads do not count) write `lorehub.pinned_repositories`, a row that cascades with its repository; `pinned` answers the pins the caller still reads, newest first, with the `list` fields but empty `actions`. `activity` pages the branch events of `lorehub.events` (pushed, branch created, branch deleted; a seeded creation left out) in the repositories the caller reads now, newest first by keyset cursor (`limit` 0 Invalid, over `MAX_ACTIVITY_LIMIT` = 50 clamped), each actor labelled agent (with its owner's handle), person or unknown from one `accountsapi::Agents::parents_of` and one `Directory` lookup per page; a failed lookup labels `unknown` and never fails the page, so `init` requires `Agents` as well as `Directory`. lorehub subscribes `lorehub.user-deleted.v1` to `user.deleted`: the delivery tx deletes the user's pins and writes a permanent `lorehub.purged_users` tombstone, after which `pin` for that id is NotFound. `create` (global `create-repo`) and `delete` (`owner`) write a `lorehub.repository_intents` row, then call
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
  added after its first release (`ADDED_COLUMNS`, `modules/lorehub/src/lib.rs`): a local database is dropped and rebooted; the live host needs a forward migration with the owner's go. `scheduler.fired{lorehub-events-prune}` (daily) deletes `lorehub.events` rows older than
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
  `default_branch` (loreserver's `RepositoryGet`; `None` for an unknown repository or one naming no default branch) and `public_read` (true when the anonymous client holds `read` on the repository, false with no anonymous client or no granted row, Invalid for a malformed id, Unavailable when authz is unreachable).
  Without a configured loreserver every method but `public_read` answers Unavailable. `lorehub.branch_created` carries `pushed_by` when the stream
  heard that branch's push before the reconcile that first saw it, and `seeded` when that reconcile is the
  repository's first committed one (`lorehub.reconciled_repositories`, written in its transaction; a first reconcile
  listing no branch counts, a branch after every branch was deleted is unseeded); a branch created unseeded with no pusher waits in
  `lorehub.first_pushes`, and its first head change is emitted as `lorehub.branch_pushed` with `first_push`. Both events also carry `revisions` (first-parent
  line from the new head to the old head or fork point, at most 50, each with `message`, `committed_at`, `committed_by`, `created_by` and `metadata_read`; a message over 1024 bytes keeps
  its last paragraph when that is at most half the limit; none for a seeded branch), `revisions_truncated` and `on_default_branch`
  (`docs/reference/lorehub.md`).
- **review** — merge requests between two branches of a Lore repository (`modules/review`, `cmd/review-svc`,
  schema `review`; contracts `reviewapi`, `reviewevents`). Twenty-two `#[http]` user ops (`api/review/api/src/lib.rs`) and three `auth = "none"` public twins: under
  `/review/merge-requests` list, open_counts, get, create, ready, edit, set_reviewers,
  comment, resolve, review, viewed, viewed_files, close, reopen, override_review (author only, and the author must hold `write`, at the current source head,
  with the rules' `override_allowed`; posts the reason as a comment and passes the gate until the next push); under `/review/repositories/{id}/rules` rules (`read`)
  and set_rules (lorehub `admin` or `owner`, compare-and-set on `revision`), one `review.repository_rules` row per
  repository (defaults without one: review required, round limit 2, one approval, override allowed), which `get`
  turns into `merge_allowed` and `merge_blockers`, counting only the verdicts of reviewers who hold `write` or `review` now; the repository purge deletes the row. `list` takes `with_review_state` (false when absent), which fills `review_states` beside `items` with each row's reviewers, `approvals` and `merge_allowed` as `get` computes them (one shared gate function), at the cost of the reviewer reads and the per-reviewer authz checks; without it `list` asks authz only for `read`, and `publicList` never fills it. `activity` (`/review/activity`) pages the lifecycle events (opened, ready, reviewed, merged, closed, reopened, overridden) of merge requests in the repositories the caller reads, newest first by keyset cursor (`limit` 0 is 50, more is clamped to 50, negative is Invalid), leaves out a repository with a purge tombstone, and labels each actor like lorehub's `activity`. `list` takes `state` `open` (open and not a draft), `draft` (open drafts), `closed`, `merged` or
  empty, and its `counts` carry `draft` beside `open`. `open_counts` answers the open merge requests, drafts included, of up to
  `MAX_COUNTED_REPOSITORIES` repositories in one call and leaves out those the caller cannot read. `list` with an empty `repository` reads every repository the caller may read, filtered by `author_id` and `reviewer_id` (user ids). `review` and `comment` take an optional `model` (at most `reviewapi::MAX_MODEL_BYTES` = 64) and `agent_type` (at most `MAX_AGENT_TYPE_BYTES` = 256), control characters Invalid, declared and not verified; they are stored create-only in `review.verdict_provenance` (per reviewed timeline row) and `review.comment_provenance` (per comment), both cascading, in the op's transaction, and read back on `ReviewComment`, `TimelineEvent` (reviewed rows) and `Reviewer` (latest reviewed row while the state is a verdict), public twins too. `edit` (author only, open only) replaces the title and description and emits `review.updated`; a comment on a line names its `side` (`old` or `new`). Every user op asks `AuthzQuery` for `read` on the repository (authz kind
  `lorehub`); a merge request in a repository the caller cannot read is NotFound. `create` also needs `write` and `review` needs `write` or `review`, `close` and `reopen` the author or `write`, `resolve` the author, the thread's author or `write`, `set_reviewers` and `override_review` the author holding `write`, else Forbidden; `comment` and `viewed` need only `read`. The public twins `publicList`, `publicGet`, `publicTimeline` (`/review/public/merge-requests/...`, read only; only `publicGet` asks `AuthzQuery`, for `write` or `review` of each reviewer, to count their verdicts) read a repository the anonymous client `LOREHUB_PUBLIC_CLIENT_ID` reads (`Revisions::public_read`, else NotFound), clear every user id and show an unknown user as "unknown user"; `publicList` takes one `repository` (an empty one is Invalid) and has no user filters. `requires` authz, lorehub and accounts (`init` takes `accountsapi::Directory` and `Agents` from it):
  `create` reads both branch heads over `lorehubapi::Revisions` and resolves reviewer handles through
  `accountsapi::Directory` before its transaction opens; `create` and `set_reviewers` refuse a reviewer who holds neither
  `write` nor `review` (Invalid, as for an unknown handle). `comment` and `review` resolve `@Name#1234` mentions in the body (at most
  10 handles, readers only, never the actor) before the transaction, and the events carry the recipients
  (`reviewer_ids`, `mentioned_ids`) for `notifications`. Each write and its durable `review.*` event
  (`opened/updated/commented/reviewed/closed/reopened/merged`, `MinRetention{30}`; `opened`, `updated` and `merged` carry the description, `merged` also `source_branch` and `into_default_branch`) commit in one transaction under the
  repository's advisory lock. A merge request's `number` (`!1`, `!2`…) comes from one identity sequence for every repository,
  never reused (a purged merge request's number included), and rides every `review.*` event; ops still address it by id. `lorehub.branch_pushed` keeps the source head of open and closed merge requests and queues
  `review.merge_checks` rows; a worker started in `start` (5 s poll, `/readyz` check `review-merge-checks`, red only
  when the loop died) drains them through `lorehubapi::Revisions::merged_heads` and marks matches merged.
  A draft opens on the first push of a new branch, as lorehub marks it: `lorehub.branch_created` naming a pusher with
  `seeded` false, or `lorehub.branch_pushed` with `first_push` naming a pusher, queues a `review.auto_opens` row (none
  for a purged repository or a branch that ever had a merge request); the same worker opens a draft from it into the default branch
  (`Revisions::default_branch`), titled with the branch name and authored by the pusher if they read the repository,
  and drops it for no default branch, the default branch itself or a deleted branch. Purge:
  `user.deleted` and `lorehub.repository_changed` plant tombstones, the `user-purge` fire drains them (64 merge
  requests per fire). The `tracker mr` commands call these ops (`docs/reference/tracker-cli.md`). Limits: `docs/todo/review.md`, detection: `docs/reference/lorehub.md`.
- **characters / inventory** — the modularity reference case: plain-id relations,
  sync `Ownership` authz over the wire, starter-grant/wipe via durable
  `character.created/deleted`. `INVENTORY_DEV_GRANT` (explicit-only, default
  OFF/fail-closed, set by the `devctl` and split-proof development profiles) enables
  the simulated-IAP grant route. `scheduler.fired{inventory-grants-prune}` deletes
  `inventory.operator_grants` rows older than 30 days (`OPERATOR_GRANT_RETENTION_DAYS`).
- **config** — The NOTIFY payload is value-less (`pg_notify` hard-caps at 8000 bytes
  and the invalidation callback re-reads the whole snapshot anyway); the durable
  `config.changed` event still carries the full `value`. Local `Service` and remote
  `CachedConfig` (via `configrpc`) apply only newer revisions; `CachedConfig` keeps
  boot-fill-or-fail-startup. Each `config.settings` row carries `revision`, the
  global revision of the write that last wrote it, stamped by the `settings_stamp`
  BEFORE trigger (writers never supply it); the admin edit compares-and-swaps on it.
  The AFTER trigger appends one `config.setting_history` row per insert, update and
  delete with that revision and the writer: the `config.writer` setting the module's
  writers set for their own statement (the operator, or "system"), else the database role.
  The same trigger trims the key's history to its newest `store::MAX_REVISIONS` rows (the
  panel's bound, one constant feeding both), a delete entry counting like any other; the
  `CREATE OR REPLACE` function re-applies on boot, so no drop is needed.
  On a local database the column rolls out by `DROP SCHEMA config CASCADE` and a fresh boot; the live host
  needs a forward migration with the owner's go. An old table boots but fails on its first write.
- **admin** — `core/admin` (a core module, not under `modules/`): GameOps portal at `/admin` (minijinja over the embedded Go-era theme),
  owning schema `admin`. CSRF is checked BEFORE the local/remote editability
  decision; one generic 401 for wrong-pass/unknown-user/locked (no username oracle);
  `Secure` cookie (the logout clearing cookie too) unless `ADMIN_COOKIE_SECURE=0` (dev opt-out, loud warn). Session tokens and reveal keys are stored as SHA-256 hex digests (the CSRF token stays raw); `POST /admin/login` answers 403 to `Sec-Fetch-Site: cross-site` before any attempt row. The events page's raw poison payload is its own Operator-only panel. The argon2
  permit is owned BY the blocking closure (not the async handler frame) so a
  cancelled request can't release it while the hash keeps running; login admission
  (`login_slots`/`IpLimiter`) still releases on cancel by design. The
  `admin_login_attempts_updated_idx` addition rolls out on a local database by `DROP SCHEMA admin CASCADE`,
  fresh boot, then user reseed with `adminctl`; the live host needs a forward migration with the owner's go. Users are created
  by **`cargo run -p adminctl`** (`create-user` upsert = also password reset,
  `--password-stdin`/`ADMINCTL_PASSWORD`, never argv) wrapped by the **`install`**
  script; zero-user boot warns instead of failing; `ADMIN_OPEN=1` bypasses sessions
  AND CSRF (deliberately open local portal, loud warn). `ADMIN_DEPLOYMENT_NAME` (read once at
  init, unset shows "—") names the deployment in the sidebar and the dashboard subtitle. `ADMIN_USER`/`ADMIN_PASS` no
  longer exist. Emits durable `admin.action` (login events local in BOTH topologies;
  form-submit where the form's module is co-hosted; field names only, never values).
  Remote providers are reached over the QUIC `cp.*` face
  (`controlplanerpc::register_face` / `remote_factory`; providers contribute to
  `controlplane::PROVIDER_SLOT`). admin-svc has a DB (schema `admin` + the
  durable plane).
- **audit** — zero-coupling raw durable sinks for the 31 ledger topics
  (`character.created/deleted`, `user.registered`, `user.promoted`,
  `user.deleted`, `config.changed`, `match.finished`, `admin.action`,
  `wallet.changed`, `friend.requested/accepted/removed`,
  `group.created/member_joined/member_left/role_changed`,
  `lorehub.branch_pushed/branch_created/branch_deleted/lock_changed/repository_changed`,
  `review.opened/updated/commented/reviewed/closed/reopened/merged`,
  `store.order_paid/order_refunded`, `shipping.status_changed`):
  thirty-one independent subscriptions (`audit.<topic-kebab>.v1`) plus a 32nd reacting to
  `scheduler.fired{audit-prune}` (`AUDIT_RETENTION_DAYS`, default 30). A new logged
  topic is a required edit to `DURABLE_TOPICS`.
- **scheduler** — each fire runs on its own DEDICATED connection so an abort can
  never strand the advisory lock in the pool; the whole tick shares ONE 30s budget
  (exhaustion skips the remaining due schedules to the next tick); `stop()`
  grace-then-aborts (4s, under the app-level 5s). `SCHEDULER_ENABLED`.
- **match / rating / leaderboard** — `/match/report` requires a `ReportId`
  idempotency key: a duplicate with the SAME winner/loser is a 202 no-op, with a
  DIFFERENT winner/loser a 409; `report` is explicitly `#[retry_safe]`. HTTP body keys
  are Go-parity `Winner`/`Loser`; the durable `match.finished` payload is snake_case
  `winner`/`loser` — a distinct shape. Rating is a persistent MMR projection provided
  as wire-only `MmrReader`; restarts preserve MMR.
- **apikeys** — A key references a role; editing a role's policy re-scopes every key
  pointing at it. Secrets are stored ONLY as a SHA-256 digest plus display prefix;
  plaintext is shown once on create. The gateway REQUIRES `X-Api-Key` (HTTP) /
  `api_key` (client-QUIC) on every op-dispatched request: 401 missing/invalid, 403
  denied, 503 (distinct from 401) when the verifier itself is load-shedding, so an
  uncached-but-valid key is never reported as invalid; 5s TTL cache never caches infra
  errors. `/healthz`, `/metrics` and passthroughs stay keyless. Dev keys
  `dev-key-client` (NO `match.report`) + `dev-key-server` (`full`) seed ONLY when
  `APIKEYS_DEV_SEED` is explicitly truthy; a gateway process without the capability
  FAILS STARTUP unless `APIKEYS_DEV_ALLOW=1` (allow-all, loud warn). Role create, edit and delete in the admin page need the Admin role. The admin page
  is a `controlplane::Provider` in `PROVIDER_SLOT`, remotely reachable via the
  `cp.*` face in both topologies.
- **wallet** — `credit`/`debit` are wire-only (no `#[http]`, no `Identity`): a client
  can never move its own money. A movement's idempotency identity is `(user_id,
  currency, signed delta, reason)` under a REQUIRED, ledger-`UNIQUE`
  `idempotency_key`, licensing `#[retry_safe]` on `credit`/`debit` the way
  `match.report` licenses it on `ReportId`. The optional starter grant reacts to
  `user.promoted` and non-guest `user.registered` (`AfterRegistration`, topics
  retain 7 days) through two subscriptions sharing one `starter:{user_id}` key, so
  a guest who registers then promotes is granted exactly once and one who never
  promotes never. Dev currencies `gold`/`gems` seed ONLY when `WALLET_DEV_SEED` is
  explicitly truthy; the seed is insert-if-absent so an operator's catalog edit
  survives a restart.
- **notifications** — the first module whose job is to *consume* other modules'
  durable events. Content subscriptions are `AfterRegistration` (`Genesis` would
  replay retained history into every existing inbox): `wallet.changed` (only
  `delta > 0`) and `user.promoted` (welcome row), `friend.requested/accepted`, the seven `review.*` topics
  (`notifications.review-<topic>.v1`), plus a prune reacting to
  `scheduler.fired{notifications-prune}`. A review event writes one row per recipient review named in the
  payload (actor never; sorted ids; dedup key `{event_id}:{user_id}`; kinds `review.requested/mentioned/commented/
  approved/changes_requested/merged/closed/reopened`; a user in several roles gets the first kind of the table in
  `modules/notifications/src/review.rs`), carrying `actor_handle`, `repository`, `subject` (the merge request id),
  `number` (its `!number`, `0` on a row of another kind), `file` and `line`; `profile-lorehub` hosts the module. `list` filters by `unread_only`, `repository` and `kind` and
  returns the unread count; `mark_all_read` stamps only unread rows at or older than the page's `newest` that
  match the list's `repository` and `kind` filters. List cursor is opaque keyset in the request BODY (the `#[http]` grammar has no query-parameter source); `DELETE` is not
  `#[retry_safe]` (a replay is 404). Another user's row is `NotFound`, never
  `Forbidden` — a 403 is an enumeration oracle. Operator mail's idempotency key
  shares the `source_event_id` column with event dedup, disjoint by an
  `admin-send-mail-` prefix; a resubmit with an edited body is 409.
  `NOTIFICATIONS_RETENTION_DAYS` unset takes the default, present-but-unusable FAILS
  STARTUP. Known gap: `match.finished` produces no inbox row — its `winner`/`loser`
  are opaque contestant strings, not `user_id`s.
- **mail** — ingress is the durable `mail.send_requested` topic, which `mail` both
  defines and subscribes to — a deliberate deviation from "publisher owns the event,
  consumer owns the subscription": the topic is a *command*, not a fact about another
  domain. `MAIL_PROVIDER`/`MAIL_FROM` are required together; an unconfigured channel
  still enqueues while its `/readyz` reports permanently not-ready. Enqueue is
  exactly-once per `idempotency_key`; delivery is at-least-once. `mail` stores no
  address, so nothing resolves a `user_id` to a recipient, and `cancel` cannot
  recall a message the relay already accepted. Open gaps: `docs/todo/mail.md`.
- **webhooks** — outbound webhooks for resources of any authz kind (`modules/webhooks`, `cmd/webhooks-svc`, schema `webhooks`;
  contracts `webhooksapi`, `webhooksevents`); contract and operations: `docs/reference/webhooks.md`. Like `mail`, it defines and
  consumes two durable command topics, `webhooks.source_declared` and `webhooks.dispatch_requested`, and imports no producer:
  `lorehub` and `review` import only `webhooksevents` (`webhook_source.rs`), declare from `start` in the background and
  dispatch in the fact's own transaction, so a new source is a change in that module alone. Managing a subscription needs one
  manage action of every source of the kind; the creator's read action is rechecked before every send, and losing it disables
  the subscription. `WEBHOOKS_SECRETS_KEK` is required (unset fails `migrate`); `WEBHOOKS_OUTBOUND_ALLOWLIST` unset is empty.
- **friends** — `request` resolves a target by handle (`Name#1234`) via the wire-only
  `accountsapi::Directory`. Another user's edge is `NotFound`, never `Forbidden`.
  Three durable topics (`friend.requested/accepted/removed`, `Removed.reason`
  folding decline/unfriend/withdraw/operator-removed), each denormalizing both parties' handles
  because `notifications`' handler runs inside the delivery transaction with no
  accounts stub available. Presence is session-derived `online_until` (RFC3339,
  empty = no live session), a timestamp rather than an `online` bool, since a quit
  user reads a future value for up to 15 minutes (the access-token TTL); socket
  presence did not ship
  (gateway has no DB, presence is per-process RAM, the offline transition runs in a
  `Drop` that cannot `await`, no fan-in primitive). Open gaps: `docs/todo/friends.md`.
- **groups** — `MAX_MEMBERS` is enforced under a per-group `pg_advisory_xact_lock`,
  not a count-then-insert (two concurrent joins would both pass under READ
  COMMITTED). The wire-only `role_of` predicate (`groupsapi::Membership`, internal
  edge only, never the front door) lets `chat` authorize a group channel. `list_mine`
  doubles as the invitation inbox (all three states). A group the caller cannot see
  is `NotFound`, never `Forbidden`. A prune sweep deletes stale `invited`/`requested`
  rows past `GROUPS_RETENTION_DAYS` and emits `group.member_left`
  (`reason = "expired"`) per swept row rather than leaving the ledger silent. Open
  gaps: `docs/todo/groups.md`.
- **storage** — Values are stored as `jsonb` and read back normalized; byte identity
  is not preserved. The owner object cap and the purge sweep share an owner advisory
  lock. Publishes no events and has no synchronous domain dependencies. Known limits
  and acceptance status: the storage section of `docs/roadmap/feature-tracker.md`.
- **party** — Another user's party or invite is `NotFound`, never `Forbidden`;
  `invite` resolves the handle through `accountsapi::Directory` (outage = 503). Every
  change to an EXISTING party takes a per-party `pg_advisory_xact_lock`; `create`
  relies on the `members.user_id` primary key alone. `PARTY_LEASE_SECS`: only an
  UNSET variable takes the default, a blank one fails startup; a stalled or dead
  sweep turns the `"party"` readiness check red. `revision` comes from ONE global
  sequence and a "no party" view carries that user's own last
  `party.user_revisions` value (`0` if none). Client rule: apply a snapshot only
  when `revision >= hw`, then `hw = revision` (`hw` resets per connection). Pushes
  (`party.state`, `party.invite`) are best-effort via `ctx.push()`, so in the split
  `party-svc` holds a `remote::PushSender` to gateway-svc; a purge removal is not
  pushed. `party.user-deleted.v1` applies the leave rule in the delivery tx and
  plants a permanent `party.purged_users` tombstone; `create` and `accept` check it
  under a per-user advisory lock and answer `NotFound` for a purged user. No
  durable topics, no admin page. Known gaps: the Parties
  row of `docs/roadmap/feature-tracker.md`.
- **tracker** — the global item vocabulary (types, flags, priorities) is edited on the Operator page
  `tracker-vocabulary` (`modules/tracker/src/admin.rs`; read op `tracker.vocabulary`, any signed-in
  caller). A value is archived before it can be remapped or deleted; delete refuses a value an item
  still holds. A remap (`(none)` clears a flag or priority, never a type) rewrites the items in one
  transaction, locking vocabulary rows `FOR SHARE` then items `ORDER BY id FOR UPDATE` (the order of the
  purge sweep and `delete_project`; never hold a vocabulary row `FOR UPDATE` while waiting for an
  item) and writes `item_history` rows with `actor` NULL and `operator` the login; nothing reads that
  column yet. A rename is three transactions, so a failure can leave the old name archived. Schema
  changes need a forward migration on the live host, with the owner's go (`migrate` refuses a
  table lacking a newer column; a local database is dropped with `DROP SCHEMA tracker CASCADE`). A project links to one Lore repository (`tracker.setRepository`, `Project.repository`;
  one project per repository, a second is Conflict): linking needs tracker project admin and lorehub `admin` or `owner`
  held by the caller itself, global or on the repository, read through `AuthzQuery` on kind `lorehub` (no `requires(lorehub)`);
  unlinking needs only project admin. Subscription `tracker.repository-changed.v1` (Genesis) on `lorehub.repository_changed`
  clears the link on `unregistered`. Subscriptions `tracker.commit-links-pushed/-created.v1` and
  `tracker.review-links-opened/-updated/-merged.v1` (`AfterRegistration`) link keys in pushed commit messages and merge
  request titles and descriptions as `implemented-by` and record closing keywords as `tracker.close_intents`; rules and
  who may close: `docs/reference/tracker-cli.md` Automatic links. A `lore-revision` link value is
  `<repository>:<signature>` (check `links_lore_revision_check`), intents keep the bare signature. The commit subscriptions also
  write `tracker.commits` (`commit_schema.rs`, keyed on (repository, signature)) in the delivery transaction: the pusher, Lore's
  metadata and the trailers the message declares (`trailers.rs`), all declared except `pushed_by`; read op `tracker.commits`
  (`commits.rs`, project read; CLI `tracker commits`); item type `task` is seeded; `tracker lore --` signs commits with `Task:`,
  `Agent:` and `Model:`. Documents (`tracker.documents`, `document_schema.rs`, doc types `plan`, `research`, `reference`) are
  written by `tracker.syncDocument` (`document_store.rs`, one transaction; a new document is `draft`, the status field is ignored): each plan step becomes a `task` item linked
  `part-of`, body item keys are linked `addresses`, both written only by sync; a plan is also stored with its structure (`tracker.plan_prose`, `plan_steps`, `plan_revisions`, `plan_schema.rs`) and `getDocument` composes its body from them and the step tasks; `tracker.editPlan` (write action, `plan_edit.rs`) edits it in one transaction (section, remove_section, add_step, remove_step, move_step, tags) and makes or retires the step tasks as sync does; reads `tracker.getDocument`, `listDocuments`,
  `documentRevisions`, decisions `tracker.documentDecision`. The only status writer is `tracker.setDocumentStatus` (write
  action, and project admin to move a plan into `in progress` or out of `in progress` or `done`; compare-and-set on `from_status`, Conflict naming the stored status, the same status Invalid; `document_status.rs`),
  which appends `tracker.document_status_changes`; `getDocument` returns the last one as `status_change`. Sync of a structured plan in `in progress` or `done` is a Conflict (`planmarkdown::PLAN_APPROVED`). `tracker.itemsLinkedTo` /
  `publicItemsLinkedTo` list the items with an `implemented-by` link to a target (the portal's merge request panel); format and CLI: `docs/reference/tracker-cli.md` Plan files.
  Areas carry path patterns (`tracker.setAreaPaths`); a project has a step scope mode `off|warn|enforce` (`setScopeMode`, no row
  means warn) and `stepScope` reads the mode with each live area's paths. `step start|submit|finish` log to `step_events` with their scope
  extensions in `step_extensions` (`recordStepEvent`, one transaction; read by `stepEvents`): `docs/reference/tracker-cli.md` Step commands.
  Milestones (`milestone_schema.rs`, `milestones.rs`): `tracker.milestones` per project (unique title ignoring case, at most
  `MAX_MILESTONES_PER_PROJECT`) with `milestone_history`; an item is on at most one through a `tracker.links` row of kind
  `milestone`, written only by `setItemMilestone` and the merge (`link`/`unlink` refuse it). The milestone ops (`listMilestones`,
  `getMilestone`, their `public*` twins, `createMilestone`, `editMilestone`, `setMilestoneState`, `deleteMilestone`) are in the `User`
  trait; `setItemMilestone`, `duplicatePairs`, `resolvePair` and `mergeItems` in `Items`. Writes need project `write`, the duplicate
  ops `admin`; counts cover only items the caller reads. Dedupe job (`dedupe.rs`, `dedupe_schema.rs`, subscription
  `tracker.dedupe-on-scheduler.v1` on the hourly `tracker-dedupe` schedule): each fire scans up to 64 granted projects never scanned (first) or whose
  `tracker.dedupe_runs` row is 7 or more days old, one project per transaction, the 5 s budget checked between projects so one scan can run past it, and inserts a `pending`
  `tracker.duplicate_pairs` row for two open items whose titles reach trigram similarity 0.3 (unique per project and ordered
  item pair; states `pending`, `dismissed`, `later`, `merged`; `later` returns to `pending` on the next scan, `dismissed` never). It
  never merges. `mergeItems` (`dedupe_pairs.rs`, one transaction, both versions checked, items of one project, the merged item not
  closed and not a plan step's task) makes `from` state `duplicate` with a `duplicates` link to `into` and moves the manual item-to-item
  links (dropping one the survivor already has or one that would point at itself), the comments and an open milestone link the
  survivor lacks; every other link and the history stay. Lock order: the `tracker-f2-milestones` plan, D12.
  Open work: `docs/todo/tracker.md`.
- **gateway** — Local vs Remote is decided purely by slot presence; peer addresses
  are injected by `cmd/*` via `remote::Stub` → `opsapi::PEER_SLOT` contributions and
  the module never reads env. Passthrough origins (`/admin`, `/accounts/epic`, `/accounts/oidc`) are
  passed in by `cmd/gateway-svc` via `Gateway::with_passthrough`. `LOREHUB_HTTP_ADDR` (blank = 404) is a gRPC
  passthrough for `/lore.user.v1.UserService` and `/lore.user.v1.RepositoryRegistryService`
  (`Gateway::with_grpc_passthrough`): HTTP/2 over h2c to lorehub-svc, frames and trailers streamed, a 5 s
  connect bound and 30 s for the response head and between frames; every failure, and the 30 s
  `HTTP_REQUEST_TIMEOUT_MS` of `core/app` on an `application/grpc` request, answers a trailers-only
  `grpc-status: 14`, never 502 or 408, except a request body over `MAX_BODY_BYTES` (1 MiB), which is `grpc-status: 8`; an HTTP passthrough body over it is 413 (`modules/gateway/src/proxy.rs`). Op replies and errors carry `X-Content-Type-Options: nosniff`. The per-IP limiter is always on for gateway-svc and the monolith (20 rps, burst 40, `RATE_LIMIT_RPS`/`RATE_LIMIT_BURST` override); `*-svc` module hosts opt in. A `/push` hub is
  just a topic-prefix label (no per-hub subscription or authz); a client may `invoke`
  any `#[http]`-bound user op over the socket under the same API-key policy and
  session check. It contributes the inbound `push.deliver` face to `edge::EDGE_SLOT`
  so a producer elsewhere in the split can reach its sockets
  (`docs/reference/push-hub.md`). The FrontDoor is hosted ONLY by `cmd/gateway-svc`
  and the monolith `cmd/server` (`archcheck`: only those may depend on the `gateway`
  crate); a domain svc serves ops over the internal mTLS edge. Native TLS termination
  is `core/app` (`Config::with_tls(TlsFronts)`); env is read in each public front
  main and parsed by `app::TlsFronts::from_values` (`TLS_MODE=off|files|acme`,
  default off); rustls-acme is ring-pinned — `aws-lc-rs` must never enter the tree.
  The client QUIC front's certificate is chosen once at boot by `resolve_client_tls`:
  `CLIENT_TLS_CERT_PATH`+`CLIENT_TLS_KEY_PATH` (both or neither) > the HTTPS front's
  cert > a dev-CA leaf with a boot `warn!` when `TLS_MODE=off`. Admission is gated
  on a validated source address: an unvalidated `Incoming` gets a stateless QUIC
  Retry and reserves no slot, so a spoofed-source flood can't exhaust the admission
  budget.

Not a module: **`demos/webui`** — dev demo SPA at `/` exercising the accounts flow
from a browser. Non-shipping, monolith-only (registered in `cmd/server` only;
archcheck forbids any other consumer of a `demos/*` crate).
