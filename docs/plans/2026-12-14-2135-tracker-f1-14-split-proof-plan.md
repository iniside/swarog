# Tracker F1.14: split proof and F1 goldens

Status: in progress

## Context

**Requested outcome (owner, 2026-12-14):** complete **F1.14** (formerly `F1.11`), the final verification phase of F1 before Deploy (`F1.15`) and Swarog in Lore (`F1.16`):
1. Prove `tracker-svc` end-to-end across the split topology (and monolith parity) in `tools/splitproof` — covering F1.1–F1.5, F1.8, F1.9, F1.12, F3 Documents, and F1.13 public/portal ops through `gateway-svc` and `admin-svc`, DB-verified, using the real seeded `tracker` and `lore-portal` apikeys role policies.
2. Prove the at-risk cross-process event paths: `lorehub-svc` → `tracker-svc` (commit metadata fetch via `FakeLore` `StorageService::get`, push notification with `user_id` via `NotificationService::subscribe`, default branch via `RepositoryService::repository_get`, automatic `lore-revision` links, `tracker.commits`, F3 plan step union, and `on_default_branch` closing intents) and `accounts-svc` + `scheduler-svc` → `tracker-svc` (`user.deleted` + `scheduler.fired` purge).
3. Bless the F1 baselines/goldens once at the end of F1 (roadmap Decision F) and pass a full `verifyctl --all` rollout.

**Decided, closed (inherited from the roadmap):**
- **Decision D (Weles out of scope):** no changes to `weles/` (fleet toml, manifest, or weles gates).
- **Decision F (One-shot F1 goldens & `verifyctl`):** F1.14 is where `public-api-baseline`, `contract-golden`, `tools/conformance/input-fields.golden.tsv`, codegen freshness, and full `verifyctl --all` run once for all of F1.
- **One test rollout at a time:** `splitproof`, `verifyctl`, and `cargo test` share one local Postgres instance; never run two rollouts concurrently and never set `TESTDB_ALLOW_SKIP=1`.
- **No `cargo fmt`**, max 1000 lines per file.

### What exists today (verified 2026-12-14)

- **Split wiring is complete:** `cmd/tracker-svc` (`:8104` / edge `:9021`, stubs for `authz` `:9018` and `accounts` `:9003`), `cmd/gateway-svc` (`with_describe_routing()` + `Stub::describe_peer("tracker")` serving all 55 `trackerapi::{User, Items}` ops including all 15 `public*` `auth = "none"` ops), `cmd/admin-svc` (`controlplanerpc::remote_factory("tracker")` for `/admin/p/tracker/tracker-vocabulary`), and `tools/processctl/src/fleet.rs:936-1063` are already wired.
- **Event subscriptions are complete:** `Tracker::init` (`modules/tracker/src/lib.rs:257-271`) registers all 8 durable subscriptions (`user.deleted`, `scheduler.fired`, `lorehub.repository_changed` with `Genesis`; `lorehub.branch_pushed`, `lorehub.branch_created`, `review.opened`, `review.updated`, `review.merged` with `AfterRegistration`). `api/tracker/events` is intentionally empty until F4.
- **Current `tools/splitproof` coverage:** only `[AG3]`–`[AG4]` in `tools/splitproof/src/agent_accounts_checks.rs:110-191` touch `tracker-svc` (split-only, testing `parents_of` on agent items/claims). No dedicated tracker user-op, public-read, F3 document, commit-bridge, purge, or admin vocabulary checks exist yet.
- **`FakeLore` (`tools/splitproof/src/lorehub_bridge_checks.rs:94-289`):** mounts `RevisionService`, `LockService`, and `NotificationService` on `:8102` (using `lore-wire`, already in `tools/splitproof/Cargo.toml:75`; `lorefragment` is not needed since `modules/lorehub/src/client.rs:558-561` decodes raw `Fragment { flags: 0, size_content, size_payload }` + `payload`).
  - `LoreClient::fetch_blobs` (`modules/lorehub/src/client.rs:342-429`) calls **`lore.storage.v1.StorageService/Get`** and decodes **Lore's v1 binary metadata blob** (`modules/lorehub/src/metadata.rs:9-123`: `MAGIC = 0x6D65_7461`, `VERSION = 1`, `STRING = 6`, `NUMERIC = 5`).
  - `LoreClient::default_branch` (`:260-329`) calls `RepositoryService::repository_get` whenever a branch head changes (`modules/lorehub/src/reconcile.rs:199-202`).
  - `modules/lorehub/src/ancestry.rs:85-102` verifies `blake3::hash(state) == signature` on every walked revision (`tools/splitproof/src/review_checks.rs:140-142` already has the `revision()` helper for valid blake3-signed states).
  - `BranchPushed.pushed_by` is populated **solely** from `Hint` received over `NotificationService::subscribe` (`event::Event::BranchPushed { user_id, branch, revision, revision_number }`, `modules/lorehub/src/reconcile.rs:530-542`, `streams.rs:135-143, 219-229`), and `commit_links::on_branch_pushed` (`modules/tracker/src/commit_links.rs:66-72, 109-141`) requires `e.pushed_by` (a user UUID holding `WRITE`) plus `on_default_branch = true` to execute closing intents.
  - `want_created` / `want_pushed` in `lorehub_bridge_checks.rs:406, 449-452` omit the F1.9 fields (`revisions`, `revisions_truncated`, `on_default_branch`) that `api/lorehub/events/src/lib.rs:36-62, 109-141` serialize unconditionally, so Step 1 brings `[LB1]`/`[LB2]` up to date alongside `RepositoryServiceServer`.
