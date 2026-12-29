# Accounts OIDC issuer

`accounts` is an OpenID Connect issuer for browser and CLI clients. This page lists its endpoints
and the rules a client or a relying party must know. Source: `modules/accounts/src/web/`,
`modules/accounts/src/discovery.rs`, `modules/accounts/src/jwt.rs`.

## Issuer and routes

The issuer is `ACCOUNTS_OIDC_ISSUER` (default `accountsapi::DEFAULT_OIDC_ISSUER`). Its path is
always `/accounts/oidc`, and every route below sits under it. In the split, gateway-svc passes the
whole prefix through to accounts-svc (`cmd/gateway-svc/src/addrs.rs`), `Authorization` header
included.

| Route | Purpose |
| --- | --- |
| `GET /accounts/oidc/.well-known/openid-configuration` | Discovery (RFC 8414 fields) |
| `GET /accounts/oidc/jwks` | Public ES256 signing keys; 503 when the keys cannot be read |
| `GET /accounts/oidc/authorize` | Authorization endpoint (code flow, PKCE S256) |
| `POST /accounts/oidc/token` | Token endpoint: `authorization_code`, `refresh_token`, the device grant and `client_credentials` |
| `POST /accounts/oidc/device_authorization` | Device authorization (RFC 8628): issues a device code and a user code |
| `GET /accounts/oidc/device` | Approval page where a signed-in user enters or confirms a user code |
| `POST /accounts/oidc/device/approve`, `POST /accounts/oidc/device/deny` | The two buttons of the confirm screen |
| `POST /accounts/oidc/revoke` | Token revocation (RFC 7009) |
| `GET/POST /accounts/oidc/login`, `POST /accounts/oidc/logout` | Hosted sign-in page and sign-out |

Discovery lists only the `/token` grants in `grant_types_supported`, the device grant included, and
advertises `device_authorization_endpoint`. The client authentication
methods of `/token` and `/revoke` are `none` (public client), `client_secret_basic` and
`client_secret_post`.

## Clients

Every client is made by an operator in the admin portal (Clients page); none is hardcoded.
`ACCOUNTS_DEV_SEED` (explicit-only) inserts `dev-game` for development.

- A **public** client authenticates by `client_id` alone.
- A **confidential** client gets a secret (shown once, stored as a digest) and may hold only the
  `authorization_code`, `refresh_token`, `token-exchange` and `client_credentials` grants. The op
  path (`/accounts/login`, `/accounts/refresh`) refuses it.
- A client with `authorization_code` must register at least one redirect URI.
- `urn:ietf:params:oauth:grant-type:device_code` (`grant_types::DEVICE_CODE`) is in the grant
  picker. A public client only: the portal refuses it for a confidential client, and `/token`
  answers `unauthorized_client` for a client that does not list it.
- Each client has a device code lifetime (`oidc_clients.device_code_ttl_secs`), from
  `MIN_DEVICE_CODE_TTL_SECS` to `MAX_DEVICE_CODE_TTL_SECS` (`modules/accounts/src/clients.rs`);
  a new client gets `DEFAULT_DEVICE_CODE_TTL_SECS` unless Create client's optional "Device code
  lifetime" field sets one. The "Device code lifetime…" row action on the Clients page changes it.
  Both forms take a duration (digits and `s`, `m`, `h` or `d`) and refuse a value outside the
  bounds with a field error; the table's CHECK holds the same bounds.
