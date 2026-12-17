# Security hardening before publishing links
Version: 7

Priority: now
Area: lore

## Context

Owner, 2026-12-16: an external security review (pasted into the session) listed High, Medium and Low findings before the
swarog.arcx.dev and lore.arcx.dev links go public; the owner asked: "zrob plan i mozesz odrazu poprawic konfiguracje".

Outcome: the findings below that hold for the code are closed in code, with a test that fails on the old branch. Host
configuration was changed the same day, outside this plan (see **Host changes already made**).

Excluded (to be filed as SWG tracker issues on approval, not steps): `match.report` moving to a game-server token or the
internal edge (a contract change; the host's `profile-lorehub` does not host match and no API key role holds `full` or
`match.report` there), `cp.*` peer identity and the shared `EDGE_CA_KEY` in a multi-host split (no multi-host deploy
exists), a loopback-only `/metrics` listener, an `Origin` check on `GET /push`, `shared/lore-fragment`'s `to_vec` before
the size check. Also excluded: the C# client, Weles, admindiff and admincheck.

### Verified against the code (2026-12-16)

- **review writes need only `read`.** `create`, `resolve`, `review`, `close`, `reopen` call only `Service::readable`
  (`modules/review/src/service.rs`); `review` also refuses the author. `merge_blockers` (`modules/review/src/rules.rs`)
  returns no blockers once any reviewer row has `rounds >= round_limit`, so a repository viewer can approve or exhaust
  the round limit and lift every blocker (`rules.rs:94-108`). The gate is advisory: the merge is a Lore push review only
  observes (`docs/reference/lorehub.md`), so a reader cannot merge; the gate misleads a writer, `tracker mr merge` and
  `step finish`, which read `merge_allowed` from `get`. `merge_blockers` has one production caller, `get_as`
  (`modules/review/src/public_reads.rs:88`), shared by `get` and `publicGet`. `ready`, `edit`, `set_reviewers`,
  `override_review` are author-only already. `create` and `set_reviewers` refuse a reviewer without `read`. Permission
  source: `Service::held_actions` (`service_helpers.rs:33`) over `AuthzQuery::actions`, kind `lorehub`; actions `read`,
  `write`, `admin`, `owner` (`modules/lorehub/src/catalog.rs`).
- **authz ignores the purge tombstone in three reads.** `Store::actions` (`modules/authz/src/store.rs:613`),
  `action_scope` (`:671`) and `resources_page` (`:696`) lack `{NOT_PURGED}`; `holds_on_any_resource` and the holder
  queries have it. A deleted user or client keeps positive answers until the `user-purge` sweep.
- **lorehub gRPC user lookups check only the token.** `UserService::user_get` / `user_find`
  (`modules/lorehub/src/grpc.rs:100-125`) call `self.caller` and then `Directory`. Lore sends the repository it works in
  as `partition` (`lore-transport/src/auth/user_service_v1.rs:51,75`; every Lore caller has a repository context, whoami
  resolves locally); the HTTP twin `lorehub.users` requires `read` on the repository. Only Swarog's own tests send an
  empty partition (`modules/lorehub/src/tests/user_grpc.rs`, `tools/splitproof/src/lorehub_user_checks.rs:274-282`,
  `tools/splitproof/src/accounts_profile_checks.rs:286,418`).
- **No HTTP rate limit in the monolith.** `cmd/gateway-svc` calls `with_rate_limit_default(20.0, 40)`; `cmd/server` does
  not, so `RATE_LIMIT_RPS` unset means off (`core/app/src/boot.rs:536-559`). The portal calls the gateway from 127.0.0.1
  without `X-Forwarded-For` (`portal/src/gateway` sets none), so with a limit on, every portal user shares one bucket
  keyed 127.0.0.1 (`core/httpmw/src/client_ip.rs`). The portal knows the visitor IP only inside
  `portal/src/auth/routes.rs:111,273`; every gateway call goes through `Gateway::request`
  (`portal/src/gateway.rs:256-275`) with no request context, and token calls go through `portal.issuer`
  (`portal/src/auth/mod.rs:259,282`), which on the host is `https://swarog.arcx.dev/accounts/oidc`, through Caddy, so
  they arrive keyed by the host's own public IP. With a default set, `RATE_LIMIT_RPS=0` fails startup
  (`RateZeroPolicy::Reject`, `boot.rs:536-547`); devctl, verifyctl e2e, loadgen and the monolith fleet of processctl
  send HTTP from 127.0.0.1 (`tools/processctl/src/fleet.rs:1112-1126` pins only gateway-svc).
