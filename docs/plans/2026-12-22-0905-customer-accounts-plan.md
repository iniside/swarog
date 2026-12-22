# Customer accounts in the shop: sign-in, profile, addresses and password reset
Version: 6

Priority: next
Area: store

## Context

Owner, 2026-12-22: "narazie jak konczysz plan czy cos z roadmapy zaczynaj kolejny po prostu. a potem zrobimy jeden zbiorczy
test wszystkiego". This opens the milestone Shop 2: SWG-578, SWG-579, SWG-593 and SWG-583.
The owner did not see this plan before the work started; see **Chosen without the owner** and **Waits for the owner**.

Outcome: a customer registers and signs in on the KOVAN pages, stays signed in, edits the profile and saved addresses, changes or
resets the password, sees and ends sessions and deletes the account. A guest gets an identity a later checkout can use.

Excluded: mail about orders (SWG-580, its own plan), notification preferences (SWG-581), the contact form (SWG-582), Google
sign-in in the shop, changing the email, turning a guest into a password account, company and VAT id on an address (needs an
`ALTER`), marketing consent, loyalty, and the cart, checkout and order pages (Shop 3 and 4).

### What exists

- `accounts` has registration (off unless `ACCOUNTS_OPEN_REGISTRATION`), password and guest login, rotating refresh tokens (30 days,
  30 s of reuse grace), sessions to list and revoke, and deletion in two steps. An operator can reset a password; that ends every
  session. The email is only the subject of a password identity. There is no verified flag, name, phone or language.
- The storefront key allows the public catalogue only. The login operation has no limit per IP; the hosted OIDC pages do, and they
  carry cookie and login-CSRF code. The gateway reads credentials from headers and passes `/accounts/oidc` through.
- `shipping` keeps one address per order and checks addresses; no event carries one. `user.deleted` already purges it.
- `mail` sends plain text from a durable command. Nothing uses it, and `profile-shop` does not include it.
- The mock has every page. Its account pages import modules the live build forbids, and its reset call has no token.

## Decisions

- **D1 The refresh token stays out of reach of scripts.** The shop shares its origin with `/admin`. New routes of `accounts`
  under `/accounts/session` do register, sign in, guest, refresh and sign out. They set the refresh token as an HttpOnly,
  SameSite=Strict cookie limited to that path, and answer only the access token, which the page keeps in memory. No answer or log
  carries the refresh token. `Secure` follows `ACCOUNTS_COOKIE_SECURE`, as for every accounts cookie.
- **D1a The routes are off by default.** They exist only when the deployment names a shop client id, its allowed origins and the shop's
  base URL for links. Unset means 404, which is the state of the LoreHub host; a partial or malformed setting stops the start. The
  client is public, with the password, guest and refresh grants; the server picks it, and the page never sends it. A local shop
  started by `devctl` gets the settings, the dev server's origin included, and the client the `accounts` dev seed already makes.
- **D2 The routes guard themselves.** Each is a POST that needs a JSON body, an `Origin` from the configured list and a fixed header a
  cross-site form cannot send. Origins and link addresses come from configuration, never from a request header. They share the hosted
  pages' limiter per IP; refresh charges it only on failure, as `/token` does. Unknown email and wrong password answer alike, in like
  time. They live in `accounts`, not in `demos/shop`, so the split has them; the gateway passes the path through as it does OIDC.
- **D3 The routes reuse the operations.** They call the same functions as login, register, guest and refresh; there is no second
  token store. Two tabs refreshing at once stay signed in: the page takes a lock, and the existing grace covers the rest.
- **D3a Sessions say what they are.** A session made by the routes records browser and address as the hosted pages do, and the list
  of sessions marks the caller's own: the page compares the session id in its access token with the list.
- **D4 A profile table in `accounts`**, one row per user: contact email with the time it was verified, first and last name, phone,
  language. A missing row reads as empty, so accounts made earlier or by an operator need no write. The contact email of a password
  account is its sign-in email, the oldest one when it has several and only when it is an email; it is read-only. A guest may set and
  change one, which proves nothing about who owns it. Registration in the shop never uses the email as the public name.
- **D5 One-time tokens by mail.** Verification and reset tokens are random, stored as a hash, used once and bound to user, purpose and
  email. A reset lives 30 minutes, a verification 24 hours; the existing session prune removes old ones. The link carries the token
  in the fragment, so no server log or referrer has it. A new token of a purpose ends the older one. Every write of a password
  hash, the operator's included, ends all of the user's tokens in the same transaction, after the user row lock. The mail
  body with the link stays readable in the event log and the outbox, a risk `mail` already records; the short life bounds it.
