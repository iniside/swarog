# Outbound webhooks
Version: 9

Priority: next
Area: lore

## Context

Owner, 2026-12-20, on the LoreHub roadmap (milestone **LoreHub 1: Webhooks**, item SWG-408): "mozna zaczac od webhooks i
tak sie przydadza do innych modulow najpewniej". On where the event list lives: a design where every new producer needs
an edit in the webhooks module "lamie zasade izolacji" and was rejected; the command-topic design below ("wariant C")
was accepted ("ok to tak mozna zrobic"). Accepted as proposed: v1 subscriptions are per repository, managed by
lorehub `admin`/`owner` and received with `read`, rights checked at create and again before every send; only the
generic signed webhook (Discord/Slack adapters later, GitHub/GitLab triggers are SWG-411); secrets sealed under
`WEBHOOKS_SECRETS_KEK`; HTTPS only, private targets only through the operator allowlist, metadata addresses never;
retry with backoff for about 24 h, then park; an endpoint is disabled after 4 consecutive failures (a success resets
the count) and at once on 410 (read as 4 consecutive parked deliveries, see **Delivery semantics**; to confirm at
approval); a 14-day delivery log with stored bodies cut at about 20 KB; a portal page under
`/r/{id}/settings/webhooks` with a mockup first; hosted in `profile-lorehub` and `profile-full`. On SWG-375 (shared
sealing and `core/outbound`, real-world-shop step 6): the two sessions agree its timing; this plan builds on it and
does not duplicate it.

Outcome: a repository admin adds a webhook in the portal (URL, event types), receives signed Standard Webhooks POSTs for
pushes, branches, locks, repository changes and merge request events of that repository, sees each delivery with its
request and response, and can ping and redeliver. A new module exposes its own events as webhooks without any change to
the webhooks module.

Excluded: adapters (Discord, Slack, GitHub, GitLab, Jenkins), inbound endpoints and CI statuses (SWG-409, SWG-410),
subscriptions on anything but a lorehub repository in v1 (the contract is generic, only lorehub and review produce),
a control-plane admin page for webhooks, a KEK rotation tool, secret rotation with an overlap window, ordering
guarantees, store or game producers, the C# client, Weles, admindiff and admincheck.

Research: `docs/research/2026-12-15-2031-outbound-webhooks-summary.md` (prior art, SSRF, placement) and three
researcher reports of 2026-12-20 (placement and overlap, event sources, patterns), summarized under **Facts**.

### Design: the webhooks contract (wariant C)

The webhooks module knows no producer. It owns two durable topics in `api/webhooks/events`, the mail precedent of a
command topic its owner defines and consumes (`.claude/rules/domain-modules.md`, mail):

- `webhooks.source_declared` v1: a producer announces a source: `source` (its module name), `kind` (the authz kind
  of the resources it emits for), `manage_actions` (any one of them lets a caller manage subscriptions on a resource of
  that kind) and `event_types` (each: `name`, `version`, `description`, `read_action` the subscription's creator
  must hold to receive it). Emitted by the producer in `start`, every boot, in its own transaction; webhooks upserts by
  `(source, kind)` and ignores a declaration equal to the stored one.
