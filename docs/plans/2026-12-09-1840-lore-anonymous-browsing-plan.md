# Lore anonymous browsing: public repositories in the portal without signing in

Status: done (Step 7 deployed to the Hetzner host and checked live by the owner 2026-12-09)

Parent: `docs/plans/2026-11-24-0004-lore-integration-roadmap-plan.md`, Step 12b, the visibility slice only. Creating
repositories in the portal, members, delete, rename and branch protection in the portal are a later 12b plan.

## Context

**Requested outcome (owner, 2026-12-08 and 2026-12-09):** "na ktoryms etapie musimy tez dodac mozliwosc przegldania
rezpozytoriow bez logowwania"; on 2026-12-09: "ok to zaczniemy od tego, bo teraz to sie nie nadaje na zadne demo". The
roadmap rule (12b): public means anyone browses the repository in the portal without signing in; private means only
the users granted access see it; public goes through an anonymous principal; Lore is never patched, so an anonymous
CLI clone stays impossible ("jak sie nie da clonowac to sie nie da").

**Owner decisions (2026-12-09, "ok" to recommendations 1–7):**
1. The anonymous token for the public list comes from an authz change: a client principal with no global role
   but with the server's required action on at least one resource of the kind gets an audience token that carries
   no resource grant (a list-only token). Giving the anonymous client a global role is rejected (it would expose
   every repository).
2. The anonymous principal is a dedicated confidential client, "Lore portal (anonymous)", created by the
   installer; lore and the portal learn its id from env.
3. The public/private toggle lives in the Swarog admin, on the repository page, in the style of "Can create
   repositories" (compare-and-set against the state the operator saw). The anonymous client never shows as an
   ordinary holder in the Access tab.
4. A signed-in user sees public repositories they hold no grant on (the portal merges their list with the public
   list) and browses them; when their token exchange is refused the portal falls back to the anonymous token.
5. The portal caches anonymous tokens for at most 60 s; a repository made private leaves the list at once and its
   direct links stop within about a minute.
6. Anonymous requests are rate-limited per client IP, with the same token bucket the sign-in limit uses.
7. The mockups come first: Sign in in the portal header, a Public/Private badge, the admin toggle.
8. New repositories stay private by default (no grant for the anonymous client).
9. On GitHub the visibility is chosen when the repository is created; that form belongs to the later 12b plan
   (portal "New repository"), which reuses this plan's grant (owner, 2026-12-09).

**Exclusions:** creating repositories in the portal and every other repository-management op (later 12b plan);
a portal write path to Swarog (gateway op, apikeys role for the portal); anonymous CLI clone; loreserver changes;
the C# client; weles; admincheck.

### Overlap (why extend, not build)

- **authz grants are lore's only permission store** (`.claude/rules/domain-modules.md` lore: "lore keeps no
  permission table"). A `public` column on `lore.repositories` cannot let loreserver serve a read, because
  loreserver authorizes only by the token's `resources`
  (`G:/References/lore/lore-server/src/authnz/resource_grants_authorizer.rs:123-140`), and those come from authz.
  A column would therefore need the grant too: two sources of truth. Public is the grant.
- **authz principals** are only `User` and `Client` (`api/authz/api/src/lib.rs:191-205`). No "everyone" principal
  is added: a dedicated client is a real principal that `resource_access`, `holders`, the client-holder names in
  lore's Access tab (`modules/lore/src/admin.rs:640-653`) and the `client.deleted` purge already handle.
- **`client_credentials`** (`modules/accounts/src/web/token.rs:423-488`) already mints a service token for a client
  principal for a `resource` (`resource_access`, `modules/authz/src/service/wire.rs:313-334`) or an `audience`
  (`audience_access`, `:336-358`). The per-repository anonymous token needs no change. Only the audience form needs
  one: today it counts the global role alone and answers Denied otherwise (decision 1).
- **The token exchange** cannot take a client subject: it is pinned to `PrincipalKind::User` (`token.rs:323`) and
  needs a subject with no resources. Not bent.
- **lore's `list`** (`modules/lore/src/service.rs:224-236`) already pages `resources_for(caller, read)` for a player
  or a client caller (`modules/lore/src/grpc.rs:69-84`), and loreserver's `RepositoryList`
  (`lore-server/src/grpc/handlers/repository_list.rs:32-60`) does no authorization of its own: it forwards the
  verified token to `lore.user.v1` (`authnz/repository_catalog.rs:311-321`). An anonymous caller therefore lists
  exactly the public repositories with no lore change.
- **The "Can create repositories" switch** (`PLAYER_REPO_CREATOR_SET`, `modules/lore/src/admin.rs:894-940`,
  `:1798-1813`, `:1965`): a prepared PanelTool form with one `FieldKind::Bool` and a hidden "shown" value written
  through checked authz ops. The visibility toggle is the same shape on a resource grant
  (`AuthzWrite::grant_checked` / `revoke_checked`).
