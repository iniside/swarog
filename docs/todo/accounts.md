# Accounts

Last updated: 2026-12-15

## In progress

_None._

## Open

- [ ] **Agent display name keeps leading and trailing spaces**
  `create_agent` (`modules/accounts/src/lib.rs:2069`) checks only that the name is non-empty and within the cap. It
  stores `"implementer "` as typed, so the handle is `implementer #6669`, and `implementer#6669` matches no account
  (`user_by_handle` compares the whole name). Seen live on 2026-12-15: the portal's Add member said "No account has the
  handle implementer#6669". Trim the name (or refuse surrounding whitespace) on create. Then decide how to fix the agents
  that already have such a name; today no op renames an agent.

- [ ] **Admin UI `Create agent…` button is a stub (not implemented)**
  On the user entity page in `/admin`, `CREATE_AGENT` (`"Create agent…"`, `modules/accounts/src/admin.rs:1061-1067`)
  renders a disabled/stub button with a tooltip stating no operator path creates an agent yet. Implement the operator
  create-agent action (or allow operators to create an agent under a user from `/admin`, matching the portal `/agents`
  and `tracker agent create` paths). Source: F1.15 deploy (2026-12-15).

- [ ] **Link more identities to one user**
  A signed-in user can attach further identities (Google, Epic, others) from the hosted page
  whenever they want. Today Google is sign-in only and Link is Epic's JSON flow.
  Source: docs/plans/2026-11-26-1123-google-browser-login-plan.md, owner answer 2 (2026-11-26).

- [ ] **Single failure-rendering policy for the Epic OAuth callback**
  ACCOUNTS-01. The Epic callback renders a Postgres outage as a 503 body on
  `handle_callback`'s state lookup but as a `/?epic=error` redirect on
  `epic_oauth::complete`'s link-flow `verify_access`. Source: modules/accounts/src/oauth_flow.rs:345 (state lookup)
  and modules/accounts/src/epic_oauth.rs:206 (link-flow lookup) (2026-07-28).
- [ ] **Facebook and console login providers**
  ACCOUNTS-03. Not present in modules/accounts/src (Grep, lower bound). Each is a
  new credential verifier, not a new op. Source: docs/roadmap/feature-tracker.md:140 @ fd797b3a
  (2026-08-30).
- [ ] **GDPR data export**
  ACCOUNTS-08. No export exists in modules/accounts/src (Grep, lower bound).
  Source: docs/roadmap/feature-tracker.md:145 @ fd797b3a (2026-09-10).
- [ ] **Profile fields: avatar and language**
  ACCOUNTS-09. Avatar and language do not exist in `modules/accounts/src` (`avatar_seed` in admin UI is derived
  from `handle`). Editable display name (`profile_name`, `show_profile_name`, `accounts.updateProfile`, exposed on
  `accountsapi::MeView`, `accountsapi::UserSummary`, and `lorehubapi::UserProfile`, plus the portal's 2-line
  sidebar foot) landed in `accounts-schema-wave` (`dc0daae6`, `7d019651`, `9c3a2f71`, `d02e4719`); mentions and
  reviewer handles stay on the permanent `Name#1234` handle.
  Source: docs/roadmap/feature-tracker.md:146 @ fd797b3a (2026-09-06); see
  docs/plans/2026-09-05-1921-friends-module-plan.md:589 and
  docs/plans/2026-12-14-1930-accounts-schema-wave-plan.md.
- [ ] **`user.promoted` `from_provider` is the constant `guest`**
  ACCOUNTS-14. modules/accounts/src/lib.rs:562 sets `from_provider: GUEST`; only
  guest accounts are promotable today. Source: modules/accounts/src/lib.rs:562
  (2026-08-29); docs/roadmap/feature-tracker.md:150 @ fd797b3a.
- [ ] **Open registration (1b)**
  `ACCOUNTS_OPEN_REGISTRATION` stays (default OFF) until this lands.
  Source: docs/plans/2026-11-24-2128-accounts-browser-login-plan.md, owner decision 1 (2026-11-25).