- `webhooks.dispatch_requested` v1: `source`, `kind`, `resource`, `event_type`, `event_version`, `occurred_at`,
  `data` (JSON object, the producer's public payload). Emitted by the producer in the same transaction as its own fact.

A producer imports only `webhooksevents` (a contract crate); it gets no `requires(webhooks)` and boots without
webhooks in its process or profile. Webhooks never imports a producer's crates. Adding a producer is a change in that
producer only. The producer owns its public payload shape and versions it with `event_version`; webhooks wraps it in its
own envelope. When two sources declare the same kind, a caller needs one of the manage actions of every source of that
kind (the strictest union), and an event type name is unique per kind (a second source declaring a taken name is logged
and its type ignored).

Declaration rules:

- A producer declares in the background from `start` with a backoff capped at 30 s, like lorehub's authz catalog
  (`modules/lorehub/src/catalog.rs`), never blocking `start`, and again every 24 h, so a webhooks deployment added later
  sees every live source within a day although the topic keeps 30 days. A `/readyz` check `<module>-webhooks-source`
  is red until the first declaration commits.
- A declaration carries `declared_version` (a constant the producer bumps when its type list changes); webhooks keeps
  the stored declaration unless the incoming `declared_version` is higher, so an old and a new replica in a rolling
  deploy do not flip the list. Equal version and equal content is a no-op.
- A type a newer declaration drops stays on the subscriptions that hold it but is no longer offered at create, and
  fan-out never matches it. A dispatch whose `source` is not the declared owner of `(kind, event_type)`, or whose
  `event_version` is not the declared one, is dropped with a log line and a counter (handler returns Ok).

### Delivery semantics

- Envelope: `{"type": "<event_type>", "version": n, "timestamp": "<occurred_at>", "resource": {"kind", "id"}, "data": {...}}`.
  Headers per Standard Webhooks v1: `webhook-id` (the delivery id, stable across retries and redeliveries of one
  delivery), `webhook-timestamp`, `webhook-signature: v1,<base64 HMAC-SHA256 over id.timestamp.body>`. Secret
  `whsec_` + 32 random bytes, generated by webhooks, shown once at create and at rotate, stored sealed.
- Size: a producer bounds `data` to `webhooksevents::MAX_DATA_BYTES` (64 KiB) before emitting, cutting its own long
  fields (revision lists, descriptions, comment bodies) and marking them `*_truncated`; webhooks drops a larger dispatch at
  fan-out only as a guard (logged, counted, handler returns Ok). The delivery row keeps the whole envelope, so every
  retry and redelivery sends the same bytes; the delivery log shows request and response bodies cut at 20 KiB when it is
  read (step 2c).
- Send: through `core/outbound` (no proxy, no redirects, SSRF guard connecting to the validated address, operator
  allowlist), 15 s timeout, response body kept up to 4 KiB. 2xx is success; 3xx, 4xx, 5xx and transport errors are
  failures; 410 disables the subscription at once; `retry-after` (seconds) may lengthen a wait, never shorten it: the wait is the
  scheduled one or the asked one if longer, capped at the next schedule entry (the scheduled wait for the last; owner,
  2026-12-20).
- Retry schedule after the first attempt: 5 s, 5 min, 30 min, 2 h, 5 h, 10 h, 6 h (about 23.5 h in all), then the
  delivery is `parked`. A parked delivery adds one to the subscription's consecutive-failure count and a delivered one
  resets it; at 4 the subscription is `disabled` (reason `failing`) and its pending deliveries park. So a dead endpoint is
  disabled about a day into the outage, after its fourth delivery exhausts the schedule. The count, the reset and the
  disable are one atomic `UPDATE ... RETURNING` on the subscription row; every worker-driven state change bumps
  `revision`, so a manager's stale form cannot re-enable silently. A manager re-enables it, which resets the count;
  redeliver requeues a parked or delivered delivery under the same `webhook-id`.
- `ping` sends type `webhooks.ping` with an empty `data`, one attempt, no retry; its result is shown and it never touches
  the failure count or the state, a 410 included.
- Before each send the worker checks that the subscription is active and that its creator still holds the event type's
  `read_action` on the resource (`AuthzQuery`, outside any transaction). A definite answer without it parks the delivery
  and disables the subscription (reason `creator_lost_access`); an unavailable or failed authz reschedules the attempt and
  counts as nothing. Re-enabling, or changing the event types, by a manager makes that manager the creator (owner,
  2026-12-20).
- `user.deleted` (`webhooks.user-deleted.v1`, AfterRegistration): the delivery transaction disables the user's
  subscriptions (reason `creator_deleted`) and clears their creator id. Stored request bodies may hold user ids for at most
  the 14-day log retention.
- Known limit: a declaration is re-sent every 24 h, so in the worst case a new webhooks deployment offers a source's types
  a day late.
- No ordering guarantee; at most 8 sends in flight per process.
- Retention: deliveries and attempts older than 14 days are deleted by the webhooks worker's own hourly prune (an
  idempotent delete, safe on several replicas), not by a scheduler schedule, so the scheduler's seeded list does not
  grow per consumer.