- **D6 A reset request tells nothing.** The answer is the same for an unknown address, a guest, an account without a password and a limited
  request, and it does not wait on work only a real account causes. A limit per address in the database counts every address,
  known or not, and covers verification mail too, so nobody can flood an inbox. Completing a reset ends every session and
  marks the email verified.
- **D6a Password routes sit under `/accounts/session`** with the guards of D2: change, reset request, reset completion and email
  confirmation. A change also needs the bearer and the current password, checks under the user row lock that the hash is still the
  one it verified, ends every session and sets the cookie of a new one.
- **D7 The password rule is the server's**: at least 10 characters with upper case, lower case and a digit, not the email. It covers
  passwords a person chooses, when they are set, never at sign-in, so older passwords keep working. Passwords the server issues are exempt.
- **D8 The address book belongs to `shipping`**, in its own table: up to 10 addresses per user, a label and one default. It uses the
  existing address check and user lock, refuses a purged user as `set_address` does, and the purge on `user.deleted` gains a delete
  for it. An order keeps its own copy; editing the book never changes an order.
- **D9 The storefront key gains only operations that act on the signed-in user**: own profile, sessions, deletion and addresses. Its
  test pins the list and that each new one needs a user. The `dev-client` role stays as it is, its policy is at the size limit; the
  new operations join its list of exclusions.
- **D10 Live pages are new**, under `UILayout/shop/src/live/account/` with their own texts, drawn like the mock. They leave out what D4
  and the exclusions leave out. An answer 401 refreshes once and repeats the call once. Only a 401 from refresh signs out, and
  sign-in returns to the same page; a password change takes the same page lock as refresh; 429, 5xx and a timeout keep the session and offer a retry. The catalogue stays usable signed
  out, and also when `accounts` does not answer.

### Chosen without the owner

D1 instead of tokens in `localStorage`; the password rule of the mock; a verified email is not needed to use the account; plain-text
mail in Polish or English by the profile's language; registration still says that an email is taken, as it does today.

### Waits for the owner

- Decided 2026-12-22, "tak, mozesz ten modul zrobic nawet ogolny i tak bedzie potrzebny przy innych systemach": `mail` joins
  `profile-shop`, and it stays general. The sender writes subject and body in the reader's language; `mail` learns nothing about the
  shop, accounts or tokens. What a second sender would need too belongs in `mail`, what only one needs stays with the sender.
- Whether guests may buy, and whether an order needs a verified email, is decided before Shop 3; nothing here depends on it.
- On the live host: open registration, the shop client and the settings of D1a, the new storefront policy, the mail settings, an SMTP
  account and DNS records.

## Invariants

1. No script, log, event or answer ever holds a refresh token of a session made by the new routes.
2. A one-time token works once, for one purpose and user, and not after a newer one, a reset or a password change.
3. Nothing but registration tells whether an email has an account: no answer, time or limit.
4. A customer reads and changes only their own profile, sessions and addresses; the user id comes from the bearer.
5. Deleting an account removes the profile, tokens and saved addresses.
6. New tables, indexes and functions only.
7. A deployment without the settings of D1a serves none of the new routes.

## Steps

### Step 1 (SWG-748): Session routes for the browser [core-implementer, opus, medium]

D1-D3a, the gateway path and the local shop's client. Tests: invariant 7, a partial setting, a foreign or missing `Origin`, a form
body, the limiter, cookie attributes, two refreshes at once, reuse after the grace, sign-out, a revoked session, registration
switched off, and invariant 1 over answers and logs.

Done when the `accounts` and `gateway` tests and `archcheck` pass.

### Step 2 (SWG-749): Customer profile and the storefront policy [core-implementer, opus, medium]

D4 and D9 without addresses. Tests: a guest, an account older than the table, one made by an operator, one with two password
identities, limits and control characters, another user's bearer, deletion, and the pinned list of the key.

Done when the `accounts` and `apikeys` tests, `conformancecheck` and `archcheck` pass.

### Step 3 (SWG-750): Password rule and password change [core-implementer, opus, medium]