- **Exact `apikeys` role policies:** `scripts/lib/tracker.sh:12,17,18` (`tracker`, `agent-implementer`, `agent-reviewer`) and `scripts/lib/portal.sh:133` (`lore-portal`). `gateway-svc` caches per-key policies for 5s (`modules/apikeys/src/store.rs:80`), so minting fresh nonce-scoped keys per pass avoids stale cache hits.
- **Goldens & `verifyctl` (`tools/verifyctl/src/stages/mod.rs:56-235`):**
  - `verifyctl --fast` runs 17 `BLOCKING` stages (skipping `ADVISORY` `public-api` and `topiccheck`); `verifyctl --all` adds the 4 `ADVISORY` stages (`public-api`, `topiccheck`, `csharp-client`, and `fuzz` which short-circuits as `NotApplicable` on Windows).
  - Dedicated bless commands: `verifyctl --bless-public-api` (`docs/reference/public-api-baseline/*.txt`), `verifyctl --bless-contract-golden` (`docs/reference/contract-golden/contracts.txt`), `verifyctl --bless-input-golden` (`tools/conformance/input-fields.golden.tsv`), plus `cargo run -p opscatalog-gen` and `cargo run -p csharp-client-gen` for `codegen-freshness` (and `ADMIN_BLESS=1 cargo test -p admincheck drawn_orders` only if `drawn_orders.txt` drifted).

### Overlap: why not extend or depend on X

| Need | Candidate | Difference / Decision |
| --- | --- | --- |
| Fake loreserver for commit metadata & notifications | `tools/splitproof/src/lorehub_bridge_checks.rs` (`FakeLore`) | **Extend in place.** `PROOF_LORE_GRPC_URL` is a single `:8102` endpoint shared by the Proof fleet; add opt-in `metadata_blobs`, `default_branch`, per-repo `NotificationService::subscribe` event channel, `StorageServiceServer`, and `RepositoryServiceServer`, and update `[LB1]`/`[LB2]` for the F1.9 event fields & `RepositoryGet`. |
| Blake3-signed revision states | `tools/splitproof/src/review_checks.rs:140-142` (`revision`) | **Reuse.** Widen `revision()` to `pub(super)` (or move to `lorehub_bridge_checks.rs`) so `[TR7]` constructs valid blake3-signed states that `ancestry.rs:85-102` accepts. |
| Admin vocabulary portal checks | `tools/splitproof/src/apikeys_admin_checks.rs:408-510` (`Opened`, `open`, `toast`, `audit_mark`, `audit_since`, `patient`, `fetch`) | **Widen to `pub(super)` and reuse** in `tracker_admin_checks.rs` rather than duplicating HTML/form/CSRF helpers. |
| Agent-account tracker smoke | `tools/splitproof/src/agent_accounts_checks.rs` (`[AG3]`–`[AG4]`) | **Keep separate.** `[AG]` stays focused on `accounts-svc` `parents_of`; new `tracker_checks.rs` owns `[TR1]`–`[TR8]`. |
| User deletion purge driver | `tools/splitproof/src/main.rs:2662-2731` (`deletion_assertions`) | **Follow `deletion_assertions` pattern.** `modules/tracker/src/purge.rs:1-58` plants a tombstone on `tracker.user-deleted.v1` and clears rows on `scheduler.fired` (`name = 'user-purge'`, `tracker.purge-on-scheduler.v1`), so `[TR8]` triggers `UPDATE scheduler.schedules SET last_fired = to_timestamp(0) WHERE name = 'user-purge'` and waits on `asyncevents.subscriptions`. |