### Facts the plan rests on

Anchors were read by the researchers, not LSP-confirmed; each step's implementer re-checks the ones it relies on.

- **Outbox and worker:** mail's claim with `FOR UPDATE SKIP LOCKED`, lease, `generation` CAS, park, liveness stamp and
  readiness (`modules/mail/src/store.rs:262-317`, `modules/mail/src/worker.rs:97-280`, `modules/mail/src/lib.rs:264-285`).
  A delivery handler writes rows in the delivery transaction and never calls HTTP (`modules/notifications/src/lib.rs:181-277`,
  `modules/review/src/merge_checks.rs:1-11`).
- **Bus:** `on_tx` with a versioned `SubscriptionSpec` (`core/bus/src/lib.rs:352`); no wildcard; topiccheck requires
  compiled-in subscriptions (`tools/topiccheck/src/main.rs`). The delivery's `event_id` is stable, effects are
  exactly-once for a transactional consumer (`.agents/shared/gamebackend.md`, the event bus).
- **Authz without imports:** review checks lorehub rights with `AuthzQuery.actions(principal, "lorehub", Some(repo))`
  and the constants of `api/lorehub/api/src/lib.rs:20-35` (`modules/review/src/service_helpers.rs:33-40`); no read is
  NotFound, read without manage is Forbidden (`modules/lorehub/src/members.rs:52-70`). The authz resource of a
  repository is its 32-hex id, not `urc-{id}` (`modules/lorehub/src/catalog.rs:93-95`).
- **Sources:** lorehub emits `branch_pushed`, `branch_created`, `branch_deleted`, `lock_changed` through
  `record` (`modules/lorehub/src/event_log.rs:26`, called from `reconcile.rs:548,594,616,715`) and
  `repository_changed` at `modules/lorehub/src/service.rs:471`; review emits its seven topics from
  `modules/review/src/service.rs`, `service_helpers.rs:371-385` and `merge_checks.rs:434`. Every payload carries the
  repository id. `lock_changed` has no branch name; review's `source_branch`/`target_branch` are lorehub branch ids
  (`modules/review/src/store.rs:88,528`).
- **Ops through the gateway:** `#[rpc(prefix)]` trait with `#[http(..., auth="user", path_args(...))]` and the
  `opsapi` `SLOT`, `BINDING_SLOT`, `LOCAL_SLOT`, `EDGE_SLOT` contributions (`api/lorehub/api/src/lib.rs:359-425`,
  `modules/lorehub/src/lib.rs:484-494`); the portal's API key role policy is `SWAROG_PORTAL_API_POLICY`
  (`scripts/lib/portal.sh:152`) with a test that fails on a missing op (`portal/src/gateway/policy_tests.rs:175-236`).
- **Audit drift guard:** every declared topic is in audit's `DURABLE_TOPICS` or in `NOT_LOGGED` with a reason
  (`modules/audit/src/tests.rs:70-121`); mail's command topic is in `NOT_LOGGED`.
- **Compositions:** `profile-lorehub = [lorehub, review, tracker, audit, notifications]` (`cmd/server/Cargo.toml`),
  feature tests in `cmd/server/src/feature_tests.rs`; wiring lists per the `add-game-module` skill steps 4 and 5.
- **SWG-375** (not landed): `shared/sealing` (AES-256-GCM seal/open moved from `modules/accounts/src/signing_keys.rs:301,319`)
  and `core/outbound` (client builder, SSRF guard with an allowlist).

### Overlap: why not extend

- **mail:** an outbox around one SMTP provider fed by its own command topic, storing no addresses; webhooks copies its
  worker shape and its command-topic ingress, but per-resource URLs, secrets and authz do not belong in mail.
- **notifications:** a per-user in-app inbox written in the delivery transaction; adding outbound HTTP would give it an
  attack surface and a per-resource model it does not have.