- [ ] **UILayout mockup of the hosted login page**
  Add a `UILayout/` mockup that roughly matches the shipped page, then port the page to it.
  Scheduled after roadmap Phase A (Steps 2-4) of docs/plans/2026-11-24-0004-lore-integration-roadmap-plan.md
  (owner, 2026-11-26).
  Source: docs/plans/2026-11-24-2128-accounts-browser-login-plan.md, owner decision 8 (2026-11-25).
- [ ] **Signing-key rotation**
  No operator action rotates the ES256 OIDC signing key. The `retiring`/`retired` statuses of
  `accounts.signing_keys` exist so rotation needs no schema change; a retiring key stays in the JWKS
  until its last token expires. When rotation lands, splitproof `[SK3]`/`[SK3m]`
  (tools/splitproof/src/oidc_discovery_checks.rs) must change: they expect exactly one live row.
  Scheduled with roadmap Step 9 (docs/plans/2026-11-24-0004-lore-integration-roadmap-plan.md).
  The gateway learns a new key only on its next `token_state` pull (every 5 s), so a token signed
  with a brand-new kid gets 401 until then. Publish a new key before signing with it
  (modules/gateway/src/verifier.rs, one-token-mechanism step 5 review, 2026-11-27).
  Source: docs/plans/2026-11-26-1415-oidc-signing-keys-plan.md D8, owner answer 3 (2026-11-26).
- [ ] **KEK rotation**
  Changing `ACCOUNTS_SIGNING_KEK` refuses startup until `accounts.signing_keys` is dropped and
  accounts boots fresh, which invalidates every issued token. No re-seal tool exists.
  Scheduled with roadmap Step 9.
  Source: docs/plans/2026-11-26-1415-oidc-signing-keys-plan.md D8, owner answer 3 (2026-11-26).
- [ ] **No single browser-session revoke for operators**
  An operator cannot end one browser session; only Revoke all ends them.
  Source: docs/plans/2026-11-24-2128-accounts-browser-login-plan.md, owner decision 11 (2026-11-26).

### Known limits (google-browser-login step 4)

- [ ] **`[BG3]` has never been watched go red**
  No split run with a deliberately broken `provider = $3` predicate has shown
  tools/splitproof/src/accounts_browser_checks.rs `[BG3]` (:368) failing.
  Source: docs/plans/2026-11-26-1352-oauth-drift-fixes-plan.md D5, owner answer ("ok 1,2 zrobic reszta do todo", 2026-11-26).

### Known limits (accounts-browser-login step 8)

- [ ] **The old `/accounts/epic` binding cookie can coexist for up to 10 minutes**
  Source: docs/plans/2026-11-24-2128-accounts-browser-login-plan.md, deferred review leftover (2026-11-26).

### Known limits (one-token-mechanism step 3)

- [ ] **refresh_user_idx may be dead**
  Its last-seen reader moved to `token_families` in db9bda92; check for other readers of
  `refresh_user_idx` (modules/accounts/src/lib.rs) and drop it if none.
- [ ] **EPIC_START hard-codes dev-game**
  `tools/splitproof/src/accounts_browser_checks.rs:68` writes `dev-game` literally while every
  other site uses `accountsapi::DEV_GAME_CLIENT_ID`.

### Known limits (one-token-mechanism step 1)

- [ ] **The `delete_client` lock has no test**
  No test shows that `delete_client` (modules/accounts/src/clients.rs) serializes with a
  concurrent login or refresh on the same client.

### Known limits (one-token-mechanism step 6)

- [ ] **The Epic flow reads the whole token state per request**
  `epic_oauth.rs:130` and `:206` call `Tokens::verify_access` (modules/accounts/src/jwt.rs:194),
  which loads the whole snapshot (keys and every live revocation) from the database each time.
  Correct, but costly at volume.
- [ ] **A minted `iat` can run ahead of the clock**
  `mint_access_tx` raises `iat` to one second past the latest live cut-off, so each fast
  revoke-then-mint cycle can push it about 2 s ahead. `REVOCATION_SKEW_MARGIN` (60 s) covers it;
  only operator actions repeated faster than that could exhaust it (review of a289af45, 2026-11-27).