## Owner questions (resolved 2026-12-14: Q1–Q3 accepted with recommended defaults)

- **Q1 — Run `[TR*]` and `[TA*]` in both topologies (`split` + `monolith_parity`)?**
  - *Recommendation:* yes — run with `tag = ""` in split and `tag = "m"` in `monolith_parity` (using `pass_nonce(tag)` and unconditional cleanup, matching `accounts_profile_checks` and `apikeys_admin_checks`), proving both `cmd/tracker-svc` and `cmd/server` parity.
- **Q2 — Include `RepositoryService::repository_get` and `NotificationService::subscribe` push emission on `FakeLore` to prove `on_default_branch` closing intents in `[TR7]`?**
  - *Recommendation:* yes — lets `[TR7]` prove the full cross-process chain (`FakeLore` → `lorehub-svc` → `tracker-svc` → `authz-svc`) including `pushed_by`, `tracker.commits`, F3 plan step union, and `Fixes KEY-n` → `done`.
- **Q3 — Run the `#[ignore]`d `cmd/server/tests/tracker_cli.rs` e2e test (with `TRACKER_CLI_BIN` set) after `verifyctl --all`?**
  - *Recommendation:* yes — run it as a separate sequential rollout at the end of Step 4 to confirm `tracker-cli` works against the final F1 server.

## Invariants

- **I1 (Split-first proof):** every tracker HTTP op is driven through `gateway-svc` (and admin vocabulary through `gateway-svc` `/admin` → `admin-svc` → `tracker-svc`), never dialing `tracker-svc` directly or importing `modules/tracker` into `tools/splitproof`.
- **I2 (Real role policy parity):** `[TR*]` mints fresh nonce-scoped `tracker` and `lore-portal` apikeys keys matching `scripts/lib/tracker.sh` and `scripts/lib/portal.sh` (never mutating a key's policy mid-pass, avoiding gateway's 5s cache) and cleans them up unconditionally, proving both allowed paths and negative policy refusals (`lore-portal` refused on `tracker.claim`).
- **I3 (`FakeLore` compatibility):** new `FakeLore` capabilities (`metadata_blobs`, `default_branch`, notification broadcast) are opt-in via `..Default::default()`, `[LB1]`/`[LB2]` assertions are updated for the F1.9 `BranchCreated`/`BranchPushed` fields and `RepositoryGet` method count, and `[LB1]`–`[LB3]` + `[RV1]`–`[RV5]` remain green.
- **I4 (Isolation & pool discipline):** every check reuses `splitproof`'s 4-connection `PgPool` (`SPLITPROOF_ASSERTION_POOL_MAX`), uses `pass_nonce(tag)` for unique keys/repos/slugs, waits for `asyncevents.subscriptions` cursor rows (`tracker.commit-links-pushed.v1` before pushes; `tracker.purge-on-scheduler.v1` for purge), and cleans up all seeded rows unconditionally (including `authz.*`, `apikeys.*`, `lorehub.repositories`, `tracker.*`).
- **I5 (Decision D & F compliance):** zero edits under `weles/`; F1 goldens blessed once in Step 4 and verified by a full `verifyctl --all` pass with live Postgres and `TESTDB_ALLOW_SKIP` unset.

## Steps