- **audit:** a raw sink of internal payloads; webhooks must filter by resource and must not expose internal shapes.
- **review merge checks:** the right fan-out-in-the-delivery-tx shape, but retry-forever and a 7-day drop do not fit
  user URLs.
- **scheduler:** emits named ticks only; seeding a schedule per consumer is the per-consumer central edit this design
  avoids.
- **lorehub-owned webhooks:** every other producer would need its own copy of the worker, secrets, guard and UI.

## Steps

### Step 1 (SWG-421): Webhooks contracts [core-implementer, opus, medium]

(a) New `api/webhooks/events` (`SourceDeclared`, `DispatchRequested`, their `bus::define` descriptors, v1,
`MinRetention{30d}`, `declared_version` on `SourceDeclared`, the 64 KiB `MAX_DATA_BYTES` and 20 KiB `MAX_LOGGED_BODY_BYTES`
constants), `api/webhooks/api` (`#[rpc(prefix = "webhooks")] trait User`,
all `#[http]`, `auth = "user"`: `sources(kind)`, `list(kind, resource)`, `create(kind, resource, url, event_types,
description)` answering the secret once, `update(id, revision, url?, event_types?, description?, active?)`, `delete(id)`,
`rotate_secret(id)`, `ping(id)`, `deliveries(id, cursor, limit)`, `delivery(id)` with its attempts and bodies,
`redeliver(delivery_id)`; reads `#[retry_safe]`, writes not), `api/webhooks/rpc`. (b) First: everything else compiles
against it. (c) Design above. Tests: serde round trips of both payloads (unknown fields tolerated), `MAX_DATA_BYTES`
pinned. Verification: `cargo test -p webhooksevents -p webhooksapi`.

### Step 2a (SWG-422): Webhooks module: schema, catalog and fan-out [core-implementer, opus, medium]

(a) New `modules/webhooks` (schema `webhooks`: sources, subscriptions with sealed secret, revision, state, disable
reason, creator and failure count, deliveries keyed unique by the dispatch's bus `event_id` and subscription, attempts;
`migrate` through `lifecycle::Ddl`); subscriptions `webhooks.source-declared.v1` (Genesis), `webhooks.dispatch-requested.v1`
and `webhooks.user-deleted.v1` (AfterRegistration); `WEBHOOKS_SECRETS_KEK` required, unset or malformed fails `init`.
(b) After step 1 and SWG-375. (c) `requires`: `authz` (resolved in `init`, used by 2b and 2c). The dispatch handler only
inserts one pending delivery per active subscription of `(kind, resource)` holding the event type, in the delivery
transaction; no authz call and no HTTP in it. Declaration rules and the `user.deleted` rule as in **Design** and
**Delivery semantics**. Tests: a dispatch with no subscription inserts nothing; two subscriptions get one delivery each; a
replayed delivery (same `event_id`) inserts nothing; an oversized `data` is dropped with Ok; a lower `declared_version`
does not replace the stored one; a dispatch from a source that does not own the type, or with another version, is dropped;
a dropped type is not matched; `user.deleted` disables and clears. Verification: `verifyctl test -- -p webhooks`.

### Step 2c (SWG-423): Webhooks user ops [core-implementer, opus, medium]

(a) `modules/webhooks`: the `User` ops and their `opsapi` and `EDGE_SLOT` contributions, secret generation and sealing
through `shared/sealing`. (b) After 2a. (c) Every op asks `AuthzQuery` for the caller's actions on `(kind, resource)`:
no read action of any declared type is NotFound, read without a manage action of every source of the kind is Forbidden;
`create`, `update` and a re-enable refuse (Forbidden) a type whose `read_action` the caller lacks and (Invalid) a type the
kind's sources do not offer or a URL that is not `https` or that `core/outbound`'s guard refuses; `update` is
compare-and-set on `revision`. Tests: a non-admin reader is Forbidden and a non-reader NotFound; a type the caller cannot
read is Forbidden; an undeclared type and an `http://` URL are Invalid; a stale revision is Conflict; the `deliveries` and `delivery` reads return request and response bodies cut at
`MAX_LOGGED_BODY_BYTES` (20 KiB) while the stored envelope stays whole; the secret is stored
sealed and returned only by `create` and `rotate_secret`; two sources of one kind need both manage actions.
Verification: `verifyctl test -- -p webhooks`.