### Known limits (oidc-authorization-code step 1)

- [ ] **The Epic login lets a confidential client reach the mint**
  The Epic start does not check the client; a confidential client is refused only at the final
  mint, by `client_allows_tx` (modules/accounts/src/lib.rs:584, clients.rs:280).

### Known limits (oidc-authorization-code step 3)

- [ ] **Unredeemed codes of an ended session stay until the prune**
  Logout sets `oidc_codes.session_digest` to NULL; such a code can no longer be redeemed, but its
  row stays until the prune (modules/accounts/src/codes.rs).
- [ ] **Two boot refusals run after the DDL**
  `refuse_stale_oauth_states` and `refuse_unfamilied_tokens` (modules/accounts/src/lib.rs:352,
  :375) run after `Ddl::run` (:1945-1946), unlike `refuse_stale_codes` (:1848); no test shows they
  still catch the old shape.

### Known limits (oidc-authorization-code step 4)

- [ ] **No index on `token_revocations.family_id`**
  Each code mint scans the table for a family revocation. It holds only about 15 minutes of rows.

### Known limits (oidc-device-grant step 2)

- [ ] **The second lost poll race in a row is untested**
  `settle_device_poll` answers `slow_down` only after a second lost guarded statement; no test drives that arm.
  Source: review of b7fce2ca (2026-11-27).
- [ ] **Two copies of the redeemed-grant "kept" query**
  `redeemed_code_kept_tx` and `redeemed_device_kept_tx` run the same EXISTS query on different tables.
  Source: review of f8ba2bb1 (2026-11-27).
- [ ] **The replay revoke sequence lives in two places**
  `web/token.rs` and the device_codes store each revoke a replayed grant's family.
  Source: review of b7fce2ca (2026-11-27).
- [ ] **Device-code TTL parsing still decodes twice**
  `parse_device_code_ttl` calls `decode_field` (modules/accounts/src/admin.rs:330) before `duration_secs`, and
  `lifetime()` (modules/accounts/src/clients.rs) hard-codes the m/s/60 units instead of `controlplane::DURATION_UNITS`.
  Source: review of 05673fa5 (2026-11-27).

### Known limits (oidc-device-grant step 3b)

- [ ] **No rate limit on `/accounts/oidc/device_authorization`**
  The endpoint is unauthenticated and writes one `device_codes` row per call for any public client with
  the device grant.
  Source: review of 91f2c2a2 (2026-11-27).
- [ ] **A failed mint burns the device code**
  A transient 503 after the redemption commits leaves the row redeemed; the next poll is a replay and gets
  `invalid_grant`. The code grant behaves the same.
  Source: review of 91f2c2a2 (2026-11-27).

### Known limits (oidc-device-grant step 4)

- [ ] **The enter-code screen shows a lifetime bound, not the lifetime**
  Each client has its own `device_code_ttl_secs` and screen 1 knows no client yet, so it says a code
  expires at most `MAX_DEVICE_CODE_TTL_SECS` after issue. Source: e86554d8; owner deferred (2026-11-28).
- [ ] **A user deleted mid-approval gets a login redirect, not the generic error**
  `found()` in modules/accounts/src/web/device.rs answers `Refused::SignedOut` (a 303 to a bare login,
  no `return_to`) when the signed-in user's row is gone after a code was found. Looking the user up
  before the code removes both. Source: review of e86554d8 (2026-11-28).
- [ ] **No test pins escaping on the device pages**
  User-Agent and client name are attacker-controlled; only the `.html` template names turn on
  minijinja's auto-escape. A test should issue a code with a `<script>` User-Agent and check the confirm
  page. Source: review of e86554d8 (2026-11-28).
- [ ] **The router's expired-decision test stops at the pre-check**
  The expired approve/deny case in tests/device_pages.rs is refused by `found()`, not by the guarded
  UPDATE; the UPDATE's own expiry guard is pinned only at store level (tests/device_codes.rs:465-467).
  Source: review of e86554d8 (2026-11-28).

### Known limits (oidc-device-grant step 5)

