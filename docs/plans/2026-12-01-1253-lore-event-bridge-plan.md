# Lore event bridge: Subscribe to durable lore.* (lore roadmap step 8)

Status: approved 2026-12-01 (Q1 a, Q2 a, Q3 yes, Q4 the lead runs `--bless-public-api` in Steps 2 and 3 and stops on any diff beyond the added loreevents file or the one accountsapi method, Q5 a; Q5 b recorded in docs/todo/lore.md Deferred)

Parent: `docs/plans/2026-11-24-0004-lore-integration-roadmap-plan.md` (Step 8; also takes over 5d (b), the lore
module's own client id and secret).

## Context

**Requested outcome (owner, 2026-12-01):** "mozesz tez zaczac planowwac kolejny krok z roadmapy". Step 7 (live
milestone) passed on the monolith; Step 8 is next: `modules/lore` follows loreserver's notification stream and
publishes durable `lore.*` events that review (Step 10) and notifications (Step 11) will consume.

**Exclusions:** loreserver is never modified; no Weles or installer work; no admin page (Step 9); no consumers
besides the audit sinks (Steps 10-11); the C# client is untouched.

### Verified facts the plan rests on

Lore paths are relative to the v0.14.0 checkout (tag 317f48b9, `github.com/EpicGames/lore`).
- **Subscribe** is `lore.notification.NotificationService/Subscribe` (`lore-proto/proto/lore_notification.proto`,
  served at `lore-server/src/grpc/notification_service.rs:62`). The request holds one `repository` (16 bytes), no
  filter; there is no server-wide stream. `Event{id, time, repository, oneof}` with `branch_pushed{revision,
  revision_number, branch, user_id}`, `branch_created{branch}`, `branch_deleted{branch}`,
  `resource_locked/unlocked{user_id, resources}`, `obliterate`, `other`. Branches are 16-byte ids, not names;
  `branch_pushed` carries no previous head. No repository create/delete event exists.
- **Lossy:** one tokio broadcast per repo with capacity 200 (`lore-server/src/notification/local.rs:35,50`); a lagging
  subscriber's skipped events are dropped silently and the stream stays open (`notification_service.rs:112`).
  Events for a repo with no subscriber are discarded (`local.rs:57-60`).
- **Reads:** `lore.revision.v1.RevisionService/BranchList` (server-streaming, whole set, `Branch{id, name, latest, ...}`,
  `revision.proto:20,101-116`, `Branch` in `lore/model/v1/model.proto:127-153`; `latest` carries no revision number;
  deleted branches are excluded unless `include_deleted`, which the bridge leaves off) and
  `urc.lock.LockService/Query` (unary, `repeated Lock{resource{branch, hash, description}, owner, locked_at}`,
  `lock.proto:21-31,42,67-73`). Both take the repo from the `lore-partition-bin` request metadata
  (`lore-transport/src/grpc/mod.rs:73-74`); neither is paged.
- **Transport:** all three services are on the gRPC TCP listener, default 41337 (`lore-server/config/default.toml:87-90`,
  `lore-server/src/grpc/server.rs:833-893`); TLS there only when `[server.grpc.certificate]` is set
  (`lore-server/src/server.rs:503-511`). The live host sets only `[server.quic.certificate]`, so gRPC is plaintext today.
- **Auth:** with `resource_claim` set loreserver uses `ResourceGrantsAuthorizer`; an entry matches when it equals
  `urc-<id>` or the wildcard `urc-*` (`lore-server/src/auth/jwt.rs:41-43`), and any match grants read
  (`jwt.rs:106-121`). Subscribe asks `Read` (`notification_service.rs:82-97`); BranchList and Query need only partition
  access (`grpc/tower/partition_access.rs:141-160`). A `client_credentials` token for a client with a global lore grant
  carries `urc-*` (`modules/accounts/src/web/token.rs:440-452`, `modules/lore/src/catalog.rs` `RESOURCE_WILDCARD`), so one
  service token covers every repo. Service tokens last 15 minutes with no refresh token.
- **tonic** in the workspace is 0.14 with `codegen` + `channel` (`Cargo.toml:263`, locked 0.14.9 at `Cargo.lock:5180`); tonic 0.14.9 has a `tls-ring` feature
  (`tokio-rustls/ring`). `aws-lc-rs` must stay out (`dep-invariants` stage).
- **Swarog today:** `modules/lore` has schema `lore` (`lore.repositories`), no bus, no events, no `api/lore`; its only
  background task is the catalog declare with a 1 s doubling backoff capped at 30 s (`modules/lore/src/catalog.rs:33-34,
  159-177`). `register` marks a row granted and `unregister` deletes it outside any transaction
  (`modules/lore/src/service.rs:104-170`, `store.rs`). lore-svc hosts lore with authz and accounts stubs
  (`cmd/lore-svc/src/lib.rs`).
- **Precedents:** worker supervision = `Liveness` + `catch_unwind` wrapper + grace-then-abort `stop_tasks`
  (`modules/scheduler/src/lib.rs:258-296,647-678,751-792`, `modules/mail/src/worker.rs:458-523`); neither restarts a dead
  loop, both turn `/readyz` red. A session advisory lock on a dedicated connection: `modules/scheduler/src/lib.rs:502-522`
  (held per fire only). `emit_tx` in the domain transaction: `modules/groups/src/service.rs:386`. Durable topic gates:
  `tools/topiccheck/src/main.rs` `defined_topics()`, `tools/topiccheck/src/golden.rs` `event_samples_by_crate`,
  audit `DURABLE_TOPICS`/`DURABLE_SPEC_IDS` (`modules/audit/src/lib.rs:50,69`) and its crate list in
  `modules/audit/src/tests.rs:109-140`.

### Overlap: why not extend / depend on X

| Need | Candidate | Decision |
|---|---|---|
| Change stream | Subscribe events as the source of truth | Rejected: lossy without a marker. Events are hints; state comes from BranchList/Query. |
| Leader | scheduler's per-fire lock | Not copied: held for milliseconds. The bridge holds one session lock on a dedicated connection for its lifetime. |
| Supervisor | a shared worker crate | None exists; a third per-module copy of the scheduler/mail trio, plus restart with backoff (new). |
| Service token | HTTP `client_credentials` to the issuer URL | See owner question Q1. |
| Repository events | Lore stream | None exist; `lore.repository_changed` comes from Swarog's own register/unregister. |

## Decisions and invariants

1. **Topics** (`api/lore/events`, crate `loreevents`), one audit sink each, `ALLOW_UNSUBSCRIBED` stays empty:
   - `lore.branch_pushed {repository, branch, branch_name, previous_head, head, pushed_by (optional), revision_number
     (optional)}`; `pushed_by`/`revision_number` are copied from the stream hint when the hint's revision equals the
     reconciled head (Q5)
   - `lore.branch_created {repository, branch, branch_name, head}`
   - `lore.branch_deleted {repository, branch, branch_name, last_head}`
   - `lore.lock_changed {repository, branch, path, hash, owner, locked: bool}`
   - `lore.repository_changed {repository, name, change: "registered" | "unregistered", by}`
   A first sighting of a branch emits `branch_created` only (its `head` is the state); later head changes emit
   `branch_pushed`. Ids are lowercase hex (the authz resource form). Retention: Q3.
2. **State is authoritative, events are diffs, serialized per repo.** Tables `lore.branch_heads (repository, branch, name,
   head)`, key `(repository, branch)`, and `lore.locks (repository, branch, hash, path, owner)`, key `(repository, branch,
   hash)` (`lore-proto/proto/lock.proto:15-31`), both `ON DELETE CASCADE` from `lore.repositories`. A reconcile of repo R
   opens a transaction, takes `SELECT … FROM lore.repositories WHERE id = R AND granted FOR UPDATE` (no row: pending or
   unregistered, nothing happens), THEN reads BranchList and lock Query (10 s deadline each) while holding that row lock,
   diffs against the tables, writes the new state and `emit_tx`s one event per difference, and commits. Snapshot order is
   therefore commit order, in one leader and across a handover, and an unregister (which deletes the row) waits for or
   precedes a running reconcile. A lock that changes owner between two reads emits `locked=false` for the old owner, then
   `locked=true` for the new one. Any failure rolls the whole transaction back, emits included. The emit dedup key is
   `(repo, branch, previous head, new head)` by construction. No event is emitted outside the state transaction (no dual
   write). Correctness never depends on the leader lock.
3. **Baseline is empty.** A repository registers empty in Lore, so its first reconcile emits everything seen since
   registration; no seed-without-emit pass. `unregister` cascades the state away (an unregistered id is never reused,
   `modules/lore/src/service.rs:99-101`). Repositories registered before this step (the live host's `swarog-test`) emit
   their whole current state once after deploy.
4. **Hints, sweep, reconnect.** Per registered granted repo, one Subscribe stream over one shared tonic `Channel`. Every
   stream event of repo R triggers a reconcile of R (coalesced: at most one pending per repo; concurrent ones serialize on
   the row lock). A reconcile runs on every stream (re)open, only after the Subscribe response headers arrived (loreserver
   creates the receiver in the handler, `notification_service.rs:99`, and drops events with no subscriber), and on a periodic sweep of all repos (`LORE_BRIDGE_SWEEP_SECS`, default 60), which is the only catch for
   events dropped while a stream stays open. New and unregistered repos are picked up by the sweep. Known limit (Q5): the bridge
   reports state differences, not history (see Q5).
5. **One leader.** `pg_try_advisory_lock(class, 1)` (two-int form with a lore class id that no other module uses, so it
   never meets scheduler's one-int per-schedule keys, `modules/scheduler/src/lib.rs:502-509`) on a dedicated connection detached from the pool, held while leading, probed with
   a query every 5 s; a failed probe drops the streams and returns to candidacy. Correctness never depends on the lock
   (invariant 2); it only avoids N replicas doing the same work. Followers retry acquisition every 5 s.
6. **Supervision.** The scheduler/mail trio (`Liveness`, `catch_unwind` wrapper, grace-then-abort stop), plus restart: a
   failed connect, stream or reconcile retries with 1 s doubling to a 30 s cap (the `catalog.rs` backoff). `/readyz` check
   `lore-bridge`, only when the bridge is configured: red when the task died, or when this process leads and the last
   complete sweep is older than 3 sweep periods; a follower is green.
7. **Config** (typed, read at `init`, the `LORE_*` pattern): `LORE_GRPC_URL`, `LORE_BRIDGE_CLIENT_ID`,
   `LORE_BRIDGE_CLIENT_SECRET` all three or none (none: no bridge, one info log, no check; partial or malformed fails
   startup; set without `LORE_AUDIENCE` fails startup, since only that audience gets a `urc-*` token,
   `modules/accounts/src/web/token.rs:429-450`); `LORE_GRPC_CA_FILE` optional for `https` (Q2, owner 2026-12-01: the `core/edge` `TrustAnchor` model,
   `core/edge/src/tls.rs:343-384`: set = trust exactly that CA with no system fallback, unset = the OS trust store
   through `rustls-platform-verifier`; ring provider only); `LORE_BRIDGE_SWEEP_SECS`. Each call has a 10 s deadline, except
   the Subscribe stream itself.
8. **Service token.** Minted for the configured client and lore's `LORE_AUDIENCE` passed explicitly (Q1), cached, renewed when under 2 minutes remain or on an
   `UNAUTHENTICATED` answer. The operator creates the confidential client in the portal and grants it a global lore role
   holding `read`; the token then carries `urc-*`. `Forbidden` from the mint (no global lore role) is a setup error: the
   bridge logs it, stays red and retries only on the sweep period, never in a tight loop. Erratum (2026-12-01, Step 4b): an
   `Unauthorized` mint (wrong or revoked client secret) is handled the same way as `Forbidden`: a setup error, not a
   reason to retry fast.
9. **Both topologies.** The bridge lives in `modules/lore` and runs wherever lore is hosted: `cmd/server` and
   `cmd/lore-svc`. No `cmd/*` change beyond what Q1 needs.
10. **repository_changed** is emitted in the same transaction that marks a row granted (registered) and that deletes a
    granted row (unregistered). The pool versions of `Store::mark_granted` and `delete_granted`
    (`modules/lore/src/store.rs:57-61,87-90`) are replaced, not kept beside the tx versions; `delete_unsettled` emits nothing.

## Steps

**Step 1: vendor the notification, revision and lock packages** `[sonnet]` core-implementer.
Add `lore.notification`, `lore.revision.v1` (BranchList and the types it needs), `urc.lock` and their model
dependencies to `vendor/lore-wire` as Lore's committed generated code, client side only, same layout rules as Step 6. If
Q2 is (a), enable tonic `tls-ring` and update the `Cargo.toml:259-261` comment that says every TLS feature stays off. Gate: `dep-invariants` (one axum, no `*-sys` from Lore, no aws-lc-rs).

**Step 2: `loreevents` topics, audit sinks, repository_changed** `[opus]` core-implementer.
`api/lore/events` (template `api/groups/events`, `golden_samples()`), workspace member, topiccheck `defined_topics` and
golden samples, audit `DURABLE_TOPICS`/`DURABLE_SPEC_IDS` plus the crate list in `modules/audit/src/tests.rs`, the
`domain-modules.md` audit count. lore takes the bus; `mark_granted` and `delete_granted` run in a transaction with
`emit_tx` of `lore.repository_changed`. Contract golden blessed with `--bless-contract-golden`; the public-api baseline
per Q4. Unit tests: a register emits once, a repeat emits nothing, a failed grant emits nothing, an unregister emits once.

**Step 3: service token for lore** `[opus]` core-implementer. Per Q1; for (a): a wire-only `accountsapi` method (no
`#[http]`, so no secret exchange on the gateway), added to `accountsrpc::remote_factories()`, taking client id, secret and
the audience. lore already requires accounts and lore-svc already runs its stub, so requirecheck is unaffected. Unit tests: wrong secret refused, a client without
a lore grant gets no `urc-*`, a deleted client is refused. Erratum (2026-12-01, after the step): a client without access to the
audience gets no token at all, `Forbidden` (authz `audience_access` answers `Denied`, as HTTP `/token` already does).

**Step 4a: bridge state and reconcile** `[opus]` core-implementer.
Tables (`migrate` DDL), the reconcile transaction behind a `LoreReads` trait (BranchList + Query for one repo), the
diff and `emit_tx` per decision 2-3. Sequential live-Postgres unit tests with a fake `LoreReads`: first reconcile emits
created+pushed; A→B emits one push with previous A; A→B→A over three reconciles emits two pushes; two reconciles racing
on one change emit once; a stale snapshot committed after a newer one cannot rewind (the row-lock interleaving); an
unregister during a reconcile leaves no rows and no events after it; a pending row emits nothing; lock add/remove emits
`locked` true/false and an owner change between reads emits false then true; a hint whose revision matches fills
`pushed_by`. Erratum (2026-12-01): a first reconcile emits `branch_created` only, per decision 1, not created+pushed.

**Step 4b: config, client, token cache, fake loreserver** `[opus]` core-implementer.
Config (decision 7) with an `EnvCase` per failing variable in the lore block of `tools/conformance/src/policy.rs:1678-1720`
(including bridge-without-`LORE_AUDIENCE`); the tonic client implementing `LoreReads` and Subscribe (partition metadata,
bearer, deadlines, TLS per Q2); the token cache (decision 8); a test fake loreserver serving the three services from
`lore-wire`'s server side, mounted like Step 6's. Unit tests: config validation, token renewal, the client against the fake.

**Step 4c: leader, supervision, readiness** `[opus]` core-implementer.
Decisions 5 and 6. Unit tests: leader exclusivity with two candidates on live Postgres; a killed leader connection hands
over; a dead task restarts with backoff; stop is graceful; readiness red on a stalled sweep, green on a follower.

**Step 4d: streams, hints, sweep** `[opus]` core-implementer.
Decision 4. Unit tests against the fake: reconcile after headers; a hint triggers one reconcile; a dropped event is caught
by the sweep; a new repo is picked up; an unregistered repo's stream closes.

**Step 5: split proof** `[opus]` test-author.
A splitproof group with a fake loreserver in the proof process: lore-svc's bridge (with a real accounts-svc token) emits
`lore.branch_pushed` and `lore.lock_changed` for a fake push and lock, and the audit sinks in their svc record them;
the monolith twin. One red run with the reconcile emit removed.

**Step 6: docs** `[sonnet]` docs-writer.
`docs/reference/lore.md` (bridge setup: service client, global grant, env vars, gRPC TLS on loreserver),
`.claude/rules/domain-modules.md` lore and audit entries, the `lib.rs` header, `docs/todo/lore.md` leftovers, roadmap Step 8
"Scope as landed".

**Owner check (live):** on the hetzner host after the planned redeploy, a `lore push` and a lock show up as
`lore.*` rows in the audit table. Added to `docs/todo/lore.md` `## Owner checks`.

Each code step: core-reviewer after the commit; the workspace test suite between steps per safe-verification; splitproof
only after Steps 1-4d are final.

## Owner questions

- **Q1 service token:** (a, recommended) a wire method on `accountsapi` that runs the same `client_credentials` path for
  a client id and secret, so lore needs no issuer URL and no trust for its certificate in either topology; (b) lore calls
  the issuer's `/token` over HTTPS, which needs `LORE_TOKEN_URL` plus a CA file for a self-signed issuer.
- **Q2 TLS to loreserver:** (a, recommended) accept `http://` and `https://` (tonic `tls-ring`, `LORE_GRPC_CA_FILE`), `http`
  logs a warning that the service token crosses in clear; (b) `http` only for now (same host or private network).
  Decided 2026-12-01: (a) with the trust model of decision 7 (CA file pins, otherwise the OS trust store), not
  tonic's built-in roots.
- **Q3 retention:** recommended `MinRetention{30d}` for all five topics (review and notifications subscribe from
  registration on); none `NOT_LOGGED`.
- **Q4 public-api baseline:** `loreevents` is a new public crate whose baseline needs `--bless-public-api`, which agents
  never run. Do you bless it, or allow it once for this step?
- **Q5 what the events are (structural):** (a, recommended) state differences enriched from the hint: between two reads
  A→B→C is reported as A→C, A→B→A and a lock+unlock are not reported at all, and `pushed_by`/`revision_number` are filled
  only when the hint matches the read head; (b) push history: each hint's revision is applied in `revision_number` order
  and gaps are filled with `RevisionList` (`revision.proto:20-35`), which is more code and pulls a Step 10 package forward.
  Review (Step 10) needs heads, not history, for merged detection; changing this later is a DROP-and-boot-fresh contract
  change.