### Step 2b (SWG-424): Webhooks delivery worker [core-implementer, opus, high]

(a) `modules/webhooks`: the worker started in `start` (claim, lease below the 15 s timeout plus margin, `generation` CAS,
the retry schedule, park, the consecutive-failure disable, 410, `retry-after`, the creator check, at most 8 in flight),
signing, the envelope, `ping` and `redeliver`, the hourly 14-day prune, metrics (attempts, failures, parked gauge, oldest
pending), `/readyz` check `webhooks-delivery` (red when the loop died or its liveness is stale). (b) After 2c. (c) Delivery
semantics above; sends only through `core/outbound`; no transaction is held across a send. SWG-375 and SWG-439 (merged) provide `outbound::Guard::new(Allowlist).validate(url, SchemePolicy)`
(webhooks passes https only), `ClientBuilder` -> `PinnedClient` pinned to the validated addresses, and `read_capped`;
send only through `PinnedClient::send` (reqwest's own `.send()` error carries the full URL), never log `Target::url()`,
`Response::url()` or an `error_for_status` error unstripped, and write allowlist entries for embedded IPv4 in v4 form.
This step adds the claim and prune indexes on deliveries. This
step adds to `core/outbound` an extra root CA option on the client builder (a test HTTPS receiver with a test
certificate), with its tests there. Tests (a
local HTTPS receiver on an allowlisted loopback address): the signature verifies with the stored secret over `id.timestamp.body`; a 500 then 200
retries once; four parked deliveries in a row disable the subscription and park its pending deliveries, a delivered one in
between resets the count; an authz outage reschedules without counting; 410 disables at
once; a 302 is a failure and is not followed; a creator who lost `read` parks the delivery and disables with
`creator_lost_access`; redeliver keeps the `webhook-id`; a crash after the send and before the mark sends again with the
same `webhook-id` (at-least-once); the prune deletes only rows past 14 days; a ping
answering 410 changes nothing; retry and redeliver send the stored envelope byte for byte (the 20 KiB cut
is only on read, step 2c). Verification: `verifyctl test -- -p webhooks`.

### Step 3 (SWG-425): webhooks-svc and composition [core-implementer, sonnet, medium]

(a) `cmd/webhooks-svc` (with an authz stub), `cmd/server` (`webhooks` feature in `profile-lorehub` and `profile-full`,
`lib.rs` cfg entry, `feature_tests.rs`), `cmd/gateway-svc` (webhooks stub), `tools/checkmodules` Split profile,
`tools/processctl` fleet and its snapshot test, `tools/conformance` policy and input golden, `tools/opscatalog-gen`,
topiccheck: remove both `webhooks.*` entries from `ALLOW_UNSUBSCRIBED` (SWG-496 added them with `defined_topics()` and the golden entries; `--durability-strict` must then see a subscriber in the monolith and Split profiles alike),
a `WEBHOOKS_SECRETS_KEK` in every launcher that boots the module (the processctl fleet env, devctl, the
splitproof fleet, the `cmd/server` test harness, both compose files) with a fixed dev value, `scripts/lore-install.sh`
(generate and keep a real one, leave the outbound allowlist empty) and the host profile used at redeploy, and the new ops
in `SWAROG_PORTAL_API_POLICY`. (b) After 2b, before any producer. A boot of `profile-full` without the KEK fails, so no launcher may be missed. (c) `add-game-module` steps 4 and 5; the shop
plan's step 5 is the precedent. Verification: `cargo test -p server -p audit`, `cargo build -p webhooks-svc -p gateway-svc`.

### Step 4 (SWG-426): lorehub as a webhook source [core-implementer, opus, medium]

(a) `modules/lorehub`: `start` emits `webhooks.source_declared` (source `lorehub`, kind `lorehub`, manage
`admin`/`owner`, read `read`; types `branch.pushed`, `branch.created`, `branch.deleted`, `lock.changed`,
`repository.changed`, each v1); `event_log::record` and the `repository_changed` emit at `service.rs:471` also emit
`dispatch_requested` in the same transaction, with a public payload built from lorehub's own data in that transaction. Fields
(user ids as ids, no handles): `branch.pushed` branch id and name, previous head, head, `pushed_by`, `first_push`,
`on_default_branch`, `revisions` (signature, message, committed at, committed by, created by; the last two as declared by
the Lore client) and `revisions_truncated`; `branch.created` the same without previous head and `first_push` (a seeded
creation is not dispatched); `branch.deleted` branch id and name, last head; `lock.changed` branch id, branch name (empty
when lorehub no longer has the branch), path, owner, locked; `repository.changed` name, change, by. Each payload also
names the repository (id and name). Revisions are cut to fit `MAX_DATA_BYTES`. (b) After step 3. (c) lorehub gains no `requires`; only the `webhooksevents`
dependency. Tests: each fact emits exactly one dispatch with the expected type and payload in its transaction (a rolled-back
reconcile emits neither); a push with 50 long messages stays under `MAX_DATA_BYTES` with `revisions_truncated`; a lock on a
deleted branch has an empty name; the background declaration retries and the readiness check turns green; the declaration lists the five types; lorehub boots and reconciles in a process without webhooks.
Verification: `verifyctl test -- -p lorehub`.

### Step 5 (SWG-427): review as a webhook source [core-implementer, sonnet, medium]

(a) `modules/review`: `start` declares source `review`, kind `lorehub`, manage `admin`/`owner`, read `read`, types
`merge_request.opened`, `.updated`, `.commented`, `.reviewed`, `.closed`, `.reopened`, `.merged` (v1); each of the
seven emit sites also emits `dispatch_requested` in its transaction with review's own public payload (never the
`reviewevents` struct): every type carries the repository id, `merge_request_id`, `number` and `title`; `opened` adds
source and target branch ids, author id, draft, reviewer ids and description; `updated` adds change, actor id and handle,
draft, reviewer ids, added reviewer ids and description; `commented` adds comment id, thread root, actor id and handle,
body, file, line, side and revision; `reviewed` adds verdict, actor id and handle, body and comment id; `closed` and
`reopened` add actor id and handle; `merged` adds source and target branch ids and heads, merged-by id and handle,
`into_default_branch` and merge revision. Branches are lorehub branch ids in v1 (review stores no names); description and
body are cut to fit `MAX_DATA_BYTES` with a `*_truncated` flag. (b) After step 4 (same pattern). (c) Copy step 4's helper shape. Tests: one dispatch per write with the expected
type and fields; a long description is cut with its flag; the declaration lists seven types. Verification: `verifyctl test -- -p review`.