- [ ] **The discovery document is copied by hand in two tests**
  The splitproof discovery fields (`d10_fields`) and the JSON in modules/accounts/tests/revoke.rs each
  repeat the document, and `[SK5]` does not fail on an extra field. A field added to discovery.rs is
  caught by neither. Source: review of 86ac953a (2026-11-28).
- [ ] **The init-router test does not probe `device_authorization`**
  modules/accounts/tests/init_router.rs probes the other OIDC routes but not the device endpoint.
  Source: review of 86ac953a (2026-11-28).

### Known limits (oidc-device-grant step 6)

- [ ] **No split proof of a forged-csrf `/device/deny`**
  Only approve is proved; deny shares `decide` with approve today, so a split of the two paths would go
  unproved. Source: test-author of 9489f278 (2026-11-28).
- [ ] **The Clients-page "Device code lifetime" action is not in the split proof**
  The D2 per-client lifetime is pinned by accounts tests only. Source: test-author of 9489f278
  (2026-11-28).

### Known limits (oidc-device-grant step 7)

- [ ] **Docs name the device-code deletion on Reset and Revoke all only by function**
  docs/reference/accounts-oidc.md says Reset and Revoke all delete the user's device codes, naming the
  function; the call path was not traced while writing. Source: af773187 (2026-11-28).
- [ ] **"No consent screen" in the domain-modules rule reads against the device confirm screen**
  .claude/rules/domain-modules.md says the OIDC flow has no consent screen; the device grant has a confirm
  screen. The sentence should say it is about `/authorize`. Source: af773187 (2026-11-28).

### Known limits (lore-token-exchange step 4a)

- [ ] **No test pins that the boot size check reads no authz rows**
  `check_token_size` reads only `accounts.oidc_clients` today; a test with an oversized
  `authz.resource_servers` row that still passes the check would pin it. Source: core-reviewer of
  75d5fce2 (2026-11-29).

### Known limits (lore-token-exchange step 4a.1)

- [ ] **The boot size check's bound is pinned only within about 216 bytes**
  `the_boot_size_check_refuses_an_issuer_too_long_for_a_resource_token` (modules/accounts/src/tests/tokens.rs:174)
  uses a 730-byte issuer, so `check_token_size` passing a bound up to about 216 JSON bytes too small stays green.
  Test at the issuer length where the worst case crosses `MAX_ACCESS_TOKEN_BYTES`. Source: proof-auditor of
  ef862720 (2026-11-29).

### Known limits (lore-token-exchange step 4b)

- [ ] **The mint uses the clock read before the authz call**
  `exchange_grant` reads `now` (modules/accounts/src/web/token.rs:301) before asking authz and mints with it
  (:382); a slow authz and a subject near its `exp` can mint a token already past `exp`. Re-check `exp` against a
  fresh clock before `mint_resource`, keeping `iat = now`. Source: core-reviewer of df93504c (2026-11-29).
- [ ] **The family half of the subject re-check is not tested alone**
  Dropping `AND f.id = $2` from `key_share_subject_tx` (modules/accounts/src/store.rs:1057) passes while the user
  has another family; revoke only the subject's family in a `during` hook. Source: proof-auditor of df93504c
  (2026-11-29).
- [ ] **The outside-transaction probe sees only held locks**
  A transaction begun before the authz call but holding no lock yet passes
  `authz_is_asked_outside_any_accounts_transaction`; a one-connection pool and `try_acquire` in the hook would see
  it. Source: proof-auditor of df93504c (2026-11-29).
- [ ] **No test pins the exchange lock order against `delete_client`**
  Client row first, then user and family FOR KEY SHARE (token.rs:354-370); a race like admin_tests.rs:1531 would
  pin it. The comment at token.rs:338-341 also says Revoke all locks the client row, which it does not.
  Source: core-reviewer and proof-auditor of df93504c (2026-11-29).
- [ ] **`verify_subject` reads every token revocation on each exchange**
  modules/accounts/src/jwt.rs:329-338. Source: proof-auditor of df93504c (2026-11-29).

### Known limits (lore-token-exchange step 4c)