### Step 1: Extend `FakeLore` (`StorageService::get`, `RepositoryService::repository_get`, `NotificationService::subscribe`) and refresh `[LB1]`/`[LB2]` [test-author, flash, independent]
(a) `tools/splitproof/src/lorehub_bridge_checks.rs`, `tools/splitproof/src/review_checks.rs` (widen `revision` helper to `pub(super)` or move to `lorehub_bridge_checks.rs`).
(b) First: `[TR7]` requires `lorehub-svc` to fetch blake3-signed revisions, Lore v1 binary metadata blobs, `default_branch`, and `BranchPushed` push notifications (`user_id` → `pushed_by`) from `FakeLore` (`:8102`), while keeping `[LB1]`–`[LB3]` and `[RV1]`–`[RV5]` green.
(c) Extend `FakeLore` and `Repo` in `tools/splitproof/src/lorehub_bridge_checks.rs`:
- Add opt-in fields on `Repo` (defaulting empty/`None` for `..Default::default()`): `metadata_blobs: HashMap<[u8; 32], Vec<u8>>`, per-revision optional `metadata: Option<[u8; 32]>` on `RevisionItem`, and `default_branch: Option<Vec<u8>>`.
- Add `encode_lore_metadata_v1(message: &str, committed_by: &str, created_by: &str, timestamp_ms: u64) -> ([u8; 32], Vec<u8>)` matching `modules/lorehub/src/metadata.rs:9-123` (`MAGIC = 0x6D65_7461`, `VERSION = 1`, `STRING = 6`, `NUMERIC = 5`) and returning `(sha256_hash, raw_payload)` for `Fragment { flags: 0, size_payload, size_content }` (`modules/lorehub/src/client.rs:558-561`).
- Mount `StorageServiceServer` (implementing `StorageService::get` to serve `metadata_blobs` in `GetResponse` / `Fragment`) and `RepositoryServiceServer` (implementing `RepositoryService::repository_get` returning `default_branch`).
- Add a per-repository `tokio::sync::broadcast` notification channel on `FakeLore` (`FakeLore::notify_push(repository, branch, revision, user_id)`) so `NotificationService::subscribe` yields `lore_wire::lore::notification::Event` (`event::Event::BranchPushed { user_id, branch, revision, revision_number }`) when triggered while staying idle by default for `[LB*]`/`[RV*]`.
- Update `[LB1]` (`lorehub_bridge_checks.rs:397, 406, 412`) for `RepositoryGet` (if recorded) and the F1.9 `BranchCreated` fields, and update `[LB2]` (`:449-452`) for the F1.9 `BranchPushed` fields (`revisions`, `revisions_truncated`, `on_default_branch`).
- Widen `review_checks::revision` (valid blake3-signed state matching `modules/lorehub/src/ancestry.rs:85-102`) to `pub(super)` (with optional `metadata` hash) so `[TR7]` reuses it.
- Add unit tests in `lorehub_bridge_checks.rs` verifying `encode_lore_metadata_v1` byte layout.
(d) `[test-author, flash, independent]` (impl `flash`, review `inherit`). Tests: `cargo test -p splitproof` + `cargo check -p splitproof`.