### Step 6 (SWG-428): Webhooks mockup [mockup-implementer, sonnet, medium]

(a) `UILayout/portal/repo-webhooks.html` (list with state and last delivery, add/edit form with the event-type checkboxes
from `sources`, the one-time secret box, ping, rotate, delete) and `UILayout/portal/repo-webhook-deliveries.html`
(delivery list, a delivery with its attempts, request and response, redeliver), a Webhooks entry in the settings nav of
`repo-settings.html`; republish the Lore Portal mockups artifact. (b) Before the portal pages. (c) Existing settings
primitives; styling is the owner's later. Verification: open both pages in a browser.

### Step 7 (SWG-429): Portal webhook pages [mockup-implementer, opus, medium]

(a) `portal/src` (new `webhooks_pages.rs` and tests, templates, routes behind the session and CSRF under
`/r/{id}/settings/webhooks`, `/new`, `/{sub}`, `/{sub}/deliveries`, `/{sub}/deliveries/{delivery}` and the POST forms for
create, update, delete, ping, rotate and redeliver), the fake gateway's webhooks ops, the settings nav entry. (b) After 6 and
3. (c) Every call is a `webhooks.*` gateway op with the user's token; the secret is shown once on the page after create or
rotate and never stored by the portal. Tests: a reader without admin sees no Webhooks entry and gets the op's 403 page;
create shows the secret once; the delivery page shows request and response; redeliver posts with CSRF. Verification:
`cargo test -p portal`.