- [ ] **The non-web mint refusal's log and empty body are not asserted**
  `an_audience_that_is_not_web_is_never_minted` (modules/accounts/src/tests/exchange.rs) checks only the 503; removing
  the `tracing::error!` at modules/accounts/src/web/token.rs:396,400 stays green. Source: proof-auditor and core-reviewer of
  ed66692a (2026-11-29).

### Known limits (lore-token-exchange step 6)

- [ ] **The accounts-svc AUTHZ_EDGE_ADDR read is not under test**
  `authz_is_an_optional_stub_at_the_wired_address` (cmd/accounts-svc/src/tests.rs) calls `crate::modules` with its own
  wiring, so the `env_addr("AUTHZ_EDGE_ADDR", …)` read in cmd/accounts-svc/src/main.rs:46 never runs; a misspelt key falls
  back to `127.0.0.1:9018`, today authz-svc's port, and stays green. Fix: one shared key constant used by main.rs and the
  processctl builder. Source: core-reviewer and proof-auditor of eb04edd2 (2026-11-29).

### Known limits (service-client-credentials step 3b)

- [ ] **Client-delete tests leave `client.deleted` rows in the shared event log**
  The callers moved to `Service::delete_client` in 1b77190d (`admin_tests.rs:1290, 1354, 1605, 1651, 1689`,
  `tests/client_directory.rs:30`, `tests/client_grants.rs:188`, `tests/tokens.rs:846`) never remove the event
  they append; once authz subscribes from Genesis (Step 4b) its tests replay them. Harmless (the tombstone is
  idempotent) but noise; `cleanup_events(&pool, "client_id", &client)` at each site would close it. Source:
  core-reviewer and proof-auditor of 1b77190d (2026-11-30).
- [ ] **The append-failure delete test accepts any Internal**
  `a_client_delete_whose_append_fails_leaves_the_client_its_families_and_no_revocation` (`tests/tokens.rs`) asserts
  only `Status::Internal`, so an unrelated early failure in `delete_client_tx` would pass it; matching the injected
  failure's text would pin the branch. Source: proof-auditor of 1b77190d (2026-11-30).

### Known limits (service-client-credentials step 6)

- [ ] **The service branch of the boot token-size check cannot fail on its own**
  The exchange worst case is always longer than the service one, so the exchange branch of `check_token_size`
  (modules/accounts/src/jwt.rs:358-366) fires first and the service branch never does by itself. Fix: drop the branch or
  record it in the plan errata. Source: implementer and core-reviewer of 9e5cfa23 (2026-11-30).
- [ ] **The audience cap boundary is not pinned**
  The only cap case in `a_malformed_request_is_refused_before_authz` is about 21 bytes over, so `<=` turned `<` at
  modules/accounts/src/web/token.rs:419 stays green. Fix: one audience of exactly `MAX_RESOURCE_AUDIENCE_BYTES` that
  mints. Source: proof-auditor of 9e5cfa23 (2026-11-30).
- [ ] **The SWAROG_AUDIENCE clause of the audience guard has no test of its own**
  `"swarog"` is also refused as a non-web audience and as the test client's own audience, so removing the equality
  clause in `refuse_unsafe_audience` stays green. Source: proof-auditor of 9e5cfa23 (2026-11-30).
- [ ] **The exchange tests' fake authz no longer fails on audience_access**
  The shared `FakeAuthz` (modules/accounts/src/tests/exchange.rs) now records `audience_access` instead of
  `unreachable!`, and no exchange test checks that `asked_audience()` stays empty. Source: proof-auditor of 9e5cfa23
  (2026-11-30).
- [ ] **Two D7/D4 paths of the service grant have no test**
  A client delete arriving after the `FOR KEY SHARE` re-check (it must wait for the mint) and `/revoke` of a service
  token answering a no-op 200 are both untested. Source: proof-auditor of 9e5cfa23 (2026-11-30).
- [ ] **The service mint refusal's log is not asserted**
  `an_audience_a_token_must_not_carry_is_never_minted` checks only the 503, not the `refused to mint` log. Source:
  core-reviewer of 9e5cfa23 (2026-11-30).