- **The BRIDGE client** in `scripts/lore-install.sh:261` (confidential, `client_credentials`, default audience
  `LORE_AUDIENCE`) is the pattern for the anonymous client (`ensure_client`, `clients.conf`).
- **The portal's per-session exchange cache** (`portal/src/auth/exchange.rs:35-71`) and the sign-in limiter
  (`portal/src/limiter.rs`) are reused: the anonymous cache is portal-wide with the same expiry rule, the anonymous
  limit is the same token bucket keyed by client IP.

### Verified facts the plan rests on

- Every browse and history route sits behind `require_session` (`portal/src/main.rs:88-99`,
  `portal/src/auth/routes.rs:175-202`); every page model holds `user: User` (`portal/src/pages.rs:81-99` and
  the models after it); the shell already guards the user block with `{% if user %}`
  (`portal/src/templates/shell.html:33-57`).
- The portal reaches Swarog only through the OIDC endpoints and loreserver only through gRPC (archcheck rule 24,
  `tools/archcheck/src/main.rs:391`, `docs/reference/lore-portal.md:13`). The `client_credentials` call is an OIDC
  token-endpoint call, so it stays inside the rule.
- A service token carries `sub` = the client id (`modules/accounts/src/jwt.rs` `ServiceClaims`), so loreserver's
  `resolve_identity` (`lore-server/src/auth/jwt.rs:560-584`) accepts it; loreserver's `resources` claim is
  optional (`auth/jwt.rs:160`).
- `lore.user.v1` accepts the login audience and the resource server audience (`modules/lore/src/lib.rs:290`); a
  service token for `LORE_AUDIENCE` is the second.
- A grant to a client principal is checked against accounts' `ClientDirectory` (`modules/authz/src/service.rs:454`),
  so the anonymous client must exist before the toggle works.
- No UILayout page has an anonymous view, a visibility badge or a visibility toggle (grep of `UILayout/`, a lower
  bound).

## Invariants

- **I1.** A repository is public exactly when the anonymous client holds role `public-viewer` on its resource
  (owner 2026-12-09: a dedicated role, not `viewer`; Step 4b). Nothing else stores visibility.
- **I2.** The toggle grants only `public-viewer`, never a role with write actions (the panel refuses Make public
  while that role holds any action beyond `read` and `presign`), through `grant_checked` /
  `revoke_checked` against the state the form showed; a changed state asks the operator to reload. When the
  anonymous client holds another role there (set on the authz page), the panel names that role and the toggle
  refuses, as `GLOBAL_ROLE_MANAGED` does for the creator switch.
- **I3.** The list-only token carries no resource grant; it reads no repository. Every repository read uses a
  per-repository token.
- **I4.** The portal never decides visibility: what it shows comes from loreserver answers to tokens authz minted.
  An anonymous visitor at a private or unknown repository gets the same not-found page (no existence oracle).
- **I5.** With the anonymous client not configured (portal env unset), the portal behaves exactly as today; with
  `LORE_PUBLIC_CLIENT_ID` unset, lore's admin shows no toggle and says anonymous browsing is not configured.
- **I6.** Both topologies: every Swarog piece is an existing wire op (`audience_access`, `grant_checked`,
  `revoke_checked`, `holders`, `grants_of`) or an admin provider served over `cp.*`; nothing is monolith-only.

## Steps

### Step 1: Mockups