- **accounts `LoginLimiter`** (5 rps, burst 20 per IP, `api/accounts/api/src/lib.rs:76,81`) guards the hosted login
  forms only; `/accounts/oidc/token` and `/device_authorization` (`modules/accounts/src/web/mod.rs:280-284`) do not draw
  from it. The op-path `login/register/create_guest/refresh` reach accounts over the edge with no client IP; the
  front-door limiter of Step 4b is what covers them. The client QUIC plane already has its own per-IP limits
  (`CLIENT_RATE_LIMIT_*`).
- **`/readyz` body carries raw errors** (`core/app/src/http.rs:113` `err.to_string()`, and each check's `Err` string).
- **Passthrough bodies are unbounded.** `MAX_BODY_BYTES` applies only to op dispatch
  (`modules/gateway/src/handle.rs:92`); the HTTP and gRPC passthroughs in `proxy.rs` stream any size. Keyless
  passthroughs are by design (`.claude/rules/domain-modules.md` apikeys) and stay.
- **admin**: `admin.sessions.token` and `admin.reveals` hold plaintext (`core/admin/src/session.rs:339`,
  `migrations.rs:45`); `POST /admin/login` checks no `Origin`/`Sec-Fetch-Site` (and the passthrough drops `host`,
  `proxy.rs:51,63`, so an Origin-equals-host check cannot work behind Caddy or the split); `admin.reveals.reveal` is the
  show-once payload itself, keyed by the session token (`core/admin/src/engine/actions.rs:700-730`);
  `clear_session_cookie` lacks `Secure`.

### Host changes already made (2026-12-16, not steps)

Caddy (`/etc/caddy/Caddyfile`, backup `Caddyfile.bak-20261216`): `/metrics` and `/readyz` on swarog.arcx.dev answer 404
from the internet; `request_body max_size` 4MB on swarog.arcx.dev and 16MB on lore.arcx.dev. Checked: no dev flag is set
in `/etc/swarog/*.env` or the units, `TRUSTED_PROXY_CIDRS` is set, no API key role holds `full` or `match.report`.
`RATE_LIMIT_RPS` is deliberately NOT set yet: before Step 4a ships it would put every portal user in one bucket.

### Decisions (proposed, for approval)

1. **review needs `write` to act on a merge request's outcome.** `create` and `review` need `write` on the repository
   (Forbidden for a reader; NotFound stays for a non-reader). `close` and `reopen`: the author or a `write` holder.
   `resolve`: the merge request's author, the comment's author, or a `write` holder. `comment`, `viewed` stay at `read`.
   `create` and `set_reviewers` refuse a reviewer without `write` (Invalid, as today for one without `read`). The
   auto-opened draft keeps its rule (the pusher holds `write` to push).
2. **Only a current `write` holder's verdict counts.** `get_as` filters the reviewer rows to users holding `write` at
   read time before computing both `approvals` (`approvals_at_head`) and `merge_blockers`, for `get` and `publicGet`
   alike, so the two never disagree and a verdict given before a downgrade no longer lifts the gate. The checks run
   concurrently (`try_join_all`), at most `MAX_REVIEWERS` (16). This makes the public twin ask `AuthzQuery` about
   reviewers (never about the visitor); the rule text "public twins … no `AuthzQuery`" in
   `.claude/rules/domain-modules.md` changes to say so. The author-only ops `override_review` and `set_reviewers` also
   need the author to hold `write`.
3. **gRPC user lookups need `read` on `partition`.** `user_get` / `user_find`: `partition` is the 16-byte repository id
   (hex as the authz resource); the call is allowed when the caller holds `read` there (authz, kind `lorehub`, as
   `lorehub.users`) or the repository is public (`public_read`'s check), else `permission_denied`. An empty or all-zero
   partition answers only the caller's own user.
4. **The monolith rate-limits by default** like gateway-svc: `cmd/server` calls `with_rate_limit_default(20.0, 40)`;
   `RATE_LIMIT_RPS` raises or lowers it and can no longer turn it off; test harnesses that drive the monolith from one
   address pin a large value. The portal sends the visitor's IP (one hop, resolved with `PORTAL_TRUSTED_PROXIES`, never
   the browser's own `X-Forwarded-For`) as `X-Forwarded-For` on every gateway and issuer call.
5. **The OIDC token and device endpoints charge `LoginLimiter` only on failure**: a failed client authentication or an
   invalid grant takes a permit, a success does not, so the portal's and CLIs' normal token traffic never shares a
   bucket with an attacker's guesses.
6. **Passthrough request bodies are capped at `MAX_BODY_BYTES`** (1 MiB), 413 for HTTP and `grpc-status: 8` (resource
   exhausted) for gRPC.
7. **`/readyz` names failed checks only**: the JSON maps each failed check to `"failed"` or `"timed out"`; the error
   text goes to the log.
8. **admin session tokens are stored as SHA-256 hex** in the existing `admin.sessions.token` column and every reference
   keyed by it (the reveal's session key): no DDL, no migration; live sessions stop matching at deploy (operators sign
   in again). `csrf_token` stays raw (rendered into forms); the reveal payload stays plaintext for its short TTL.
9. **`POST /admin/login` refuses `Sec-Fetch-Site: cross-site`** (403, no failed attempt counted); no Origin-to-host
   comparison, since the host never reaches admin intact.

## Steps

### Step 1 (SWG-142): review write checks on merge request writes [core-implementer, opus, high]

(a) `modules/review/src/service.rs`, `service_helpers.rs` (a `may_write` beside `may_read` over `held_actions`), tests
in the review crate. (b) First: the High finding, live on the host. (c) Decision 1 for `create`, `review`, `close`,
`reopen`, `resolve` and the reviewer check of `create` / `set_reviewers`. Tests: a reader-only user gets Forbidden on
each of the five ops, and naming a reader-only reviewer is Invalid (`resolve_reviewers`, `service_helpers.rs:112-115`);
a `write` holder and (for close, reopen, resolve) the author succeed. Sweep the other write ops (`comment_revision`,
`viewed`) and list them with their rule in the report.

### Step 2 (SWG-143): only write holders lift the review gate [core-implementer, opus, high]

(a) `modules/review/src/public_reads.rs` (`get_as`), `service.rs` (`override_review`, `set_reviewers`), tests. (b) After
Step 1, which adds `may_write`. (c) Decision 2. Tests: a reviewer row with `rounds >= round_limit` or an approval at
head from a user without `write` leaves the blockers in place and is not counted in `approvals`, through `get` and
`publicGet`; the same row from a `write` holder lifts them as today; an author without `write` gets Forbidden on
`override_review` and `set_reviewers`.

### Step 3 (SWG-144): authz purge tombstone in actions, action_scope and resources_page [core-implementer, opus, medium]

(a) `modules/authz/src/store.rs` and its tests. (b) Independent of 1-2; before deploy. (c) Add `{NOT_PURGED}` to the
`global_roles` and `grants` reads of the three queries, aliased as the constant expects. Test per query: a principal in
`authz.purged_users` gets no actions, no global scope, no resources. Sweep every other `authz.grants` / `global_roles`
read in the crate and report each one's status.

### Step 3b (SWG-145): lorehub gRPC user lookups need read on the partition [core-implementer, opus, medium]

(a) `modules/lorehub/src/grpc.rs`, `modules/lorehub/src/tests/user_grpc.rs`,
`tools/splitproof/src/lorehub_user_checks.rs`, `tools/splitproof/src/accounts_profile_checks.rs`. (b) Independent. (c)
Decision 3; the existing tests and splitproof checks that send an empty partition while asking about other users move to
a repository partition the caller reads. Tests: a caller without `read` gets `permission_denied`; a caller on a public
repository is answered; an empty partition answers only the caller's own user.

### Step 4a (SWG-146): portal forwards the visitor IP [core-implementer, opus, medium]

(a) `portal/src/main.rs` (router layer), `portal/src/auth/routes.rs` (the existing `client_ip` resolution, shared),
`portal/src/gateway.rs` (`Gateway::request`), the issuer HTTP client in `portal/src/auth/`, tests. (b) Before 4b: a
default limit without it throttles all portal users as one. (c) Decision 4, portal half: a router middleware resolves
the visitor IP once with `PORTAL_TRUSTED_PROXIES` and sets a tokio `task_local`; `Gateway::request` and the issuer
client send it as the single `X-Forwarded-For` value. Test: two visitor IPs reach the fake gateway and the fake issuer
as two different values; a browser-supplied `X-Forwarded-For` from an untrusted peer is not passed on.

### Step 4b (SWG-147): monolith rate limit by default [core-implementer, sonnet, medium]

(a) `cmd/server/src/main.rs`, `core/app/src/config.rs` (doc of `rate_limit_default`), `tools/processctl/src/fleet.rs`
(monolith flavors), `tools/loadgen/src/native.rs`, and any devctl/verifyctl e2e profile that drives the monolith over
HTTP. (b) After 4a. (c) Decision 4, monolith half, mirroring `cmd/gateway-svc`; each harness that drives the monolith
from one address pins an explicit large `RATE_LIMIT_RPS`/`RATE_LIMIT_BURST`, as processctl already does for gateway-svc.
Test: `cmd/server` config built without `RATE_LIMIT_RPS` carries `Some((20.0, 40))`.

### Step 5 (SWG-148): LoginLimiter on failed OIDC token and device requests [core-implementer, opus, medium]

(a) `modules/accounts/src/web/token.rs`, `device.rs`, `mod.rs` (pass the `LoginLimiter`), tests. (b) Independent. (c)
Decision 5: before the client-secret check, a caller whose bucket is empty gets the RFC 6749 error JSON with 429; a
failed client authentication or invalid grant takes a permit, a success takes none. Tests at burst 1: two failed
requests from one IP, the second is 429 before any argon2 work; many successful requests from one IP are never refused.

### Step 6 (SWG-149): passthrough body cap and readyz body [core-implementer, opus, medium]

(a) `modules/gateway/src/proxy.rs`, `core/app/src/http.rs`, tests of both. (b) Independent. (c) Decisions 6 and 7. The
cap counts bytes as they stream, so a chunked body with no Content-Length is cut too (the origin sees the stream end
with an error). Tests: a 1 MiB + 1 byte HTTP passthrough body is 413, both with Content-Length (never reaches the
origin) and chunked; the gRPC passthrough answers `grpc-status: 8`; a failing readyz check's error text is absent from
the body. Check the admin forms for any upload over 1 MiB, and devctl, splitproof and verifyctl for any reader of the
readyz body.

### Step 7 (SWG-150): admin session tokens hashed, cross-site login refused [core-implementer, opus, high]

(a) `core/admin/src/session.rs` (insert `:339`, lookup `:155`, logout `:559`, `clear_session_cookie`),
`core/admin/src/engine/actions.rs` (reveal stash `:704` and take `:716`, keyed by the session token), tests. (b)
Independent. (c) Decisions 8 and 9; `clear_session_cookie` adds `Secure` under the same `ADMIN_COOKIE_SECURE` rule as
the set cookie. Tests: the stored row holds the hash, a raw-token row does not authenticate, a reveal still shows once
to its session, a `Sec-Fetch-Site: cross-site` login POST is refused without touching `admin.login_attempts`, a
same-site login through the gateway passthrough succeeds.

### Step 8a (SWG-151): security headers on gateway replies and OAuth callbacks [core-implementer, sonnet, medium]

(a) `modules/gateway/src/reply.rs` (`X-Content-Type-Options: nosniff`), `modules/accounts/src/web/mod.rs` and the
epic/google callback routers (the hosted pages' security-header layer). (b) Low risk, after the others. (c) One test per
header site.

### Step 8b (SWG-152): admin role checks for API key roles and poison payloads [core-implementer, sonnet, medium]

(a) `modules/apikeys/src/admin.rs` (the role actions' `min_role`), `core/admin/src/events_provider.rs` (the poison
payload's panel or column `min_role`), tests. (b) Low risk. (c) Owner, 2026-12-17 (option 1): roles are checked only by the
portal from each action's static `min_role` (`core/admin/src/engine/actions.rs:105`); `cp.*` calls carry no role, so no
per-policy check. API key role create, edit and delete need `Role::Admin`; key create, rotate and revoke stay Operator.
The raw poison payload is shown only from Operator up, through a static `min_role` on the panel or column that carries
it (split it out if it shares a panel with Viewer data). Tests: an Operator is refused each role action and an Admin
succeeds; an Operator still creates a key on an existing role; a Viewer sees no poison payload, an Operator does. A key
on an existing `full` role by an Operator stays possible (tracked as an issue: the operator role in the `cp.*` contract).

### Step 8c (SWG-173): review action and reviewer role in lorehub [core-implementer, opus, medium]

(a) `modules/lorehub/src/catalog.rs` (`ACTIONS`, `PRESET_ROLES`), `api/lorehub/api/src/lib.rs` (a `REVIEW_ACTION`
const beside `WRITE_ACTION`), `modules/review/src/service_helpers.rs` (`:50`, the write check) and its callers, tests.
(b) Low risk: no DDL; authz adds the new action on lorehub's next kind declaration and the new role because it is
absent; existing roles stay as stored. (c) Owner, 2026-12-17: after Steps 1-2 a reviewer needs `write`, which also
pushes. Add the lorehub action `review` and the preset role `reviewer` (read, presign, review). In review, a user
who holds `write` or `review` on the repository counts as a reviewer: naming reviewers in `create` and
`set_reviewers`, giving a verdict (`review`), and counting verdicts in `get` and `publicGet`. The author-side checks
(`create` itself, `close`/`reopen`, `resolve`, `set_reviewers` and `override_review` by the author) stay on `write`.
Tests: a `reviewer` holder can be named, gives a verdict that counts toward the gate, and is refused `create`; a
holder of neither is refused as a reviewer; lorehub declares `review` and the `reviewer` role.

### Step 9 (SWG-153): docs and gates [core-implementer, sonnet, medium]

(a) `.claude/rules/domain-modules.md` (review incl. the public-twin `AuthzQuery` line, lorehub gRPC, admin, gateway,
accounts), `docs/reference/lorehub.md` (`:315`, monolith limiter), the readyz and rate-limit lines of `docs/reference/`,
goldens if a contract doc moved. (b) After all code. (c) `cargo run -p verifyctl -- --fast` once, then one splitproof
run (the gRPC lookup rule, passthrough cap and admin login change split behaviour), per the safe-verification skill.

### Step 10 (SWG-154): deploy to the host and turn the limit on [main]

(a) Host only. (b) After Step 9. (c) Build with the host profile (`SWAROG_FEATURES`), install swarog and portal, restart
both; `RATE_LIMIT_RPS` stays unset (the new default applies). The portal's issuer calls go out through Caddy from the
host's public address: Caddy's global `servers { trusted_proxies static 159.69.137.186/32 }` and `TRUSTED_PROXY_CIDRS`
+= `159.69.137.186/32` make the visitor IP the key; `TRUSTED_PROXY_CIDRS` already holds 127.0.0.1. Before relying on 20
rps, count loreserver's calls into Swarog per second from the journal; raise `RATE_LIMIT_RPS` if one address sustains
more than 10. Check: a portal page, Lore clone/push and `tracker list` work, 50 fast requests from one outside IP get
429s, `/readyz` on 127.0.0.1 shows no error text, admins sign in again.

## Errata

- 2026-12-17, Step 7 (SWG-150): Decision 8 and the Context admin bullet say the reveal is keyed by the session token.
  It is not: `admin.reveals.token` is its own one-shot token carried in `?reveal=`. Step 7 stores that key as a SHA-256
  digest; the reveal stays unbound to the operator session (SWG-171).
- 2026-12-17, Step 2 (SWG-143): Decision 2 assumed at most `MAX_REVIEWERS` reviewer rows; walk-in reviewers are
  uncounted, so the write checks run at most 16 at a time instead (SWG-163).
- 2026-12-17, Step 8b (SWG-152): providers never see the operator's role (`cp.*` calls carry only the login), so a
  per-policy check is impossible. Owner chose static `min_role`: API key role actions need Admin, the poison payload is
  an Operator-only panel; an Operator can still mint a key on an existing `full` role (SWG-172).
- 2026-12-17, Step 9 (SWG-153): the agent-roles runbook gave the reviewer agent `viewer`, which Steps 1-2 lock out of
  review. Step 8c adds the `review` action and `reviewer` role; Step 10 grants it to the reviewer agent.
- 2026-12-17, Step 8c (SWG-173): owner added `review` to the developer, lead and admin presets too, so a repository
  admin can grant `reviewer`; Step 10 adds `review` to every stored lorehub role holding `write` on the host.