- [ ] **The audience comment overstates the exact match**
  modules/accounts/src/web/token.rs:413-416 and the authz-done entry say only the declared spelling mints, but authz's
  `canonical_audience` still matches other spellings of the same URL (case, default port, trailing slash). The minted
  `aud` is always the declared one. Fix: reword. Source: core-reviewer of 9e5cfa23 (2026-11-30).

### Known limits (service-client-credentials step 8)

- [ ] **accounts-oidc.md does not document the token-exchange grant**
  The route table and the error list in `docs/reference/accounts-oidc.md` leave out the 5c
  `urn:ietf:params:oauth:grant-type:token-exchange` grant, which `modules/accounts/src/web/token.rs` and
  `discovery.rs` serve.

- [ ] **The issuer tracker row is stale**
  The row "OIDC issuer: signing keys, discovery, JWKS" in `docs/roadmap/feature-tracker.md` says discovery has
  only `issuer` and `jwks_uri`, and that no token is signed yet. Both are false at HEAD.

### Known limits (lore-user-service step 1)

- [ ] **A malformed stored default audience is untested**
  The `invalid_target` branch for a stored `default_audience` that fails `exact_audience`
  (`modules/accounts/src/web/token.rs:437-438`) never runs in a test.

- [ ] **The schema allows an empty default audience**
  `oidc_clients.default_audience` has no `CHECK (default_audience <> '')`. Today only the admin form stops an
  empty value. A stored empty value would reach authz and come back as `invalid_target`.

- [ ] **The public-client refusal of a default audience is only indirect**
  The "public client" case in `create_client_refuses_a_default_audience_it_cannot_use`
  (`modules/accounts/src/admin_tests.rs:1520-1522`) uses the `password` grant. It therefore hits the same
  "no `client_credentials`" branch as the next case, and the public-client rule is covered only through
  `admin.rs:1277`.

- [ ] **The stale-client column list is typed by hand**
  `CLIENT_COLUMNS` (`modules/accounts/src/lib.rs:448-449`) is not checked against the table definition
  (`lib.rs:249-265`) or the SELECT column list (`clients.rs:87-89`). If a column the code reads is missing
  from the const, or is removed from it, nothing catches it, because the boot test loops over the same const.

### Known limits (lore-user-service step 5)

- [ ] **Each token verification reads the store fresh**
  `verify_access_token` (modules/accounts/src/lib.rs, `Tokens::verify_for` in jwt.rs) reads the signing keys, every
  live revocation and the subject row on each call; from Step 6b that is every lorehub gRPC request. Same cause as
  "`verify_subject` reads every token revocation on each exchange". Source: implementer and core-reviewer of 4df32538
  (2026-12-01).
- [ ] **Token verifier tests miss three branches**
  modules/accounts/src/tests/token_verifier.rs has no expired service token, no user token refused by a client
  cut-off, and no failed row read after a good snapshot; its "over-cap token" row is not a JWT, so it would pass with
  the service-level size check deleted (the conformance case pins that check). Source: proof-auditor of 4df32538
  (2026-12-01).
- [ ] **Verified audience strings have no byte cap**
  `MAX_VERIFY_AUDIENCES` bounds the count only; each string is compared in memory and bounded by the edge frame.
  Source: core-reviewer of 4df32538 (2026-12-01).

### Known limits (lore-user-service step 2b)

- [ ] **The token-size pin's doc comments overstate what they prove**
  In modules/accounts/src/jwt.rs and src/tests/tokens.rs the 3961/1652 pins hold only for the 128-byte test
  issuer (the boot check covers other issuers), and the maximum domain count in `longest_answer` does not change
  the length: any non-empty list signs the same, so
  `the_worst_case_root_domains_are_the_most_a_resource_server_declares` checks test data, not the bound. Fix: say
  so in the comments. Source: proof-auditor of bf559175 (2026-11-30).

### Known limits (lore-user-service step 2a)

- [ ] **A client may list the same root domain twice**
  Create client (modules/accounts/src/admin.rs, the root_domains field) checks each domain with
  `authzapi::root_domain_refusal` but not repeats, while a resource server's declaration now refuses them. Source:
  core-reviewer of c53e07db (2026-11-30).

