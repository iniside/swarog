# Outbound webhooks: research summary

Date: 2026-12-15

Status: research only. **Nothing is decided, planned or built.** Webhooks are meant as a general Swarog capability
(an internal event becomes a signed HTTP POST to a user-configured URL): CI triggers for LoreHub, Discord/Slack
notifications, deploys, studio scripts, later game-side events. Background: the LoreHub CI notes
`docs/design/2026-12-15-2026-lorehub-ci-integration-summary.md`. Code searches below were scoped per crate and are
lower bounds.

## What Swarog has today

- **No outbound webhook path and no SSRF guard.** Every outbound HTTP call goes to an operator-configured address.
  Workspace client is `reqwest` 0.12 with rustls (`Cargo.toml`). `check_endpoint` in
  `modules/accounts/src/providers.rs` checks scheme only (HTTPS, HTTP for loopback), it is not an SSRF guard.
- **Event sources:** durable typed (`on_tx`) and raw (`on_tx_raw`, pinned to version 1) subscriptions in
  `core/bus/src/lib.rs`; no wildcard subscribe. topiccheck (`tools/topiccheck/src/main.rs`) requires every
  subscription to name a defined (topic, version) and one hosting process. The one multi-topic consumer is
  `modules/audit` with an explicit `DURABLE_TOPICS` list and a drift test (`modules/audit/src/tests.rs`).
- **Topics worth exposing:** `lorehub.branch_pushed`, `branch_created`, `branch_deleted`, `lock_changed`,
  `repository_changed`; `review.opened`, `updated`, `commented`, `reviewed`, `closed`, `reopened`, `merged`.
  `tracker` has no topics yet (phase F4). Game-side: `user.*`, `character.*`, `friend.*`, `group.*`,
  `match.finished`, `wallet.changed` and others.
- **Delivery pattern to copy:** mail's outbox worker (`modules/mail/src/worker.rs`, `store.rs`): lease, attempt counted
  on claim, backoff 1 s doubling to 5 min, `parked` on give-up, one-row and bulk requeue, Attention/Parked admin tabs.
  review's merge-check queue (`modules/review/src/merge_checks.rs`) is a lighter version (5 s poll, 5 s-300 s backoff,
  dropped after 7 days).
- **Secrets:** AES-256-GCM sealing under `ACCOUNTS_SIGNING_KEK` with rotation (`modules/accounts/src/signing_keys.rs`),
  private to accounts. apikeys stores only digests, useless for HMAC signing.
- **Permissions:** review already checks lorehub rights without importing lorehub: `AuthzQuery.actions(principal,
  "lorehub", Some(repo))` with the constants from `api/lorehub/api/src/lib.rs` (`modules/review/src/rules.rs`).
- **UI:** admin `Point::EntityTab` on another module's entity (lorehub adds a tab to `user`,
  `modules/lorehub/src/admin.rs`); portal repository settings `/r/{id}/settings` with sub-pages like
  `/r/{id}/settings/tracker` (`portal/src/tracker_settings_pages.rs`).
- **Inbound (later, CI statuses):** gateway passthrough prefixes like `/accounts/oidc` (`cmd/gateway-svc/src/addrs.rs`,
  `with_passthrough`), served by the module's `ctx.mount` router.

## Placement

A new module `modules/webhooks` + `api/webhooks` + `cmd/webhooks-svc` fits best. Why not extend:

- **notifications:** in-app inbox per user, writes inside the delivery transaction; webhooks are per resource and URL
  and would give it an outbound attack surface.
- **mail:** command-topic ingress around one SMTP provider; copy its outbox design, do not extend it.
- **scheduler:** emits only `scheduler.fired`; useful for pruning the delivery log, not as a queue.
- **lorehub / review:** wrong owner for the other's events and for game events; every other module would need a copy.
- **Per-module webhooks:** duplicates the worker, secrets, SSRF guard and delivery-log UI.

Shape: subscriptions in the producer's event transaction insert delivery rows (`on_tx`), a worker claims due rows
with a lease and posts. The HTTP call never runs in the handler (10 s handler timeout, open transaction).

## Prior art (primary sources)

- **Standard Webhooks** (https://github.com/standard-webhooks/standard-webhooks/blob/main/spec/standard-webhooks.md,
  v1.0.0): headers `webhook-id` (stable across retries), `webhook-timestamp`, `webhook-signature` (`v1,<base64>`,
  space-separated list for key rotation); HMAC-SHA256 over `id.timestamp.body`; secret `whsec_` + 24-64 random bytes;
  optional Ed25519 `v2a`. Body `{type, timestamp, data}`, small (~20 KB), link big things. Retries for days with
  jittered backoff (example: now, 5 s, 5 m, 30 m, 2 h, 5 h, 10 h, 14 h, 20 h, 24 h); 15-30 s timeout; 3xx is failure,
  410 disables the endpoint, honour `retry-after`. GitLab's signing token already uses it. Rust crate
  `standardwebhooks` 1.4.2 (whether it signs, not only verifies, unconfirmed).