D7 and the change of D6a, after step 1. It updates every caller that registers with a weaker password: `tools/demoseed`, the
`splitproof` fixtures, `cmd/server/tests` and the `accounts` tests. Tests: an old weak password at sign-in, an issued password without a
digit, a wrong current password, and a change beside a refresh, a sign-in and an operator reset.

Done when the `accounts` and `demoseed` tests, `conformancecheck` and `archcheck` pass, and `splitproof` and the `server` tests compile.

### Step 4 (SWG-751): Address book [core-implementer, opus, medium]

D8 and its operations in the storefront policy, after step 2. Tests: the limit under two calls at once, one default always, another
user's address, purge on `user.deleted` beside a save, and an order that keeps its address.

Done when the `shipping` and `apikeys` tests, `conformancecheck` and `archcheck` pass.

### Step 5 (SWG-752): Sign in, register and the account frame in the live app [core-implementer, sonnet, medium]

D10 for sign-in, registration, sign-out and the header, on steps 1 and 2 and after SWG-725, which edits the same folder. The dev server
proxies `/accounts`. Tests: 401 with a good and a failed refresh, 429 and 503 from refresh, two tabs, reload, sign-out in another
tab, return to the page asked for, and a catalogue with `accounts` down.

Done when typecheck, `npm test` and both builds pass and the flow works in a browser on a local shop.

### Step 6 (SWG-753): Account pages in the live app [core-implementer, sonnet, medium]

Profile, addresses and the account navigation, on steps 2 to 5, in both languages, with loading, empty and error states, and the fixes the
review of step 5 asked for. The dev server proxies `/shipping`; the served page sends protective headers. Sessions, password and
deletion are step 6b.

Done when typecheck, `npm test` and both builds pass and the pages work in a browser on a local shop.

### Step 6b (SWG-760): Sessions, password and deletion in the live app [core-implementer, sonnet, medium]

The rest of step 6, on its merge: the list of sessions with the caller's own marked and revoked ones gone, the password change of D6a under the
page lock, and the two-step deletion with a warning that says what is lost and what is kept. Tests: a wrong current password, an account
without a password, too many tries, a second tab during a change, ending the own session, and a deletion ticket that ran out.

Done when typecheck, `npm test` and both builds pass and the pages work in a browser on a local shop.

### Step 7 (SWG-754): One-time tokens and password reset [core-implementer, opus, medium]

D5 and D6 for the reset, and `mail` in `profile-shop`, after step 3; `mail` itself stays general. Tests: invariants 2 and 3, a limited and an unknown
address, an expired token, two completions at once, an operator reset, a sign-in, a refresh and a deletion beside a
completion, and a mail command that is written only when the token is.

Done when the `accounts` and `mail` tests, `conformancecheck` and `archcheck` pass.

### Step 8 (SWG-755): Email verification [core-implementer, opus, medium]

The verification of D5, sent by the shop's registration route and on request, on step 7. Tests: a guest who changes the address after the mail went
out, a used and an expired token, and the shared limit per address.

Done when the `accounts` tests, `conformancecheck` and `archcheck` pass.

### Step 8b (SWG-763): Bounds on verification mail and the language of a registration [core-implementer, opus, medium]

A limit per address does not stop one sender with many addresses, plus-addresses of one mailbox included. Verification mails get two more
bounds, counted in the database: per asking account, 5 a day, and for the whole deployment, a number per hour from a setting with a safe
default. Resets count toward neither, so nobody can block them this way. An account that asks for itself learns that its own limit is used
up; the deployment's bound answers 202 as before and is shown to the operator by a log line and a counter. The shop's registration route
takes an optional `language`, stores it in the new profile and writes the mail in it; an unknown value is refused.

Tests: many addresses from one account, many new accounts, two requests at once at each bound, a reset while both are used up, pruning of
the counts, registration in both languages and without one.

Done when the `accounts` tests, `conformancecheck` and `archcheck` pass.

### Step 9 (SWG-756): Reset and verification pages in the live app [core-implementer, sonnet, medium]

Ask for a reset, set a new password from the link, confirm the email. The token leaves the address bar at once.

Done when typecheck, `npm test` and both builds pass and a link from the local mail outbox works in a browser.

### Step 10 (SWG-757): Split proof and goldens [test-author, opus, medium]

A `splitproof` check: register, refresh by cookie, save an address and delete the account through gateway-svc. Goldens and docs for this
plan. The proof fleet sets D1a on `accounts-svc`. Part of the owner's shared test run at the end.

Done when splitproof and the full verify are green.