### Known limits (lore-admin-pages step 9n)

- [ ] **Opened signing key not zeroized**
  `reseal_in` (`modules/accounts/src/signing_keys.rs`) and the runtime key cache (`jwt.rs`) leave the
  opened PKCS#8 private key in freed memory; the workspace has no `zeroize` crate.
- [ ] **`accountsctl rotate-kek` does not check that accounts is stopped**
  A running accounts keeps the old KEK: once its keys are re-sealed it can no longer open the active
  key, so signing fails until a restart with the new KEK. Only the usage text says "with accounts
  stopped". A re-run finishes a mixed table (`d1adf62e`).

### Known limits (agent-accounts step 10)

- [ ] **Per-session attribution**
  Tracker history names the agent account, never the token family (`sid`) that wrote; an agent
  running parallel sessions is one actor.
  Source: docs/plans/2026-12-12-1915-agent-accounts-plan.md, Exclusions.
- [ ] **Hierarchical permissions**
  An agent holds its own authz grants and resource claims; nothing caps them at its parent's. The
  parent or a project admin grants roles explicitly. Deferred by the owner: about five separate authz
  queries plus resource claims frozen in tokens at mint.
  Source: docs/plans/2026-12-12-1915-agent-accounts-plan.md, Exclusions.

### Known limits (accounts tests)

- [ ] **Prune test races other prune deliveries**
  `prune_deletes_only_expired_refresh_tokens_for_prune_name` (modules/accounts/src/tests/prune.rs)
  can fail when another `accounts-sessions-prune` delivery on the shared Postgres deletes its
  expired token before the test's own assertion. Pre-existing, not from agent accounts. Replaced by:
  a test that cannot see another run's prune, or a prune scoped to the test's rows.

### Portal mockup fidelity

- [ ] **Device approval screens differ from the portal mockup** [A (accounts templates), C: accounts, D]
  Own-sessions (`accounts.token_families` metadata + `accounts.listSessions` / `accounts.revokeSession`) and
  `/profile` landed in `accounts-schema-wave` (`19e83f3a`, `d02e4719`). Remaining non-schema `accounts` work:
  device approval template polish (`modules/accounts/src/web/templates/device_enter.html.tmpl:5`,
  `device_confirm.html.tmpl:6,11`, `"revoke in Profile"`, `device_result.html.tmpl:7-8`) and User-Agent OS/version
  parsing. Lore's CLI sends no OS: its User-Agent names only app, product and `lore/{version}`, and the device
  request carries only `client_id` and `scope`.
  [Device approval](../design/2026-12-12-0000-lore-portal-mockup-inventory.md#device-approval).

### Deferred

- [ ] **A consent screen on `/authorize`**
  The A3 plan (docs/plans/2026-11-27-1020-oidc-authorization-code-plan.md, owner answer 2) issues a code
  without asking the user, because every client is made by the operator in the portal. A consent
  screen may be needed later, for example for a third-party client or one asking for more than
  `openid profile offline_access`.

## Notes

- **Wave B (`accounts-schema-wave`, 2026-12-14):** landed `accounts.users.profile_name` / `show_profile_name` and
  `accounts.updateProfile` (`dc0daae6`, `7d019651`), `accounts.token_families` session metadata (`grant_kind`,
  `user_agent`, `ip`, `last_used_at`) + `accounts.oidc_codes` (`requested_ip`, `user_agent`) + `IdClaims.sid` +
  `accounts.listSessions` / `accounts.revokeSession` (`19e83f3a`), `accounts.personal_access_tokens` +
  `accounts.createPat` / `listPats` / `revokePat` + OIDC PAT token-exchange (`d622e75b`, `97b31183`), conformance
  and splitproof checks (`539ef75d`), and portal `/profile` + 2-line sidebar foot (`9c3a2f71`, `d02e4719`).
  Non-schema `accounts` items (device approval template polish, User-Agent OS parsing) remain open above; live
  `splitproof` execution is held until Waves A–D finish.