- **GitHub:** `X-Hub-Signature-256`, `X-GitHub-Event`, `X-GitHub-Delivery`; 10 s timeout, no automatic retry,
  redelivery via UI/API, 3-day log, `ping` on creation.
- **GitLab:** Standard Webhooks signing plus legacy `X-Gitlab-Token`; `Idempotency-Key` stable on retry;
  auto-disable after 4 consecutive failures (1 min growing to 24 h), permanently after 40; 2-day log, failures logged.
- **Gitea/Forgejo:** GitHub-compatible headers, 5 s default timeout, native Discord/Slack webhook types,
  `ALLOWED_HOST_LIST` with `loopback`/`private` keywords.
- **Stripe:** retries up to 3 days, no ordering guarantee, thin events (notification, receiver fetches the object),
  30-day payload retention.

## SSRF

- OWASP (https://cheatsheetseries.owasp.org/cheatsheets/Server_Side_Request_Forgery_Prevention_Cheat_Sheet.html):
  http(s) only; resolve, check every address, connect only to the validated IP while keeping the hostname for
  Host/SNI/certificate; no redirects; block loopback, private, link-local, unique-local, multicast, CGNAT and metadata
  (`169.254.169.254`, `fd00:ec2::254`, `100.100.100.200`, Azure `168.63.129.16`); unmap IPv4-mapped and NAT64 first.
- GitLab blocks local networks by default with an admin allowlist (metadata never allowable) and DNS-rebinding
  protection on.
- Rust: reqwest's `dns::Resolve` hook, or `reqwest-ssrf-guard` 0.3.0 (resolver + redirect policy + URL check,
  `deny_local_network()`, port policy); licence and maintenance not checked.
- Real studio case: a self-hosted CI on a LAN needs an operator allowlist for private targets.

## Adapters (raw POST is not enough)

- **Discord:** `POST /webhooks/{id}/{token}`, token in the URL, JSON `content` (2000 chars) / `embeds`;
  set `allowed_mentions` against pings from user text.
- **Slack:** incoming webhook URL is the secret, JSON `text` / `blocks`, answers `ok`.
- **GitHub:** `repository_dispatch` (`event_type`, `client_payload` ≤ 10 keys, < 64 KB) or `workflow_dispatch`
  (`ref`, ≤ 25 inputs); token with `repo` scope.
- **GitLab:** `POST /api/v4/projects/:id/trigger/pipeline` with a project trigger token and `ref`.
- **Jenkins:** Generic Webhook Trigger (`/generic-webhook-trigger/invoke`, token) or git `notifyCommit`.
- **TeamCity:** `/app/rest/vcs-root-instances/commitHookNotification` with basic auth/PAT, or `/app/rest/buildQueue`.
- **Buildkite:** `POST /v2/organizations/{org}/pipelines/{pipeline}/builds`, bearer token `write_builds`.

## Risks against the seam laws

- **Raw forwarding** (`on_tx_raw`) is reserved for zero-coupling sinks like audit; filtering by repository needs typed
  payloads, so typed `on_tx` per supported topic fits better.
- **Internal payloads as public contract:** forwarding event payloads makes every topic shape an external HTTP
  contract the public-api baselines do not cover. A webhooks-owned, versioned envelope avoids that.
- **Fixed topic set:** topiccheck forbids dynamic subscriptions; the exposed set is compiled in, users only filter.
- **Fortress:** permission checks through authz with `*api` constants only, never `modules/lorehub` or `lorehubrpc`.
- **Mount owners:** an inbound endpoint would add a `ctx.mount` owner; needs an explicit decision.
- **Topology-blind:** the SSRF guard and any dev allow-loopback switch must not branch on topology.
- **Live host:** a new `webhooks` schema only; later column changes need a forward migration with the owner's go.

## Open questions for the owner

1. Scope: repository-scoped subscriptions first, or also global / studio / game-resource ones? Which authz action
   gates "manage webhooks": lorehub `admin`/`owner`, or a new action?
2. Module-agnostic key: (authz kind, resource id), with webhooks' own code mapping each kind to its manage action and
   allowed topics (importing only `*api`/`*events` crates)?
3. Payload: own versioned envelope (Standard Webhooks style) or forwarded internal payloads?
4. Secret sealing: a new `WEBHOOKS_SECRET_KEK` with its own rotation, or a shared seal helper?
5. Egress: HTTPS only? Operator allowlist for private targets (LAN CI)?
6. Adapters in v1: which (Discord, Slack, GitHub, GitLab)?
7. Deployment: which profiles host `webhooks-svc`; in profile-lorehub beside lorehub?
8. Retention of the delivery log and request/response bodies; auto-disable policy (GitLab's 4/40 is a ready model).

## Not checked

The monolith's combination of `ctx.mount` routers with the gateway front, archcheck's exact mount rule, whether
`ring` is allowed in `shared/` (rule 24), reqwest redirect defaults in the accounts clients, how mail's Outbox admin
views are built, whether `public-api` covers `*events` structs, `reqwest-ssrf-guard`'s licence, and whether the
`standardwebhooks` crate signs.