### Step 2: Add `tracker_checks.rs` (`[TR1]`–`[TR8]`) wired into split and monolith parity [test-author, flash, independent]
(a) `tools/splitproof/src/tracker_checks.rs` (new; split into `tracker_checks.rs` + `tracker_bridge_checks.rs` if approaching 1000 lines), `tools/splitproof/src/main.rs`.
(b) After Step 1: exercises all tracker user ops, public ops, F3 docs, cross-process `lorehub-svc` commit bridge, and cross-process `accounts-svc` + `scheduler-svc` purge through `gateway-svc`.
(c) Seed fresh nonce-scoped `apikeys` roles/keys matching `scripts/lib/tracker.sh` (`tracker`) and `scripts/lib/portal.sh` (`lore-portal`) (never mutating an already-used key's policy mid-pass due to gateway's 5s cache; cleaned up unconditionally in `cleanup`) and implement `[TR1{tag}]`–`[TR8{tag}]` wired in both `run` (`tag = ""`) and `monolith_parity` (`tag = "m"`), wrapped with `Box::pin(...)`:
- **`[TR1{tag}]` Project lifecycle, members, last-admin refusal & areas:** create project via `tracker` key, grant `write` member, assert `removeMember` on last admin returns `409`, add & archive area, assert `createItem` in archived area returns `400`, verify `tracker.projects` and `tracker.areas` rows in DB.
- **`[TR2{tag}]` Item create, structured `DuplicatesFound` + override & OCC `409`:** create item, create similar item asserting `DuplicatesFound { candidates }`, re-submit with `distinct_because` asserting `Created`, assert stale `expected_version` on `setItemFields` returns `409`, verify `tracker.items` and `tracker.item_history` in DB.
- **`[TR3{tag}]` State preconditions, `on_behalf_of` authz isolation & `decision` records:** move item to `needs-decision` with `subject`, assert `write`-only member passing `on_behalf_of = admin` gets `403` when closing `needs-decision` (proving `on_behalf_of` never grants `decide`), record a `decision` as `write` member (`recorded_by != decided_by`), close `needs-decision` as `admin`, verify `tracker.decisions` and `tracker.item_history` in DB.
- **`[TR4{tag}]` Claim lease & `claimed_for` release:** agent/member claims item (`tracker.claim` with `on_behalf_of = human`), human releases via `tracker.unclaim` without `claim_token`, verify `claimed_by IS NULL` in DB.
- **`[TR5{tag}]` Private project refusal, anonymous `public*` reads (`lore-portal` key) & private link redaction:** create public + private projects and link a public item to a private item; anonymous caller with `lore-portal` key alone (no `Authorization`) gets `404` on private project/item, reads public project/items/history/links/by-repository via `public*`, sees the private link target redacted in both `publicItem` and `publicItemHistory`; also assert `lore-portal` key is refused (`403`) on CLI-only `tracker.claim`.
- **`[TR6{tag}]` F3 Documents & public doc reads:** `syncDocument` with a plan containing `### Step 1 (KEY-n): ...` and an item key mention (`addresses`), verify `listDocuments` (`steps_total`/`steps_done`), `getDocument` (`addresses`, `steps`), `documentDecision`, and anonymous `publicDocuments`/`publicDocument` (with private `addresses` target redacted).
- **`[TR7{tag}]` Cross-process `lorehub-svc` → `tracker-svc` commit links, `tracker.commits`, F3 plan step union & closing intent:** wait until `asyncevents.subscriptions` has a cursor row for `tracker.commit-links-pushed.v1` (closing the `AfterRegistration` race), link project to a nonce-unique `FakeLore` repo (`setRepository`, with `default_branch` set and valid blake3-signed revision via `review_checks::revision`), store the Lore v1 metadata blob carrying subject `feat(test): finish (<plan-slug> step 1)` + `Fixes KEY-n` + `Task: KEY-n` + `Co-Authored-By:` on `FakeLore`, and emit `FakeLore::notify_push(..., admin_uuid)` so `lorehub-svc` attaches `pushed_by = Some(admin_uuid)` and `on_default_branch = true`; poll until `tracker.commits` and `tracker.links` (`lore-revision`) appear in DB, verify `tracker.commits(plan = slug)` and `getDocument` return the commit, and verify the closing intent moved `KEY-n` to `done` (crossing `lorehub-svc` → `tracker-svc` → `authz-svc`).
- **`[TR8{tag}]` Cross-process `accounts-svc` + `scheduler-svc` → `tracker-svc` `user.deleted` purge:** create a throwaway user who owns/comments/acts `on_behalf_of` on an item, delete that user through `accounts`, wait for `tracker.user-deleted.v1` tombstone, force `UPDATE scheduler.schedules SET last_fired = to_timestamp(0) WHERE name = 'user-purge'` (matching `tools/splitproof/src/main.rs:2662-2731`), poll `asyncevents.subscriptions` (`tracker.purge-on-scheduler.v1`) and DB until `tracker.items.owner IS NULL` and `tracker.item_history.on_behalf_of_deleted = true`, and assert `tracker.itemHistory` renders `"a deleted user"`.
- Ensure unconditional cleanup of all seeded rows (`tracker.*`, `lorehub.repositories`, `authz.*`, `apikeys.*`, throwaway users) even on failure.
(d) `[test-author, flash, independent]` (impl `flash`, audit `inherit` via `proof-auditor`). Tests: `cargo check -p splitproof`.

### Step 3: Add `tracker_admin_checks.rs` (`[TA1]`–`[TA3]`) for tracker vocabulary through `admin-svc` [test-author, flash, mechanical]
(a) `tools/splitproof/src/apikeys_admin_checks.rs` (widen `Opened`, `open`, `toast`, `audit_mark`, `audit_since` to `pub(super)`), `tools/splitproof/src/tracker_admin_checks.rs` (new), `tools/splitproof/src/main.rs`.
(b) After Step 2: completes the admin-portal half of F1.14 (`modules/tracker/src/admin.rs` → `admin-svc` → `tracker-svc` edge) before running the fleet rollout in Step 4.
(c) Reusing `apikeys_admin_checks::{Opened, open, toast, patient, fetch, audit_mark, audit_since}`, wire `tracker_admin_checks::assertions` in both split (`tag = ""`) and `monolith_parity` (`tag = "m"`):
- **`[TA1{tag}]`:** `GET /admin/p/tracker/tracker-vocabulary` via `gateway-svc` → `admin-svc` → `tracker-svc` (`TRACKER_EDGE_ADDR`) returns `200`, and all three panels (`vocabulary-types`, `vocabulary-flags`, `vocabulary-priorities`) render seeded default rows.
- **`[TA2{tag}]`:** `POST /admin/_action/tracker/vocabulary.add.type` with bad `_csrf` returns `403` and inserts nothing in `tracker.types`.
- **`[TA3{tag}]`:** valid `add` of a nonce-unique type (`303` PRG toast, row present in `tracker.types`, `audit_since` records the admin action), followed by `archive` and `delete` (or cleanup) leaving `tracker.types` clean for `monolith_parity`.
(d) `[test-author, flash, mechanical]` (impl `flash`, review `flash`). Tests: `cargo check -p splitproof`.