### Step 8 (SWG-430): Goldens and verifyctl [core-implementer, sonnet, medium]

(a) Contract golden and public-API baselines for the new crates, topiccheck golden, `verifyctl --fast` per the
safe-verification skill. (b) After all code steps. (c) A blessed line not caused by this plan stops the step.

### Step 9 (SWG-431): Split proof of webhooks [test-author, opus, high]

(a) `tools/splitproof`: a named assertion group on the split fleet through gateway-svc: a repository admin creates a
subscription (a reader gets 403); a push through the fake loreserver and a merge request open reach a loopback receiver
(allowlisted in the proof fleet) as signed POSTs whose signature verifies; the delivery log shows them; revoking the
creator's read disables the subscription and the next push is not sent; a receiver answering 410 disables it. (b) After 8.
(c) The at-risk path is lorehub-svc and review-svc emitting while webhooks-svc delivers. Verification: splitproof per the
safe-verification skill, once.

### Step 9a (SWG-547): Trusted test root for webhooks outbound [core-implementer, opus, medium]

(a) `modules/webhooks`: a new env `WEBHOOKS_OUTBOUND_EXTRA_ROOTS` (constant beside `OUTBOUND_ALLOWLIST_ENV` in `modules/webhooks/src/lib.rs:45`) names a PEM file of one or more root certificates; `init` (`lib.rs:257`) reads it and `send::Outbound` passes each to `ClientBuilder::add_root_certificate` (`core/outbound/src/client.rs:44`) beside the built-in roots, replacing the test-only `Outbound::trusting` (`send.rs:74`) path or building on it. Unset = no extra roots; set but unreadable, empty or not PEM = init fails with a message naming the variable (same rule as a malformed KEK). The guard and allowlist are unchanged: an extra root never widens which addresses may be dialled. (b) `tools/processctl`: in the Proof flavor only (as `PROOF_WEBHOOKS_OUTBOUND_ALLOWLIST`, `fleet.rs:264`), the launcher mints a CA and a 127.0.0.1 leaf into the fleet run directory before boot (rcgen, as `core/outbound/src/testing.rs` does), sets `WEBHOOKS_OUTBOUND_EXTRA_ROOTS` to the CA file on webhooks-svc and the monolith, and exposes the leaf cert and key paths for `tools/splitproof`. (c) Tests: webhooks unit tests for unset, valid and malformed files; a fleet test that the variable is set only in Proof (ambient value never reaches Development). (d) Owner ruling 2026-12-21: fill the split-proof gap found in step 9 (signed POST and 410 not provable without a trusted test root).

### Step 9b (SWG-548): Split proof of signed delivery and 410 [test-author, opus, medium]

(a) `tools/splitproof` `webhooks_checks.rs`: the receivers serve real HTTPS with the leaf from step 9a. New checks in both topologies: a push reaches receiver R1 as a POST whose Standard Webhooks signature verifies with the subscription's secret (webhook-id, webhook-timestamp, webhook-signature over the exact body) and whose body is the stored envelope; a receiver answering 410 disables its subscription and gets no further delivery. WH4's connection clause gets its own receiver R3 subscribed only to `merge_request.opened` (review note on !208). (b) After 9a. (c) The at-risk path is webhooks-svc's worker dialling out in the split. Verification: splitproof per the safe-verification skill, once.

### Step 10 (SWG-432): Docs [docs-writer, sonnet, medium]

(a) New `docs/reference/webhooks.md` (receiver contract: envelope, headers, signature check, retry and disable rules,
the event types of each source and their payloads; for module authors: how to declare a source and dispatch), the
webhooks entry in `.claude/rules/domain-modules.md` and `docs/reference/module-reference.md`, `docs/reference/lorehub.md`
(webhooks), `docs/reference/lore-deploy.md` (`WEBHOOKS_SECRETS_KEK`, the allowlist), `docs/roadmap/feature-tracker.md`.
(b) Last.
