# LoreHub on Swarog

Setup notes for a stock loreserver (v0.16.0) using Swarog as its identity provider and as the server behind its
`user_url`. Source: `modules/lorehub/src/lib.rs` and `grpc.rs` (headers), `modules/gateway/src/proxy.rs`,
`cmd/gateway-svc/src/addrs.rs`, `modules/lorehub/src/bridge.rs` and `leader.rs` (the event bridge). Open limits: [docs/todo/lorehub.md](../todo/lorehub.md). Token rules:
[accounts-oidc.md](accounts-oidc.md).

## Decisions

- The Lore server is never patched: a stock loreserver is the resource server, and Swarog is its OIDC provider and
  the server behind its `user_url`. Access is per repository: an exchanged token carries `urc-{id}` resources
  that authz decides.
- Permissions live in authz, never in lorehub: lorehub declares the `lorehub` kind, its actions and preset roles, and keeps
  no permission table. Review state lives in the `review` schema and repository metadata (description, default
  branch, last push) in `lorehub.repositories`, since a list page cannot ask loreserver per repository.
- A user's create or delete writes an intent row in `lorehub.repository_intents` before loreserver is called with
  the bridge token. The bridge client acts only as that intent's user, so the creator is always the user.
- Roles carry no ranking. A caller grants, changes or removes a role only when it holds every action of each role
  involved, and the last user holding `owner` cannot be removed or demoted; service clients do not count.
- The admin UI grants access per repository (Add User, Add Repository) and shows names, so no operator types an
  id. The one global switch is "Can create repositories", the global `repo-creator`.

## What Swarog serves

`lorehub` serves `lore.user.v1.UserService` and `lore.user.v1.RepositoryRegistryService` (gRPC; wire types in
`vendor/lore-wire`, Lore's generated code) on its process router. In the monolith that is the server's own
router; in the split it is lorehub-svc's HTTP port. Every RPC reads `authorization: Bearer <token>` and has
accounts' `TokenVerifier` check it for the login audience and, when set, `LORE_AUDIENCE`; a missing, empty or
refused token is `UNAUTHENTICATED`. `UserFind` by display name answers nobody. `UserGet` and `UserFind` are scoped by the request's `partition`: a 16-byte repository id answers any user to a caller that reads that repository (or to anyone when it is public), else `PERMISSION_DENIED`; an empty or all-zero partition answers only the caller's own user (a service client gets nobody); any other length is `INVALID_ARGUMENT`.

`RepositoryRename` renames a registered repository; loreserver v0.16.0 calls it. The server first lets the repository's
owner, an admin, or its creator holding `write` through, then asks this registry with the caller's token. Here the
caller needs `owner` on it, globally or on the repository, checked first, so a caller without it (a creator holding only
`write`) is `PERMISSION_DENIED` whatever the name, and the stored name stays. A malformed name (over 255 bytes, or one Lore's `is_valid_name` refuses:
`/`-separated segments, none empty or dot-leading, of ASCII alphanumerics, `-`, `_` and `.`) is `INVALID_ARGUMENT`, an unregistered id `NOT_FOUND`, a
registration still pending `UNAVAILABLE`. The stored name is Ok and changes nothing. Names are not unique in
`lorehub.repositories` (Lore owns name uniqueness), so a rename never answers `ALREADY_EXISTS`. The new name and a
durable `lorehub.repository_changed` `renamed` event carrying it commit in one transaction.

## Reaching it from loreserver

Point `user_url` at the public front, never at lorehub-svc. In the split, gateway-svc forwards the two service
paths to lorehub-svc when `LOREHUB_HTTP_ADDR` is set on it (blank: both paths are 404; under Weles the address comes
from the agent). The route is a gRPC passthrough:

- The front accepts HTTP/2 cleartext (h2c) and, under `TLS_MODE=files`, ALPN `h2`; the leg to lorehub-svc is
  h2c, with no TLS.
- Request and response frames, trailers included, are streamed through. A request body over 1 MiB (`MAX_BODY_BYTES`) answers `grpc-status: 8` (RESOURCE_EXHAUSTED), trailers-only before the origin answered, else in the trailers that close the stream.
- The connect bound is 5 s; the response head and each gap between frames get 30 s. A dial failure, either
  timeout or a broken upstream answers a trailers-only `grpc-status: 14` (UNAVAILABLE), never 502.
- The whole-request timeout of `core/app` (`HTTP_REQUEST_TIMEOUT_MS`, default 30 s, in both topologies)
  answers an `application/grpc` request that has produced no response by then with the same
  `grpc-status: 14`; any other request gets 408.

## Environment (process hosting lorehub)

| Variable | Meaning |
|---|---|
| `LORE_LOGIN_AUDIENCE` | **Required**: unset fails `migrate`. The `aud` of the login tokens of the Lore CLI's client (the [Lore portal](lore-portal.md)'s login client uses `swarog` instead: it calls the gateway's lorehub user ops). Refused: blank, surrounding whitespace or control character, an `http(s)` URL, `swarog`. |
| `LORE_AUDIENCE`, `LORE_RESOURCE_TEMPLATE` | Both or neither. The resource server's token audience (an `http` or `https` URL) and a repository's URL with `{id}`. Declared with authz. |
| `LOREHUB_CLONE_HOST` | Optional. The host of a repository's clone URL `lore://<host>/<name>` on its admin page; unset, the Clone fact shows "—". Refused at `init`: blank, non-UTF-8, whitespace, a control character, `/`, `@`, `?` or `#`. |
| `LOREHUB_PUBLIC_CLIENT_ID` | Optional, blank = unset. The anonymous client: a repository is public while that client holds `public-viewer` on it. `init` checks only the format (refused: non-UTF-8, surrounding whitespace, a control character, over the client id cap), since it cannot reach accounts in the split; a client accounts no longer knows shows as "anonymous client missing" on the Visibility panel and lorehub still boots. Unset, the panel says anonymous browsing is not configured and offers no toggle. |
| `LOREHUB_DEFAULT_GLOBAL_ROLE` | Optional, blank = unset. The global role on kind `lorehub` every user who registers with a non-guest identity, or a guest who gains one, receives (`modules/lorehub/src/default_role.rs`); a user already holding a global role there keeps it, and no existing account is backfilled. `init` checks the format (an authz role name); a role the kind lacks turns the `/readyz` check `lorehub-default-role` red. `scripts/lore-install.sh` asks for it (default `repo-creator`). |
| `LORE_ROOT_DOMAINS` | Comma list, needs the pair above. Copied into every token for the server, so the Lore client sends it to hosts under them: they must cover the host `user_url` and the server are dialed at. |
| `LORE_ALLOCATOR` | Set to `system` for every process that links Lore's crates (`server`, `lorehub-svc`). Unset, those crates' own allocator serves the whole process and keeps several times the memory (measured on Windows: 418 MB private after load against 57). Read before `main`, so it has to be in the process environment. Both images, both compose files, the systemd units the installers write and the `devctl`/`verifyctl` fleets set it; a process started any other way needs it set by hand. |

The accepted audiences are `LORE_LOGIN_AUDIENCE` plus `LORE_AUDIENCE` when set. The gateway-side variable is
`LOREHUB_HTTP_ADDR` above.

## loreserver settings

Names are Lore v0.14.0's (see the Step 7 list of the
[roadmap plan](../plans/2026-11-24-0004-lore-integration-roadmap-plan.md) and the
[integration summary](../research/2026-11-23-2308-lore-v0-14-integration-summary.md)); they are not read from this
repository's code. Verified live on one host (2026-12-01, monolith); `<host>` is the public IP or name:

```toml
[server.quic.certificate]
cert_file = "<Swarog's tls/cert.pem, copied to the loreserver host>"
pkey_file = "<Swarog's tls/key.pem, copied>"

[environment.endpoint]
user_url = "https://<host>"

[server.auth]
jwt_issuer = ["https://<host>/accounts/oidc"]
jwt_audience = ["https://<host>/lore", "lore-cli"]
jwt_typ = ["at+jwt"]
resource_claim = "resources"

[server.auth.oidc]
client_id = "<the Lore CLI client's id>"
scopes = []
resource_template = "https://<host>/lore/repo/{id}"
```

