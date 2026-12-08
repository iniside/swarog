# Lore portal, Step 12: login and browse

Status: approved (owner, 2026-12-08)

Parent: `docs/plans/2026-11-24-0004-lore-integration-roadmap-plan.md` (Step 12). Follows the done
`docs/plans/2026-12-08-1035-lore-v015-axum-08-bump-plan.md` (Lore v0.15.0 wire, axum 0.8).

## Context

**Requested outcome (owner, 2026-12-08):** "dobra to teraz przejdzmy ww koncu do tego portalu". This is roadmap
Step 12: a web portal where a signed-in user browses the Lore repositories they may read. Repositories list, files
with a folder view, file view (text; binaries as metadata), history, a revision with its diff, branches. Order after
this plan: 12b "my repos" (anonymous browsing, branch protection), 12c profile, 13 review.

Standing decisions this plan follows (memory `lore-integration-decisions`): Swarog is the OIDC IdP; the portal is a
**confidential** OIDC client (owner 2026-11-26), the Lore CLI a public one; loreserver is stock; the portal lives in
this repo; one JWT token mechanism. Mockups: `UILayout/portal/*.html` on `UILayout/design-system`.

**Exclusions:** anonymous browsing and the apikeys role (12b); profile (12c); review, merge requests, comments (13);
per-line attribution (no blame RPC in Lore); lock and release from the portal (lock state is shown read-only);
`ContentDiff` (unimplemented in Lore, the diff is computed in the BFF); Oodle-compressed content (shown as "cannot
preview"); a deploy recipe; the C# client.

### Verified facts the plan rests on

Accounts (hosted OIDC, `modules/accounts/src/web/`):
- Discovery `/accounts/oidc/.well-known/openid-configuration`; `GET /accounts/oidc/authorize` takes PKCE S256 only,
  matches `redirect_uri` byte for byte against the client's list, and gives a signed-in browser the code with no
  consent screen; login page `web/templates/login.html.tmpl`.
- `/token` (`web/token.rs`) authenticates a client by Basic or body secret. The code grant returns a 15 min ES256
  `at+jwt` (`sub`, `aud` = the client's audience, `client_id`, `sid`, `preferred_username`, `root_domains`), a
  refresh token and an ID token. `/revoke` is RFC 7009.
- **Blocker:** a confidential client cannot hold or use token exchange, behind three gates. `clients.rs:31` `CONFIDENTIAL_GRANTS =
  [AUTHORIZATION_CODE, REFRESH_TOKEN, CLIENT_CREDENTIALS]`; `admin.rs:1378` refuses any other grant on a confidential
  client; `web/token.rs:266` matches `TOKEN_EXCHANGE if listed(TOKEN_EXCHANGE) && client.secret_digest.is_none()`, so
  a confidential caller gets `unauthorized_client`; and `client_allows_tx` (`clients.rs:320-345`, SQL `CASE WHEN $2 =
  CLIENT_CREDENTIALS THEN secret_digest IS NOT NULL ELSE (secret_digest IS NULL OR $2 = AUTHORIZATION_CODE) END`)
  returns no row for a confidential exchange, so `mint_exchange_tx` (`web/token.rs:366-373`) answers `invalid_grant`.
  That predicate is shared with the op-path and provider logins (`lib.rs:645`) and the code/device mint
  (`token.rs:683`). `tests/exchange.rs:437-443` (`only_a_public_client_listing_the_grant_exchanges`) pins the refusal.
- Already confidential-safe: `/revoke` (`revoke.rs:44` `authenticate_client`), refresh at `/token`
  (`RefreshPresenter::Client`); the op path still refuses a confidential client (`lib.rs:1260`). `verify_subject`
  requires empty `resources` (`jwt.rs:510`); an exchanged token never outlives its subject (`jwt.rs:187`).
- The exchange always needs `resource` (`token.rs` `exchange_grant`, `InvalidTarget` without it), and
  `verify_subject(subject_token, &client.audience, now)` requires the subject's `client_id` to be the caller's.
  So the roadmap's "exchange once without a resource for the repositories list" does not exist and is not needed:
- **The repositories list needs no exchange.** loreserver's `RepositoryList` forwards the caller's bearer to Swarog
  `lore.user.v1` (`modules/lore/src/grpc.rs:62-85,117-134`), which accepts audience `LORE_LOGIN_AUDIENCE` or
  `LORE_AUDIENCE` and filters by authz `read`. A portal client with audience = `LORE_LOGIN_AUDIENCE` lists with its
  login token; per repository it exchanges that token (`resource` = 32-hex repo id) for an `LORE_AUDIENCE` token.
  loreserver checks `aud` itself against its `jwt_audience` (Lore `lore-server/src/auth/jwt.rs:424-425`; our
  documented config already lists `lore-cli`, `docs/reference/lore.md:67,78`) and forwards the bearer to our registry
  only in `UserService` mode, i.e. with `[environment.endpoint] user_url` set (`authnz/repository_catalog.rs:319-321,
  412-428`). Both are deploy requirements of the portal.
- The gateway passes `/accounts/oidc` and the `lore.user.v1` gRPC through with no `X-Api-Key`. Step 12 calls no
  `#[http]` op (`/accounts/me` needs a key and a `swarog`-audience token; the handle comes from
  `preferred_username`), so no apikeys role is needed yet.
- No client-facing discovery of the Lore gRPC URL exists (`LORE_CLONE_HOST` is admin-only): the portal has its own config.

Lore wire (`vendor/lore-wire`, v0.15.0; source `G:\References\lore` at `ff0e65de`):
- Every call carries `authorization: Bearer <jwt>` and binary `lore-partition-bin` = the 16-byte repo id. Pattern:
  `modules/lore/src/client.rs` (`PARTITION_KEY` :56, `insert_bin` :305, bearer :308, rustls `Connector` :497-525,
  `LORE_GRPC_CA_FILE` replaces the roots). All of it is `pub(crate)` to lore; the portal re-implements it
  (the portal may not depend on `modules/lore`).
- Read-only RPCs (reach = read): Storage `Get`/`GetMetadata`, ThinClient `RevisionTree`/`RevisionInfo`/
  `RevisionDiff`, Revision `RevisionList`/`BranchList`/`BranchGet`, Lock `Query`, legacy
  `BranchRevisionList` (`urc.rpc.legacy.rs:1273`).
- `RevisionTree` streams `TreeNode{path, node_type, address, size (cumulative for dirs), last_revision_index}` for
  `RevisionIdentifier{branch_id, number (0 = tip)}`, `path_prefix`, `max_depth`, `include_last_revision`; a
  `TreeRevision` precedes the first node naming it.
- `StorageService.Get` is a bidi stream; answers can arrive out of order (correlate by address). Flags: Fragmented
  0b1 (payload = 40-byte refs `{hash32, offset u64}`, multi-level, never compressed; zero hash = hole), LZ4 0b10 (raw
  block, output = `size_content`), Oodle2 0b100 (deprecated), Zstd 0b1000 (default write codec) — flags at Lore
  `lore-base/src/types/fragment_flags.rs:10-17`. Lore decodes Zstd with `ZSTD_decompressDCtx` at default parameters
  (`lore-storage/src/compress.rs`, `decompress_into`), i.e. standard frames.
- `BranchRevisionList{branch?, limit<=100, source?, target?}` returns `{Revision[], has_more}` with message, author,
  parents (first-parent walk). `BranchList` returns `Branch{id, name, latest, stack[BranchPoint]}`, `stack[0]` the
  fork point. Revision numbers are not counts.
- Gaps: no blame, no README API (find the node and `Get` it), branch ids come from `BranchList`/`BranchGet`.

Workspace:
- In the lockfile already: axum 0.8.9, axum-extra 0.12.6 (cookie), minijinja 2.21.0, reqwest 0.12.28 (rustls-tls,
  json), rustls 0.23.46 (ring), tokio-rustls 0.26.4, tower 0.5.3, hyper-util, url, sha2, base64, rand,
  jsonwebtoken 9.3.1. New: `lz4_flex`, `ruzstd`, `similar`, `pulldown-cmark` (all pure Rust).
- Workspace tokio features: `rt-multi-thread, macros, sync, time` (`Cargo.toml:245`). `dep-invariants` enforces one
  axum and no aws-lc (ring only).
- archcheck (`tools/archcheck/src/main.rs`): `Kind` :270-293, `OTHER_PLACES` :302, `classify` :322-342, rule 23
  (every member classified, no stale place) :345-382, rule 16 (core purity) :758-790 is the template; tests in
  `tools/archcheck/src/tests.rs`. Web precedent: `core/admin` (`src/assets.rs:7-12` `include_str!` of
  `UILayout/design-system/tokens.css` and `components/bundle.css`, minijinja with autoescape). All eight review
  primitives (FileTree, CodeView, DiffView, ...) are in `bundle.css` :404-496.

## Decisions and invariants

- **D1 Confidential exchange.** A confidential client may hold and use `token-exchange`. The exchange's checks are
  unchanged (subject verified against the caller's own audience and `client_id`, `resource` required, authz answers).
  Public clients keep it as today. In `client_allows_tx` a confidential client passes for `authorization_code`,
  `client_credentials` and `token-exchange` only, never for password, guest, provider or device. The op path keeps
  refusing a confidential client. (Owner question Q1.)
- **D2 Isolation.** `portal/` is a workspace member classified as a new archcheck kind `Portal`; its only workspace
  dependency is `vendor/lore-wire`. It talks to Swarog only over the public OIDC endpoints and to loreserver only over
  gRPC. No core/, modules/, api/, cmd/, weles/ crate depends on it either.
- **D3 BFF, server-rendered.** The browser never holds a token. Pages are minijinja templates rendered by the portal;
  the CSS is the design system, embedded at build time. No SPA, no client-side fetch of Lore.
- **D4 Session.** An opaque random cookie (`HttpOnly`, `SameSite=Lax`, `Secure` unless the portal's dev opt-out)
  maps to an in-memory session: access, refresh, expiry, handle, and a per-repository exchanged-token cache bounded by
  the access token's expiry. The pre-login map and the session map are capped and swept (expired entries dropped), so
  anonymous `/login` hits cannot grow memory without bound. Lost on restart (the user signs in again; a signed-in Swarog browser gets the code with no
  prompt). Refresh shortly before expiry; a failed refresh ends the session.
  Erratum (2026-12-08, step 3b review): the rule as implemented is that a refused refresh (an OAuth error from the
  issuer) ends the session; a timeout or outage (no answer, a 5xx, a 4xx with no OAuth error) keeps it, the request
  goes on while the access token lives, and once it has expired the request gets the D6 retry page.
- **D5 Login.** Authorization code + PKCE S256 with `state` and `nonce` bound to a short-lived pre-login cookie; the
  ID token is verified (issuer, audience = client id, nonce, ES256 against the issuer's JWKS). Logout is a POST with a
  CSRF token; it revokes the refresh token and drops the session.
- **D5b Bounded calls.** Every issuer HTTP call and every loreserver gRPC call has a timeout (connect and request);
  a timeout renders the D6 retry page.
  Erratum (2026-12-08, step 5a review): a lookup for a file opened by its address past the listing cap
  that runs out of its scan time after loreserver answered says the folder is too large to search, not the retry
  page; a mid-stream hang reads the same (accepted). A call never answered, or one answered too late to scan, still
  renders the retry page.
- **D6 Errors map to pages, never to a token leak.** Exchange `access_denied`/`invalid_target` and gRPC
  `PERMISSION_DENIED`/`NOT_FOUND` render "not found" (no existence oracle); `UNAVAILABLE` renders a retry page.
- **D7 Content.** A file is rendered as text when it is at most 1 MiB, valid UTF-8 and has no NUL; otherwise the
  file-asset page with metadata. Fragmented content is walked to its leaves; LZ4 and Zstd decode in pure Rust;
  Oodle is "cannot preview". A size is checked before reading content, and a walk never reads more than the cap.
  Erratum (2026-12-08): reference lists may add up to 64 KiB of reads beyond the 1 MiB cap, a single message over
  cap + 4 KiB is refused, and fragment depth is capped at 8 (Lore's `MAX_FRAGMENT_TREE_DEPTH`).
- **D8 Diff.** Revision diff = `RevisionDiff(parent -> rev)` for the changed paths, text diff per file by `similar`
  under the D7 rule; a binary change shows sizes only.
- **D9 README.** A folder view renders `README.md` (case-insensitive) from that folder with pulldown-cmark, raw
  HTML escaped, links not rewritten.
  Erratum (2026-12-08, step 5a review): a folder cut at the listing cap shows no README past its cut; the page says
  the folder is too large to check for a README (D11 Q9).
- **D2b Standalone.** The portal is its own binary, outside devctl, verifyctl, the installer and the Swarog fleets
  (owner Q2).
- **D10 Config** is typed and read once in the portal's `main`: issuer URL, client id, client secret (from env, never
  argv or logs), redirect URI, Lore gRPC URL, optional CA file, clone host (shown on the repo page), listen address,
  cookie-secure opt-out. Missing required config fails startup.
- **D11 Owner decisions after Step 4 (2026-12-08).**
  - Q15: ahead/behind stay as the Step 4b formula and are labelled "since fork" in the branches view. Counting from a
    real merge base is a todo (`docs/todo/lore.md`).
  - Q16: the portal never shows content from a linked repository. A linked entry (a tree node, tree revision, diff
    change or conflict whose `link_repository_index` is not 0) is shown, at most, as a link: when the announced
    partition maps to a repository id, the entry links to that repository's portal page (like a git submodule on
    GitHub), named from the user's `RepositoryList` when it is there; when it does not map, the folder name is shown
    with a "linked from another repository" note (and the repository name when known). No call is ever made with a
    linked partition. One shared predicate in `portal/src/lore/` decides "linked" for every stream.
  - Q1: optional `PORTAL_DEPLOYMENT_NAME` (read once in `main`, unset shows "—") names the deployment on the sign-in
    page and in the shell, as `ADMIN_DEPLOYMENT_NAME` does in the admin.
  - Q6: sign-out lives in the account menu (the top-bar avatar button the mockups already have); the mockups gain
    that menu (the signed-in handle and "Sign out") before the views are built.
  - Q2: `POST /login` is rate-limited per client IP (token bucket mirroring the admin login limiter: 5/s, burst 20;
    the client IP is the TCP peer, or `X-Forwarded-For` only when the peer is a configured trusted proxy). Over the
    limit answers 429 and stores no pre-login entry.
  - Q7: a refresh answered 429, or with OAuth `temporarily_unavailable` or `slow_down`, is an outage under the D4
    erratum (the session stays), never a refusal.
  - Q9: listings are bounded by count as well as time: the tree view reads one folder level per request, and every
    listing (repositories, branches, tree level) keeps at most 1,000 entries and says when it was cut.
  - Q3 (expired entries swept only at the cap) and Q5 (SESSION_IDLE 12 h should be configurable) are todos; Q4 (fake
    issuer checked against accounts) is not done; Step 7 covers the real issuer.
- **D12 Owner decisions after Step 5 (2026-12-08).** The owner took every recommendation.
  - Q17: the admin's `core/httpmw` `client_ip` reads `X-Forwarded-For` with the portal's rule: walk right to left,
    skip only parsed trusted hops, the first untrusted hop is the client, and an unparsable one falls back to the peer.
  - Q18: an IPv6 client is limited per /64 in both limiters (the portal's and `httpmw::IpLimiter`); IPv4 and
    v4-mapped addresses stay per address.
  - Q19: only links mounted in the browsed repository are shown; an entry under a mount already seen is dropped and
    nothing is read across a mount, so nested links never appear.
    Erratum (2026-12-08, step 4d review): a folder or file under a mount is not found. A page reaches a folder from
    the root, one own directory at a time, so no tree request names a prefix under a mount (loreserver walks such a
    prefix inside the linked repository and never streams the mount). In a stream only a link is dropped for lying
    under a mount; any other entry is judged by its link index alone. A deleted mount is not a mount: an own folder
    added at its path is kept. A link sent twice in one diff (a re-pin) is one change. Every tree request of one
    page names the revision the default branch's `latest` named when the page opened it, never the tip, so a push
    between two requests cannot make a later one read a mount's linked repository.
  - Q20: every portal page sends `Referrer-Policy: same-origin` and `Content-Security-Policy` with
    `script-src 'self'`.
  - Q21: relative README links are rewritten to the portal's own `/r/<id>/blob/...` or `/r/<id>/tree/...` pages
    (overrides "links not rewritten" in D9); absolute and scheme links stay as they are.
  - Q22: the revision page diffs at most 20 files and the branches page reads details for at most 50 branches.
  - Q23 (2026-12-08): the gateway push_ws per-IP connection cap keys IPv6 per /64 through httpmw::bucket_key.
  - Q24 (2026-12-08): a folder or file whose parent level is too large to search answers "This folder is too large
    to search", not 404.
  - The portal reads `X-Forwarded-For` only; `X-Real-IP` is never read.

## Steps

### Step 1 — accounts: confidential clients may exchange tokens [opus]

Files: `modules/accounts/src/clients.rs` (`CONFIDENTIAL_GRANTS` gains `TOKEN_EXCHANGE`; `client_allows_tx` SQL and
its doc :320-324 admit `TOKEN_EXCHANGE` for a confidential client), `modules/accounts/src/web/token.rs` (drop the
`secret_digest.is_none()` guard on `TOKEN_EXCHANGE` at :266; module header :1-5 and the `exchange_grant` doc "by a
public client"), `modules/accounts/src/admin.rs` (Confidential field help :392, refusal text :1381),
`.claude/rules/domain-modules.md` accounts line ("A confidential client holds only ..."),
`docs/reference/accounts-oidc.md` :37-39.

Invariants: D1. The `client_id == client.client_id` check stays, so a token from another client is still refused.

Tests (`modules/accounts/src/tests/exchange.rs`): `only_a_public_client_listing_the_grant_exchanges` (:437-443) is
renamed and flips: a confidential client exchanges successfully with its secret; a confidential client not listing
the grant is still `unauthorized_client`; a wrong secret is `invalid_client`; a confidential client's exchange of
another client's token stays `invalid_grant`; a confidential client still gets no op-path login (the shared
`client_allows_tx` predicate); the admin create form accepts `token-exchange` on a confidential client
(`admin_tests.rs`). Topology: one handler and one predicate inside accounts, the same code in both topologies, so unit
tests prove it and no splitproof run is needed. Verification: `cargo test -p accounts`.

### Step 2 — `portal/` crate, archcheck kind and server skeleton [opus]

Files: `Cargo.toml` (member `portal`; new workspace deps only as later steps need them), `portal/Cargo.toml`,
`portal/src/main.rs` (config D10, axum server, graceful stop), `portal/src/assets.rs` (tokens.css, bundle.css and
the theme script from `UILayout/portal/assets`, via `include_str!`), `portal/src/views.rs` (minijinja env,
autoescape, the shell template from the mockups' common header), `tools/archcheck/src/main.rs` (`Kind::Portal`,
`classify` with an explicit `portal` arm before the `OTHER_PLACES` arm (:340), a rule: a `Portal` crate depends —
normal, build or dev dependency — on no workspace crate but `lore-wire`, nothing depends on a `Portal` crate, and the
rule fails when the workspace has no `Portal` member (stale, like rule 23)), `tools/archcheck/src/tests.rs`.

Invariants: D2, D10. Tokio features only from the set the lockfile already resolves (the portal enables `net` and
`signal` itself, as `core/app/Cargo.toml:24` does, so `cargo test -p portal` builds alone). ring only.

Tests: archcheck unit tests for both directions of the rule (a dev-dependency counts), the no-`Portal`-member failure,
and one that a `Portal` crate depending on `lore-wire` passes; a portal test that a missing required config fails; `GET /healthz` 200. Verification: `cargo test -p
archcheck -p portal`, `cargo run -p archcheck`, the `dep-invariants` stage.

### Step 3a — session and sign-in [opus]

Files: `portal/src/session.rs` (D4 with caps and sweep), `portal/src/auth/` (discovery fetch, PKCE/state/nonce,
code redemption, ID token check), routes `/login`, `/callback`, a `require_session` layer redirecting to
`/login`, the sign-in page from `UILayout/portal/sign-in.html`, and the in-process fake issuer test harness (axum:
discovery, JWKS, authorize redirect, token, revoke).

Invariants: D3, D4, D5, D5b.

Tests: happy path; wrong `state` refused; replayed callback refused; ID token with a wrong nonce or audience refused;
the pre-login map stays at its cap under repeated `/login`; an issuer that never answers times out.
Verification: `cargo test -p portal`.

### Step 3b — refresh, logout, exchange cache [opus]

Files: `portal/src/auth/` (refresh, revoke, per-repo exchange with cache), route `POST /logout` with CSRF.

Invariants: D4, D5, D6.

Tests (fake issuer from 3a): refresh before expiry; failed refresh ends the session; logout revokes and a logout
without the CSRF token is refused; the exchange cache answers a second call without the issuer and expires with the
access token; `access_denied`/`invalid_target` map to not-found. Verification: `cargo test -p portal`.

### Step 4 — Lore client [opus]

4a: `portal/src/lore/`: channel (TLS with optional CA, h2c for `http`, timeouts D5b), metadata (bearer,
`lore-partition-bin`), `RepositoryList`, `BranchList`/`BranchGet`, `RevisionTree`, and the fake loreserver test
harness from the lore-wire server modules.
4a2: content read (`Get` correlation by address, fragment walk, LZ4, Zstd, Oodle refusal, D7 cap).
4b: `RevisionInfo`, `RevisionDiff`, `BranchRevisionList`, `LockService.Query`, ahead/behind per branch
(`BranchRevisionList(branch)`; behind = `BranchRevisionList(source = default tip, target = fork point)`; "100+"
from `has_more`).
4c (owner decisions D11, auth side): Q7 refresh 429/`temporarily_unavailable`/`slow_down` as an outage; Q2
per-IP limit on `POST /login`; Q1 `PORTAL_DEPLOYMENT_NAME` config (typed, read in `main`, passed to the views).
4d (owner decisions D11, Lore side): Q16 linked entries in the tree and the diff through one shared predicate, with
the partition-to-repository mapping verified against Lore before it is used; Q9 tree read per folder level and the
1,000-entry cut on every listing.

Invariants: D6, D7. Every call is per repository with that repository's exchanged token; `RepositoryList` with the
login token.

Tests: a fake loreserver from the lore-wire server traits in-process: out-of-order `Get` answers; a two-level
fragmented blob with a hole; LZ4 and Zstd leaves; Oodle refused; the cap stops a walk; metadata present on every
call; `PERMISSION_DENIED` maps per D6; a stalled server times out. The Zstd fixture is a standard frame (written by
the `zstd` CLI or ruzstd's encoder), matching Lore's decoder. Verification: `cargo test -p portal`.

### Step 5 — views [mockup-implementer, sonnet per the UI rule]

5a: `repositories.html`, `repo-files.html`, `repo-folder.html` (README, D9), `file-text.html` (CodeView, no
attribution column), `file-asset.html` (metadata, lock state read-only, no lock button).
5b: `history.html`, `revision.html` (DiffView, D8), `branches.html` (ahead/behind).

Each page follows its mockup's layout and data (memory `follow-uilayout-mockup-faithfully`); elements belonging to
5.0: the mockups' account menu (D11 Q6): the avatar button opens a menu with the signed-in handle and "Sign out",
in every `UILayout/portal/*.html` page that has the button; then the shell uses it and the sidebar sign-out goes.
Also per D11: the branches view labels ahead/behind "since fork"; linked entries render as links or noted folders
(Q16); a cut listing says so (Q9); the deployment name shows on the sign-in page and in the shell (Q1).
excluded features (review, lock buttons, attribution toggle, anonymous banner) are left out and listed in the step
report. Tests: per page a render test over fake data (golden-free: asserts the data present and HTML escaped).
Verification: `cargo test -p portal`.

### Step 6 — docs [docs]

`docs/reference/lore-portal.md` (what it is, config, client registration: confidential, grants
`authorization_code` + `refresh_token` + `token-exchange`, audience = `LORE_LOGIN_AUDIENCE`, the redirect URI,
scope `openid`; deploy requirements: loreserver's `jwt_audience` contains `LORE_LOGIN_AUDIENCE` and `user_url` is
set; limits), roadmap Step 12 erratum (no resource-less exchange; the apikeys role per Q4), `docs/reference/lore.md:42`
and the lore line of `.claude/rules/domain-modules.md` (`LORE_LOGIN_AUDIENCE` is now the CLI's and the portal's
audience),
`docs/todo/lore.md` known limits (Oodle, attribution, lock actions), `docs/roadmap/feature-tracker.md` row,
`.agents/shared/gamebackend.md` if it lists workspace kinds.

### Step 7 — owner live check

Register the portal client on the Hetzner Swarog, run the portal against the Hetzner loreserver, sign in as
iniside@test.local: list, browse, open a text and a binary file, history, a revision, branches; as reader@test.local
see only granted repositories.

## Owner questions

- **Q1 (decided 2026-12-08: "ok niech bedzie", option a)** Step 1 changes accounts: a confidential client may use token exchange. It follows "portal = confidential";
  the alternative is a public portal client, which contradicts that decision. Recommendation: yes.
- **Q2 (decided 2026-12-08):** "Osobna binarka. Bez zadnego devctl ani w ogole nie ma nic wspolnego z samym swarog."
  The portal is a standalone binary, run on its own. It is never part of devctl, verifyctl, the Swarog installer or
  any Swarog fleet, and no Swarog crate or tool starts or knows it.
- **Q3** Lock and release on file-asset and the attribution toggle are left out of 12 (read-only lock state).
  Decided 2026-12-08: ok.
- **Q4 (decided 2026-12-08: ok)** The roadmap's Step 12(a) includes "an apikeys role for the portal". Step 12 calls no gateway `#[http]` op,
  so the role has nothing to cover. Recommendation: move it to 12b, where the first such op appears (roadmap erratum).

## Risks

- 12b/13 call gateway `#[http]` ops (review), which need an `X-Api-Key` and a `swarog`-audience token; the
  portal's login token is Lore-audience. 12b decides how (a second audience or an exchange to `swarog`).
- The name "portal" collides with the admin "portal" wording in core/admin docs; the crate is `portal`, docs say
  "Lore portal".