- (a) `UILayout/portal`: the shell header shows a **Sign in** button when no one is signed in
  (`repositories.html`, `repo-files.html`); a **Public** / **Private** badge on each row of `repositories.html`
  and in the repository header of `repo-files.html`; an anonymous variant of the not-found state in
  `states.html` ("Not found — sign in to see private repositories"). `UILayout/redesign`: `lore-repo.html` gets a
  **Visibility** panel at the top of the Access tab (switch "Public: anyone can browse this repository in the
  portal without signing in", the not-configured note, the "managed on the authz page" state);
  `lore-repos.html` gets a Visibility column; `assets/pages-lore.js`, `catalog.js` and the READMEs follow.
- (b) First: steps 4 and 5b implement these mockups (rule: follow the mockup).
- (c) Data shapes only from this plan; no invented elements.
- (d) `[mockup-implementer]`, sonnet.

### Step 2: authz list-only audience token

- (a) `api/authz/api/src/lib.rs`: `ResourceAccess` gains `Listing { audience: String, root_domains: Vec<String> }`;
  the `audience_access` doc (`:591`, today "a role on one resource counts for nothing here") is rewritten to state
  when it answers it. The test at `modules/authz/src/resource_servers_tests.rs:425` that asserts `Denied` for a
  resource role is flipped to `Listing`; `Listing` joins the wire round-trip loops in
  `api/authz/rpc/src/tests.rs:212-239`. `modules/authz/src/service/wire.rs` `audience_access`: when
  the global role yields no permission, it answers `Listing` if the principal holds the server's
  `required_action` (within the server's `actions` and the current catalog) through its role on at least one
  resource of the kind, else Denied. `resource_access` is unchanged. Public-api baseline
  `docs/reference/public-api-baseline/authzapi.txt` re-blessed; conformance/policy rows only if the wire table
  changes (it does not: same method).
- (b) Before step 3, which consumes the variant.
- (c) One store query for "holds a role with the action on any resource of the kind" (an EXISTS over the grants of
  that principal and kind joined to the role's actions); the global-role path stays first. Tests in
  `modules/authz/src/tests`: global role → Granted wildcard (unchanged); no global role and a viewer grant on one
  resource → Listing; a grant whose role lacks the required action → Denied; no grant → Denied; a deleted client →
  as today. Each test fails with the old code where the branch is new.
- (d) `[core-implementer]`, opus, effort medium.

### Step 3: accounts mints the list-only token

- (a) `modules/accounts/src/web/token.rs` `service_token` and the `ServiceTokens` mint (`wire_service_token`)
  take `Listing` on the `/token` `client_credentials` path only: a service token with the answered audience and
  root domains and `resources: []`. `wire_service_token` (`token.rs:494-512`, the bridge's `ServiceTokens` mint) keeps
  its contract (`api/accounts/api/src/lib.rs:421`): it answers `Forbidden` on `Listing`. `exchange_grant`
  (`token.rs:325-329`) matches the enum too: `Listing` there answers `server_error` and logs;
  `ResourceAnswer` / `mint_service_tx` (`modules/accounts/src/jwt.rs`) carry an optional grant.
  `docs/reference/accounts-oidc.md` states it.
- (b) After step 2 (the variant), before step 5a (the portal asks for it).
- (c) A Listing answer for a `resource=` request cannot happen (`resource_access` never answers it); if it does,
  the grant answers `server_error` and logs. Tests: `client_credentials` with `audience` for a client with only a
  per-resource grant gets a token whose claims hold no resources and whose `lore.user.v1` list (lore's
  `TokenVerifier` path) is accepted; the bridge's global-role mint is unchanged.
- (d) `[core-implementer]`, opus, effort medium.

### Step 4: lore admin visibility toggle

- (a) `modules/lore/src/lib.rs` config: optional `LORE_PUBLIC_CLIENT_ID` (blank = unset; only its format is checked at
  `init`, which is synchronous and cannot reach accounts in the split; a configured client that no longer exists
  shows as "anonymous client missing" in the panel, and lore still boots). `modules/lore/src/admin.rs`: on the repository page's Access tab a Visibility panel and
  two prepared actions, `repo.visibility.public` (`grant_checked(anon, viewer, shown None)`) and
  `repo.visibility.private` (`revoke_checked(anon, shown viewer)`), the panel showing the one that applies, so the
  `admin.action` record names the direction (its detail carries no field values,
  `core/admin/src/engine/actions.rs:609-630`); conflicts answer a reload
  message like `ACCESS_CHANGED`. The anonymous client is left out of the holders table and its count. The
  repositories list gets a Visibility column from every page of `grants_of(anon, lore)` (it is paged,
  `api/authz/api/src/lib.rs:554`; a test covers more public repositories than one page). Tests in
  `modules/lore/src/tests/admin.rs` (public→private, private→public, changed-state refusal, the other-role state,
  not configured, holders without the anonymous client). Docs: `docs/reference/lore.md`, the lore bullet in
  `.claude/rules/domain-modules.md`.
- (b) After step 1 (mockup); independent of steps 2–3.
- (c) No new lore event: the authz write is not in a lore transaction, and the operator's change is already the
  durable `admin.action`. (This narrows the roadmap's "each change is a `lore.repository_changed`" for this one
  write; see Q1.)
- (d) `[core-implementer]`, opus, effort medium.

### Step 4b: dedicated `public-viewer` role

Owner decision 2026-12-09 (Step 4 review, structural finding on I2): public visibility uses its own role, so editing
`viewer` never widens anonymous access. Whether `viewer` itself may gain write actions stays an operator rule, no code.

- (a) `modules/lore/src/catalog.rs`: lore declares `public-viewer` (`read`, `presign`) with its other roles, only
  when absent, like the presets. `modules/lore/src/admin.rs`: `PUBLIC_ROLE` becomes `public-viewer`; the role choice of
  Add User… / Change role… / Add Repository… leaves it out, as it does `repo-creator`. The Visibility panel reads
  `roles(lore)`: while `public-viewer` is absent or holds any action beyond `read` and `presign`, Make public is
  refused with a state naming the extra actions (Make private still works); the anonymous client holding `viewer` or
  any other role is the existing `VISIBILITY_MANAGED` state. The Visibility column reads `public-viewer`.
- (b) After step 4; before step 7.
- (c) Tests in `modules/lore/src/tests/admin.rs`: Make public grants `public-viewer`; a widened role refuses and writes
  nothing; Make private still revokes; the role is not offered in the three role choices; the declared roles include it.
  Docs: `docs/reference/lore.md`, the lore bullet of `.claude/rules/domain-modules.md`, `docs/reference/lore-portal.md`,
  the comment at `scripts/lore-install.sh:264`, the `modules/lore/src/lib.rs` header.
- (d) `[core-implementer]`, opus, effort medium.

### Step 5a: portal anonymous data path

- (a) `portal/src/config.rs`: `PORTAL_PUBLIC_CLIENT_ID` and `PORTAL_PUBLIC_CLIENT_SECRET`, both or neither.
  `portal/src/auth/mod.rs`: a `client_credentials` call: `resource=` the repository resource for a read; neither `resource` nor
  `audience` for the list token, so the client's default audience (set in step 6) applies.
  A new `portal/src/auth/public.rs`: the portal-wide anonymous token cache (per repository plus one list
  token), entries live at most 60 s and never past the token's expiry, bounded like `MAX_EXCHANGED`.
  `portal/src/main.rs`: the browse routes take an optional session (a new `optional_session` layer) when the
  public client is configured, else `require_session` as today; anonymous requests pass a per-IP limiter, a
  separate `Limiter` instance (`portal/src/limiter.rs`) with the sign-in parameters, never the login limiter itself
  (`portal/src/main.rs:44`), so browsing cannot lock out Sign in; 429 when over. `portal/src/lore/browse.rs` and the repo opening path: the list is
  the user's list merged with the public list (deduplicated by id, each row marked public or not); a repository
  is read with the user's exchanged token, falling back to the anonymous token when the exchange is NotFound;
  an anonymous visitor uses the anonymous token only. A list-only token refused as `access_denied` (no public
  repository) is an empty public list.
- (b) After step 3.
- (c) Handlers take `Option<Arc<Session>>`; page models take `Option<User>` only where step 5b needs it.
  Tests: `browse_pages_tests` / `pages_tests` for anonymous list, anonymous repo, anonymous private → not found,
  signed-in fallback, merge dedup, unconfigured client → redirect to `/login` as today, limiter 429, cache expiry
  at 60 s.
- (d) `[core-implementer]`, opus, effort medium.

### Step 5b: portal views

- (a) `portal/src/templates/*`, `portal/src/pages.rs`, `portal/src/views.rs`: Sign in button, Public/Private
  badges, the anonymous not-found state, per the step 1 mockups. `docs/reference/lore-portal.md` (routes, env,
  the 60 s note) and the "anonymous browsing are not built" line.
- (b) After 5a.
- (c) Golden/page tests per existing `pages_tests`.
- (d) `[mockup-implementer]`, sonnet.

### Step 6: installer

- (a) `scripts/lore-install.sh`: `ensure_client PUBLIC 1 --name "Lore portal (anonymous)" --confidential --grant
  client_credentials --default-audience "$lore_audience"`; `LORE_PUBLIC_CLIENT_ID` into `swarog.env`;
  `PORTAL_PUBLIC_CLIENT_ID` / `PORTAL_PUBLIC_CLIENT_SECRET` into `portal.env` through `swarog_portal_env`
  (`scripts/lib/portal.sh`); secrets never on argv. `docs/reference/lore-deploy.md`.
- (b) Last code step: it wires what steps 4 and 5a read.
- (c) The script stays rerunnable (`ensure_client` is idempotent).
- (d) `[core-implementer]`, opus, effort medium.

### Step 7: owner live check on Hetzner

- Deploy with `--no-default-features --features profile-lore` plus the portal, run the installer's client part,
  then the owner checks: anonymous list and browse of a public repository, private not found, the admin toggle,
  a signed-in user browsing someone else's public repository. Deploy only on the owner's go-ahead.

## Open questions

- **Q1. No lore event for a visibility change.** Recommended: none; `admin.action` records it (the two action ids name the direction), and an event written
  after an authz write outside lore's transaction can be lost. Alternative: a `visibility` value on
  `lore.repository_changed`, accepting that it can be missing.

## Risks

- Deleting the anonymous client (`client.deleted`) purges every public grant: all repositories turn private.
  Documented in `docs/reference/lore.md`.
- The list-only token is new authz behaviour for any confidential client with a per-resource grant; it reads no
  repository (I3) and lists only what the client may read.
- Anonymous traffic triggers token-endpoint calls; the 60 s cache and the per-IP limit bound it.
