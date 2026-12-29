# Feature tracker — closing the gaps from the BaaS analysis

**Last update: 2026-12-29**

**Living document, updated in place** (no date prefix in the filename — it is the
current state, not a dated snapshot; the date above moves instead). Source of the
feature list:
[docs/reference/game-backend-feature-gaps.md](../reference/game-backend-feature-gaps.md)
(analysis 2026-07-22). That doc is the *analysis* and is frozen; this doc is the
*tracker* and moves.

Tracker opened: 2026-07-28.

## How to use this

- **Bump "Last update" at the top on every edit** — `YYYY-MM-DD-HHMM`, the same stamp
  format the repo's plan/status filenames use.
- One row per feature from the gap matrix. **Never delete a row** — flip its status.
- When a feature lands, set status ✅, fill **Module(s)** with the real crate names and
  **Landed** with the commit sha + date.
- A feature is ✅ only when it works in **both topologies** (monolith + split) and has a
  named `tools/splitproof` assertion — monolith-only is not done
  ([[never-monolith-only-features]]).
- Partial (⚠️) rows link the topic's `docs/todo/<topic>.md` for what is missing, not
  just "partial".
- This tracker holds feature-level status; item-level work (bugs, known limits, owner
  checks) lives in `docs/todo/<topic>.md`. A new feature discovered during
  implementation is appended to the matrix with a `(added YYYY-MM-DD)` note in Notes —
  the gap analysis is not re-run. An item-level gap found during work follows
  **Leftovers for owner** and is written to `docs/todo`, not here.

Status legend: ✅ done · 🚧 in progress · 📝 planned (plan doc exists) · ⚠️ partial ·
❌ not started · ⛔ decided against (link the decision).

---

## Agreed sequence (decided 2026-07-28)

Rationale in the decision notes below; the order deviates from the gap doc's own
"suggested reading order" deliberately.

| # | Feature | Status | Plan doc |
|:-:|---|:--:|---|
| 1 | Virtual currency wallet + ledger | ✅ | [2026-07-28-2125-wallet-module-plan.md](../plans/2026-07-28-2125-wallet-module-plan.md) |
| 2a | Federated-provider seam + Google OIDC + guest/device | ✅ | [2026-07-30-2230-accounts-federated-providers-plan.md](../plans/2026-07-30-2230-accounts-federated-providers-plan.md) |
| 2b | Apple OIDC + identity link/unlink | ❌ | — |
| 3a | Notifications: in-app user inbox | ✅ | [2026-08-31-0032-notifications-inbox-3a-plan.md](../plans/2026-08-31-0032-notifications-inbox-3a-plan.md) |
| 3b | Outbound email channel | ✅ | [2026-08-31-1650-mail-outbound-channel-3b-plan.md](../plans/2026-08-31-1650-mail-outbound-channel-3b-plan.md) |
| 3c | Push notifications (FCM/APNs) | ❌ | — |
| 4 | Self-registration promoted to production (email verify, password reset) | ❌ | — |
| 5 | Leaderboard seasons / reset / rotation | ❌ | — |
| 6 | Steam auth (ticket verifier) | ❌ | — |
| 7 | Store + IAP receipt validation | ❌ | — |
| 8 | Real-time push hub (`GET /push` WebSocket) | ✅ | [2026-09-03-2022-push-hub-websocket-plan.md](../plans/2026-09-03-2022-push-hub-websocket-plan.md); multiplexed invoke + hub lanes: [2026-09-28-2212-push-multiplex-invoke-and-party-plan.md](../plans/2026-09-28-2212-push-multiplex-invoke-and-party-plan.md) (Steps 1-5; its first hub, `party`: see Parties row); split ordering + liveness: [2026-10-21-2027-push-routing-ordering-and-liveness-plan.md](../plans/2026-10-21-2027-push-routing-ordering-and-liveness-plan.md) |