### Step 4: Bless F1 baselines/goldens and run full `verifyctl --all` (+ `tracker_cli` e2e) [core-implementer, flash, independent]
(a) `docs/reference/public-api-baseline/*.txt`, `docs/reference/contract-golden/contracts.txt`, `tools/conformance/input-fields.golden.tsv`, plus `opscatalog/src/generated.rs` / `clients/csharp/Generated/*` / `tools/admincheck/src/testdata/drawn_orders.txt` ONLY if `verifyctl` reports drift in them (zero edits under `weles/`).
(b) After Steps 1–3: executes Decision F once on the final F1 codebase and proves `[TR1]`–`[TR8]` and `[TA1]`–`[TA3]` live on the split fleet and monolith.
(c) Under strict **One test rollout at a time** (verify no other `cargo`/`rustc` or `devctl` fleet is active, Postgres running, `TESTDB_ALLOW_SKIP` unset):
1. Run codegen freshness if needed (`cargo run -p opscatalog-gen`, `cargo run -p csharp-client-gen`) and bless the 3 F1 baselines:
   - `cargo run -p verifyctl -- --bless-public-api`
   - `cargo run -p verifyctl -- --bless-contract-golden`
   - `cargo run -p verifyctl -- --bless-input-golden`
   (Inspect `git diff` of blessed files to verify only expected F1 additions/changes appear.)
2. Run `cargo run -p verifyctl -- --all` (all 17 `BLOCKING` stages including `build`, `clippy`, `test`, `fortress`, `codegen-freshness`, `contract-golden`, `conformance`, `admincheck`, `split-proof`, `weles-managed-gateway`, plus `ADVISORY` `public-api`, `topiccheck`, `csharp-client`; `fuzz` is `NotApplicable` on Windows).
   - If any new `[TR*]` or `[TA*]` check fails due to a test bug or `FakeLore` framing issue, diagnose and fix cleanly (never add entries to `expected-red.txt`!).
   - If `admincheck` `drawn_orders.txt` drifted solely from F1 tracker admin changes, bless with `ADMIN_BLESS=1 cargo test -p admincheck drawn_orders` and re-run `admincheck`.
3. Run the `#[ignore]`d `tracker_cli` e2e test as a separate sequential rollout (Q3): build `tracker-cli` (`cargo build -p tracker-cli`) and run with `TRACKER_CLI_BIN=target/debug/tracker.exe` (Windows) / `target/debug/tracker` (Unix): `cargo test -p server --test tracker_cli -- --ignored`.
(d) `[core-implementer, flash, independent]` (impl `flash`, audit `inherit` via `proof-auditor`). Tests: full `cargo run -p verifyctl -- --all` passing + `tracker_cli` ignored e2e passing.

### Step 5: Update tracker TODOs and roadmap docs [docs-writer, flash]
(a) `docs/todo/tracker.md`, `docs/todo/tracker-done.md`, `docs/roadmap/feature-tracker.md`, `docs/plans/2026-12-10-1436-agent-tracker-roadmap-plan.md`.
(b) Last: records F1.14 completion and closes F1.14 / golden / split-proof TODO items once `verifyctl --all` is green.
(c) Mark **F1.14** done (2026-12-14) in `docs/roadmap/feature-tracker.md` and `docs/plans/2026-12-10-1436-agent-tracker-roadmap-plan.md`, and move resolved F1.14 / splitproof / baseline items from `docs/todo/tracker.md` to `docs/todo/tracker-done.md` while keeping open F1.15/F1.16/F2/F4/known-limit items intact.
(d) `[docs-writer, flash]` (impl `flash`, no review). Tests: none (prose-only).