- `auth_url` is removed; the issuer is `jwt_issuer` and `[server.auth.oidc]` replaces it.
- `jwt_audience` needs both audiences: `LORE_AUDIENCE` (the `aud` of tokens exchanged for a repository) and
  `LORE_LOGIN_AUDIENCE` (the CLI's login token). `jwt_typ = ["at+jwt"]` is advised in
  [accounts-oidc.md](accounts-oidc.md).
- loreserver's QUIC certificate is Swarog's, so its SAN must hold `<host>`.

## The Lore CLI client

Create in the portal a public client with grants `device_code`, `refresh_token` and
`urn:ietf:params:oauth:grant-type:token-exchange`, audience equal to `LORE_LOGIN_AUDIENCE` (`lore-cli`), scope
`offline_access`, and root domain `<host>` (an IP literal works). Its id is `client_id` above.

## Certificate trust

- loreserver's systemd unit sets `SSL_CERT_FILE` to a CA bundle that includes Swarog's certificate, so it trusts
  `user_url`.
- The CLI host trusts the certificate system-wide (anchors directory plus `update-ca-trust`); a Windows client
  imports it into the user Root store.

## Install and login

`scripts/lore-install.sh` installs Swarog (`profile-lorehub`) and the portal behind Caddy, creates the OIDC clients and
the portal's and the tracker CLI's API keys (`apikeysctl`; the CLI's key, role `tracker`, is `/etc/swarog/tracker-cli.key`, see [tracker-cli](tracker-cli.md)), and writes `LOREHUB_DEFAULT_GLOBAL_ROLE`: [lore-deploy](lore-deploy.md). `scripts/docker-install.sh` and `scripts/native-install.sh` with `--profile profile-lorehub`
write only `LORE_LOGIN_AUDIENCE=lore-cli`.

The CLI dials loreserver by a host in `root_domains`: `lore login lore://<host>`, then
`lore clone lore://<host>/<repo>`. `lore login` does not accept an `https://` URL.

## Authz setup

LoreHub declares these roles with its kind at every start, each only when absent (an edit on the authz page survives
a restart; a deleted one returns): `viewer` (read, presign), `reviewer` (viewer + review), `developer` (viewer + write + review), `lead` (developer +
push-protected), `admin` (lead + owner, admin, migrate, obliterate, set-protected), the global `repo-creator` (create-repo
only), and `public-viewer` (read, presign), which only the Visibility panel gives, to the anonymous client. A repository's creator holds authz's `creator` role. `lorehub-catalog` is green once the kind and the roles
are both declared.

Grant `repo-creator` globally to repository creators;
`creator_role = owner` applies to the repositories they create. Readers get a per-repository grant (resource =
the repository's 32-hex id). A reader can clone; a push is refused by loreserver with
`Not authorized to access repository`.

## The Lore service client

For loreserver's own calls, create in the portal a confidential client holding `client_credentials` with its
**Default audience** set to `LORE_AUDIENCE`: Lore's request names no target, so the default stands in. The
client's Lore config must list no scopes: `/token` refuses any `scope` parameter with `invalid_scope`. The
client needs the global `repo-creator` role in authz to register repositories. Its token carries the
server's `root_domains`.
## The event bridge

lorehub follows loreserver's notification stream and publishes durable `lorehub.branch_pushed`, `lorehub.branch_created`,
`lorehub.branch_deleted`, `lorehub.lock_changed` and `lorehub.repository_changed` (the last from Swarog's own register,
rename and unregister); each has an audit sink. `Subscribe` is lossy, so its events are hints: every reconcile reads
`BranchList` and lock `Query` and emits the differences from `lorehub.branch_heads` and `lorehub.locks`, and a sweep
reconciles every granted repository each period. Events are state differences, not push history: A→B→C between two
reads is one push A→C, and A→B→A or a lock plus unlock inside one window emit nothing. A branch rename emits no event.
`lorehub.branch_pushed` and `lorehub.branch_created` name the pusher (`pushed_by`) when the stream heard a push of that
branch at the new head before the reconcile; a branch first seen without one (by the sweep, while the stream was down,
or after a rebuilt `lorehub` schema) names none. `lorehub.branch_created` carries `seeded`: true when the reconcile is the
repository's first committed one, recorded in `lorehub.reconciled_repositories` in that reconcile's transaction (so
after a re-registration or a rebuilt `lorehub` schema too), and the branch may be old; a first reconcile that listed no
branch still counts, and a branch created after every branch was deleted is unseeded. A branch created unseeded with no pusher is recorded in `lorehub.first_pushes` until the reconcile
that first lists it at another head, which deletes the record and emits that `lorehub.branch_pushed` with
`first_push` true; a deleted branch's record goes with its `lorehub.branch_heads` row. loreserver sends a push's event
before `BranchList` shows it, so the stream holds a push until the listing of a committed reconcile (the stream's or
the sweep's) shows its branch at that revision or the push is 5 minutes old; each reconcile reads a copy of the held
pushes and none takes them, so whichever commits the pushed head first names the pusher; a push matches by exact revision only, so holding it never names the pusher of another head.
After each of the first 4 stream reconciles that leave a push unmatched the stream reconciles again, waiting 1 s,
then 2 s, 4 s and 8 s (a reconcile a new event asks for sooner takes the waiting one's place); later stream reconciles
and the sweep still match the push, and the sweep is offered only held pushes younger than 5 minutes
(`modules/lorehub/src/streams.rs`).
A reconcile reads loreserver with no pool connection held and commits only while the repository row's generation is
the one it read before (else it reads again, at most 3 times, then fails for the backoff); at most 4 reconciles run
at once per process (`modules/lorehub/src/reconcile.rs`).

`lorehub.branch_pushed` and `lorehub.branch_created` also carry `revisions` (`PushedRevision { signature, message }`, newest
first): the first-parent line from the new head down to the old head (a created branch: to its fork point, or the whole
line when Lore names none), at most 50, each a `PushedRevision` of `signature`, `message`, `committed_at` (microseconds), `committed_by`, `created_by`
and `metadata_read`, read from the revision's metadata blob (`modules/lorehub/src/metadata.rs`; `api/lorehub/events/src/lib.rs`).
`committed_by` and `created_by` are declared by the Lore client, never verified, and not necessarily a user id; `pushed_by`
of the event is the only verified actor. `metadata_read` is false for a blob that could not be read, whose fields are then
empty. A message over `MAX_MESSAGE_BYTES` (1024) keeps its last paragraph (its trailers) when that is at most half the limit,
with the start of the body before it cut on a char boundary, else only its start; tracker parses the trailers
(`docs/reference/tracker-cli.md` Automatic links). A branch created `seeded` carries none.
`revisions_truncated` is true when the list may be short: more than 50, the reconcile's shared budget spent (200
revisions, 16 calls and one `READ_DEADLINE` for the whole reconcile, not per branch), a failed read, a line that never
met its end (a rewind or force-push) or a message not read (left empty). A walk failure never fails the event.
`on_default_branch` is true when loreserver named that branch the default at the read (false when it names none or the
read failed). All three fields are additive (`#[serde(default)]`).

Setup, on the process hosting lorehub (monolith or lorehub-svc):

1. Create in the portal a confidential client holding `client_credentials` and give it a global lorehub role; its
   token for `LORE_AUDIENCE` then carries `urc-*`, which covers every repository. The bridge alone needs `read`;
   [what the client needs](#what-the-service-client-needs) lists the rest, and authz's `creator` role, which
   `scripts/lore-install.sh` gives, holds it all. loreserver's gRPC
   listener must be reachable from lorehub; a TLS certificate on it is optional (see `LORE_GRPC_URL`).
2. Set the variables below. With none of the first three set there is no bridge and no `lorehub-bridge` check.

| Variable | Meaning |
|---|---|
| `LORE_GRPC_URL` | loreserver's gRPC listener, `http://host:port` or `https://host:port` (no path, query or credentials). `http` logs a warning: the service token crosses the network in clear. |
| `LOREHUB_BRIDGE_CLIENT_ID`, `LOREHUB_BRIDGE_CLIENT_SECRET` | The client above. These two and `LORE_GRPC_URL` are set together or not at all, and need `LORE_AUDIENCE`; otherwise startup fails. |
| `LORE_GRPC_CA_FILE` | Optional, `https` only: PEM file whose certificates are the only ones trusted, with no system fallback. Unset, an `https` URL is verified against the OS trust store. Lore's own crates cannot be held to it, so `lorehubapi::Merges` and `Changes` refuse every call with `not_set_up` while it is set. Set without the bridge or with `http`, startup fails. |
| `LOREHUB_BRIDGE_SWEEP_SECS` | Whole seconds, 1 to 86400, default 60. |
| `LORE_HTTP_URL` | Optional, needs no bridge: loreserver's HTTP listener (`[server.http] port`), same URL form as `LORE_GRPC_URL`; the health check calls `GET /health_check` there with a 5 s timeout. An `https` URL is verified like `LORE_GRPC_URL`. A malformed value fails startup. |

The token comes from `accounts.service_tokens` (wire-only, no HTTP), so lorehub needs no issuer URL. It is cached and
renewed when under 2 minutes remain. A wrong or revoked secret, or a client without access to the audience, is a
setup error: the bridge logs it, stays red and asks the mint again only on the next sweep.

### What the service client needs

lorehub makes every loreserver call with the bridge client's service token, whoever asked for it, so the actions of
that client's **global** lorehub role decide what works:

| Action | What it is for |
|---|---|
| `read` | The event bridge and every read. |
| `write` | Archiving a branch (`Revisions::archive_branch`, below). |
| `admin` | Releasing another owner's lock and protecting a branch. |
| `create-repo` | Registering a repository made by New repository. |

A client without `write` breaks nothing else: archiving a branch answers `not_set_up` and lorehub logs a warning. A
role widened on the authz page counts from the client's next token, after at most its lifetime.

A repository made by New repository is registered under the service client, so the creator grant goes to that client,
not to the operator. Operators grant per-repository access on the repository's Access tab (Add User… / Change
role… / Remove, with the preset roles viewer, developer, lead and admin, authz's
creator and any other role on the kind; `repo-creator` acts only globally and `public-viewer` belongs to the
anonymous client, so neither is offered on a repository); the authz page remains for clients and global roles. Add User refuses a user who already
holds a role on the repository (the role asked for included), and Change role and Remove act only while the holder's
role is the one the tab showed (a holder already removed, or already at the new role, included); otherwise nothing is
written and the operator reloads the tab. The checked writes are not retried: a lost answer shows as authz unavailable,
and a reload shows whether it landed. A user's page has a Repositories tab listing the
user's grants on kind `lorehub` by repository name; a grant on the `urc-*` wildcard, or on an id
no granted repository row names, shows as "unknown repository" with its short id. Its Add Repository… picks a
repository from lorehub's own table and a role, and refuses a repository on which the user already holds a role; its
Change role… and Remove act as the Access tab's. Above the table, "Can create repositories" shows the user's global
role on `lorehub`: yes for `repo-creator`, no for none, and another global role (set on the authz page) by its name.
Its Can create repositories… switch grants or revokes the global `repo-creator` through authz's checked global
grant and revoke, against the state the form showed: a user holding another global role is refused and the
role is never replaced, a role changed since the form was drawn makes the operator reload, and leaving the
switch as shown writes nothing. Both tabs write through authz alone, so they work with no loreserver configured.

The Access tab's Visibility panel, above the holders, shows whether the repository is public: Make public
(`repo.visibility.public`) grants the anonymous client (`LOREHUB_PUBLIC_CLIENT_ID`) `public-viewer` there while it
holds no role, Make private (`repo.visibility.private`) revokes `public-viewer` while it holds it, both through the
same checked grant and revoke, so the `admin.action` record names the direction; a state changed since the tab was
drawn makes the operator reload. `public-viewer` is its own role, so editing `viewer` never widens anonymous
access: while `public-viewer` is missing or holds any action beyond read and presign, the panel withholds Make
public and names why (the extra actions), and a Make public written anyway is refused; Make private still works. Another role of the anonymous client there (set on the authz page) is shown by name, never
replaced, and offers neither action. The anonymous client is never listed or counted as a holder. The Repositories
table has a Visibility column (Public, Private, or Public with another role's name) read from every page of the
anonymous client's grants. Deleting the anonymous client in accounts makes every public repository private: its
`client.deleted` purges its grants on the next `user-purge` fire. No `lorehub.*` event records a visibility change; the operator's `admin.action` is
the record.

The other user ops (`lorehubapi::User`, `api/lorehub/api/src/lib.rs`) take a user token: `lorehub.list`, `lorehub.create`
and `lorehub.delete` (the last two each write a `lorehub.repository_intents` row first), the member ops, `lorehub.protect` (needs
`set-protected`), `lorehub.updateDetails` (needs `admin` or `owner`) and `lorehub.setVisibility` (needs `owner`), `lorehub.locks`, `lorehub.myLocks` and `lorehub.users` (`POST /lorehub/repositories/{id}/users`, a reader of the repository gets the users behind at most 256 ids from one accounts lookup, an id naming no user left out); the [Lore portal](lore-portal.md) calls them, and the installer's portal key policy adds the twenty-five review user ops (`review.openCounts` among them; the review screens: [Lore portal](lore-portal.md)) and `notifications.list`, `markRead`, `markAllRead` ([lore-deploy](lore-deploy.md)).

The user op `lorehub.publicList` (`POST /lorehub/public/repositories/list`, `auth = "none"`: no user token, but the
gateway still requires an API key whose policy names it) lists the public repositories for a visitor who is not
signed in: the granted rows on which the anonymous client holds `read`, paged and filled as `lorehub.list` (description,
default branch, last push with the pusher's handle, lock count), each with no actions and no pusher id
(`last_push_by` is `None`, the handle stays). Without
`LOREHUB_PUBLIC_CLIENT_ID` it answers an empty page.

`lorehub.reviewerCandidates` (`POST /lorehub/repositories/{id}/reviewer-candidates/list`, `auth = "user"`;
`modules/lorehub/src/reviewer_candidates.rs`) answers the handles of the other users who hold `write` or `review` through a
role on the repository, by name, for the reviewer list of a new merge request. The caller needs `write` there, as
for opening a request: a reader gets Forbidden, anyone else NotFound. It shows a writer more than `lorehub.members`
does, which only an admin or owner reads; decided with the plan `open-merge-request-approvals` (D1), because a writer
can already test a handle by naming it as a reviewer. No user id, role or count is answered. It reads one page of 500
role holders and answers at most 100 handles; `more` is true when more qualify or the repository has further holders.
A user with a global role alone, and one accounts no longer knows, is not listed; the first can still be typed. When
authz or accounts cannot be read the answer is Unavailable with one fixed reason.

`lorehub.publicSearch` (`POST /lorehub/public/repositories/search`, `auth = "none"` too) searches those same
repositories, asked from authz on every call, so one made private is gone on the next. `query` (at most
`MAX_QUERY_BYTES`, 256) matches a part of the name, the description or a topic, ignoring case, with `%` and `_` as
themselves; `topic` is one whole topic; a repository matches both, and an empty one matches all. The latest push comes
first, never pushed repositories last. The cursor is the `next` of the previous page (`<microseconds>.<repository id>`,
`-` for never pushed) and belongs to the same `query` and `topic`; `limit` 0 is Invalid, over 100 is clamped. Only
lorehub's own description is searched and shown: a repository made with Lore's CLI or the admin page is found by
its name until someone sets its details.
`lorehub.publicLocks` (`POST /lorehub/public/repositories/{id}/locks/list`, `auth = "none"` too) answers `lorehub.locks`' page
for a repository the anonymous client reads, each lock with the owner's handle and no owner id (`owner_id` is empty:
a signed-out reader gets the handle, never the user id); any other repository, and every one without
`LOREHUB_PUBLIC_CLIENT_ID`, is NotFound (without a configured loreserver every repository is Unavailable first).
`lorehub.publicUsers` (`POST /lorehub/public/repositories/{id}/users`, `auth = "none"`) answers `lorehub.users`' question for a repository the anonymous client reads, by the same check: one handle per id sent, in the order sent (`""` for an id naming no user), from one accounts lookup, no user id in the answer; any other repository, and every one without `LOREHUB_PUBLIC_CLIENT_ID`, is NotFound. It shares `lorehub.users`' body, so the id checks (at most 256 ids, none empty or over-long) are the same, and the default client policy names it.

`lorehub.updateDetails` (`POST /lorehub/repositories/{id}/details`, `admin` or `owner`) sets the description and the
topics together, in `lorehub.repositories` only; loreserver's description stays as it was. The call carries the
description and topics the form was drawn with (`null` for a description never set): the UPDATE compares them with the
stored ones, so an edit over someone else's change is Conflict and writes nothing. Line endings become LF, in the
stored text and in the comparison. At most 10 topics, each 1 to 32 of `a` to `z`, `0` to `9` and `-` (not first or last), kept in lower
case without repeats, in the order given. A `NULL` description was never set; an empty one was cleared. The `list` rows
carry `topics` and `registered_at`.

`lorehub.commitChange` (`POST /lorehub/repositories/{id}/changes`; `modules/lorehub/src/commit.rs`) changes files of an existing
branch in one revision, as the caller, with the caller's own repository token. The body has the `branch` id, the `head` the
person saw, a `message`, the `files` and the `token`. A file has a `path`, an `action` (`add`, `replace`, `delete`) and, unless
deleted, either its whole `content` in base64, which grows any text by a third, so 700 KiB fit the gateway's 1 MiB body, or
`stored`: the `hash`, `file` id and `size` of content that is on loreserver already (**Uploading content**). The caller
needs `write` and may not be an agent (both Forbidden); a repository they cannot read is NotFound.

- Limits: 700 KiB of `content` together (`too_large`), 100 files, 4000 bytes of message; of `stored` content 20 files, 100 MiB
  each and 500 MiB together, refused by path. The message gets LF line ends and the last paragraph "Changed in the portal.".
- 200 with `state` `committed` (`revision`, `head`), `refused` (`refusal.reason`) or `unknown`. Reasons: `head_moved` (with the
  `head`), `files` (each path with its reason), `nothing_changed`, `too_large`, `locked` (path, owner's id and handle), `not_allowed`,
  `token_refused`, `not_found`, `busy`, `too_slow`, `not_set_up`, `unreachable`. loreserver gives a protected branch and a missing right one
  answer, so both are `not_allowed`.
- Nothing is stored. loreserver takes the revision only on the head it was built on, so a repeat cannot land twice. After an
  unclear answer lorehub reads the branch: `unknown` means that the change may have landed or may until 58 s after its push was to start.
- It ends within 28 s: 3 for the checks, 8 for the build (10 with `stored` content, of which its check takes at most 5), 4 until
  the push starts, 8 for its answer, 3 to read the branch.

**Uploading content** (`core/loreclient/src/stored.rs`). An uploader stores the content on loreserver with the person's
repository token, then names it in `commitChange` or `build_change`. `modules/lorehub/src/tests/live_uploads.rs` does these
steps against a real loreserver and compares every address and byte with the Lore CLI's:

1. The file id, 16 bytes: for a file that is there, the id it has in the branch (the `context` of its address); for a new
   file a random one, not zero and not used twice in the change. Every fragment is stored under this id.
2. An empty file stores nothing: its hash is 32 zero bytes, its size 0.
3. Up to 262144 bytes (256 KiB) are one fragment: the whole content, `flags` 0. Its BLAKE3 hash is the file's hash.
4. Larger content is cut by FastCDC as the crate `fastcdc` 3.2 does it: `v2020`, minimum 32768, average 65536, maximum 262144,
   `Normalization::Level1`. Each part is a fragment with `flags` 0 under its own BLAKE3 hash. The next part depends
   on the next 262144 bytes alone, so a stream is cut the same with that much buffered, or all the rest at the end.
5. Then the list: for each part in order its hash (32 bytes) and its offset in the file (8 bytes, little-endian). The list
   is a fragment with `flags` 1, `size_payload` the bytes of the list and `size_content` the bytes of the file. The BLAKE3 hash
   of the list is the file's hash. 100 MiB have at most 3200 parts, so one list always holds them.
6. gRPC `lore.storage.v1.StorageService/Put`, with the token as bearer and the repository's 16 bytes in the
   `lore-partition-bin` metadata, takes fragments as a stream and answers each with a status. `size_content` of a part is its own
   size. Only status 0 for every fragment means stored; storing one again is harmless. The payload may also be LZ4 or Zstd with
   its flag; hashes are always of the bytes before compression.

Before the build lorehub asks loreserver, with the person's token and for this repository alone, for the size of each content and
of every fragment its list names. It reads the lists, never the content. Refusals by path: `not_stored` (also for content that only
another repository, or another file, has), `incomplete`, `other_size`, `cut` (not cut as above), `content` (a replaced file's
content under another id), `file_id` (zero or twice in the change), `too_large` (over 100 MiB), `too_much` (over 20 files or 500
MiB with those before it). **Not checked:** that no other file of the branch has a new file's id. Lore has no index of
ids, so that would read the whole tree; two files with one id make Lore take one for the other moved. Whoever holds `write` can do
the same with the CLI.

`lorehubapi::Revisions::public_read` (wire-only) tells `review` whether the anonymous client reads a repository, by the same checks as `publicLocks`: review's `publicList`, `publicGet` and `publicTimeline` (`auth = "none"`) use it, so a signed-out visitor of a public repository reads its Locks, its merge requests (conversation, revisions, files) and the repository's merge request list in the portal, with handles and no user ids; a signed-in user with no grant on it reads the same public view. Every write, `/merge-requests` and `/locks` stay signed-in.

`lorehubapi::Revisions::touched_patterns` (wire-only; `modules/lorehub/src/touched.rs`) tells which of 1 to 50 path patterns
(at most 256 bytes each, the syntax of `shared/path-patterns`, case ignored) a merge of a source head into a target head
touches: per pattern, in the order sent, a count of changes and one example path. The rules:

- It reads Lore's `RevisionDiff` from the target head to the source head. When both moved, that stream names their merge
  base and leaves out what only the source changed, so lorehub drops it after its header and reads base to source.
- Both paths of a move count. A renamed or deleted folder touches every pattern that could match below it, since Lore does
  not list what a renamed folder holds; an added folder's files are listed. A folder kept in place is no change.
- A changed link (added, re-pinned, moved or removed) counts by its mount path and, like a renamed folder, touches every
  pattern that could match below the mount. Links and entries below a mount do not count by themselves.
- Paths are matched as they arrive, so no list of paths leaves lorehub. The example names a file of the repository: do not log it.
- One deadline of 45 s (`DIFF_DEADLINE`) covers the token, both diffs and the matching. A diff not read to its end is an
  error, never a short answer: Unavailable for a stream that broke or ran late, Internal for a head loreserver does not
  know or a message lorehub cannot read.
- It never answers NotFound: a NotFound is a lorehub without the method, not "nothing touched".

`lorehubapi::Revisions::archive_branch` (wire-only, no HTTP and no gateway route; `modules/lorehub/src/archive.rs`)
archives a branch at an expected head with Lore's `BranchDelete`: no revision is deleted, and a `BranchCreate` with the
old id brings the branch back. **It checks no user permission**: the caller checks `write` on the repository and its
own rules first, and records who asked. The answer is typed, so no caller reads a message:

| Answer | Meaning |
|---|---|
| `archived` | Archived by this call. `head` is the head loreserver named afterwards: another than the expected one is a push that landed during the call and is archived with the branch; none means it is not known. |
| `already_archived` | Archived before this call, whatever the expected head. A repeated call answers this. |
| `refused` `unknown_branch` | Nothing was archived: no such branch, or the repository is unknown to loreserver or has no granted row in lorehub. |
| `refused` `default_branch`, `no_head` (no revision was pushed to it), `head_moved` (with the head), `locked`, `protected` | Nothing was archived. |
| error Internal | Nothing was archived: loreserver named a head or a default branch id that is none. |
| `refused` `not_set_up` | Nothing was archived: the service client lacks `write`. |
| `refused` `by_server` | Nothing was archived: loreserver refused in words lorehub does not know (a server hook's, or a newer version's); they are in lorehub's log. |
| error Unavailable | **Open**: loreserver was not reached, or its answer was lost after it archived the branch. Ask again with the same arguments. |

lorehub asks loreserver for the locks naming the branch (`lorehub.locks` can be a sweep period old, and Lore itself
deletes a locked branch); a lock on another branch does not count. A push or a lock taken between that read and the
delete cannot be refused. loreserver tells its refusals apart only by their words, which
`modules/lorehub/src/tests/live_lore.rs` pins against a real one ([testing.md](testing.md)). The next reconcile emits
the one `lorehub.branch_deleted`, as for a delete made with the Lore CLI; it names no one.

`lorehubapi::Merges` (wire-only, no HTTP and no gateway route; `modules/lorehub/src/merges.rs`) builds a merge on loreserver
and pushes it over Lore's own crates (`core/loreclient`). It uses the repository token of the person who asked, never the
service token: accounts must name it a user token of that person for `LORE_AUDIENCE`, and loreserver decides what it may
do. **It asks authz nothing and knows no merge request**: the caller owes its own rules. The token is not stored and is in
no error or log line.

- `build_merge` reads both heads, refuses a source that is not at the head asked for, uploads the merge revision and
  answers its signature, its number, the target head it was built on and the paths it changes. No branch holds it yet. It ends
  within 6 seconds (`too_slow`). One person builds one merge at a time and lorehub two; another call answers `busy`.
  `no_common_history` may also be a read that failed or a branch deleted meanwhile, so it is not final.
- `push_merge` pushes exactly that revision, after a look for locks somebody else holds on a path the merge changes. No push
  starts after `start_by`; one that did can land until 110 s after it (60 s of waiting for the answer, in which Lore may send
  it again, and loreserver's 50 s handler).
- `build_update` and `push_update` bring a branch up to date: the head another branch has now is merged into it, with
  the branch's own head as first parent. They work like the two above, but the head asked for is the one of the branch
  that moves, and only locks on that branch are in the way. In their refusals `source_moved` and `target_moved` both mean
  that this branch moved, and `nothing_to_merge` that it already holds everything.
- An open repository can hold about 150 MiB, so none is kept between the two calls.

| Answer of `push_merge` and `push_update` | Meaning |
|---|---|
| `landed` | The branch pushed to holds the revision, by this push or an earlier one. |
| `landed_as` | The merge landed under another signature, which is named. |
| `not_sent` with a reason | Nothing was sent; this push cannot land. |
| `refused` with a reason | loreserver refused by name. An earlier copy of the push may have landed, and unless the reason is `target_moved` one may still land until 110 s after `start_by`. |
| `unanswered`, or an error but Invalid | Open: it may have landed, or may until 110 s after `start_by`. |

`lorehubapi::Changes` (wire-only; `modules/lorehub/src/changes.rs`) creates a branch and changes files there, with the person's token
under the same rules, and refuses an agent, also when accounts does not say whether the person is one. Every call can be repeated.

- `create_branch` takes the new branch's id from the caller. An id that is there already is checked against the whole call and answered
  with its present head. Otherwise the start must be a revision the parent has or had as its head (its first-parent line, read as in
  **Merge detection** with the service token, once loreserver took the person's): `start_not_on_parent`, or `start_unread`
  when that could not be read. `CreateRefusal::is_lasting` tells the refusals that stay from those worth repeating; `unanswered` is open.
- `build_change` checks the branch's head and uploads the revision, which no branch holds, within 8 seconds, with `stored` content 10. With `parent` the branch
  need not be there yet: `head` is then its start, checked on the parent as at the create. So a new branch with a change is built, created
  and pushed in this order, and a refused build leaves no branch. It shares the merges'
  places: one build per person, two in lorehub. Each build makes another revision, so the caller keeps the one it pushes.
- `build_suggestion` replaces one line of a text file, named by its number in an older revision, within 6 seconds and in the same places
  (`modules/lorehub/src/suggest.rs`; **Applying a suggestion** below).
- `push_change` answers as `push_merge` in the table above, and waits 8 seconds, so an open push is settled 58 s after `start_by`. Only
  locks on the branch itself are in the way.
- Content by address (`stored`) is taken and checked as in `commitChange` (**Uploading content**).

The admin provider shares this token cache: a refusal either one meets holds for both until the sweep period has
passed (`modules/lorehub/src/token.rs`).

Operations:

- One replica leads: it holds the session advisory lock `pg_try_advisory_lock(0x6c6f7265, 1)` on a connection of its
  own, probed every 5 s, followers try every 5 s. That connection sets `idle_session_timeout` (30 s), which
  needs **PostgreSQL 14+**.
- `/readyz` check `lorehub-bridge` (only with the bridge) is red when the bridge loop died, or when this process leads
  and its last complete sweep, or its taking the lead, is more than 3 sweep periods old. A follower is green.
- A repository registered before the bridge existed emits its whole current state once, on its first reconcile.
- Schema change: `lorehub.branch_heads`, `lorehub.locks` (with `locked_at`, Lore's lock time), `lorehub.events` and
  `lorehub.billing_snapshots` are created by `migrate`; a local database is dropped and booted fresh, the live host needs a forward migration
  with the owner's go. `migrate` refuses a `lorehub.locks` without `locked_at` (remedy string: `DROP SCHEMA lorehub CASCADE`, local databases only). `lorehub.repositories.topics` is added in place by `migrate` (`REPOSITORY_MIGRATIONS`, one `ADD COLUMN IF NOT EXISTS`).
- Every emitted `lorehub.*` event is also a `lorehub.events` row (repository, topic, branch, actor, the payload as
  `summary`) written in the same transaction; the table has no foreign key, so an unregister keeps its event.

## Merge detection

`review` marks a merge request merged when a push to its target branch reaches the request's source head. It
needs the event bridge: without the bridge there are no `lorehub.branch_pushed` events, so nothing is detected.

A push to a target queues a check (repository, target, previous head, new head) in the delivery transaction; a
worker in the process hosting `review` drains the queue and calls `lorehubapi::Revisions::merged_heads`, which lorehub
serves on its internal edge. Lore has no ancestry call, so `modules/lorehub/src/ancestry.rs` walks `RevisionList`
breadth-first over both parents from the new head, stopping at the previous head (one candidate without a previous head:
at Lore's revision numbers, which only grow from parent to child), and reaches a candidate when the
walk reaches its signature. Every revision state used is decoded and checked against its blake3 signature; a state
that does not check out fails the call as Internal instead of reading as "not merged". A call takes at most 100
candidate source heads.

Limits:

- A walk is bounded by `MAX_WALK` (500 revisions), `MAX_CALLS` (32 `RevisionList` calls) and `WALK_DEADLINE` (30 s).
  Spending the first two answers `truncated`: what was reached is marked, the rest stays open and review logs a
  warning. Spending the deadline answers Unavailable and the check is retried.
- Only parent links count. A squash or a cherry-pick pushed with the Lore client creates no link to the source head and is not detected;
  the request stays open until someone closes it. A squash made in the portal is recorded by its attempt (below).
- A check that fails (Unavailable, Internal, a timeout) is retried with a backoff from 5 s up to 5 min and dropped
  with a warning after 7 days, losing that detection. Lore refusing a check as Invalid drops it at once.
- A deleted source branch leaves an open request open, marked and blocked (**Source branches** below), so a merge found
  later still counts.
- `StateData` has no version Swarog controls (`STATE_FORMATS` accepts formats 1 and 2); a layout change fails
  closed as above.

## Merge attempts

A merge review pushes itself is a `review.merge_attempts` row, committed before the push (`modules/review/src/merge_attempts.rs`),
by **Merging in the portal** below. The row names the kind (`merge` or `squash`), the source head, the target head the revision was
built on, the revision, the person and the push's start deadline, never a token. A request has at most one open attempt (a
unique index); while it is open, closing the request is Conflict "a merge is running".

- An answer that nothing was sent closes the attempt. An answer that it landed records the merge, under the
  revision loreserver answered. After any other answer the target's history decides.
- The proof is the pushed revision itself, for a merge and a squash alike: loreserver v0.16.0 renumbers and re-signs a pushed revision
  only when its number is not one above the higher of its parents, which `loreclient` checks before it sends one
  (`check_push` in `core/loreclient/src/push.rs`), so it is stored under the signature it was built with. A revision built for
  another branch is refused there too, since two branches can have one head. A push names the target
  head it was built on, so once the head is another one and its whole history lacks the revision, it can never land.
- The review worker settles what is left open, at the earliest 10 s after the row was written and then every 10 s. It has no token
  and pushes nothing: it reads the target's head and asks `merged_heads` whether the history from it holds the revision. If so, the merge is
  recorded. If not and the head is another than the one built on, the attempt is closed. While the head is still that one,
  or the target is deleted, it is closed 5 minutes after the start deadline, by the database's clock.
- An attempt closed without that proof keeps `sent`. The worker looks at it every 10 minutes until the target moved, and records it if it
  landed after all, also when the request was closed meanwhile. One proven dead has `sent` false and is never asked about again.
- A read that failed or was cut short decides nothing, however old the attempt is; it is repeated with a backoff up to 5 min.
- The record is the detection's (`modules/review/src/merged.rs`), so one of the two writes it, once. An attempt merges the
  request at its own source head, also when the source was pushed since; the cleanup rule then keeps the branch.

**Merging in the portal.** `review.mergeNow` (`POST /review/merge-requests/{id}/merge`, `modules/review/src/merging.rs`) takes
the head the person saw, the kind (`merge` or `squash`) and the person's own repository token. The
token is passed to lorehub's `Merges` and is in no table, log line, event or answer. The caller needs `write` and may not
be an agent; while accounts cannot say that, it is Unavailable.

- Order: Conflict "a merge is running" before anything else is read; an earlier push of the request that landed after all is recorded;
  the merge gate; the build; then, on a task the module owns, the gate once more under the request's lock with the attempt in the
  same transaction, the push and the record. A caller that leaves changes nothing about it. A stopping process waits 4 s for its
  merges, and the worker settles the rest.
- A squash has the tree the merge would have and one parent, the target head (`Merge::squash` in `core/loreclient/src/merge.rs`). Everything
  else is the merge's: rights, gate, locks, limits, attempt, record, one `review.merged` with the squashed revision, one branch cleanup.
  `review.get` answers how the request was merged as `merged_kind`. A lorehub that builds a merge when asked for a squash gets no push.
  The source branch's own revisions are not in the target, so the branch is not to be used further: a new request from it
  stays open until its own merge and shows the squashed changes again. A tracker step needs the merge form (`step finish`); the portal
  offers no squash of one, and review does not guard it.
- A second squash of one source would build, unlike a second merge. So before the build, and again before the push, review looks for the
  revision of each earlier attempt that is not proven dead, and pushes nothing while one is unknown or was built on another head than the new one
  and not disproved.
- The gate is the one `review.get` shows, with the reviewers' rights read just before. A closed gate is Conflict with its blockers.
- The answer comes within 8 s: `merged` with the revision, `refused` with a reason, a text and the files in the way, or
  `running`. `review.get` then has `running_merge` or `last_refusal`; the public twin has neither.
- Clashing files and locks (up to 50, each with its holder) are kept with the attempt and shown until the source moves; the user
  purge clears the holders. The other build refusals pass with the answer.
- A source head the target already holds is recorded as the detection records it, naming nobody. The build finds it, however
  far ahead the target is. Only an earlier push of the same request is looked for in the target's history, up to 5000 revisions
  or 320 calls; past that the merge is refused, since a second one could be made.
- When the time to build runs out, the answer is `merged` if the request is recorded as merged, else Unavailable asking to reload.

**Updating the source branch.** `review.updateBranch` (`POST /review/merge-requests/{id}/update`, `modules/review/src/updating.rs`)
merges the target into the source through lorehub's `build_update` and `push_update`. It takes the head the person saw and their
repository token, with the rights, the token rules and the 8 s of a merge. The merge gate does not matter and a draft may be updated.

- Conflict: a merge under way, a request that is not open, a deleted source. The first two are looked at again before the push.
- Answers: `updated` with the new head, `nothing_new`, `refused` with the reasons, files and lock holders of a merge, or `unknown` when
  the push may have landed and the branch's head does not tell. `source_moved` is the one reason for a source branch at another
  head than the one seen, whether review, the build or the push found it.
- No attempt is kept: the push names the head the person saw, so the same update lands once. Review writes no new head; the push
  event does, and with it approvals and checks lapse and the merge check is queued.
- A merge that starts after the last look is not stopped. It lands at the head it was asked for and the request is recorded as merged
  there, in whichever order the pushes land. The update stays on the source branch, unmerged, and the cleanup rule keeps the branch.
- `review.get` does not say whether the target has something new: that is a walk of the history, and the portal has the merge base
  from Files changed.

**Applying a suggestion.** `review.applySuggestion` (`POST /review/merge-requests/{id}/apply-suggestion`, `modules/review/src/suggestions.rs`)
puts the text a comment suggests in the place of its line, as a revision of the person on the source branch, and resolves the thread.
Rights, token rules, Conflict and the 8 s are those of an update. The request names the comment and the head seen, never the text.

- The comment starts an open thread on one line of the new side, with a revision, and holds exactly one `suggestion` code block, found
  by a Markdown parser. An empty block deletes the line. `no_suggestion`, `several_suggestions`, `not_a_line_comment` and
  `thread_resolved` name what is missing.
- lorehub's `build_suggestion` compares the file at the comment's revision with the head and follows the line; a changed or deleted line
  is `line_changed`. The new lines get the end the replaced line has; the byte order mark and the final newline, or its absence, stay.
  UTF-8 text up to 700 KiB only.
- The revision's message ends with a paragraph naming the comment's author and the comment. Before each build lorehub looks for that last
  line on the source branch's first-parent line from the head down to the comment's revision, up to 500 revisions. Found, the answer
  is `already_applied`: nothing is built and only the thread is resolved, also when the head moved. A history that is not read whole, or
  does not hold the comment's revision, is `history_unread` and nothing is built.
- Answers: `applied`, `already_applied`, `refused` or `unknown`. After `unknown`, and with `thread_resolved` false, the same call finishes
  the work. A resolved thread is `thread_resolved` only once the branch's history was read without finding the suggestion.
- `review.get` lists in `applicable_suggestions` the comments of its page this can be offered for, by what review holds itself. The
  caller's rights, a changed line, the file's text and size, locks and an earlier apply are left to the call.

**A change on a new branch.** `review.proposeChange` (`POST /review/changes`, `modules/review/src/proposing.rs`) builds a change of
files, creates a branch, pushes the change to it and opens the merge request into the target the person picked, through lorehub's `Changes`, with
their repository token and the token rules of a merge. The caller needs `write` and may not be an agent.

- The change is a `review.branch_changes` row, committed before anything is built. Its key is the branch id, which the
  person's client chooses. It holds the person, the target, the text of the request and a digest of everything asked for, never the
  token or the files. `kind` says how the revision is built (`files`).
- The revision is built before the branch is created, so a change that cannot be made leaves no branch, and its corrected form
  may use the name. Once the branch is at its start the built revision is kept in the row, before it is pushed, and no other one is pushed for the row. So the same change sent
  again goes on where it stopped: one branch, one request. Another change, or another person, under the id is refused as `other_change`.
- One call at a time holds the row, for at most 2 minutes. Another one, and one that takes longer than 25 s, is answered `running`.
- After an answer that does not tell, the branch does: the change is there when the branch's history holds the revision,
  also under somebody's later push. At another head without it the change ends as `head_moved`. While the head has not moved the
  row stays open, also after a refusal: an earlier copy of the push may still land, up to 88 s after its start deadline (lorehub's 58 s and 30 s for clocks that differ).
- A refusal with `lasting` ends the row, and the client needs a new branch id. Any other lets the same change be sent again. A branch whose creation stays
  unanswered is given up after 10 minutes. After a push that is refused for good, or a stop between
  the branch and the push that nobody repeats, the branch stays without a revision of its own and keeps its name.
- The review worker has no token and pushes nothing. It opens the request of a pushed change, drops a row whose push can no longer land,
  and one without a push 10 minutes after the last call. A pushed change it
  cannot settle for 6 days ends as `unsettled`, a day before the waiting automatic draft is dropped. Settled rows go after 7 days. The request is opened in one transaction with the row, so only once.
- The automatic draft waits while the row is open, and is not opened once the request is. When the row ended without a request,
  a branch somebody did push to gets its draft.

## Source branches

**A deleted source.** `lorehub.branch_deleted`, `branch_created` and `branch_pushed` have no order between them, so
none of them says whether a branch exists. Each queues a check of the branch (`review.source_checks`, one row per branch), as
`create`, `reopen` and a deletion below do, and the review worker asks lorehub's `branch_head`. A branch that is gone gets a row in
`review.deleted_branches`: `source_deleted_at` and `source_branch_name` on every merge request from it, the blocker "the
source branch was deleted" and the timeline row `source_deleted` on an open one. A branch that is there again loses the
mark, and its requests take its current head as from a push, so verdicts and checks of the old head stop counting
(`source_restored`). The branch is its id: a new branch of the same name is another one. `reopen` refuses a request
whose source is gone. The source branches of the requests open at the first start with this table are checked once.

**Deleting a merged source.** `review.deleteSourceBranches` (`POST /review/source-branches/delete`, up to 50 merge
requests, one result each) deletes the source branch of a merged request through `lorehubapi::Revisions::archive_branch`. The
caller needs `write`, no other open or draft request may have the branch as its source or target, and lorehub refuses a
branch that is not at the merged source head, is locked, protected or the default. No revision is deleted. The result `unknown` means
the server did not answer and the branch may be gone; asking again is safe, and the worker finds out and writes the
timeline row. `branch_deleted` names the caller Lore deleted it for; when an answer was lost and the branch is gone
afterwards, nobody knows who deleted it, so the row is `branch_deletion_asked`: the caller asked for it. `not_set_up` means lorehub's service client may not delete branches.

**The rule.** `review.setBranchCleanup` (`POST /review/repositories/{id}/branch-cleanup`, lorehub `admin` or `owner`) turns
"delete the source branch after a merge" on or off, compare-and-set on its own revision; `review.rules` answers it as
`branch_cleanup` and `review.setRules` leaves it alone. It is off by default. A merge found while it is on queues a
`review.branch_deletes` row in the merge's own transaction and the worker deletes the branch under the same conditions
(`branch_deleted_by_rule`, or `branch_deletion_asked_by_rule` after a lost answer). It retries while lorehub or Lore is away, for 7 days, and gives up at once on a refusal; the
timeline row `branch_kept` has the reason. The rule leaves the branch of a request that brought nothing (`nothing_merged`):
a new branch without a revision of its own counts as merged as soon as its target moves on. The worker asks `merged_heads`
whether the target's history held the source head when the request was opened (`base_head`), and leaves the branch
(`history_unread`) when that cannot be read. A person may still delete it. Turning the rule off drops what is queued.

`review.mergedBySource` and `review.publicMergedBySource` answer the latest merged request of each of up to 100 branches,
with an open request that still uses the branch.

## Review state

`review.get` (`tracker mr show`) gives each reviewer their `state`, `reviewed_head` (the source head of their latest
verdict, empty with none; a later push leaves it), `reviewed_at`, `rounds` (their verdicts; kept when the reviewer list is
set again, lost when the reviewer is removed) and `current` (`reviewed_head` is the current source head). `approvals`
counts approved reviewers who are `current`; only reviewers who hold `write` or `review` on the repository now count, here and in the blockers below (`get` and `publicGet`). The repository rules (`review.rules`, `review.setRules`) are
`review_required`, `round_limit` (default 2, at most 20), `approvals_required` (default 1), `override_allowed` and the
`revision` writes compare against. `merge_allowed` is true when `merge_blockers` is empty: the request is not open or is
a draft, or its source branch was deleted; and, only with `review_required` on, a reviewer requested changes at the current head or there are fewer
current approvals than required (with it off only not-open, draft and a deleted source block). Missing approvals stop blocking once any counted
reviewer's `rounds` reaches `round_limit`; changes requested at the current head block at any round. The code owners (below)
are lifted by the same round limit and override as the approvals. An author's override at
the current head lifts all three. On an open request each required check (below) that is not `success` at the source head adds
one blocker more, which neither an override nor `review_required` off lifts; `review_blocked` says whether the review is
among the blockers, since `merge_blockers` is text for people. `review.mergeNow` refuses while it is closed; a push made
outside review is only observed.

**Working alone.** Missing approvals do not block while no user but the author holds `write` or `review` on the
repository, there or globally; an agent is a user, a service client is not. `review.get` and `review.publicGet` say so as
`approvals_waived`. It lifts nothing else: changes requested, code owners and required checks block as before. Review asks
`lorehubapi::Revisions::others_may_review` (wire-only; `modules/lorehub/src/other_reviewers.rs`), which reads authz's
roles, the holders on the repository and the global ones, up to 10 pages of 500 rows each. An answer that fails, comes too
late (3 s for a page, 1.5 s for a merge) or was cut keeps the approvals required, and so does a counted reviewer. The pages ask only
where approvals are missing. `mergeNow` asks before the build and again just before its transaction; a member added after
that does not stop the merge.

**Approvals per target branch.** `review.setBranchApprovals` (`POST /review/repositories/{id}/branch-approvals`, lorehub
`admin` or `owner`) saves the whole list of up to 50 branches with 0 to 10 approvals each (`review.branch_approvals`),
compare-and-set on its own revision; `review.rules` answers it as `branch_approvals` and `review.setRules` never changes
it. A branch's number replaces `approvals_required` for requests into it, also when it is lower. The branch is its id: a
new branch of an old name does not inherit the number. An added branch must exist: review asks lorehub's `branch_head`
about the added ids only, before its transaction, and answers 503 when lorehub cannot say. A branch on the list may
stay after its deletion. The number changes nothing else: no approvals are asked while `review_required` is off, an
override passes them, and at the round limit the gate stops waiting for them, so a branch that asks for 2 can be merged into
with one or none. `review.get` and `review.publicGet` answer the number in force as `approvals_required`, a field that is
absent while `review_required` is off.

**Code owners.** `review.setPathOwners` (`POST /review/repositories/{id}/path-owners`, lorehub `admin` or `owner`)
saves the whole list of up to 50 rules (`review.path_owners`), compare-and-set on its own revision; `review.rules` answers
it as `path_owners` and `review.setRules` never changes it. A rule is one
path pattern and 1 to 10 owners, at most 50 different ones in a list. A pattern starts at the repository root: `*` stays
within one folder, `**` crosses folders, a trailing `/` is everything below; `?`, `[ ]`, `{ }` and `\` are refused, and
case never matters, so two patterns that differ only in case are a repeat (`shared/path-patterns`). An error about one
rule begins with `rule <n>: `, counted from 1.

An added owner must hold `write` or `review`; an agent may be one. An owner already on the list stays without being asked
again, and a handle on the list (exact, or but for the case of ASCII letters) means the user stored with it. Accounts and authz are asked 4 at a time, 8 seconds in all,
before the transaction, which locks every owner it writes and refuses a deleted one; when they do not answer, the call is
503 and nothing is written. The user purge takes a deleted user out of every rule and keeps the revision and the position
of each rule. A rule emptied that way may stay in a save, under the same pattern; any other rule needs an owner.

Who sees it: every reader of the repository sees the patterns and the owners' handles. Only a caller who may change the
rules gets `may_review` with each owner in the answer of `review.rules`, or `right_unread` instead when that owner's right could not be
read within 8 seconds for all: the owner has not lost it. No write answers either.
No answer holds a user id. `review.rules` needs a signed-in user and has no public twin, so a signed-out caller sees
nothing of the list.

**Which rules a request touches.** A second worker of review (`modules/review/src/owner_reads.rs`, 5 s poll, `/readyz`
check `review-owner-reads`, red once its loop died) reads this for every open and draft request of a repository with
rules; no page does. It reads the target's head (`branch_head`), asks
`lorehubapi::Revisions::touched_patterns` and keeps one row per request in `review.owner_reads`: the count of changes
and one example path (at most 1024 bytes) per rule, by its position, for the source head and the revision of the list
they were read for.

- A request is due while it has no answer for its current source head and list, and again after a push to its target, a
  target branch brought back, or a reopen. The last answer stands until the next one is stored.
- The request that waits longest is read first. One without an answer that has not failed counts as waiting 10 minutes
  longer, so it goes before the re-reads of a push of the last minutes. After a retry fails, the other retries of the
  repository are held back until a due request that has not failed had its turn; then the longest wait decides again. So
  requests that keep failing do not stop the others, and are still tried while others are due all the time.
- A worker claims a request for 180 s, longer than its two calls of at most 60 s each. Any of the events above takes
  the claim away, and the answer is stored only while the claim, the source head, the list and the open state are
  the same, so a read overtaken by a change stores nothing and is repeated.
- A failed read, which includes a lorehub without `touched_patterns`, is tried again after 5 s up to 5 min, without
  end. The repository pauses with it (`review.owner_read_pauses`): 5 s, doubled up to 5 min each time another request
  than the last one fails. An answer, stored or overtaken, or a save of the list lifts the pause. A request whose target branch is gone or
  has no revision, or that lorehub refuses as Invalid, waits alone.
- Emptying the list deletes the rows of the repository, a purge deletes them with the requests and the list.

**The merge waits for code owners** (`modules/review/src/owner_gate.rs`). A rule that matches a changed path of an open
request is met when its author is an owner of it, or an owner who still holds `write` or `review` approved the current
source head. An owner's agent as the author does not meet it. Each unmet rule is one line of `merge_blockers` that names the
pattern and the owners who may meet it; a rule nobody can meet says that an admin has to change the list. Before the
changed files are read for this head and list, and after a read failed, the request waits too, with a line of its own for
each. The author's override, `review_required` off and the round limit lift all of it, as they lift the approvals; changes
requested still block. `review_blocked` is true while the code owners are among the blockers.

`get`, `list` (`merge_allowed` in the review state), `publicGet` and the CLI take one gate (`rules::merge_blockers`). The view's
`code_owners` is its structured form: `state` (`reading`, `unreadable`, `known`; empty without rules and on a request that is not
open), `awaited`, `lifted` (`override`, `review_not_required`, `round_limit` or empty) and the touched `rules`, each `met`, `waiting` or
`unmeetable` with its owners. Only a signed-in `get` asks for the rights of owners who are not reviewers, and only for the
unmet rules, 4 at a time and 3 seconds in all; one not read in time is `right_unread`, and the page opens. `list` and
`publicGet` ask for none, so a rule nobody can meet is only "waiting" there. `publicGet` names no rule, no owner and no path: its line
is `waiting for code owners`. No answer holds a user id.

**Asking them.** `review.askOwners` (`POST /review/merge-requests/{id}/ask-owners`, the author holding `write`) adds the owners
of the unmet rules as reviewers, after those there. It removes nobody and asks no reviewer again, and what it adds is decided under the
request's lock, so an approval given in the meantime stays and counts. At most 16 reviewers: one owner of each rule goes first. The answer
has the handles `asked` and, as `not_asked`, the others with a `reason`: `reviewer`, `no_right`, `right_unread` or `full`. Added owners are notified
as by `setReviewers` (`review.updated`); when nobody is added nothing is written. While the changed files are not known, or when
the request or the list changed during the call, it is a Conflict; when the gate waits for no owner, both lists are empty.

`review.review` and `review.comment` take an optional `model` (at most `reviewapi::MAX_MODEL_BYTES` = 64 bytes) and `agent_type` (at most `MAX_AGENT_TYPE_BYTES` = 256); a control character or an over-long value is Invalid. They are declared by the caller, not verified. They are stored create-only in `review.verdict_provenance` (one row per reviewed timeline row) and `review.comment_provenance` (one row per comment), both cascading, written in the op's transaction. `ReviewComment`, `TimelineEvent` (reviewed rows only) and `Reviewer` (the latest reviewed row, while the state is a verdict) return them, the public twins too; the portal shows them as `agent_type · model` chips on comment author lines, the Reviewers panel and reviewed timeline rows.

**Draft comments.** `review.saveDraft` (`POST /review/merge-requests/{id}/drafts`) keeps a comment only its author
sees, in `review.draft_comments`, a table no read of comments, counts, the timeline or the activity touches; it
emits no event. A new draft is checked as a comment is; with a `draft_id` only the body changes. `review.drafts`
(`.../drafts/list`) lists the caller's own, oldest first, and `review.deleteDraft` (`.../drafts/delete`) removes one.
All three need `read`; another person's draft is NotFound, for an admin as well. A user keeps at most 50 per request
(`MAX_DRAFT_COMMENTS`, then Conflict). Saving needs an open request, listing and deleting do not. A push leaves
drafts with the revision they were written on. Deleting the user or unregistering the repository deletes them.

**Sending a review.** `review.review` takes an optional `draft_ids`: exactly those drafts become comments, in the order
they were written, in the verdict's transaction, with the review's declared model and agent type. A draft that is gone,
was edited while the review was sent or is not the caller's is a Conflict, one named twice or more than 50 is Invalid,
and a refused review sends nothing and keeps the drafts. Without the list a verdict leaves drafts alone. The verdict
`comment` sends drafts, a body or both without judging: it needs only `read`, the request's author may send it, and it
changes no reviewer row, round, timeline or gate. Every verdict refuses a non-empty `head` that is no longer the source
head. `review.commented` and `review.reviewed` carry the same `review_id` (empty on a comment sent alone);
`review.reviewed` also counts the comments sent with it (`comment_count`) and, with drafts or the verdict `comment` on a
request that is not a draft, names the reviewers (`reviewer_ids`). Its `mentioned_ids` cover the body and every
comment; each handle is looked up once per review, before the transaction.

**One notification per review.** `notifications` writes no inbox row for a `review.commented` with a `review_id`; the
review's `review.reviewed` gives each recipient one, by the first role that fits: `review.mentioned`, then for the
author the verdict's kind (`review.commented` for `comment`), then `review.commented` for the other named reviewers.
The sender gets none. The row quotes the review's body only, so a review with comments and no body has no quote and
links the merge request. An older `notifications` process sends a row per comment, so deploy it together with `review`.

## Build checks from CI

A CI job reports the state of a build on a revision with a personal access token. The merge request shows the statuses
of its source head, and a repository can require named checks before a merge is allowed.

1. **The token.** A user who holds `write` on the repository creates a personal access token on their profile page
   (`accounts.createPat`) limited to that repository (`resource` `urc-<32 hex id>`) with `report: true`; `read` access is
   enough to clone. It is shown once: keep it as a CI secret. The right to report ends when the token expires or is
   revoked, or when its owner loses `write` ([accounts-oidc](accounts-oidc.md) **Personal access tokens**).
2. **The API key.** The gateway asks for an `X-Api-Key` on every operation, so on the report but not on the token
   endpoint. Give CI a role of its own and keep the key as a CI secret too:

   ```sh
   apikeysctl create-role --name ci --policy review.reportStatus
   apikeysctl create-key --name ci-builds --role ci --out ci.key
   ```

Below, `CI_TOKEN` and `CI_API_KEY` are exported environment variables that the CI fills from its secrets. Every secret goes
to a command by stdin, environment or a private file, never as an argument: other users of the build machine can read
the arguments of a running process.

3. **The clone.** Exchange the token for a Lore token of the repository, valid at most 15 minutes, and give it to the
   client. `CLIENT` is the Lore CLI's client id and `RESOURCE` is `LORE_RESOURCE_TEMPLATE` with the repository's id. The
   client reads `LORE_ACCESS_TOKEN` (never pass `--access-token`) and must take it without a login.

   ```sh
   LORE_ACCESS_TOKEN=$(printf %s "$CI_TOKEN" | curl -fsS "https://$HOST/accounts/oidc/token" \
     --data-urlencode "grant_type=urn:ietf:params:oauth:grant-type:token-exchange" \
     --data-urlencode "client_id=$CLIENT" \
     --data-urlencode "subject_token@-" \
     --data-urlencode "subject_token_type=urn:swarog:params:oauth:token-type:pat" \
     --data-urlencode "resource=$RESOURCE" | jq -r '.access_token // empty')
   [ -n "$LORE_ACCESS_TOKEN" ] || exit 1
   export LORE_ACCESS_TOKEN
   lore repository clone "lore://$LORE_HOST/$NAME"
   ```

4. **The report.** `review.reportStatus` answers 204. Send `pending` when the build starts and the result when it ends:

   ```sh
   headers=$(mktemp) # readable by its owner only
   trap 'rm -f "$headers"' EXIT
   printf 'X-Api-Key: %s\n' "$CI_API_KEY" > "$headers"
   jq -n --arg url "$RUN_URL" \
     '{token: env.CI_TOKEN, context: "build/win64", state: "success", description: "12 min", url: $url}' |
   curl -fsS "https://$HOST/review/repositories/$REPOSITORY/revisions/$REVISION/statuses" \
     -H "@$headers" -H "Content-Type: application/json" --data-binary @-
   ```

`$REPOSITORY` is the 32 hex repository id and `$REVISION` the 64 hex revision signature. The token travels in the body, never in the path, so no access log holds it; review
passes it to accounts and neither stores nor logs it.

- `context` names the check: 1 to 100 printable bytes, no outer space. `state` is `pending`, `success`, `failure` or `error`.
  `description` is at most 256 bytes on one line without invisible or text-direction characters, `url` at most 1,024 bytes of `http` or `https` with a host and no user
  name or password; both may be left out. Anything else answers 400.
- The last report of a context on a revision wins.
- 401 is the one answer for a token that is unknown, expired, revoked, without the report right or of another repository,
  and for an owner without `write`. 503 means accounts or authz did not answer, or the repository is being removed: send
  it again.
- 409: a revision takes 50 different contexts. A repository keeps 20,000 statuses; past that the oldest one not on the
  head of an open merge request goes, and a report is refused only when none can.
- The revision is not looked up in Lore: a status on a revision that is no merge request's head is stored and never read
  by the gate.
- A status goes 90 days after its last report, unless its revision is the head of an open merge request
  (`review.status-prune.v1`, up to 5,000 on each `user-purge` fire), and with the repository.

`review.setRequiredChecks` (`POST /review/repositories/{id}/required-checks`, lorehub `admin` or `owner`) sets the list of up
to 20 contexts; `review.rules` answers it as `required_checks` with a `revision` of its own, which the write compares
against, and `review.setRules` never changes it. A push moves the head, so every required check is missing again until
CI reports on the new revision.

`review.get` carries `statuses` (every status of the source head), `required_checks` and `review_blocked`;
`review.revisionStatuses` answers one revision's statuses to a caller with `read`. `review.publicGet` and
`review.publicRevisionStatuses` answer a public repository's with the context, the state and the time only. A signed-in
reader also sees the reporter's handle, which the user purge clears.

Anyone who holds `write`, the author too, can make a token and report any context: a required check guards against
mistakes, not against a writer.

## Activity, pins, stars and watches

`lorehub.activity` (`POST /lorehub/activity`, `lorehubapi::User::activity`) pages the `lorehub.events` rows of
`lorehub.branch_pushed`, `lorehub.branch_created` and `lorehub.branch_deleted` as `pushed`, `branch_created` and
`branch_deleted` events, newest first. Only repositories the caller holds `read` on now, and that are registered and
granted, show: the readable set is the one `myLocks` uses, and an event of an unregistered repository never shows. A
`branch_created` event with `seeded` true (a first reconcile listing branches that already existed) is left out of the
query itself, so the limit and the cursor never count it. The page is a fixed view (branch, repository name, time, the
newest revision's first message line, revision count), never the event's raw summary. The cursor is empty for the
first page, else the `next` of the previous one (`<microseconds>.<event id>`, at most `MAX_CURSOR_BYTES`; a malformed
one is Invalid); `next` is empty on the last page. `limit` 0 is Invalid and one over `MAX_ACTIVITY_LIMIT` (50) is
clamped. The window is what the 90-day `lorehub.events` prune leaves.

The actor is the verified pusher (`lorehub.events.actor`), never a revision's `committed_by` or `created_by`. It is
resolved at read time, once per page, with `accountsapi::Agents::parents_of` and `Directory::users_by_id`: `agent`
(`agent_of_handle` names the owner), `person` or `unknown`. `unknown` covers no actor, a `client:<id>` actor, a user
accounts no longer knows (an agent whose owner was deleted is deleted with it), and a failed lookup; a person needs both
lookups answered, and a failed lookup never fails the page.

`pin`, `unpin` and `pinned` (`POST /lorehub/repositories/{id}/pin`, `.../unpin`, `/lorehub/pins/list`) keep
`lorehub.pinned_repositories`, one row per user and repository that cascades with the repository row. `pin` needs `read`
(else NotFound) and is Ok when already pinned; a user holds at most `MAX_PINS` (20), counted under a per-user advisory
transaction lock, and a pin on a repository the caller can no longer read is dropped when the limit is reached instead of counting.
`pinned` answers the pins the caller still reads, newest pin first, with the `list` fields and empty `actions`. On
`user.deleted` (`lorehub.user-deleted.v1`) the delivery transaction deletes the user's pins, stars and watches and writes a permanent
`lorehub.purged_users` row, after which `pin`, `setStar` and `setWatch` for that id are NotFound.

`setStar`, `setWatch` and `marks` (`POST /lorehub/repositories/{id}/star`, `.../watch`, `.../marks`,
`modules/lorehub/src/marks.rs`) keep `lorehub.repository_stars` and `lorehub.repository_watches`, each one row per
repository and user that cascades with the repository row, with no cap. Setting a mark and reading `marks` (the caller's own two) need `read`, the
caller's own or the anonymous client's, so any signed-in user stars a public repository; else NotFound. Both writes take the
wanted state, a repeat is Ok, and undoing never needs `read`. Every `Repository` row carries the counts `stars` and
`watchers`; a user who lost `read` since is still counted, and no answer names who starred or watches.

A watcher gets an inbox row for a push to the default branch and for a merge request opened, or a draft made ready
(`modules/lorehub/src/watch_notices.rs`). Never for a draft, another branch, their own action, or a merge request they
author or are a named reviewer of; there is no "merged" notice, since the merge is a push. The reconcile transaction that emits the
push, or the delivery of `review.opened`/`review.updated` (`lorehub.review-opened.v1`, `lorehub.review-updated.v1`),
queues one `lorehub.watch_notices` row when the repository has a watcher. A worker (5 s poll, a 60 s lease under a claim
token) takes the watchers in pages of 100, asks authz who reads the repository now (the anonymous client first: one call
answers for all) and emits `lorehub.watch_notified` in the transaction that moves the row past the page or deletes it, so
a crash or a second worker repeats no page. While authz is unreachable the row waits with a backoff (5 s to 5 min) and
is dropped with a log line after 24 hours. A push whose default branch or whose pusher could not be read gives no notice, or
one that names no actor and reaches every watcher. The event is private: not in the audit ledger, `lorehub.events` or a
webhook. `notifications` writes the rows (`repository.pushed`, `repository.merge_request_opened`), deduped on the
event's `notice_id`, for a merge request its own id. `/readyz` check `lorehub-watch-notices` is red once the
worker's loop died.

## Webhooks

lorehub and [review](../../modules/review/src/webhook_source.rs) are webhook sources for kind `lorehub`
([webhooks](webhooks.md)): lorehub declares five event types, each v1 and read with `read`: `branch.pushed`,
`branch.created`, `branch.deleted`, `lock.changed` and `repository.changed`. The manage actions are the repository's
admin and owner actions. `event_log::record` requests each dispatch in the transaction that writes and emits the
fact, so a rolled-back fact sends nothing; lorehub's payloads carry ids and the unverified client-stamped `committed_by`/`created_by`, review's carry the actor's handle
(`actor_handle`, `merged_by_handle` on merged). A seeded `branch.created` (lorehub's
first sighting of a branch that may be old) sends none. Neither module requires `webhooks`: it need not run in their
process. `/readyz` check `lorehub-webhooks-source` is red until the first declaration commits and while a
re-declaration fails (retried with a backoff, then every 24 h). A repository's managers subscribe in the portal under
`/r/{id}/settings/webhooks`. Source: `modules/lorehub/src/webhook_source.rs`.

## Rate limit

gateway-svc's per-IP limiter is always on (20 rps, burst 40 unless `RATE_LIMIT_RPS` and `RATE_LIMIT_BURST`
override) and keys by the client address resolved over `TRUSTED_PROXY_CIDRS`. loreserver makes its calls from one
address, so all of them share one bucket. The monolith's limiter is on by default with the same values.

## Proof

The bridge: split proof `[LB1]`-`[LB3]` (monolith twins `[LB1m]`-`[LB3m]`) against a fake loreserver on h2c
(`tools/splitproof/src/lorehub_bridge_checks.rs`); known gaps in [docs/todo/lorehub.md](../todo/lorehub.md).

Split proof `[LU1]`-`[LU8]` (monolith twins `[LU1m]`-`[LU8m]`) call both services with the vendored client over
h2c through the front, with login, exchanged and service tokens (`tools/splitproof/src/lorehub_user_checks.rs`).

The user ops: split proof `[LP*]` with monolith twins, through gateway-svc in the split
(`tools/splitproof/src/lorehub_http_checks.rs`).