- `client_credentials` (`grant_types::CLIENT_CREDENTIALS`) is for a confidential client only: the portal
  refuses it for a public client, the store's grant check allows it only for a client with a secret, and
  `/token` answers `unauthorized_client` otherwise. See [Client credentials](#client-credentials).
- Create client's optional "Default audience" field (`oidc_clients.default_audience`) is taken only by a
  client holding `client_credentials`. It must pass the same checks as an `audience` sent in a request
  and the audience guard below, or the form refuses it.
- The client's `audience` becomes the `aud` of its access tokens, except a `client_credentials` token
  (below).

## Authorization code flow

1. The client sends the browser to `/authorize` with `response_type=code`, `client_id`,
   `redirect_uri`, `code_challenge` (S256, required for every client), `scope`, and optionally
   `state`, `nonce` and `prompt`.
2. `redirect_uri` must equal one of the client's registered URIs exactly. An unknown client or URI
   gets an error page, never a redirect.
3. A signed-out browser is sent to the hosted sign-in page and comes back to the same request. There
   is no consent screen.
4. The code lives 60 s, is single-use and is bound to the browser session: signing out makes an
   unredeemed code unusable.
5. The client posts the code to `/token` with `grant_type=authorization_code`, the same
   `redirect_uri` and the PKCE `code_verifier`.

A code redeemed a second time is refused, and the tokens of its first redemption are revoked
(RFC 6749 §4.1.2).

## Device flow

For a client with no browser, such as the Lore CLI (RFC 8628). The client must be public and list the
device grant.

1. The device posts `client_id` and `scope` (form body) to `/device_authorization`. The answer is
   JSON `{device_code, user_code, verification_uri, verification_uri_complete, expires_in,
   interval}` with `Cache-Control: no-store`. `expires_in` is the client's device code lifetime;
   `interval` is 5 s. The two URIs are `{issuer}/device` and `{issuer}/device?user_code=…`, built from
   the issuer, never from the request's `Host`.
2. The device shows the user code (`XXXX-XXXX`, letters from `BCDFGHJKLMNPQRSTVWXZ`) and the URI. The
   page also takes the code with the dash or spaces left out, in any case.
3. In a browser the user opens `/device`. A signed-out browser goes to the hosted sign-in page and
   comes back. The enter-code screen shows the longest lifetime a code can have. A code that is
   unknown, expired or already decided gets one generic error. Lookups and both buttons share the
   sign-in limiter (429 when it refuses), so the page is no way to guess codes.
4. The confirm screen names the client, the device (its User-Agent, "reported by the device"), the
   requesting IP and the code's age, and says how long the session lasts: `REFRESH_TTL_DAYS` (30 d) when
   the client has `refresh_token`, else one access token (`accountsapi::ACCESS_TTL_MINUTES`). Approve and
   Deny post the code and the session's CSRF token. Only a pending, unexpired code moves. The result
   screen has a "View devices" button that is disabled; no page lists devices yet.
5. Meanwhile the device posts `grant_type=urn:ietf:params:oauth:grant-type:device_code` and its
   `device_code` to `/token` every `interval` seconds. The answer is the one a code exchange gives
   (`refresh_token` when the client has the grant, `scope`, `id_token` with `openid`).

Poll errors are 400 JSON, checked in this order:

- `invalid_grant`: an unknown `device_code`, or another client's.
- `invalid_grant`: a `device_code` that was already redeemed. The tokens of its first redemption are
  revoked, as for a replayed authorization code. Redeemed rows are kept 10 min past expiry for this
  (`REPLAY_WINDOW_SECS`); later the code is just unknown.
- `expired_token`: past the lifetime, or approved under a browser session that has since ended.
- `slow_down`: polled sooner than `interval`. The stored interval grows by 5 s. A poll that loses a
  race twice in a row also gets it.
- `authorization_pending`: not approved or denied yet.
- `access_denied`: the user denied it.

`/device_authorization` errors: `invalid_client` (unknown client, 401), `unauthorized_client` (a
confidential client, or one without the device grant), `invalid_scope` (a scope the client does not
list), `invalid_request` (a body that is not a form). Each request first prunes expired codes.

The admin Revoke all and `Store::kill_user_families_tx` also delete the user's device codes, so a
code approved before them cannot be redeemed afterwards.

**Lore client.** Create a public client with the device grant. Its scopes must include
`offline_access` and every scope Lore is configured to request by default: a request for a scope the
client does not list gets `invalid_scope`. Give it the `refresh_token` grant if Lore is to refresh;
the grant decides whether `refresh_token` is in the answer. Set the device code lifetime on the
Clients page if the default does not suit your users.

## Client credentials

A confidential client holding `client_credentials` posts `grant_type=client_credentials` to `/token` and
gets an access token for itself (RFC 6749 §4.4), minted by `client_credentials_grant`
(`modules/accounts/src/web/token.rs`). What the token may do comes from authz, not from the client row:
authz is asked about a client principal (`Principal { kind: Client, id: client_id }`), and the grants it
answers with are the grants held by that client (the Access control page's Grants and Global tabs, a
`client` field beside `user`).

The request names its target in one of three ways:

- `resource`: one resource of a resource server, answered exactly as the token exchange answers it.
- `audience`: the resource server itself. The answer is one entry whose `resource_id` is the server's
  declared wildcard (`urc-*` for Lore), carrying the actions of the client's global role on that kind
  that the server accepts. A role on one resource counts for nothing in that entry. When the global
  role yields nothing but the client's role on at least one resource of the server's kind holds the
  required action, authz answers list-only (`ResourceAccess::Listing`) and the token carries the
  server's audience and root domains with `resources: []`: it reads no resource, and the server lists
  for it only what authz lets the client principal read.
- neither: the client's default audience is used as if the request had sent it as `audience`.

Refusals, all 400 JSON unless noted:

- `invalid_request`: both `resource` and `audience`.
- `invalid_scope`: any `scope` parameter.
- `invalid_target`: no `resource`, no `audience` and no default audience; an `audience` that no declared
  resource server has, or that is over `MAX_RESOURCE_AUDIENCE_BYTES`, has whitespace around it or holds a
  control character.
- `access_denied`: the client holds no permission that lets it have a token for the target.
- `unauthorized_client`: the client is public, does not list the grant, or was deleted while the token was
  being minted (the client row is read `FOR KEY SHARE` in the minting transaction).
- `invalid_client` (401): an unknown client or a wrong secret.
- 503 `temporarily_unavailable`: authz is not reachable from this process, or the audience guard refuses
  what authz answered.
- 500 `server_error`: authz answered list-only for a `resource` (it never does; logged). The token
  exchange answers the same.

`accountsapi::ServiceTokens::mint_service_token` (lorehub's bridge) mints only a Granted answer: a list-only
answer is `Forbidden` there, as is no access.

The audience guard: a token never carries `SWAROG_AUDIENCE`, another client's `audience`, or an audience
that is not an `http` or `https` URL, so a service token is never accepted by the gateway or as another
client's token.

## Token endpoint

The answer is JSON `{access_token, token_type: "Bearer", expires_in, refresh_token?, scope?,
id_token?}` with `Cache-Control: no-store`.

- `refresh_token` is present when the client holds the `refresh_token` grant.
- `scope` is returned on the code and device exchanges; the refresh answer omits it.
- `id_token` is returned on the code and device exchanges when the granted scope includes `openid`.

Refresh tokens rotate on every use. A client may refresh only tokens of its own families. A reuse
of an already rotated token outside the 30 s grace window kills that family only.

Errors follow RFC 6749 §5.2: `invalid_request`, `invalid_grant`, `unauthorized_client`,
`unsupported_grant_type`, the device poll errors above and the `client_credentials` refusals above are 400; `invalid_client` is 401 (with `WWW-Authenticate: Basic` only
when the request used Basic). A database outage is 503 `temporarily_unavailable`, never
`invalid_grant`.

`/token` and `/device_authorization` share the per-IP sign-in limiter: an empty bucket is 429 `invalid_request` with `Retry-After: 1`, answered before any work, and a token is spent only by a failed `invalid_client` or `invalid_grant`.

## Revocation

`/revoke` takes a refresh token or an access token of the calling client and ends its whole token
family. An unknown token, or another client's, also gets 200 and revokes nothing.

## Tokens

**Access token:** ES256 JWT, header `typ=at+jwt`, 15 minutes (`accountsapi::ACCESS_TTL_MINUTES`).
Claims: `iss`, `sub` (user id), `aud` (the client's audience), `client_id`, `sid` (token
family), `iat`, `exp`, `jti`, `preferred_username` (the user's handle, always present), and
`root_domains` when the client has any.

**Exchanged token** (token exchange for a resource): the claims of the subject token with `aud`,
`root_domains` and `resources` (one entry) taken from authz's answer for the resource's server, and an
`exp` never past the subject token's.

**Service access token** (`client_credentials`): ES256 JWT, header `typ=at+jwt`, 15 minutes. Claims: `iss`,
`sub` and `client_id` (both the client id), `aud` (the resource server's audience as authz answered it),
`iat`, `exp`, `is_service_account: true`, `root_domains` (the server's, absent when it declares none) and
`resources` (one entry, or none on a list-only token). There is no `sid`, `jti`,
`preferred_username` or refresh token.

**ID token:** the same key, header `typ=JWT`, `aud` = `client_id`, the same lifetime. Claims:
`iss`, `sub`, `aud`, `iat`, `exp`, `auth_time`, `nonce` (when the request sent one),
`preferred_username`. Swarog's verifiers refuse it as an access token by its `typ`.

## Verifying a resource server's tokens inside Swarog

The gateway verifies only `swarog`-audience tokens. A module that serves another audience (lorehub) asks
accounts' wire-only `accountsapi::TokenVerifier` (`verify_access_token(token, audiences)`). The caller names
1 to `MAX_VERIFY_AUDIENCES` (8) audiences, never `swarog` (`Invalid`). The answer is the subject, a user or
a client (a token with `is_service_account` is a client's), or no subject for any failed check: signature,
`typ`, issuer, audience, expiry, revocation, or a user or client that no longer exists. Keys, revocations
and the row are read from the store on every call, not from the gateway's 5 s pull; an unreadable store is
`Unavailable`.

## Personal access tokens

A user creates one on the profile page (`accounts.createPat`): access `read` or `write`, all repositories or one
`resource` (a repository's is `urc-<32 hex id>`, `lorehubapi::repository_resource_id`), 1 to 365 days, shown once.
`POST /token` with the token exchange grant, the token as `subject_token` and `subject_token_type`
`urn:swarog:params:oauth:token-type:pat` trades it for an exchanged token whose actions are cut down to its access
and to what its owner holds at that moment.

**The report right.** With `report: true` the token may also report build statuses. It is off when the field is
absent, needs a `resource` naming exactly one repository (else `Invalid`, the wildcard `urc-*` too), and changes
nothing in an exchanged token. A module whose caller sends such a token in the request asks accounts' wire-only
`accountsapi::ReportTokens` (`check_report_token(token, resource_id)`): the answer is the owner's user id, and
`last_used_at` becomes now. An unknown, expired or revoked token, one without the right, one for another resource
(compared exactly) and one of a suspended owner all answer the same `Unauthorized` `REPORT_TOKEN_REFUSED`; an
unreadable store is `Unavailable`. accounts does not say what the owner may do on the repository now: the caller asks
authz.

## Linking a login

`Auth::link` verifies the federated credential first, then `Service::link_identity` refuses an agent
(`Forbidden`: an agent holds no login of its own), so a bad credential answers its own error before the
agent refusal. The Epic callback maps that `Forbidden` to `/?epic=error`. A `guest` credential whose user registered after it was
verified is `Unauthorized`.

## Shop session routes

Sign-in for the shop page, beside the issuer: `modules/accounts/src/web/shop.rs`. The page gets only the access token and
keeps it in memory; the refresh token is the cookie `swarog_shop_refresh` (`HttpOnly`, `SameSite=Strict`,
`Path=/accounts/session`, `Secure` by `ACCOUNTS_COOKIE_SECURE`), which no answer or log repeats.

| Setting | Value |
| --- | --- |
| `ACCOUNTS_SHOP_CLIENT_ID` | The public client the sessions are minted for, with the `password`, `guest` and `refresh_token` grants |
| `ACCOUNTS_SHOP_ORIGINS` | The origins whose pages may call the routes, comma separated, as a browser sends them (`https://shop.example`) |
| `ACCOUNTS_SHOP_BASE_URL` | The shop's address for links, ending in `/`; its origin must be in the list |
| `ACCOUNTS_SHOP_VERIFICATION_MAILS_PER_HOUR` | Optional: how many verification mails the whole deployment sends in an hour, a whole number from 1; 100 when unset |

With none of the first three set the routes do not exist (404). Setting only some of them, or any setting malformed, stops the start. A client that is
missing or lacks a grant does not: sign-in answers 503 and logs the setting. `devctl up monolith` sets the first three for the
`dev-game` client, port 8080 and the Vite dev server's port 5173; a shell value replaces each one, in the split
(`accounts-svc`) too, where nothing sets them by default.

| Route | Body | Answer |
| --- | --- | --- |
| `POST /accounts/session/register` | `email`, `password`, optional `display_name` and `language` (`pl` or `en`) | 200 and the cookie; 400 for any other `language`, `null` and an empty one included; 404 unless `ACCOUNTS_OPEN_REGISTRATION`; 409 for a taken email. A verification mail follows on its own (below) |
| `POST /accounts/session/login` | `email`, `password` | 200 and the cookie; one 401 for an unknown email and a wrong password |
| `POST /accounts/session/guest` | `{}` | 200 and the cookie; the guest lives as long as its cookie, no device secret is given |
| `POST /accounts/session/guest/register` | `email`, `password`, `language` (`pl` or `en`), and the access token as the bearer | 200 and the cookie of a new session of the same user; every refusal leaves the guest and their session as they were (below) |
| `POST /accounts/session/refresh` | `{}` | 200 and the next cookie; 401 clears it: the only answer that means signed out |
| `POST /accounts/session/logout` | `{}` | 204, the session ended and the cookie cleared |
| `POST /accounts/session/password` | `current_password`, `new_password`, and the access token as the bearer | 200 and the cookie of a new session; every other session ends. 400 for a password the rule refuses, 401 for the bearer or a suspended account, 403 for a wrong current password, 409 for an account without a password |
| `POST /accounts/session/password/reset-request` | `email` | 202 with no body, whoever the address belongs to; 400 for an address no mail can go to |
| `POST /accounts/session/password/reset` | `token`, `new_password` | 204 and no session. 400 for a password the rule refuses, which leaves the token usable; 404 for a token that is used, replaced, expired or unknown |
| `POST /accounts/session/email/verification-request` | `{}`, and the access token as the bearer | 202 with no body, also when the address has had its mails. 400 for a profile without a contact email or with one no mail can go to, 401 for the bearer or a suspended account, 403 for an agent, 409 when it is verified already, 429 without `Retry-After` when the account asked 5 times in a day |
| `POST /accounts/session/email/verification` | `token` | 204; needs no bearer, so the link works in any browser. One 404 for every token that verifies nothing |

- A 200 is `{user_id, token, access_expires_in_secs}`; an error is the operations' `{status, err}`.
- A request needs one `Origin` from the list and the header `X-Swarog-Session: 1` (else 403), and
  `Content-Type: application/json` (else 415). No route answers a CORS preflight.
- A password a person chooses, here and in the `register` operation, has at least 10 characters with an upper case letter, a
  lower case letter and a digit, and is not the email. Sign-in never checks this, so an older password keeps working, and
  neither does the password an operator's Create account or Reset password generates.
- The routes share the hosted pages' per-IP bucket (429, `Retry-After: 1`). `refresh` and `logout` spend it only for a cookie
  that names no live session.
- Two refreshes of one cookie within 30 seconds get the same successor; a later reuse ends the session.
- A new sign-in ends the session the browser held. The page finds its own session in `listSessions` by the `sid` of its
  access token.
- No answer of the password routes clears the cookie; after a reset `refresh` does, since the session is over.
- Without a `display_name` the public name is `customer:<random>`; one that contains the email, that shows as blank, or that has a
  control or invisible character other than the emoji joiner (U+200D), is refused. Joiners, variation selectors, fillers and
  tag characters inside a name do not hide the email or count as text.
- A `language` is saved in the new account's customer profile and is the verification mail's; without one the profile has none.

### A guest registers

`POST /accounts/session/guest/register` (`Service::register_guest`) makes a signed-in guest an account and keeps the user id, so
all that hangs on it stays. In one transaction the guest identities, the personal access tokens, the one-time tokens and every
session end, the password identity and a new session are made, and `user.promoted` with `to_provider` `password` is appended. The
profile takes the email and the language; the other fields and the handle stay. An email the guest had confirmed as their contact
stays confirmed; for any other a verification mail follows as after a registration.

| Status | `err` begins with | Meaning |
| --- | --- | --- |
| 400 | `password` | The rule refuses the password |
| 400 | `not an email address`, `unknown language`, `malformed body` | The form |
| 401 | `not signed in` | The access token is dead or its user is deleted |
| 401 | `accounts: account suspended` | |
| 404 | `registration is not enabled` | `ACCOUNTS_OPEN_REGISTRATION` is off |
| 409 | `email already registered` | Another account signs in with it |
| 409 | `not a guest any more` | The user registered or linked a login meanwhile |
| 429 | `too many requests` | The per-IP bucket, with `Retry-After: 1` |
| 503 | `sign-in is unavailable`, `try again` | The shop's client is set up wrong, or the token could not be checked |

A server without the route answers 404 too, but not with a `{status, err}` body: an empty one from accounts, the text `not found`
from the gateway.

- Lock order: the user's advisory lock (as a link and a deletion), the client row, the user row, the user's rows. A password
  change, a reset, a suspension and every sign-in take those rows in the same order.
- An access token from before is refused by accounts at once and by the gateway from its next pull of the token state. Until then it
  can still act, as after a password change, but leave nothing behind that outlives it: for `accountsapi::TOKEN_STATE_MAX_AGE` (60 s)
  after every session of a user ended, linking a login, creating a personal access token, and enabling an agent or issuing it a
  session answer 503 with `try again` (`Service::allow_lasting_tx`). A gateway passes on the user and not the token, so a session made
  after the change waits too. The end of a single session does not count.
- A device secret whose guest registered is a 401 and never makes a user, also when it was verified just before.
- A guest who has an account signs in with `POST /accounts/session/login` instead. That ends the guest's session and moves nothing to
  the account; a refusal leaves the cookie and the guest as they were. The shop's page refreshes before every login, since the login ends
  whatever session the browser holds, and sends nothing while nobody says who is there or when it finds a session it did not show. After
  a guest's lost answer it refreshes again to see whose session it holds (`session.login`).

### Reset by mail

- The link in the mail is `<ACCOUNTS_SHOP_BASE_URL>#/reset?token=<43 characters>`, for example
  `https://shop.example/kovan/#/reset?token=...`: the shop's hash route `/reset`, so the token is in the fragment and reaches
  no server log. `shop_link` (`modules/accounts/src/account_mail.rs`) builds it for any page.
- A token lives 30 minutes and works once. A newer one, a password change and an operator's reset end it. Completing a reset
  ends every session and verifies the contact email if the mail went to it.
- The request is answered before its work starts, so neither the answer nor its time tells whether the address has an account.
  The work counts the address, stores the token (`accounts.one_time_tokens`, a digest) and appends `mail.send_requested` in one
  transaction. Only an account that signs in with that email and a password, and is not suspended, gets a mail.
- One address may be asked for 3 mails in 30 minutes, resets and verifications together, known or not
  (`accounts.address_quotas`, a digest of the address). A verification is sent only as one of the first 2, so the last place
  is always a reset's and nobody can lock an owner out of theirs by asking for verifications. A request over that is answered alike and sends nothing. `accounts-sessions-prune` removes old tokens, and counts older than a day.
- The mail is plain text in the profile's language, English when none is set.
- The deployment needs the `mail` module (`profile-shop` has it, `mail-svc` in a split). When no module reads the command,
  the answer stays the same and nothing is sent: every counted request logs an error and adds to `accounts_mail_unread_total`. With `mail`
  but no `MAIL_PROVIDER`, `/readyz` is red.

### Email verification by mail

- The link in the mail is `<ACCOUNTS_SHOP_BASE_URL>#/verify?token=<43 characters>`, for example
  `https://shop.example/kovan/#/verify?token=...`: the hash route `/verify`, whose page posts the token.
- The shop's `register` and `guest/register` routes send one after the account exists, and a signed-in customer asks for one. The registration
  neither waits for the mail nor fails with it. The `register` operation, which other hosts use, sends none.
- A token lives 24 hours and works once. A newer one ends it, and so does every write of the password: a customer who changes
  or resets the password before opening the link asks for a new mail, unless the reset verified the address itself.
- It verifies the address only while that is still the contact email of the profile, also when the profile has no row yet.
- Any customer may verify the contact email of their profile, a guest included. It proves who reads the mailbox and nothing
  else: the address does not become a sign-in email, and another account that signs in with it is neither told nor changed.
- The limit per address, the mail's language and a deployment without `mail` are as for a reset. Two more limits bound only
  verifications, so a reset is never blocked by them. Their counts are in `accounts.address_quotas` too, under digests of
  their own kind.
  - One account may ask 5 times in a day, its registration included, whatever the addresses. Every accepted request counts,
    also one whose mail another limit stops, so the 429 (`too many verification mails for this account today`) says nothing
    about the address.
  - The deployment sends `ACCOUNTS_SHOP_VERIFICATION_MAILS_PER_HOUR` in an hour. Over it the answer stays 202, nothing is sent,
    the address is not counted and an older link keeps working; each such mail logs a warning and adds to
    `accounts_verification_mail_limited_total`.

## Customer profile

`GET` and `POST /accounts/customer-profile` (`accountsapi::CustomerProfile`, table `accounts.customer_profiles`) read and
replace the caller's own contact email, first and last name, phone and language (`pl` or `en`). A field that was never set is
empty, an account without a row included.

- An account that signs in with an email has that one as its contact email (the oldest of several) and cannot change it here:
  `contact_email_read_only`. Any other account, a guest or one made through Google, sets its own, which is not
  verified until a mailed link proves it. A new address must be one that mail can be sent to (`shared/email-address`).
- An account made with a sign-in address that rule refuses still signs in with it and sets its own contact email like a guest. A
  saved contact email the rule refuses stays until it is changed.
- `contact_email_verified_at` is the time the owner proved the address; a changed address loses it.
- A body without `details`, a control character and one that is invisible or changes the text direction are a 400.
- An agent has no profile (403). Deleting the account deletes the row.
- These are personal data: only the owner reads them, and no event, log or directory answer carries them. The one exception is the
  wire-only `accountsapi::Contacts` (`contact_of(user_id)`), for a module about to mail the user: the contact email, whether it is
  verified, the language and whether the user is a guest (missing from an older process: not known), or `NoAddress` for a user without one, a suspended or deleted account and an agent. Any error, the
  `NotFound` of an accounts process that does not know the call included, says nothing about the user: ask again later.
- `dev-key-storefront` reaches the public catalogue, these two operations, `me`, the list and end of sessions and the two steps of
  account deletion. A live storefront role needs the same list.

## Relying parties outside Swarog (Lore)

loreserver verifies access tokens itself against the JWKS.

- Set `jwt_typ = ["at+jwt"]` in its OIDC settings, so an ID token can never pass as an access
  token.
- loreserver does not pull Swarog's revocations. A revoked Lore-audience token stays valid there
  until its `exp`, at most 15 minutes. The same holds for a service token after its client is deleted: the
  delete purges the client's grants and stops new tokens, but loreserver honours a token already minted
  until its `exp`. Inside Swarog lorehub asks `TokenVerifier` on every call, which sees a revocation or a
  deleted user or client on the next call; the gateway's 5 s `token_state` pull covers only
  `swarog`-audience tokens. Setup: [lorehub.md](lorehub.md).