**Why this order (not the gap doc's):**

- **Wallet first** — it is the dependency floor for store, IAP, tournaments, battle
  pass, and *rewarded* leaderboard seasons. Textbook fit for the transactional model
  (balances + append-only ledger in its own schema, `WalletWriter` sync capability,
  `wallet.changed` durable event). Nothing new in the plumbing.
- **OIDC providers before Steam** — `OidcVerifier::new(jwks_url, issuer, audiences)`
  (`modules/accounts/src/oidc.rs`) is already provider-generic, so Google/Apple are
  configuration + Apple's signed-JWT client secret. Guest/device is a provider row with
  no verifier. Steam needs its own ticket verifier and outbound HTTP to Valve — separate
  rollout, separate error model.
- **#2 split into 2a/2b (decided 2026-07-30)** — the original single row bundled four
  items with unrelated risk profiles. 2a carries the *seam* plus the two cheap providers;
  2b carries the only real cryptography (Apple's ES256 client-secret JWT) and the only
  real policy work (link/unlink). Splitting keeps the public HTTP shape decision (below)
  in one rollout instead of hostage to Apple's key handling.
- **Notifications before self-registration** — self-registration needs email
  verification and password reset, and this backend has **no outbound mail channel at
  all**. That cost is not priced in the gap doc. Notifications is the place that channel
  belongs, and it independently unblocks friend invites, rewards, and moderation
  messages.
- **Seasons after wallet, not first** — the gap doc ranks seasons #1 as the cheapest
  "toy vs. real" tell, but seasons without rewards are half a feature. After wallet they
  cost the same and ship complete.
- **#3 split into 3a/3b/3c (decided 2026-08-31)** — the original single row bundled three
  items with unrelated risk profiles. 3a is durable-plane consumer work (a new fortress
  fanning inbox rows in from existing events); 3b is outbound I/O to the world with
  operator secrets and a different error model, and the hard prerequisite for #4; 3c is a
  third-party push transport. Splitting keeps 3a's plan from being hostage to the mail
  provider decision.

### Open decisions — settled by seq #2a (landed 2026-08-30)

These were the questions a plan for #2 could not leave to implementation; recorded
here so the sequence row stayed a one-liner while they were still open. All four are
now resolved — see the Identity & accounts table below for the landed shape.

1. **Per-provider method vs. one federated op.** Today the contract is a method per
   provider: `login_epic(id_token)` (`api/accounts/api/src/lib.rs:93`), with
   `Error::unavailable("epic provider not configured")` decided inside the service
   (`modules/accounts/src/lib.rs:476`). Adding Google and Apple this way copies that
   method three times, and Steam (seq #6) makes a fourth — a feature added by *editing*
   existing code, against the repo's Open/Closed-by-new-code rule. The alternative is one
   `login_federated(provider, credential)` op over an in-module verifier registry, so a
   later provider is new code, not another arm of a match. This is a #2a decision, not a
   #2b one: it changes the public HTTP surface, which is pinned by the `public-api`
   baseline and the contract-golden stage, so reversing it later is a contract migration.
   The store layer needs nothing either way — `accounts.identities` and
   `Store::link_identity` (`modules/accounts/src/store.rs:182`) are already
   provider-generic.
   **Settled:** one federated op, `login_federated(provider, credential)` — `login_epic`
   is gone.
2. **link/unlink policy.** Three rules the ops cannot infer: (a) unlinking the *last*
   identity — refused, or does it orphan the user; (b) linking an identity already
   bound to another user — `Conflict` (409), or an account merge (merge is its own
   feature, and post-wallet it means merging *balances* — never the default); (c) whether
   linking/unlinking emits a durable `user.identity-linked` event (audit has no sink for
   one today, and its 7 ledger topics are enumerated in `modules/audit`).
   **Settled for link, deferred for unlink:** `POST /accounts/link` ships — a foreign
   identity is (b) `Conflict` (409), no merge; no `user.identity-linked` event, since
   (c) linking now emits durable `user.promoted` instead when it's a guest's first
   non-guest identity. (a) unlink itself does not exist yet — carried to seq #2b. Audit
   is 8 ledger topics as of this rollout (`user.promoted` joined the set), not 7.
3. **Guest/device × the wallet starter grant.** Wallet (seq #1) grants currency on
   `user.registered`. Anonymous accounts-on-demand make every dial a free grant, so #2a
   must state the mitigation explicitly (throttled guest registration, or the grant firing
   only on promotion to a real provider). Neither feature has this hole alone; the
   combination creates it.
   **Settled:** the starter grant moved onto `user.promoted` (plus non-guest
   `user.registered`) — a guest is granted only once it gains a real identity, never on
   guest creation itself.
4. **Session/refresh model stops being deferrable.** The "Session + refresh-token model"
   row below is ⚠️ on its own merits, but guest/device makes the opaque 30-day session the
   *only* device identity — losing it loses the account. Either pin the decision to #2a or
   defer it deliberately with a reason; do not let it slide by omission.
   **Settled:** pinned to #2a — 60-minute access tokens plus rotating 30-day refresh-token
   families, reuse detection, a 30s grace window, and family-scoped revocation.

---

## Identity & accounts

| Feature | Status | Module(s) | Landed | Notes |
|---|:--:|---|---|---|
| Multi-provider auth (Steam/Apple/Google/Facebook/console) | ⚠️ | accounts | 2026-08-30 | Epic + Google OIDC, guest/device, dev password. One wire shape for all of them — `login_federated(provider, credential)` over a verifier registry; `login_epic` is gone. Seq #2a landed; #2b (Apple), #6 (Steam) remain — each is a new verifier, not a new op. Facebook and console: [docs/todo/accounts.md](../todo/accounts.md). |
| Anonymous / guest / device auth | ✅ | accounts | 2026-08-30 | `POST /accounts/guest` mints a user + a show-once device ticket; replayed through `login_federated("guest", …)`. Open decision 3 resolved by moving the wallet starter grant onto `user.promoted` — a guest is granted only when it gains a real identity. |
| Account linking / unlinking | ⚠️ | accounts | 2026-08-30 | `POST /accounts/link` ships (verified credential → identity attached to the caller's user; a foreign identity is 409, no merge). **Unlink is still missing** — seq #2b. |
| Session + refresh-token model | ✅ | accounts | 2026-08-30 | 15-minute ES256 JWT access tokens, verified at the gateway against an `accounts.token_state` snapshot pulled every 5 s, + rotating 30-day refresh-token families: reuse detection, a 30s grace window for a lost response, family-scoped revocation (never all the user's devices), and a hard family life a rotation cannot extend. Open decision 4 resolved inside #2a. |
| Self-registration (production-grade) | ⚠️ | accounts | — | `POST /accounts/register` + `/accounts/login` exist (`api/accounts/api/src/lib.rs:79,85`, argon2id) but gated behind `ACCOUNTS_OPEN_REGISTRATION` (default OFF). Missing: email verification, password reset, per-IP/per-account throttling, password policy, email-as-identity uniqueness, **and an outbound mail channel**. Seq #4, depends on #3b. |
| Account self-delete + GDPR export | ⚠️ | accounts | `79cf52d`..`0cc58bf`, 2026-09-10 | Self-delete ships: `begin_delete`/`delete_account`, a fan-out purge over `user.deleted` into `characters`/`inventory`/`friends`/`groups`/`notifications`/`wallet`/`storage`/`authz`/`review`/`tracker` (ten purge modules, twelve module consumers plus `audit`; `party` and `lorehub` purge in the delivery tx behind a permanent tombstone), five-minute `user-purge` sweeps. **GDPR export does not exist** ([docs/todo/accounts.md](../todo/accounts.md)). Open purge gaps: [docs/todo/account-deletion.md](../todo/account-deletion.md), [docs/todo/groups.md](../todo/groups.md). Purge runs on a five-minute schedule, not immediately, and capped sweeps can need multiple fires to clear a backlog. |
| User metadata / profile (display name, avatar, lang) | ⚠️ | accounts | `922cc63`, 2026-09-06 | Handles landed as part of P0#4 (friends): `accounts.users` gained a `discriminator` + a unique index on `(lower(display_name), discriminator)`, and `MeView` carries the caller's own `handle` (`Name#1234`). Discovery of another user is wire-only (`accountsapi::Directory`), never front-door. Remaining profile fields: [docs/todo/accounts.md](../todo/accounts.md). |
| Account merge across identities | ❌ | accounts | — | (added 2026-10-23) Merging accounts post-wallet means merging balances and is its own feature; a foreign identity on link is a 409 today. Source: the seq #2a known-gaps note below. |
| Google and Apple browser-redirect OAuth | ⚠️ | accounts | 2026-11-26 | (added 2026-10-23) Google is done: the hosted login page's `POST /accounts/oidc/google` and `GET /accounts/oidc/google/callback`, live when `GOOGLE_CLIENT_SECRET` is set (scope `openid`; `GOOGLE_OAUTH_CLIENT_ID`, `GOOGLE_REDIRECT_URI`, `GOOGLE_AUTHORIZE_URL`, `GOOGLE_TOKEN_URL` alongside `GOOGLE_CLIENT_IDS`/`GOOGLE_JWKS_URL`). Apple is open. Source: [plan](../plans/2026-11-26-1123-google-browser-login-plan.md). |
| OIDC issuer: signing keys, discovery, JWKS | ⚠️ | accounts | 2026-11-26 | (added 2026-11-26) Lore roadmap Step 2, [plan](../plans/2026-11-26-1415-oidc-signing-keys-plan.md). ES256 keys in `accounts.signing_keys`, private keys sealed with AES-256-GCM under the required `ACCOUNTS_SIGNING_KEK`; boot guarantees one active key. `GET /accounts/oidc/.well-known/openid-configuration` (only `issuer` and `jwks_uri`) and `GET /accounts/oidc/jwks` (60 s cache, DB error 503); issuer from `ACCOUNTS_OIDC_ISSUER`, default `accountsapi::DEFAULT_OIDC_ISSUER`. Proven by `[SK1]`-`[SK4]` (split, incl. a restart keeping the kid) and `[SK1m]`-`[SK3m]`. No token is signed yet (roadmap Step 3); key and KEK rotation: [docs/todo/accounts.md](../todo/accounts.md). |
| OIDC `client_credentials` (service clients) | ⚠️ | accounts, authz, lorehub | 2026-11-30 | (added 2026-11-30) Lore roadmap Step 5d, [plan](../plans/2026-11-29-1950-service-client-credentials-plan.md). A confidential client holding `client_credentials` gets a 15-minute `is_service_account` access token, no refresh token, its `resources` from authz for the client principal (the `urc-*` wildcard from the client's global role, or one repository with `resource`); a per-client default audience stands in for a request that names none. Deleting a client emits durable `client.deleted` and authz purges its grants. Split proof `[CC1]`-`[CC4]` and monolith twins landed; two of the plan's red runs are still open. Personal access tokens: roadmap Step 12; Lore's own client id and secret: roadmap Step 8. [Reference](../reference/accounts-oidc.md). |
| MFA for user accounts | ❌ | accounts | — | (added 2026-10-23) Absent per [baas-feature-gap-matrix.md](../reference/baas-feature-gap-matrix.md). |
| Resource authorization (kinds, roles, grants) | ⚠️ | authz, authzapi, authzrpc, authz-svc | 2026-11-28 | Module served over the internal edge only: `AuthzCatalog`, `AuthzWrite`, `AuthzQuery`; deleted users' and clients' grants purged on the `user-purge` schedule; a principal is a user or a service client (`audience_access` answers for a server's wildcard). Operator page (roadmap 5a admin bullet, done): `Access control` in the Platform nav, a kinds table plus per-kind Roles, Global, Grants and Effective tabs with role, creator-role, global-role and grant writes (`modules/authz/src/admin.rs`, `admin_tests.rs`). Proven in split-proof (`[AZ1e]`-`[AZ4e]`, purge `[DL15]`, the admin page in `tools/splitproof/src/authz_admin_checks.rs`) and by the in-process wire tests in `modules/authz/src/wire_tests.rs`. Open gaps: [docs/todo/authz.md](../todo/authz.md). |
| Ban / moderation / trust | ❌ | accounts + admin | — | P1#12. Ban state gates session verify; admin page via extension points. |
| Agent accounts (parent → agent) | ✅ | accounts, tracker | [2026-12-12-1915-agent-accounts-plan.md](../plans/2026-12-12-1915-agent-accounts-plan.md) | (added 2026-12-11; landed 2026-12-12) A parent creates, lists, disables, enables and deletes its agents (`accounts.agents`, cap 32) and issues their sessions; suspension (`accounts.suspensions`: an operator's row, or a parent's that covers its agents) refuses every mint and cuts live tokens; deleting a parent deletes its agents (one `user.deleted` each). The tracker reads `accountsapi::Agents::parents_of`, so an agent's `on_behalf_of`, `claimed_for` and `decided_by` name its parent. A human may approve their own agent's merge request, an account never its own. The Lore portal's My agents page (`GET /agents`, [lore-portal](../reference/lore-portal.md)) does all but issue sessions (the CLI's `agent session`). Not done: hierarchical permissions, per-session attribution ([accounts todo](../todo/accounts.md)). Goldens and split proof landed in F1.14 (`[AG3]`–`[AG4]`, `[TR3]`/`[TR4]`/`[TR8]`). Prerequisite of the agent tracker's F1.8 (agent workflow, formerly F6) ([roadmap](../plans/2026-12-10-1436-agent-tracker-roadmap-plan.md)). |
| Tracker CLI (`tracker`) | ✅ | tools/tracker-cli, scripts, archcheck | [2026-12-12-2311-tracker-f1-4-cli-plan.md](../plans/2026-12-12-2311-tracker-f1-4-cli-plan.md) | (added 2026-12-13; landed 2026-12-13) Roadmap F1.4. A zero-sharing binary (archcheck rule 24) over the gateway's HTTP API: profiles, device-grant login with a locked token refresh, `agent` commands over the `accounts` agent ops, the item commands and per-session claim files; the installer creates the `tracker` role, key and public client, the dev seed the `tracker-cli` client. `milestone` commands, `set-fields --milestone` and the list tag landed 2026-12-20 ([plan](../plans/2026-12-20-0800-tracker-cli-milestones-plan.md)), lifting F2's D6 for milestones; duplicates and merge stay portal-only. Goldens, split proof (`[TR*]`/`[TA*]`), and `tracker_cli` e2e landed in F1.14. [Reference](../reference/tracker-cli.md), [limits](../todo/tracker.md). |
| Tracker dogfood prep | ✅ | tracker, tools/tracker-cli, apikeys, lorehub | [2026-12-13-1000-tracker-f1-5-dogfood-prep-plan.md](../plans/2026-12-13-1000-tracker-f1-5-dogfood-prep-plan.md) | (added 2026-12-13; landed 2026-12-13) Roadmap F1.5. A project links to one Lore repository (`tracker.setRepository`; linking needs project admin plus lorehub `admin` or `owner`, one project per repository; `lorehub.repository_changed` `unregistered` clears the link). The CLI gains `set-fields`, `unlink`, `decisions`, `project show` and `project repository`, retries a lost device-poll answer, and `agent session` refuses a profile that holds tokens unless `--replace`. The My agents page shows `agent session <id> --profile agent-<8 hex>`. The dev client holds the user-facing tracker ops and the six agent ops. Goldens and split proof (`[TR7]`) landed in F1.14. [Reference](../reference/tracker-cli.md), [limits](../todo/tracker.md). |
| Agent workflow through review | ✅ | tracker-cli, review, scripts | [2026-12-13-1216-tracker-f1-8-agent-workflow-plan.md](../plans/2026-12-13-1216-tracker-f1-8-agent-workflow-plan.md) | (added 2026-12-13; landed 2026-12-13) Roadmap F1.8. `tracker mr` runs the review ops (list, show, rules, set-rules, create adopting the auto-opened draft, edit, reviewers, comment, resolve, approve and request-changes at a head, close, reopen, merge); `mr merge` checks review's gate, optionally records an override, then merges and pushes through `tracker lore`. Roles `agent-implementer` and `agent-reviewer` and the `lore-merge-request` skill that the existing agents follow. Not done: squash-merge detection; the gate is advisory; not run: the owner's two-agent walk on a running fleet (goldens and split proof landed in F1.14). [Reference](../reference/tracker-cli.md). |
| Automatic commit links | ✅ | lorehub, review, tracker, lorehubevents, reviewevents | [2026-12-13-1500-tracker-f1-9-commit-links-plan.md](../plans/2026-12-13-1500-tracker-f1-9-commit-links-plan.md) | (added 2026-12-13; landed 2026-12-13) Roadmap F1.9. Lore push events carry the new revisions (first-parent, at most 50, messages 1 KiB); review events carry the description, `merged` also `source_branch` and `into_default_branch`. Tracker links keys in commit messages and merge request text as `implemented-by` and records closing keywords as intents, applied by a default-branch push or a merge into the default branch from a user with `write`. Not done: the owner's fleet check; Hetzner needs `DROP SCHEMA tracker` at deploy (commit provenance landed in F1.12; goldens, public-api and `[TR7]` split proof in F1.14). [Reference](../reference/tracker-cli.md). |
| Tracker documents (plans in the tracker) | ✅ | tracker, tools/tracker-cli, api/tracker | [2026-12-13-2100-tracker-f3-documents-plan.md](../plans/2026-12-13-2100-tracker-f3-documents-plan.md) | (added 2026-12-14; landed 2026-12-14) Roadmap F3. A plan file is synced into `tracker.documents` with a revision per change; each step becomes a `task` item linked `part-of`, item keys in the body are linked `addresses`, and the step key is written back into the heading. CLI `tracker doc check|sync|show|list|history|decide` and `commits --plan`; plan format in the reference. Portal views landed in F1.13 ([portal](../reference/lore-portal.md)). Not done: commit links for swarog plans (F1.16); old plans are not converted; Hetzner needs `DROP SCHEMA tracker` at deploy (goldens, baselines and `[TR6]`/`[TR7]` split proof landed in F1.14). [Reference](../reference/tracker-cli.md). |
| Tracker portal views (incl. F3 Docs) | ✅ | portal, tracker, api/tracker | [2026-12-14-1335-tracker-f1-13-portal-views-plan.md](../plans/2026-12-14-1335-tracker-f1-13-portal-views-plan.md) | (added 2026-12-14; landed 2026-12-14) Roadmap F1.13 (incl. F3 portal views). Added signed-in read ops (`tracker.itemHistory`, `tracker.itemComments`, `tracker.itemLinks`, `tracker.projectByRepository`), key-or-UUID project lookup, 11 `public*` `auth = "none"` ops, portal tracker client/policy parity (`SWAROG_PORTAL_API_POLICY`), `/tracker`, `/tracker/new`, `/tracker/my-agents`, `/t/{key}/*` (items, detail, settings, docs) with unconditional `optional_session` + `anonymous_limiter` public browsing, `markdown::render_plain`, and conditional repository Issues/Docs tabs on `/r/{id}`. Goldens, `public-api-baseline` and `[TR5]`/`[TR6]`/`[TA1]`–`[TA3]` split proof landed in F1.14. [Reference](../reference/lore-portal.md), [limits](../todo/tracker.md). |
| Tracker split proof and F1 goldens | ✅ | tools/splitproof, tracker, tracker-svc, tools/admincheck | [2026-12-14-2135-tracker-f1-14-split-proof-plan.md](../plans/2026-12-14-2135-tracker-f1-14-split-proof-plan.md) | (added 2026-12-14; landed 2026-12-14) Roadmap F1.14 (`d0edc18a`..`0a656f2c`). Extended `FakeLore` (`tools/splitproof/src/lorehub_bridge_checks.rs`) with `StorageService::get` metadata blobs, `RepositoryService::repository_get`, and `NotificationService::subscribe` push events; added `[TR1]`–`[TR8]` (`tracker_checks.rs`, `tracker_bridge_checks.rs`) and `[TA1]`–`[TA3]` (`tracker_admin_checks.rs`) in split and monolith parity (`m`). One-shot F1 baselines/goldens blessed (`drawn_orders.txt` in `0a656f2c`); `split-proof`, `public-api`, `topiccheck`, `contract-golden`, `conformance`, `fortress`, `admincheck`, and `tracker_cli` e2e green. C# client (`csharp-client`) and Weles (`weles/`, Decision D) out of scope. |
| Swarog in Lore (F1.16) | ⚠️ | tools/lore-import | [2026-12-13-1245-tracker-f1-16-swarog-in-lore-plan.md](../plans/2026-12-13-1245-tracker-f1-16-swarog-in-lore-plan.md) | (added 2026-12-15; copy landed 2026-12-15) `lore-import` replays the first-parent history of `master` through the `lore` CLI, one Lore commit per git commit with the git sha and date in a trailer. This folder is the Lore instance of `lore://swarog.arcx.dev/swarog`; the first copy made 4257 revisions (2 of 4259 commits skipped as no change Lore can see) and the `SWG` project is linked to the repository. Not done: how new commits reach Lore is deferred by the owner (interim manual rule in core-rules); the exec bit is lost on a Windows copy ([todo](../todo/lore-import.md)). [Reference](../reference/lore-import.md). |
| Tracker project under the repository | ⚠️ | portal | [2026-12-15-1040-tracker-repo-project-plan.md](../plans/2026-12-15-1040-tracker-repo-project-plan.md) | (added 2026-12-15; landed 2026-12-15) A repository's linked project is shown under it: `/r/{id}/issues` (list, new, item page and forms), `/r/{id}/docs` and `/r/{id}/settings/tracker`, with the repository's head and tabs; the `/t/{key}` pages remain. A repository `admin` or `owner` creates the project from the "Issues & Docs" panel in `/r/{id}/settings` (`POST /r/{id}/settings/tracker/create`); an item page shows commit subjects and `!<n> <title>` for Lore links. Not done: no automatic project on repository creation, no Enable action on the Issues tab, repository roles grant no tracker access ([todo](../todo/tracker.md)). [Reference](../reference/lore-portal.md). |

**Known gaps carried out of seq #2a** (deliberate, not oversights): `accounts` still parses
its provider environment inside the module rather than in `cmd/*`, so it is the one module
that reads env outside a composition root; the
monolith proof fleet leaves Google deliberately unconfigured so a *known but unconfigured* provider
(503) stays distinguishable from an unknown one (400), while the split proof configures it against the OIDC fixture; and `unlink` does not exist — a
foreign identity is a 409 with no merge, because merging accounts post-wallet means merging
balances and is its own feature. `user.promoted`'s `from_provider`:
[docs/todo/accounts.md](../todo/accounts.md).

Cross-cutting dev-verifier ids (`DevSessionVerifier` mints non-uuid user ids): [docs/todo/gateway.md](../todo/gateway.md).

## Social

| Feature | Status | Module(s) | Landed | Notes |
|---|:--:|---|---|---|
| Friends (add/remove/block, states) | ⚠️ | friends, friendsapi, friendsevents, friendsrpc, friends-svc | `922cc63`..`0b4d85a`, 2026-09-05–2026-09-06 | **P0#4**, [plan](../plans/2026-09-05-1921-friends-module-plan.md). 15th fortress: schema `friends`, one `edges` table with a canonical ordered pair (`low_id < high_id` CHECK, symmetry/pair-uniqueness live in the schema) plus `requester_id` for the asymmetric transitions; `pending`/`accepted` states (blocking not shipped). Six `#[http]` ops (request by handle/accept/decline/remove/list/pending); another user's edge is `NotFound`, never `Forbidden`. `request` resolves a target via the new wire-only `accountsapi::Directory` against a minted handle (`Name#1234`). Three durable topics (`friend.requested/accepted/removed`, 30-day retention, both parties' handles denormalized) consumed by `audit` (3 new raw sinks) and `notifications` (2 `AfterRegistration` subscriptions). Read-only Friends tab on the admin user page (admin-control-plane-redesign step 17). Proven in both topologies: `[FR1]`-`[FR9]` in split-proof (`decline` deliberately unasserted). Open gaps (blocking, socket presence, handle-existence oracle, admin removal): [docs/todo/friends.md](../todo/friends.md); the `admin_data` never-`Err` contract: [audit](../todo/audit.md), [notifications](../todo/notifications.md); `PLAYERS_ROW_MENU` ordering: [admin](../todo/admin.md). |
| Groups / guilds / clans | ✅ | groups, groupsapi, groupsevents, groupsrpc, groups-svc | `7c7ee12`..`0d8c3b0`, 2026-09-07–2026-09-10 | 16th fortress, [plan](../plans/2026-09-06-2230-groups-membership-plan.md). Schema `groups`: a `groups` row, a `memberships` row per `(group_id, user_id)` with three states (`member`/`invited`/`requested`) and two roles (`admin`/`member`); `MAX_MEMBERS` enforced under a per-group advisory lock, not a count-then-insert. Nine `#[http]` ops (`create`/`list_mine`/`members`/`pending`/`join`/`leave`/`invite`/`respond`/`decide`) plus a wire-only `role_of` predicate (`groupsapi::Membership`, internal-edge only — not reachable through the front door) that `chat` will consume. Another user's view of a group it cannot see is `NotFound`, never `Forbidden`. Four durable topics at 30-day retention (`group.created`, `group.member_joined`, `group.member_left`, `group.role_changed`), consumed by `audit` (four raw sinks) and pruned by `groups.prune-on-scheduler.v1` (`GROUPS_RETENTION_DAYS`, default 30) — the sweep emits `group.member_left` (`reason = "expired"`) for a swept row rather than staying silent. Groups tab on the admin user page and the `group` entity page header (admin-control-plane-redesign step 18); an operator promotes a member to admin from the tab's row (`membership.promote`, a Warn confirm naming the user and the group, emitting `group.role_changed` with the operator as the actor; step 18a2). Proven in both topologies: `[GR1]`-`[GR6]` in split-proof, re-run against the monolith. `chat`'s dependency on `role_of` is unexercised until `chat` lands. Open gaps: [docs/todo/groups.md](../todo/groups.md). |
| Presence / online status / follow | ⚠️ | friends | `922cc63`..`0b4d85a`, 2026-09-06 | Session-derived presence shipped as part of P0#4: `online_until` (RFC3339, empty = no live session) computed from the user's token families, deliberately a timestamp rather than a socket-backed bool — a quit user reads a future value for up to 15 minutes (15-minute access tokens). Socket presence and follow did not ship: [docs/todo/friends.md](../todo/friends.md). |
| Realtime chat | ❌ | — | — | P2 — gated on the realtime decision (#14). |
| Parties | ✅ | party, partyapi, partyrpc, party-svc | `ced9662`..`bf71d79`, 2026-10-04–2026-10-05 | **P2**, [plan](../plans/2026-09-28-2212-push-multiplex-invoke-and-party-plan.md) Steps 6-11. 18th fortress: ephemeral parties of up to 8, one leader, one party per user (`members.user_id` primary key), Postgres authority with a per-party advisory lock. Eleven `#[http]` ops (create/get/invite/invites/accept/decline/leave/kick/promote/set_ready/heartbeat), invocable over HTTP, client-QUIC and the multiplexed `/push` socket. Membership is a lease (`PARTY_LEASE_SECS`, default 60, 10..=600) renewed by member ops and `heartbeat`, swept every 5s by a module-owned loop with a `"party"` readiness check. One global `revision` sequence orders every snapshot (client rule: apply when `revision >= hw`); post-commit `party.state`/`party.invite` pushes on hub `party` are best-effort, `get` is the authority. Purge via `party.user-deleted.v1`, which plants a permanent `party.purged_users` tombstone that `create` and `accept` refuse. No durable topics, no admin page. Proven in both topologies by `[PY1]`-`[PY7]` and `[DL14]` in split-proof (party-svc runs with `PARTY_LEASE_SECS=10` there): observed at `bf71d79`, 2026-10-05, run `run/verify/verify-1791149577-67674-a26787c5`, split-proof 252 passed / 0 failed (read from its log; the full stage table was not re-read). Open gaps: [docs/todo/party.md](../todo/party.md); `Target::Users`: [docs/todo/push.md](../todo/push.md). |

## Progression & competition

| Feature | Status | Module(s) | Landed | Notes |
|---|:--:|---|---|---|
| Leaderboards (basic ranking) | ⚠️ | leaderboard | — | Single cumulative wins board, `GET /leaderboard`. |
| Leaderboard reset / seasons / rotation / buckets | ❌ | leaderboard | — | Seq #5. Scheduler already exists to drive resets; archive prior period + `leaderboard.reset` event. |
| Tournaments (start/end, attempts, rewards) | ❌ | — | — | P1#6. Builds on seasons + scheduler + wallet. |
| Statistics (versioned per-user numeric) | ❌ | — | — | P1#11. |
| Achievements / quests / missions | ❌ | — | — | P1#11, reads stats. |
| Battle pass / reward calendar / daily rewards | ❌ | — | — | Needs wallet + stats. |
| MMR / rating projection | ✅ | rating | pre-existing | `rating.ratings`, ±15 from 1000, upserted in the delivery tx; wire-only `MmrReader`. |

## Economy & commerce

| Feature | Status | Module(s) | Landed | Notes |
|---|:--:|---|---|---|
| Virtual currency wallet + ledger | ✅ | wallet, walletapi, walletevents, walletrpc, wallet-svc | `9ccd243`..`5804939`, 2026-07-30 | **Seq #1**, [plan](../plans/2026-07-28-2125-wallet-module-plan.md) (11 steps). 12th fortress: operator-owned currency catalog, per-user balances and an append-only ledger in schema `wallet`, one movement authority serving both a pool-owned and a handed delivery transaction. `walletapi::Wallet` (wire-only credit/debit, required idempotency key) + `walletapi::User` (`GET /wallet/me`, `/wallet/currencies`). Durable `wallet.changed` → audit's 7th sink. Optional config-driven starter grant on `user.registered`, off by compiled default. Admin page under Economy & Store, remotely editable. Proven in both topologies: `[WL1]`-`[WL7]` + `[WL6m]` in split-proof. |
| Real-world shop: catalog, orders, payments (fake, Stripe) | ⚠️ | store, store-svc | 2026-12 | Physical goods, plan [real-world-shop](../plans/2026-12-20-0750-real-world-shop-plan.md). Split proven by `[SHOP0]`-`[SHOP8]` and `[SHOPA]` in `tools/splitproof/src/shop_checks.rs`; no monolith twin. The storefront walk passed on 2026-12-21 (monolith, fakes) and so did the live Odoo check; ⚠️ stays because the monolith has no twin of the split proof. Setup and limits: [docs/reference/shop.md](../reference/shop.md). Open: SWG-525, 526, 527, 528, 530, 542, 543, 544, 545. |
| Real-world shop: delivery address + shipment status | ⚠️ | shipping, shipping-svc | 2026-12 | Address purged on `user.deleted`. Same proof and open items as the store row. Parcels are followed at a carrier, which also records the delivery, by [parcel-tracking](../plans/2026-12-29-0040-parcel-tracking-plan.md): works in the monolith on a pretended carrier; the split proof (SWG-997) and a real carrier (SWG-918) are open. |
| Real-world shop: a guest becomes an account | ⚠️ | accounts, shipping | 2026-12 | Plan [guest-to-account](../plans/2026-12-29-0805-guest-to-account-plan.md). A guest registers and stays the same user with their orders, returns and points; the order page offers it, and signing out warns of what would be lost. A guest who has an account is told what does not move there before signing in to it. The split proof (SWG-1048) is open. |
| Real-world shop: product reviews | ⚠️ | opinions, opinions-svc | 2026-12 | Plan [opinions](../plans/2026-12-23-0030-opinions-plan.md). The module, its tables and the author's side: reading, writing and deleting one's own review; the "verified purchase" mark follows refunds and a deleted user's reviews go; an operator accepts, rejects, hides and answers reviews in the admin. A visitor reads the public ones of a family with their totals, which also go out as an event. The shop's pages do not show them yet and no split proof. |
| Real-world shop: wish list | ⚠️ | wishes, wishes-svc | 2026-12 | Plan [wishlist-alerts](../plans/2026-12-23-0240-wishlist-alerts-plan.md). A user reads their list, adds to it, removes from it and imports the one of their browser; a user also asks for a stock or price alert, lists and stops them, and stops all by a mailed link; a deleted user's list and alerts go. A met alert is mailed once to the user's verified address. The shop's pages show neither, and there is no split proof. |
| Real-world shop: company buyers | ⚠️ | companies, companies-svc | 2026-12 | Plans [company-prices](../plans/2026-12-24-1930-company-prices-plan.md), [company-people](../plans/2026-12-28-1710-company-people-plan.md), [company-bulk-order](../plans/2026-12-28-2010-company-bulk-order-plan.md) and [company-approvals](../plans/2026-12-28-2130-company-approvals-plan.md). Companies with managers, buyers and accountants, invitations by email, price lists given in the admin, net prices, a limit per order and orders for the company, in the shop and in the admin; ordering from a pasted list of codes and from a price table; approval of an order over the limit by a manager. Works in the monolith; the split proof waits for the shared run (SWG-931, SWG-967, SWG-976, SWG-987). |
| Payments: saved methods, charges without the customer, recurring schedules | 🚧 | payments, payments-svc | — | Plan [payments-module](../plans/2026-12-29-0110-payments-module-plan.md). For any product. A person saves and removes a card in the shop's account, at the pretended provider or at Stripe; another module charges a saved card once per key, cancels the charge, gives the money back and is told when a period of a schedule is due, and the operator sees and settles charges, refunds and open removals. Missing: a run against a real Stripe key and the split proof. |
| Real-world shop: subscriptions | ❌ | subscriptions, subscriptions-svc | — | Plan [shop-subscriptions](../plans/2026-12-29-0405-shop-subscriptions-plan.md). The module, its process, the mark of deleted accounts, the offers with their admin page and their reading, the start with its schedule and its page in the shop, and changing, pausing and ending are there; starting is switched off until `SUBSCRIPTIONS_SHOP_BASE_URL` is set, so no customer sees an offer yet. |
| Real-world shop: loyalty points | ❌ | loyalty, loyalty-svc | — | Plan [loyalty-points](../plans/2026-12-29-0520-loyalty-points-plan.md). The module, its process, the contract of a person's reading, earning, taking back with refunds, the clearing of deleted accounts, the reading, the admin page of the settings and the tab of a person's points with the correction are there; points start switched off, and the account page and the order page of the shop show them once they are on. |
| Real-world shop: gift cards | ❌ | giftcards, giftcards-svc, store | — | Plan [gift-cards](../plans/2026-12-29-1000-gift-cards-plan.md). The module, its process, the mark of deleted accounts and the contract of a person's reading are there, and `store` knows it as an optional peer; an account adds a card by its code and reads its balance and history; cards start switched off; an operator switches them on, issues, blocks and corrects cards in the admin, and gives a card's part back after a dispute. Buying a card for somebody and mailing its code on a chosen day work by calls (`giftcards.buyCard`), switched off at the start; the buyer has the code sent again, and an operator takes an unused sale back, whose money is then given back. The shop's pages for cards are not there yet. |
| Real-world shop: ERP sync (fake, Odoo) | ⚠️ | erp, erp-svc | 2026-12 | Polling sync, no ERP webhook. Same proof and open items as the store row. |
| Item catalog + user inventory | ⚠️ | inventory | pre-existing | Per-character holdings, static catalog. Stacks and instances: [docs/todo/inventory.md](../todo/inventory.md). |
| Store / storefront (listings, pricing, discounts) | ❌ | — | — | Seq #7, depends on wallet. This is the in-game store; the real-world physical-goods shop is the `store`, `shipping` and `erp` rows above. |
| IAP receipt validation (Apple/Google/Steam) | ❌ | — | — | Seq #7. Only the simulated `INVENTORY_DEV_GRANT` route today. Needs outbound HTTP + `purchase.validated` durable event. |
| User-to-user trading | ❌ | — | — | Low priority (only PlayFab ships it). |
| Crafting / rewards / entitlements | ❌ | — | — | Depends on wallet + inventory instances. |

## Multiplayer

| Feature | Status | Module(s) | Landed | Notes |
|---|:--:|---|---|---|
| Matchmaking (tickets/pool/queue, skill) | ❌ | — | — | P1#9. We compute MMR but never match on it. Ticket model first, not rooms. |
| Realtime multiplayer (authoritative loop) | ❌ | — | — | **P2 — needs a design conversation before any plan.** Client-QUIC plane is request/response op-dispatch, not a tick loop. |
| Relayed / client-authoritative matches | ❌ | — | — | P2, with #14. |
| State synchronization / delta encoding | ❌ | — | — | P2, with #14. |
| Lobbies | ❌ | — | — | P2, with #14/#15. |
| Dedicated game-server orchestration / fleet | ⚠️ | weles | pre-existing | Dev orchestrator (M0 + pre-M1). Standing decision: game-server management is a domain module, not generic discovery ([[server-management-is-a-domain-module]]). |
| Multi-machine weles | ❌ | weles | — | (added 2026-10-23) Agent-master mTLS hop, own CA, master repoint, remote-peer cache, per-host port namespace, artifact distribution; deferred to the real-hardware proof. Source: [weles-design.md](../reference/weles-design.md). |
| Weles management API | ❌ | weles | — | (added 2026-10-23) Read, imperative ops, `fleet.toml` CRUD, artifact upload; no UI of its own. Source: [weles-design.md](../reference/weles-design.md). |
| weles plan/apply | ❌ | weles | — | (added 2026-10-23) Terraform-style diff of `fleet.toml` against the running fleet; not built. Source: [weles-design.md](../reference/weles-design.md). |

## Data, LiveOps & ops

| Feature | Status | Module(s) | Landed | Notes |
|---|:--:|---|---|---|
| In-app notifications | ✅ | notifications, notificationsapi, notificationsrpc, notifications-svc | `ecbefae`..`b991f8a`, 2026-08-31 | **Seq #3a**, [plan](../plans/2026-08-31-0032-notifications-inbox-3a-plan.md). 13th fortress, per-user inbox (schema `notifications`) fanned in from durable subscriptions (`wallet.changed` when credited, `user.promoted`, the friend topics and, since review-notifications step 11, the seven `review.*` topics, one row per recipient review names), all `AfterRegistration`. User-facing `list` (keyset cursor in the POST body)/`mark_read`/`delete`; another user's row is `NotFound`, never `Forbidden`. Scheduled pruning via `notifications.prune-on-scheduler.v1`. Proven in both topologies: `[NT1]`-`[NT6]` + `[NT1m]`/`[NT4m]` in split-proof (review rows: `[RV6]`/`[RV7]` in `tools/splitproof/src/review_checks.rs`). Open gaps: [docs/todo/notifications.md](../todo/notifications.md). |
| User mail (1:1 inbox) | ✅ | notifications | `ecbefae`..`b991f8a`, 2026-08-31 | Seq #3a, same module and plan — operator 1:1 mail through the admin "Inbox" page (new "User Support" section), sharing the `source_event_id` dedup column with the durable fan-in via a disjoint `admin-send-mail-` prefix; a resubmit with an edited body is 409, never a silent success. |
| Outbound email channel (verification, reset) | ✅ | mail, mailevents, mailrpc, mail-svc | `d97503f`..`88e26fd`, 2026-08-31–2026-09-05 | **Seq #3b**, [plan](../plans/2026-08-31-1650-mail-outbound-channel-3b-plan.md). 14th fortress — a separate module from `notifications` (different key: a literal address, not `user_id`; different consumer: `accounts`; different failure surface: outbound SMTP with operator secrets). Durable outbox (`mail.outbox`) drained by a retry worker against a provider registry (`log` dev sink, `smtp` via `lettre`); ingress is `mail.send_requested`, which `mail` both defines and consumes (a deliberate deviation — the topic is a command, not a fact about another domain). Enqueue is exactly-once per `idempotency_key`; delivery to the recipient is at-least-once. Scheduled pruning via `mail.prune-on-scheduler.v1` (`MAIL_RETENTION_DAYS`, default 30). Admin page "Mail" under Platform, remotely editable via `admin.adminSubmit`. `mail` stores no address, so nothing resolves a `user_id` to a recipient; `cancel` cannot recall a message the relay already accepted. Open gaps: [docs/todo/mail.md](../todo/mail.md). |
| Outbound webhooks | ✅ | webhooks, webhooksapi, webhooksevents, webhooksrpc, webhooks-svc | 2026-12-21 | [plan](../plans/2026-12-20-0950-outbound-webhooks-plan.md), [reference](../reference/webhooks.md). Signed Standard Webhooks v1 POSTs of a source's events to a repository manager's HTTPS subscription, retried for about 23.5 h; `lorehub` and `review` are the sources, declared through `webhooksevents` with no import of the module; portal pages under `/r/{id}/settings/webhooks`. Proven in both topologies by `[WH1]`-`[WH8]` and their `m` twins. |
| Push notifications (FCM/APNs) | ❌ | — | — | Seq #3c. Later channel on the notifications module. |
| Generic storage objects / user cloud-save (KV+OCC) | ✅ | storage, storageapi, storagerpc, storage-svc | Implementation `974692f`..`4b47a0f`; proof `9d0c19f`, `76b7f80`, tests `a49cbed`; accepted 2026-09-17 | **P1#7**, [plan](../plans/2026-09-11-0130-storage-cloud-save-plan.md). 17th fortress: owner-scoped JSON CRUD, optimistic concurrency, private/public reads, keyset listing, account purge and read-only "Cloud Saves" admin page. Proven in both topologies by `[ST1]`–`[ST6]`, `[DL12]`/`[DL13]` and their `m` variants. See storage contract and known gaps below. |
| Server-side custom logic / RPC hooks | ✅ | (architecture) | pre-existing | Our module registry **is** this. Scripting runtimes explicitly rejected — see gap doc "Explicit non-recommendations". |
| Remote config / feature flags | ⚠️ | config | pre-existing | Live-reload delivery half exists (revision + NOTIFY + invalidation); no targeting: [docs/todo/config.md](../todo/config.md). |
| A/B experiments / segmentation / audiences | ❌ | — | — | P2#16 — the targeting brain is the real work. |
| Live events / event calendar | ❌ | — | — | P2#16. |
| Analytics / telemetry event pipeline | ⚠️ | audit + asyncevents | pre-existing | Durable transport + audit sink exist. P1#13; ingestion/query: [docs/todo/audit.md](../todo/audit.md). |
| Title news / announcements | ❌ | — | — | Fits the notifications module later. |
| Metrics endpoint + record layer | ✅ | metrics | pre-existing | `GET /metrics`, listed in every main. |
| Scheduler (data-driven, replica-safe) | ✅ | scheduler | pre-existing | Drives seq #5 resets and any future rotation. |
| Admin portal + cross-module extension points | ✅ | core/admin, core/controlplane | pre-existing; rebuilt by the redesign below | The portal is core, not a module; modules contribute panels, actions and pages as `controlplane::Provider`s in `PROVIDER_SLOT`, reached remotely over the `cp.*` face. Open gaps: [docs/todo/admin.md](../todo/admin.md). |
| API-key policy layer | ✅ | apikeys | pre-existing | role→policy, hashed secrets, admin-editable. |
| Operator RBAC | ✅ | core/admin | — | (added 2026-10-23) Fixed roles only: `admin.users.role` is `admin`, `operator` or `viewer`, each contribution declares a `min_role`, and the portal checks it. Editable roles with permission sets (full RBAC) are not built. Source: [admin redesign gap analysis](../research/2026-10-22-1707-admin-redesign-gap-analysis.md). |
| Admin redesign (manifest/data split, fan-out, entity detail, search, typed primitives) | ✅ | core/admin, core/controlplane | — | (added 2026-10-23) [plan](../plans/2026-10-22-1759-admin-control-plane-redesign-plan.md): the control plane replaced `adminapi` and `modules/admin`; the plan's last steps (verification and live render comparison) are not claimed here. No split-topology proof run for the redesign: the splitproof step was dropped and admindiff is out of the plan. Source: [admin redesign gap analysis](../research/2026-10-22-1707-admin-redesign-gap-analysis.md). |
| Event-plane admin surface (subscriptions, pause/resume/retry/skip) | ✅ | core/admin | — | (added 2026-10-23) The Events page (`core/admin/src/events_provider.rs`) lists subscriptions with Pause, Resume and Retry now, previews the poison event with Resume and Skip, and adds a paused-subscriptions tile and attention item. `tools/eventctl` stays. Source: [admin redesign gap analysis](../research/2026-10-22-1707-admin-redesign-gap-analysis.md). |
| Admin pages for match, rating and leaderboard | ❌ | admin | — | (added 2026-10-23) No admin provider wired for them. Source: [admin redesign gap analysis](../research/2026-10-22-1707-admin-redesign-gap-analysis.md). |
| Mockup-driven admin backend features (suspend account, sessions list, active-users aggregate, wallet spent-24h, cross-user ledger) | ❌ | admin + per-module | — | (added 2026-10-23) Each mockup action with no backend renders disabled until its module adds it. Source: [admin data sources](../research/2026-10-22-1830-admin-redesign-data-sources.md). |
| Scheduler admin editing (create, edit, delete, fire now, recent fires) | ✅ | scheduler | — | (added 2026-10-23) The scheduler provider declares create, edit, delete and fire-now actions and a recent-fires table (`modules/scheduler/src/admin.rs`). Source: [admin data sources](../research/2026-10-22-1830-admin-redesign-data-sources.md). |
| Config revision history and per-key revision | ✅ | config | — | (added 2026-10-23) `config.settings` rows carry a per-key `revision` stamped by trigger, and the admin page has a revisions table whose writer column is drawn FAKE data (`modules/config/src/admin.rs`). Source: [admin data sources](../research/2026-10-22-1830-admin-redesign-data-sources.md). |
| Audit filters (topic, actor), paging | ✅ | audit | — | (added 2026-10-23) The audit provider filters by topic, actor and time, searches target or detail, pages on `(at, id)` (`modules/audit/src/admin.rs`); it has no export until the control plane has a download carrier. Source: [admin data sources](../research/2026-10-22-1830-admin-redesign-data-sources.md). |
| Cloud-save download archive from the admin | ❌ | storage | — | (added 2026-10-23) The admin page is read-only inspection. Source: [admin redesign gap analysis](../research/2026-10-22-1707-admin-redesign-gap-analysis.md). |
| Mail queue pause from the admin | ❌ | mail | — | (added 2026-10-23) Parked/requeue, retry-now and park exist (admin-second-pass step 16); pause sending is still open. Source: [admin data sources](../research/2026-10-22-1830-admin-redesign-data-sources.md). |
| API-key expiry, per-key rate limits, secret rotation | ❌ | apikeys | — | (added 2026-10-23) Listed follow-ups of the API-key policy work. Source: [api-key policy summary](../summaries/2026-07-09-1845-api-key-policy-summary.md). |
| Per-user notification preferences and mute | ❌ | notifications | — | (added 2026-10-23) Source: [notifications 3a plan](../plans/2026-08-31-0032-notifications-inbox-3a-plan.md). |
| Hosted Lore as a Swarog module | ⚠️ | lorehub | 2026-12-18 | (added 2026-10-23) Swarog as OIDC provider plus `lore.user.v1` at `user_url` (no adapter), Tier 2 per-repo grants, event bridge, review/MR state in Swarog tables, in-repo zero-sharing portal; merges done from the Lore client for now (portal merge deferred, [lore TODO](../todo/lorehub.md)). Landed: the `lorehub` module and `lorehub-svc` (roadmap 5b, [plan](../plans/2026-11-28-1750-lore-skeleton-plan.md)): the `lorehub` kind declared with authz and the register / unregister / list registry, no op or page; `lore.user.v1` (`UserService`, `RepositoryRegistryService`) served at `user_url` on lorehub's router, reached through gateway-svc's gRPC passthrough in the split, each token checked by accounts' `TokenVerifier` (roadmap 6, [plan](../plans/2026-11-30-1128-lore-user-service-plan.md); split proof `[LU1]`-`[LU8]` and monolith twins; [reference](../reference/lorehub.md)); the `review` module and `review-svc` (roadmap 10, [plan](../plans/2026-12-02-0818-review-module-plan.md)): merge requests between two branches with reviewers, comments, viewed files and durable `review.*` events, merged detection from `lorehub.branch_pushed` through `lorehubapi::Revisions` (split proof `RV1`-`RV5`; [detection and limits](../reference/lorehub.md), [review TODO](../todo/review.md)); review notifications (roadmap 11, [plan](../plans/2026-12-03-1401-review-notifications-plan.md)): `notifications` writes an inbox row per recipient of each `review.*` event, `profile-lorehub` hosts it, review rows proven through gateway-svc in the split (`[RV6]`/`[RV7]`); the Lore portal's sign-in and read-only browsing as the standalone `portal` binary (roadmap 12, [plan](../plans/2026-12-08-1539-lore-portal-login-browse-plan.md), [reference](../reference/lore-portal.md)); repository management in the portal ([plan](../plans/2026-12-09-2045-lore-my-repositories-plan.md)): the lorehub user ops through the gateway (list, publicList, create and delete through `lorehub.repository_intents`, members, protect, setVisibility), the `set-protected` action, `LOREHUB_DEFAULT_GLOBAL_ROLE`, and the portal's New repository, Settings tab and list columns (split proof `[LP*]` and monolith twins); the portal's review screens (roadmap 13, [plan](../plans/2026-12-10-1300-lore-portal-review-plan.md), [reference](../reference/lore-portal.md)): merge request lists with a Drafts tab, compare and new merge request, conversation, files changed with inline threads, revisions and the merge box, the locks pages, notifications and the bell, account names, a branch switcher, `!number`, and a draft opened on a new branch's first push, over the new user ops `review.edit`, `review.openCounts`, `lorehub.locks`, `lorehub.myLocks`, `lorehub.publicLocks` and `lorehub.users` (split proof `[RV8]`-`[RV11]`, `[LP7]`/`[LP8]`); account names on public pages and the Files tab authors, over `lorehub.publicUsers` ([plan](../plans/2026-12-18-0800-public-account-names-plan.md), split proof `[LP9]`); the rest is open. Sources: [v0.14.0 integration](../research/2026-11-23-2308-lore-v0-14-integration-summary.md), [server-side merge](../research/2026-11-23-2325-lore-server-side-merge-summary.md), [Oct exploration](../research/2026-10-22-1539-lore-hosting-exploration-summary.md). |
| Lore deploy installer (`scripts/lore-install.sh`) | ⚠️ | scripts, accounts, authz | 2026-12-08 | (added 2026-12-08) One command installs the `profile-lorehub` monolith and the Lore portal natively behind Caddy, creates the Lore CLI, portal and bridge OIDC clients (`accountsctl create-client`) and the bridge's `authzctl grant-global`, and prints the loreserver settings. Monolith-only by design, so no split-proof assertion; `scripts/tests/lore_install_test.sh` covers the text builders. Redeployed live on the Hetzner host. [Plan](../plans/2026-12-08-2000-lore-deploy-installer-plan.md), [reference](../reference/lore-deploy.md). |
| `player_id` to `user_id` rename sweep | ✅ | — | 2026-12-11 | (added 2026-10-23) Precondition for `user:` entity refs; follows the wipe rule. Closed by the [player → user rename plan](../plans/2026-12-11-0930-player-to-user-rename-plan.md) (2026-12-11): the account is a `user` everywhere, `player` survives only as the game domain (match, rating, leaderboard, config `max_players`). |

---

### Storage contract and known gaps

Accepted 2026-09-17 by `--all --strict` run
`verify-1789647668-31050-2e14140a` (`run/storage-final-verify3.log`, exit 0):
19 stages PASS; `csharp-client` SKIP because it is not applicable on this
platform. Workspace tests: 1,855 PASS / 0 FAIL; verifyctl tests: 97 / 0;
split-proof: 226 / 0, including storage in both topologies. Four user ops expose owner-only writes,
`private` / `public_read` reads and owner-scoped keyset listing. Versions are `i64`
on the contract and `bigint` in Postgres. The module publishes no events and has
no synchronous domain dependency. Its two durable subscriptions plant permanent
account tombstones and drain objects on the shared five-minute `user-purge` schedule;
64 owners per fire and a 5s budget checked between owners can carry a backlog
into later fires. The owner cap (10,000) and purge share an advisory lock.

- **Addressing oracle (D1):** a public object's address contains its owner's id.
  Readers must already know the owner, collection and key; public objects are
  readable by authenticated callers but not discoverable through another
  owner's listing. Private or absent objects return the same 404.
- **Lifetime (D2):** only the owner and account purge delete objects. No age-based
  collection or per-collection TTL exists; an abandoned live account retains its
  saves indefinitely.
- **Version reuse (D6):** deletion and recreation restart at version 1. A stale
  `expected_version = 1` from the previous incarnation can overwrite the new
  document. Compare-and-swap protects one incarnation, not an address's lifetime.
- **Address alphabet (D9):** collections and keys are non-empty ASCII runs of
  `[A-Za-z0-9._-]` (64/128 bytes). `/` cannot be represented as one HTTP path
  segment; `%` and the cursor separator are also rejected. Validation lives in
  the service, so client QUIC cannot accept a wider key set than HTTP.
- **JSON bytes and limits:** the Rust cap is 65,536 bytes of input text; the
  `storage_value_len_check` backstop is 131,072 bytes of normalized `jsonb::text`.
  They measure different strings, so `value` is deliberately outside the
  `COLUMN_CAPS` pairing test. Normalization can expand valid input under the
  Rust cap enough to trigger the CHECK, mapped to 400. `get` returns normalized
  JSON (key order, whitespace, escapes and number spelling can change), not the
  original bytes. Payloads whose signatures or checksums require byte-preserving
  round trips need a separate product decision; that support has not shipped.
- **Ambiguous writes:** `put` is not `#[retry_safe]` and has no idempotency key or
  replay receipt. After an ambiguous network result the client must re-read and
  reconcile before another compare-and-swap; automatic replay is not provided.
- **Deliberate scope:** no value-indexed query, sharing beyond `public_read`,
  per-collection TTL, or cross-owner atomic writes.
- **Open items:** the cap-conflict message is in [docs/todo/storage.md](../todo/storage.md);
  the inherited conformance defects are in [docs/todo/conformance.md](../todo/conformance.md).

---

## Explicitly not doing

| Item | Decision |
|---|---|
| Embedded scripting runtimes (Lua/JS/Go/CloudScript) | ⛔ The module registry is the extensibility seam; a scripting runtime undercuts Open/Closed-by-new-code. |
| Colyseus-style ephemeral in-memory rooms as the persistence model | ⛔ Anti-pattern against the durable-Postgres floor. If realtime lands, state still checkpoints durably. |
| Managed-cloud / DevOps product | ⛔ Business model, not a backend feature. |

---

## Change log

- **2026-10-21** — Push hub (row 8): backplane batches now carry a `producer` id and
  per-producer `seq` (`359535a`), and gateway-svc drops a batch arriving after a newer
  one from the same producer: ordering is per producer, and in the split a late batch is
  dropped, never re-ordered (the monolith has no backplane).
  A `/push` socket with no inbound frame (a pong counts) within `PUSH_LIVENESS_TIMEOUT_MS`
  (default 1.5x the re-verify interval; an explicit value at or below the interval now
  fails startup) closes `liveness_timeout`. Split-proof gained `[PH12]`-`[PH15]`
  (pipelined multi-module invoke, revocation under a live socket, remote-pool failure as
  a result, late-batch drop); false ordering/capacity/liveness prose corrected.
  [Plan](../plans/2026-10-21-2027-push-routing-ordering-and-liveness-plan.md).
  Step 9 acceptance, run `verify-1792616200-54429-317230a0` (HEAD 3aade5c + 49c572a), NOT
  green: split-proof PASS, 258 assertions / 0 failed, including `[PH12]`-`[PH15]`,
  `[PH12m]` and `[PH13m]`; blocking `test` FAIL on one unrelated test,
  `inventory::sweep_handler_survivor_untouched_and_ignores_foreign_schedule_name`;
  blocking `audit` FAIL on 12 RustSec advisories published after the last green run
  (quinn-proto x5, rustls x4, rustls-webpki, webpki-roots, webpki-root-certs,
  event-listener); every other blocking stage PASS.

- **2026-10-05** — Parties landed: the `party` fortress (18th) and `party-svc`
  (HTTP 8098 / internal edge 9017), plan Steps 6-11 (`ced9662`..`bf71d79`). First
  domain hub on the multiplexed `/push` socket and the second `ctx.push()` producer
  after `notifications`. Gateway describe passes now fetch every peer in one wave
  (`0b62fb7`) because party made the fleet 18 providers.

- **2026-10-03** — Push hub (row 8) gained a **multiplexed protocol**:
  `40875d8`..`e1fa197`, [plan](../plans/2026-09-28-2212-push-multiplex-invoke-and-party-plan.md)
  Steps 1-5. `message` frames carry a `hub` label (topic prefix) with per-hub
  outbound lanes under one `PUSH_QUEUE_DEPTH` total and a never-evicted reply
  lane; a client can `invoke` any `#[http]`-bound user op over the socket and
  gets a correlated `result` (per-invoke API-key policy + session check, inbound
  and per-IP limits, in-flight cap, timeout). New close codes `bad_frame` and
  `frame_too_large`; default `PUSH_MAX_FRAME_BYTES` is now 128 KiB (escaped).
  `http_rate_limit_table_saturated_total` gained a `limiter` label. Proven in
  both topologies by `[PH7]`-`[PH11]` in split-proof. Wire contract and carried
  gaps (no invoke resume, invokes aborted not drained on stop, no fuzz target
  for the frame parser) in [docs/reference/push-hub.md](../reference/push-hub.md).
  The `party` fortress (plan Steps 6-11) is NOT implemented — deferred.

- **2026-09-17** — Storage (P1#7) accepted in both topologies. Final
  `--all --strict` exits 0: 19 stages PASS, platform-only C# SKIP;
  split-proof 226 / 0. The plan records the two earlier failed manifests and
  their fixes. Architecture inventories include the standalone service
  (HTTP 8097 / internal edge 9016) and seventh account-purge module; deliberate
  scope limits remain documented above.

- **2026-09-10** — Groups (P1#8) **landed**, `7c7ee12`..`0d8c3b0`, 22 commits,
  [plan](../plans/2026-09-06-2230-groups-membership-plan.md) revision 2. 16th fortress:
  membership, two roles, three states, and a wire-only `role_of` capability
  `chat` will consume — no channels or messages, those are `chat`'s own plan. The
  rollout's review response closed five blocking holes before Step 2 landed
  (`invite` and `decide` were unreachable as first specified — see the plan's
  *Review response*), and Step 5's retention sweep was corrected after the fact
  (`7807980`) to emit a terminal `group.member_left` for a swept invite rather than
  going silent, reversing the plan's original non-goal. A separate defect surfaced
  by this rollout but not caused by it — `rpc-contract-model`'s served-surface gates
  keyed on `api/<domain>` rather than `modules/<domain>`, so a contract crate
  landing ahead of its module could turn five gates red — was closed in the same
  window (`a5c8398`, `6c09bea`). Known gaps recorded in the tracker row above.
- **2026-09-06** — Friends (P0#4) **landed**, `922cc63`..`0b4d85a`. 15th
  fortress: `friends` (schema `friends`, canonical-ordered-pair `edges` table,
  `pending`/`accepted` states), a new wire-only `accountsapi::Directory` and
  minted user handles (`Name#1234`, a `discriminator` + unique index added
  to `accounts.users`) as the addressing scheme. Six `#[http]` ops; three
  durable topics at 30-day retention consumed by `audit` and `notifications`.
  `cargo run -p verifyctl -- --fast` 15/15 blocking PASS,
  `--all --strict` 19 PASS + 1 SKIP (`csharp-client`, no `dotnet` on this
  platform), split-proof 172 assertions / 0 failed including `[FR1]`-`[FR9]`
  in both topologies. Known gaps carried forward: no socket presence (four
  code-verified obstacles — gateway has no DB, presence is per-process RAM,
  the offline transition runs in a `Drop` that cannot `await`, no fan-in
  primitive); no blocking in v1 (a future state on the same edge, not a new
  table); the handle-existence oracle is not closed by `request` (201 vs
  404), only rate-limited at the gateway; `audit` and `notifications` both
  violate `adminapi`'s never-`Err` `admin_data` contract (pre-existing,
  recorded not fixed); `PLAYERS_ROW_MENU` ordering is unpinned across
  topologies; `decline` has no split-proof assertion, as a stated decision.
- **2026-09-05** — Outbound email channel (seq #3b) **landed**, all 13 steps,
  `d97503f`..`88e26fd`. `mail` is a new, 14th fortress rather than a channel inside
  `notifications` — the tracker's own prior answer, corrected above: the recipient
  key (a literal address, not `user_id`), the consumer (`accounts`, not the
  inbox), and the failure surface (outbound SMTP with operator secrets) each mark a
  fortress-shaped seam, not a home for a new subscription on an existing one.
  `mail.send_requested` is a **consumer-defined command topic** — `mail` both
  defines and subscribes to it, the one deliberate deviation from "publisher owns
  the event, consumer owns the subscription", because the topic names an
  imperative ("send this") rather than a fact about another domain. Provisioning
  the 14th DB-backed process also raised the cluster's usable-session floor from
  97 to 147 (`REQUIRED_MAX_CONNECTIONS` 150 minus the 3-session superuser
  reservation), preflighted against the live cluster rather than assumed. Known
  gaps carried forward rather than worked around: TLS negotiation (the STARTTLS
  upgrade, the certificate/trust check, `AUTH`) is unproven by any automated
  test — a `cfg(test)` plaintext constructor pins the full SMTP dialogue instead,
  since `webpki-roots` rules out a self-signed loopback fixture standing in for
  one; the command topic has no in-tree producer until seq #4; `mail` stores no
  address; and a remote admin submit produces no `admin.action` row, closure
  deferred to a `mail.operator_sent` topic.
- **2026-09-05** — Push hub (row 8, not from the original gap matrix — appended
  during implementation) **landed**: a `GET /push` WebSocket hub on the gateway,
  SignalR-shaped (server-minted connection id, `Target::User|Group|All`,
  ephemeral non-authorizing groups, front-local presence default off), backed by
  a transport-free model crate (`core/push`) and a backplane fan-out over the
  existing internal mTLS edge (`core/remote`'s `PushSender`/`Pool::deliver_all`,
  wire method `push.deliver`) so a producer in any process reaches sockets a
  different front owns. `notifications` is the first producer, nudging
  `notifications.new` on every inbox insert. See
  [docs/reference/push-hub.md](../reference/push-hub.md) for the wire contract
  and the carried gaps (RPC-only C# fixture, no per-message rate limiting, no
  `routecheck` coverage of the fixed route, and a nudge that can lose a race
  with its own commit).
- **2026-08-31** — Seq #3a (notifications in-app inbox) **landed**,
  `ecbefae`..`b991f8a`. `cargo test -p notifications` 35/35, conformance
  `OK: 14 modules × 4 conventions`, and split-proof 134/134 on the real 14-process
  fleet plus the monolith parity re-run (`[NT1]`-`[NT6]`, `[NT2b]`, `[NT2c]`,
  `[NT1m]`, `[NT4m]`). The gates lied again, in the familiar shape: a proof audit
  found `cmd/gateway-svc/tests/boots.rs`'s `PEER_SLOT` assertion iterated a
  hand-written literal and had gone vacuous for the 13th module — its `PEER_SLOT`
  entry is the module's ONLY reachability path in split, since it registers as a
  zero-factory `describe_peer`, so deleting that line would have left the test
  green while every `/notifications` op was unroutable through the front door
  (fixed by deriving the provider set from `opscatalog::OPERATIONS`). Separately,
  `deliver_or_skip`'s infrastructure-failure arm had zero coverage at Step 8 time, so
  swapping it to `Ok(())` — which would silently LOSE events on an infra error
  rather than back off and pause the subscription — passed all 33 tests at the
  time; closed before landing (Step 8 closing round, `b991f8a`).
- **2026-08-31** — Seq #3 **split into 3a/3b/3c** (in-app inbox / outbound email / push);
  the single row bundled three items with unrelated risk — the inbox is durable-plane
  consumer work (a 13th fortress fanning inbox rows in from existing events), the mail
  channel is outbound I/O to the world with operator secrets and a different error model,
  and push is a third-party transport. Three contract decisions were settled before
  writing 3a's plan: the keyset cursor for the inbox list is carried in the `POST` body,
  not a query parameter, because the `#[http]` grammar has no query-parameter source and
  the hard-cap list shape is on module-reference's do-NOT-copy list; the inbox fans in
  from operator 1:1 mail plus durable `wallet.changed` and `user.promoted`; and the
  user marks an item read or deletes it, while the scheduler prunes. One finding is
  carried forward rather than worked around: `match.finished`'s `winner`/`loser` fields
  are opaque contestant strings, not `user_id`s, so match results cannot feed the inbox
  without a name→user lookup this rollout does not add — recorded as a known gap.
  Plan: [2026-08-31-0032-notifications-inbox-3a-plan.md](../plans/2026-08-31-0032-notifications-inbox-3a-plan.md).

- **2026-08-30** — Federated providers (seq #2a) **landed**, all 16 steps,
  `cargo run -p verifyctl -- --fast` 15/15 blocking stages green and split-proof 124/124
  across both topologies. `login_epic` became
  `login_federated(provider, credential)` over a verifier registry (`epic`, `google`,
  `guest`); `create_guest` + `POST /accounts/link` + durable `user.promoted` complete the
  anonymous→real lifecycle; sessions split into 60-minute access tokens and rotating 30-day
  refresh families. Three things worth carrying forward. First, **open decision 3 was real**:
  guest registration plus an unconditional starter grant is a free-currency mint, closed by
  moving the grant onto `user.promoted` and pinning the guest-skip with an executed test —
  the guard clause it depends on was reachable from the wire and unpinned by all 124 accounts
  tests until then. Second, the gates lied again in the same way they did during #1: a proof
  audit deleted **both** input-cap guards from the production `link` handler and
  `conformancecheck` still printed `OK: 13 modules × 4 conventions`, because
  `InputPolicy::Validated { basis }` is prose nothing executes — now backed by CapCases that
  drive the real op. Third, `KNOWN_PROVIDERS` was narrowed to what the build can actually
  construct a verifier for: listing a *planned* provider handed anonymous callers a permanent,
  operator-unfixable 503.

- **2026-07-28** — Tracker opened. Sequence agreed: wallet → OIDC providers/guest →
  notifications → self-registration → seasons → Steam → store/IAP. Added the
  "outbound email channel" row (missing from the source analysis) as the hard
  prerequisite for production self-registration.
- **2026-07-28** — Wallet (seq #1) planned: `docs/plans/2026-07-28-2125-wallet-module-plan.md`,
  11 steps, revision 3. Scope grew by one deliberate item during planning — an **optional,
  config-driven starter grant** on `user.registered`, off by compiled default — because a
  registered user owning no balance row makes the economy inert the moment a store exists.
- **2026-07-30** — Wallet (seq #1) **landed**, all 11 steps, `cargo run -p verifyctl -- --all
  --strict` green (the one SKIP is `csharp-client`, not applicable on this platform).
  Two things worth carrying forward. First, the rollout's review passes turned up defects in
  the **gates**, not the module: the conformance input traversal was fail-open (silently
  dropping maps, enums, newtypes, aliases and the whole `admin` domain), which is how an
  uncapped operator string could have reached SQL with every gate green — now fail-closed,
  and closing it immediately exposed a real uncapped path in `modules/apikeys` that has since
  been capped at both the Rust and the column-CHECK level. Second, five separate hand-written
  service counts went red on the 13th process (`processctl`, `weles` ×2, `weles-master`,
  `devctl`); each is now either derived from the fleet or deleted as a restatement, so the
  14th module should not repeat it.
- **2026-07-30** — Seq #2 **split into #2a** (federated-provider seam + Google + guest/device)
  **and #2b** (Apple + link/unlink); the single row bundled four items with unrelated risk.
  Four open decisions recorded above as prerequisites to writing the #2a plan — the one that
  forces the split is decision 1: whether a provider stays a method on the wire
  (`login_epic`, and then three more) or becomes an argument. That choice touches the
  public-api baseline and contract-golden, so it belongs in the first rollout of the pair,
  not the second. Decision 3 is a *new* gap created by seq #1 landing: guest auth plus the
  wallet starter grant is a free-currency faucet that neither feature has alone.
