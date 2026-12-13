# Accounts

Last updated: 2026-12-13

- [x] **Portal "my agents" page** (2026-12-13, portal-my-agents step 3)
  A parent manages agents only through `/accounts/agents` and the admin users page; the Lore portal
  had no page for it. Fixed: `portal/src/agents_pages.rs`, `GET /agents` with create, disable, enable
  and a typed-handle delete.
- [x] **The Swarog-audience refusal is not tested on its own** (2026-11-29, lore-token-exchange step 4c)
  The setup client carries `swarog`, so deleting `audience == SWAROG_AUDIENCE` (token.rs:371) leaves
  `an_audience_a_client_carries_is_never_minted` green. Source: core-reviewer and proof-auditor of df93504c
  (2026-11-29).
  Obsolete: the non-web mint refusal (token.rs:382) also refuses `swarog`, so that check can no longer be the only refusal.
- [x] **A resource server audience may equal a client audience** (2026-11-29, lore-token-exchange step 4b)
  A declared audience could match an OIDC client's `audience`, so a verifier of that client's tokens
  (`/revoke`'s `verify_signed`) would accept a minted resource token. Fixed: the exchange refuses to mint
  for an authz answer whose audience is `accountsapi::SWAROG_AUDIENCE` or any `accounts.oidc_clients.audience`
  (`mint_exchange_tx` in modules/accounts/src/web/token.rs), answering `temporarily_unavailable` with an
  error log. Source: lore-token-exchange step 2 review (2026-11-28).
- [x] **The audience bound counts raw bytes, not JSON bytes** (2026-11-29, lore-token-exchange step 4a.1)
  `mint_resource` checked the audience length before escaping, so an audience with `"` or `\` could pass
  the bound. Fixed: it refuses an answer whose audience and grant `serde_json` forms together exceed
  `authzapi::MAX_RESOURCE_ANSWER_JSON_BYTES`, so escapes count. Source: core-reviewer of 75d5fce2
  (2026-11-29).
- [x] **Boot refusal for an oversized resource server row names a remedy that cannot run** (2026-11-29, lore-token-exchange step 2.1)
  Obsolete: the stored-row loop in `check_token_size` (`modules/accounts/src/jwt.rs`) is deleted with the
  accounts registry, so no stored row can stop accounts from booting; the plan's X6 bounds the exchange
  token from authzapi constants instead. Source: lore-token-exchange step 3 review (2026-11-28).
- [x] **No bound on the registry advisory-lock wait** (2026-11-29, lore-token-exchange step 2.1)
  Obsolete: the accounts registry and its advisory lock are deleted; the plan's X1 takes authz's registry
  lock under a 5 s `lock_timeout` that answers Unavailable. Source: lore-token-exchange step 3 review
  (2026-11-28).
- [x] **`oidc_clients.audience` has no length bound** (2026-11-27, oidc-authorization-code step 1)
  The column was unbounded `text` and the client insert did not cap it. Fixed: the portal create
  form refuses an audience over `MAX_AUDIENCE_BYTES` (128) and a client whose worst-case token
  would exceed `MAX_ACCESS_TOKEN_BYTES` (modules/accounts/src/admin.rs `create_client`).
- [x] **A login within a second of a revocation gets a dead token** (2026-11-26, one-token-mechanism step 6)
  The user and client cut-offs are rounded up to whole seconds (fail closed, D4), and `verify_against`
  refuses `iat <= revoked_at_unix` (modules/accounts/src/jwt.rs). A login after a password reset or
  Revoke all, in the same second as the rounded-up cut-off, got an access token refused for its whole
  15-minute life. Fixed: `Store::mint_access_tx` stamps `iat` from the database clock, raised one second
  past every live user and client cut-off, and a later revocation of the same subject is stamped at least
  one second past the previous one, so a token minted between two revocations stays refused.
- [x] **Admin Revoke all writes no user row for a token inside the leeway** (2026-11-26, one-token-mechanism step 6)
  `revoke_user_families_tx` (modules/accounts/src/store.rs) rolled back on `Some(0)` because
  `STALE_FAMILY` and `granting_families` treated `access_expires_at <= now()` as dead with no leeway.
  Fixed: both read `access_verifies!`, which adds `ACCESS_EXP_LEEWAY`, so Revoke all counts the family
  and the prune keeps it while its access token can still verify.
- [x] **The browser callback's non-browser-intent 500 has no test** (2026-11-26, accounts-browser-fixes step 5)
  `browser_router` answers 500 for a state row with a non-browser intent
  (modules/accounts/src/oauth_flow.rs:332-333); no test reaches that arm.
  Source: docs/plans/2026-11-26-1352-oauth-drift-fixes-plan.md D5, owner answer ("ok 1,2 zrobic reszta do todo", 2026-11-26).
  Closed as obsolete: the arm is unreachable. The `oauth_states_epic_only` CHECK refuses any
  non-`browser` intent for a provider other than Epic and `browser_router` serves only Google; and
  `take_state` filters on `provider`, while nothing writes a Google login or link state.
  Source: docs/plans/2026-11-26-1440-accounts-browser-fixes-plan.md item 7.
- [x] **Proof redirect URIs repeat the gateway port by hand** (2026-11-26, accounts-browser-fixes step 4)
  The split proof's `http://127.0.0.1:8082/...` callback URIs are written out at
  tools/processctl/src/fleet.rs:999 and :1017, tools/processctl/src/fleet_tests.rs:335 and :374, and
  tools/splitproof/src/accounts_browser_checks.rs:73, apart from the gateway port set at fleet.rs:863.
  Source: docs/plans/2026-11-26-1352-oauth-drift-fixes-plan.md D5, owner answer ("ok 1,2 zrobic reszta do todo", 2026-11-26).
- [x] **Sign-in limiter test helpers repeat 5.0/20** (2026-11-26, accounts-browser-fixes step 3)
  modules/accounts/src/tests.rs:1850, modules/accounts/src/tests/hosted_login.rs:24 and
  modules/accounts/src/tests/epic_browser.rs:60 should use `accountsapi::LOGIN_LIMIT_PER_SEC` and
  `accountsapi::LOGIN_LIMIT_BURST`.
  Source: docs/plans/2026-11-24-2128-accounts-browser-login-plan.md, deferred review leftover (2026-11-26).
- [x] **`google.oauth` is checked twice** (2026-11-26, accounts-browser-fixes step 2)
  The init body logs "google OAuth enabled" from the flow `GoogleConfig::browser_flow` built.
- [x] **The Google and Epic callbacks send no `Cache-Control: no-store`** (2026-11-26, accounts-browser-fixes step 2)
  Each callback route sets `no-store` on every response, errors included
  (`oauth_flow::no_store`); the pages' other headers stay off the callbacks.
- [x] **`init` alone decides which flows reach the hosted-browser router** (2026-11-26, accounts-browser-fixes step 2)
  `init` reads env, then calls `Accounts::init_with`; `tests/init_router.rs` runs `register` and
  the body with both flows from `ProviderConfig::from_vars` and serves `ctx.take_router()`. It goes red
  when a flow is dropped or a limiter or header layer wraps the builder's result.
- [x] **`login_submit` deletes the old browser session outside the transaction** (2026-11-26, accounts-browser-fixes step 1)
  The old session is deleted in the mint's transaction, after the insert and the identity stamp,
  so a refused sign-in keeps it.
  Source: docs/plans/2026-11-24-2128-accounts-browser-login-plan.md, deferred review leftover (2026-11-26).
- [x] **`browser_sign_in` and `login_submit` delete then create without one transaction** (2026-11-26, accounts-browser-fixes step 1)
  Both callers mint, then delete the old session, in one transaction; tests
  `a_sign_in_refused_at_the_stamp_keeps_the_browsers_session` (hosted_login) and
  `a_sign_in_refused_at_the_mint_keeps_the_browsers_session` (epic_browser) reproduce each refusal.
  Source: docs/plans/2026-11-24-2128-accounts-browser-login-plan.md, deferred review leftover (2026-11-26).

- [x] **Google server-side OIDC redirect flow on the hosted login page** (2026-11-26, google-browser-login step 5)
  `POST /accounts/oidc/google` and `GET /accounts/oidc/google/callback`, enabled by
  `GOOGLE_CLIENT_SECRET`. Sign-in only; scope `openid`.
  Source: docs/plans/2026-11-24-2128-accounts-browser-login-plan.md, owner decision 4 (2026-11-25).
- [x] **The boot refusal on an old `oauth_states` table has no test** (2026-11-26, google-browser-login step 1)
  `tests::oauth_flow::boot_refusal_fires_on_oauth_states_without_provider` runs the
  schema-parameterized refusal against a scratch schema whose `oauth_states` lacks `provider`.
  Source: docs/plans/2026-11-24-2128-accounts-browser-login-plan.md, deferred review leftover (2026-11-26).
