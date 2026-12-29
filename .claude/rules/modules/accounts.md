---
paths:
  - "modules/accounts/**"
  - "api/accounts/**"
  - "cmd/accounts-svc/**"
---

# accounts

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
  `Unauthorized`, a client without access to the audience `Forbidden`. A personal access token may carry the right to
  report build statuses (`report`, default false, only on a token limited to one repository); `accounts.report_tokens`
  (`accountsapi::ReportTokens`, wire-only) answers its owner for the token and exact `resource_id`, stamps `last_used_at`,
  and refuses every other token with one `Unauthorized`; the caller asks authz what the owner may do. `accounts.contacts`
  (`accountsapi::Contacts`, wire-only) answers a user's contact email, its verified state and language, or `NoAddress`, to a
  module about to mail them; any error means ask again. An agent is a user row plus an
  `accounts.agents` row naming its parent (`accountsapi::AgentAccounts`: create, list, disable, enable,
  delete and issue a session, all the parent's own, at most `MAX_AGENTS_PER_PARENT` = 32; another's agent
  is `NotFound`, an agent calling them `Forbidden`); it emits no `user.registered`, holds no login
  (`link` is `Forbidden`) and a parent's delete deletes it with its own `user.deleted`. An account is
  suspended when it, or its parent, has an `accounts.suspensions` row (`suspended_sql`, one predicate):
  every mint is `Unauthorized` `ACCOUNT_SUSPENDED` and live tokens are revoked. `accounts.agents`
  (`accountsapi::Agents`, wire-only `parents_of`) lets tracker treat an agent as its parent; lorehub and review label the actors of their activity ops with it (`accountsapi::actor_labels`, `ActorKind` agent, person or unknown). The ID token is `typ=JWT`, which the
  verifiers refuse as an access token. Endpoints, errors and the Lore relying-party advice:
  `docs/reference/accounts-oidc.md`. The shop page signs in through `/accounts/session` (`web/shop.rs`), which exists only with
  `ACCOUNTS_SHOP_CLIENT_ID`, `_ORIGINS` and `_BASE_URL` set: the refresh token is an HttpOnly cookie no answer or log
  repeats, and a new route there goes into its `router`, above the `.layer` calls, behind `guard`. A guest registers on
  `guest/register` and stays the same user (`service_identities.rs`, which also links identities): `user.promoted` with `password`. Its password reset mails a one-time link through `mail.send_requested` (`service_reset.rs`,
  `account_mail.rs`, `store/one_time.rs`); every write of a password hash ends the user's one-time tokens. `wallet` grants starter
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
