# Rename player → user (and the QUIC player plane → client)

Status: approved by the owner 2026-12-11 ("ok wprowadz poprawki do planu, ale nie zaczynaj implementacji"); corrected
2026-12-11 from a code audit of `HEAD` `e35b862c` (Steps 2, 4, 7, 8, 21, 22, 27 and the exclusions); implementation not
started

## Context

**Requested outcome (owner, 2026-12-11):** "Zrobic refactor player -> user teraz, (czyli przed kolejnymi featurami
lore)". It runs after lore-portal-review closes (step 21 landed, `9fa1680d`) and before tracker F1.1
(`docs/plans/2026-12-10-2230-tracker-f1-1-skeleton-plan.md`), more lore features, the sqlx→tokio-postgres sweep
(`docs/plans/2026-12-06-1215-sqlx-to-tokio-postgres-and-function-sweep-plan.md`) and module split Parts C–F
(`docs/plans/2026-12-06-2315-module-oversized-file-split-plan.md`). Doing it first means the sweep rewrites SQL once
and tracker ids are created with `user` names from the start. Roadmap row: `docs/roadmap/feature-tracker.md:246`.

**Owner decisions (2026-12-11):**
1. Wipe, no bridge: "bez tego to bedzie za duzo roboty, a caly lore hosting i tak pojdzie do kasacji przy live
   deployment. teraz to tylko testy." The local database and the Hetzner test host are wiped. DDL is edited in place
   and boots fresh. There are no aliases, no `serde(alias)`, no dual-write and no compatibility topic.
2. Scope: "Wszystko. Player zostawimy tylko i wylacznie tam, gdzie jest to realna domena, ale jesli pasuje i player
   i user, to preferujemy user." Identifiers, columns, tables, indexes, topics, subscription ids, op ids, reasons,
   entity kinds, env vars, labels, log text and test names are all in scope.
3. "client": the QUIC player plane is named `client`, not `user`. That covers the ALPN `edge-client`, the
   `CLIENT_*` env vars, the edge plane types, `ServiceDef.client_port`, metrics label `role="client"`, and
   `tools/playercli` → `tools/clientcli`. `core/edge` already has `client.rs` and `edge::Client` for the internal
   plane (`core/edge/src/lib.rs:33`, `client.rs:48`), so the player plane becomes `client_plane.rs` with
   `ClientPlane*` types (Step 2).
4. "ok", game domain keep-list: `player` stays in match, rating (`ratings.player`, MMR), leaderboard
   (`scores.player`, DTO `player`) and config (`max_players`). Party, characters and inventory become `user`.
5. "na to jest osobny plan juz": the rename does not split files over 1000 lines. Splits stay in the module split
   plan.
6. "ok": a final docs step covers current docs. Archives in `docs/plans/*` and `docs/research/*` are not edited,
   except an erratum line in each plan that is approved or awaiting approval but not yet run (Step 27).
7. Accepted with the plan (2026-12-11): `tools/clientcli`, `loadgen --users`, lore DTOs `UserProfile`/`UserProfiles`
   (wire field `users` unchanged), and the Hetzner wipe in Step 28 includes loreserver's data. The owner still gives an
   explicit go-ahead right before the host wipe.
8. Owner, 2026-12-11, after the plan audit: `experiments/` is frozen and ignored, and admindiff is ignored for now
   because it will be deleted later ("do not implement yet"). Neither is renamed; see Exclusions.
9. Owner, 2026-12-11: "do not run cargo before step is finished", clarified as **verify only at a batch boundary** —
   steps land as individual unverified commits and one serialized build/test pass covers each batch (errata under I7).
10. Owner, 2026-12-11: **run Steps 1–27 only; Step 28 is deferred** ("as for step 28, just do till the step 27"). The
    code lands renamed and verified, but nothing is blessed and no host work happens: the contract golden, the
    public-api baseline, the conformance input golden, the core admin goldens and the C# generator's goldens all stay
    stale by design, the Hetzner wipe and redeploy do not run, and the split proof does not run. Step 28 is the
    follow-up once the owner schedules it.

**Exclusions:** the C# client (`clients/csharp`, `tools/csharp-client-gen`) and weles (`deploy/gen-*`). These are not
renamed. If a contract rename breaks one of their builds, only the compile fix (a symbol path) is applied.
`deploy/gen-*` and the verifyctl weles stages and fixtures get compile fixes only. Also excluded: the keep-list in
decision 4, and loreserver. admindiff and admincheck are excluded too, more strictly: see below.

**Frozen, out of scope:** `experiments/` (the Go/Quarkus/Kotlin sketches, not workspace members) and `vendor/`. They
are never edited and their hits are expected in the I4 grep.

**Ignored until deleted:** admindiff and admincheck. Owner, 2026-12-11: "admindiff also should be ignored for now. It
will be deleted later." Its accept baselines (`tools/admindiff/accept/player*.txt`, which encode `/admin/e/player/…`
URLs and the `players` page id) are therefore not renamed and not re-blessed by Step 28; its tests go stale with
Step 8 and that is accepted. It is not wired into verifyctl or CI, so nothing gates on it.

### Overlap (why rename in place)

- Rails derive their names from the trait (`tools/rpc-macro/src/lib.rs:190,215,223`). Renaming a `Player` trait to
  `User` changes `<snake>_rpc`, `<prefix>_<snake>_meta!` and `REGISTRY_KEY` `<prefix>.<snake>` together, on both sides
  of the split. Op ids `<prefix>.<method>` (e.g. `lore.list`) do not change. Only
  the `auth = "player"` literals (73 in 11 files under `api/`) and hand lists (`tools/topiccheck/src/golden.rs:167-216`,
  `main.rs:197-199`) need hand edits.
- Some `user` names already exist and must not collide:
  - `authzapi::PrincipalKind::User` (`api/authz/api/src/lib.rs:195`) stays. Authz already stores the kind as `"user"`
    (`modules/authz/src/service.rs:54`). Only the admin display label `"player"` (`modules/authz/src/admin.rs:308`) changes.
  - lore's DTOs `User`/`Users` (`api/lore/api/src/lib.rs:141,152`) collide with the renamed trait. They become
    `UserProfile`/`UserProfiles`. The wire fields stay `users`.
  - The core admin renderer already accepts `"player" | "user"` (`core/admin/src/render/cell.rs:103`,
    `form.rs:139`). This collapses to `"user"`.
  - The operators' `admin.users` table is the control plane's own and is unaffected. The accounts page "Users &
    players" (`modules/accounts/src/admin.rs:792`) becomes "Users".

## Invariants

- **I1. One contract break, landed whole.** Nothing is deployed between Step 1 and Step 28. Hetzner is wiped in Step 28.
  No step adds an alias, a fallback match on the old word, or a bridge.
- **I2. The workspace builds after every step.** `cargo build --workspace --all-targets` is green at each step
  commit. A step that renames a contract symbol fixes every compile reference in the same step, wherever it is:
  modules, `cmd/*`, `portal/`, `tools/*` (`splitproof`, `apikeysctl`, `conformance` included) and test crates. Later
  steps (25, 26) only rename the strings, SQL and local names that a tool keeps. Editing splitproof's symbols early is
  allowed; running it waits for Step 28 (memory: splitproof only after the code is final).
- **I3. No producer/consumer mismatch at a step boundary.** A topic, registry key, JSON field, reason string, seeded
  row, admin entity kind or generated catalog entry changes in one step on every side. That includes the portal's
  hand-written JSON client and its templates (minijinja reads fields at runtime), `opscatalog/src/generated.rs`
  (regenerated in the step that changes `auth`), and test strings that query topics or payload fields.
- **I4. Keep-list.** `player` stays only in the decision 4 areas. Where a hit could be either, it becomes `user`.
  The Step 28 grep proves that every remaining hit is on the keep-list, in an archive (`docs/plans/*`,
  `docs/research/*`, `memory/`), or in the excluded set: `clients/`, `tools/csharp-client-gen`, `weles/`,
  `deploy/gen-*`, `admindiff`, `admincheck`, `experiments/`, `vendor/`.
- **I5. Silent hazards are named in their step.** These are string compares, templates and data the compiler does
  not see:
  - `tools/loadgen/src/fronts.rs:310,346` (Step 1)
  - `modules/apikeys`'s `op.auth` filter (Step 1)
  - `demos/webui/src/index.html:175` `me.player_id` (Step 4)
  - the portal JSON and template fields (Step 7)
  - the scheduler seed row (Step 7)
  - the admin entity kind (Step 8)
  - `tools/splitproof/src/accounts_admin_checks.rs:76-77` (Step 26)
  - `api/groups/events/src/lib.rs:45` `ACTOR_PLAYER = "player"`, an `actor_kind` payload value matched as raw text
    (Step 6), and the same class of payload value anywhere a consumer compares it as a string
  - the gateway dev bearer `dev-<player_id>` (`modules/gateway/src/verifier.rs:52-86`, Step 21)
  - the host env file `/etc/swarog/swarog.env` (Step 28)
- **I6. Both topologies.** Registry keys and the ALPN come from shared crates, so the gateway and every `*-svc` move
  together. The split proof runs once in Step 28.
- **I7. Tests in the step, local wipe before them.** Each step renames the tests of the code it touches and runs
  `cargo test -p` for every crate it touched (`git show --stat`, `api/*` included), following `safe-verification`.
  Module DDL is create-only: `CREATE TABLE IF NOT EXISTS` never repairs a table (`modules/wallet/src/lib.rs:38-41`),
  and tests share the local database. So a step that changes a table, column, index, seeded row or stored topic first
  runs `DROP SCHEMA <schema> CASCADE` for each affected schema on the local `gamebackend` database, after the
  pre-flight. Step 3 also drops the events plane schema `asyncevents`. The owner allowed the local wipe (decision 1).
  These goldens are not re-blessed per step and are expected to fail until Step 28:
  - public-api
  - contract golden
  - input golden, with `tools/conformance/src/tests.rs:726`
  - opscatalog is not on this list, because it is regenerated in Step 1
  - the core admin goldens
  - `cargo test -p csharp-client-gen`'s `manifest_matches_golden` and `emitted_client_matches_golden`: that crate is
    excluded from the rename (`clients/csharp` and its `testdata/*.golden.*` stay on the old contract), so its parser
    now emits `user_id`/`usersById` where the goldens pin `player_id`/`playersById`. Re-blessing would require editing
    the excluded C# tree, which Exclusions forbid. This stays red until the C# client is regenerated or dropped.

  A step reports exactly which of these failed and why. Any other failing test is a step failure.

  **Owner errata, 2026-12-11 (decision 9): verification moves to a batch boundary.** No `cargo` command runs
  while a batch is being implemented. Each step still lands as its own commit, and its commit body records that it
  is unverified. The batch boundary is where `cargo build --workspace --all-targets`, `cargo run -p topiccheck`
  and the per-crate `cargo test -p` runs for every step in that batch execute — one serialized pass, before the
  batch's review. Batches: Steps 1–8 (contract layers), Steps 9–22 (module internals, verified per group of
  modules), Steps 23–28. A step that fails at the boundary is fixed in a diagnosed follow-up commit on that step,
  never folded into the next one. The boundary also **regenerates `opscatalog`** (`cargo run -p opscatalog-gen`) after
  any step that changes an op id, since the catalog is the producer side of every `auth`/route string compare.
- **I8. No file splits, no behaviour change.** Each diff is a rename only. The lock-key separators
  `b"accounts.player.v1\0"` (`modules/accounts/src/store.rs:188`) and `b"authz.player/"`
  (`modules/authz/src/store.rs:27`) change their key space when renamed. That is expected under the wipe and is not a
  behaviour change.

## Steps

Each step ends with a `[review]`: one core-reviewer pass on the step commit, at the step's tier (sonnet, or opus where
noted). Steps run in order, because nearly every step touches files a later step also touches. Steps are cut into
parts where an implementer exceeds about 60 tool calls; the hit counts below guide that cut.

Naming rule for all steps:
- `player_id` → `user_id`
- `Player*` → `User*`
- `players` → `users`
- `purged_players` → `purged_users`
- `<x>_player_idx` → `<x>_user_idx`
- `player.<event>` → `user.<event>`
- `<mod>.player-<event>.v1` → `<mod>.user-<event>.v1`
- prose "player" → "user"

Two overrides and one convention:

- **Plane override (Step 2 only).** Names scoped to the QUIC player plane become `client`, not `user`: `PLAYER_ALPN`
  → `CLIENT_PLANE_ALPN`, `DEFAULT_PLAYER_*` → `DEFAULT_CLIENT_*`, `MAX_PLAYER_FRAME` → `MAX_CLIENT_FRAME`,
  `PLAYER_CONN_BYTE_BUDGET` → `CLIENT_CONN_BYTE_BUDGET`, and `core/app`'s `player_*` `Config` fields → `client_*`. The
  rules above do not apply inside that plane.
- A step that names a symbol writes it `current → target` (`NAV_PLAYERS` → `NAV_USERS`), because the tree still holds
  the left side.
- The hit counts here are occurrence counts measured 2026-12-11 and drift as code lands: they size a step, they are not
  a pass/fail gate.

### Step 1: op auth seam and every call site

- (a)
  - `core/opsapi/src/lib.rs`: `Identity::player` → `Identity::user` (`:74`), `player_id()` → `user_id()` (`:87`),
    `AuthReq::Player` → `AuthReq::User` with manifest string `"user"` (`:275-281`).
  - `tools/rpc-macro/src/lib.rs`: parses `auth = "player"` → `auth = "user"` (`:85`) and emits `player_id()` /
    `Identity::player` → `user_id()` / `Identity::user` (`:569`, `:684`).
  - `tools/rpc-macro/tests/compile_fail/*`:
    - `auth_player_without_identity.*` → `auth_user_without_identity.*`
    - `placeholder_mismatch.rs:16`, `bad_path_args_key.rs:15`
    - the `trait Player` stubs
    - `identity_with_auth_none.stderr:1`, whose message comes from `tools/rpc-contract-model/src/lib.rs:418,424`
  - `tools/rpc-macro-tests/tests/roundtrip.rs`, `tools/rpc-contract-model/src/lib.rs:278,415-424,465-468`.
  - Every call site:
    - 73 `auth = "player"` literals in 11 `api/*` files
    - 351 `Identity::player(` hits in 42 files
    - 38 `.player_id()`-on-`Identity` hits in 18 files
  - `modules/apikeys` `op.auth` filter and `tools/loadgen/src/fronts.rs:310,346` (I5).
  - `tools/opscatalog-gen/src/main.rs:80`, then `cargo run -p opscatalog-gen` to regenerate
    `opscatalog/src/generated.rs` (I3: it is compiled into apikeys, loadgen, demoseed and `cmd/gateway-svc/tests/boots.rs`).
- (b) First: every later step compiles against these names. Core, macro and call sites land in one commit, so I2
  holds with no exception.
- (c) No alias variant: a manifest that still says `"player"` fails to parse. The trybuild `.stderr` files are
  hand-edited fixtures, not a generated golden. Only `.player_id()` calls whose receiver is an `Identity` change;
  other `player_id` fields wait for their own steps. Verify with `cargo build --workspace --all-targets` plus
  `cargo test -p` for every touched crate (rpc-macro, rpc-macro-tests, rpc-contract-model, opsapi, apikeys, loadgen
  included). Expect 2 or 3 parts.
- (d) `[sonnet]` core-implementer (a fully specified rename). The `[review]` runs at opus because of the macro.

### Step 2: QUIC plane → client

- (a)
  - `core/edge`: `tls.rs:48` `PLAYER_ALPN=b"edge-player"` → `CLIENT_PLANE_ALPN=b"edge-client"`.
  - `player.rs` / `player_tests.rs` → `client_plane.rs` / `client_plane_tests.rs`.
  - `Player{Server,Client,Request,Handler,TlsConfig,RequestLimits}` → `ClientPlane{Server,Client,Request,Handler,TlsConfig,RequestLimits}`.
    `client.rs` and `edge::Client` (internal plane) stay as they are.
  - The plane's exported constants, which the type rename does not reach (all re-exported at
    `core/edge/src/lib.rs:41-45`): `MAX_PLAYER_FRAME` → `MAX_CLIENT_FRAME`, `PLAYER_CONN_BYTE_BUDGET` →
    `CLIENT_CONN_BYTE_BUDGET`, and `DEFAULT_PLAYER_{MAX_CONNS,MAX_CONNS_PER_IP,RATE_LIMIT_RPS,RATE_LIMIT_BURST,CONN_RATE_LIMIT_RPS,CONN_RATE_LIMIT_BURST}`
    → `DEFAULT_CLIENT_*`.
  - `quic_metrics.rs:44-48` `Role::Player` → `Role::Client`, label `role="client"`.
  - `core/app` env: `PLAYER_EDGE_ADDR`, `PLAYER_MAX_CONNS`, `PLAYER_MAX_CONNS_PER_IP`, `PLAYER_RATE_LIMIT_RPS/BURST`,
    `PLAYER_CONN_RATE_LIMIT_RPS/BURST` and `PLAYER_TLS_CERT_PATH/KEY_PATH` all become `CLIENT_*`.
  - `core/app/src/config.rs` fields `player_edge_addr`, `player_max_conns`, `player_max_conns_per_ip`,
    `player_rate_limit_rps/burst`, `player_conn_rate_limit_rps/burst` (`:99,141-150`) and the `from_env` locals
    (`:262-340`) → `client_*`.
  - `tools/processctl/src/fleet.rs:399,898,1016,1190-1254`: `ServiceDef.player_port` → `client_port`, env name
    `:1198`. `core/remote/src/resolve.rs:160-161` is a doc comment only.
  - Users of these:
    - `cmd/server`, `cmd/*-svc`, `cmd/gateway-svc/tests/tls_front.rs:179-263`
    - `tools/loadgen` (`fronts.rs:13`), `tools/devctl/src/supervisor.rs:383`
    - `tools/splitproof/src/main.rs:93-95` (symbol only)
    - the verifyctl weles stage and fixtures (`weles_managed_gateway.rs:834-847`), compile fix only
  - The `"player.test"` TLS server names in edge, app, server and playercli tests → `"client.test"`.
  - `tools/playercli` → `tools/clientcli` (directory, crate name, workspace member `Cargo.toml:44`).
  - Scripts and install files:
    - `scripts/lib/env.sh:123,262`
    - `scripts/lore-install.sh`, `scripts/lib/portal.sh` (the provisioning a redeploy re-runs in Step 28)
    - `scripts/tests/lore_install_test.sh:155,159`, `scripts/tests/modules_test.sh:153`
    - `scripts/native-install.sh:213`
    - `install.sh:50`, `install.ps1:64`
    - `.env.example`, `compose.yaml`
- (b) After Step 1. It is independent of the domain renames and keeps later diffs smaller.
- (c) `loadgen --players` (`drive.rs:21`) counts simulated users and becomes `--users`. `deploy/gen-*` is not edited
  (exclusion). `clients/csharp/Transport/QuicPlayerClient.cs:27,277,294` mirror `edge::MAX_PLAYER_FRAME` in a doc
  comment and two error strings; the C# client is excluded, so that mirror goes stale and stays stale.
  Verify with `cargo build --workspace --all-targets`,
  `cargo test -p edge -p remote -p app -p loadgen -p clientcli -p processctl -p devctl -p gateway-svc -p server` and the
  touched `scripts/tests`.
- (d) `[sonnet]` core-implementer.

### Step 3: accounts events

- (a)
  - `api/accounts/events/src/lib.rs:41,65,85`: topics `player.registered|promoted|deleted` →
    `user.registered|promoted|deleted`, types `Player{Registered,Promoted,Deleted}` →
    `User{Registered,Promoted,Deleted}`, field `player_id` → `user_id`.
  - Every compile reference.
  - Every raw topic or payload string in tests, e.g. `modules/accounts/src/tests.rs:890,896,1039,1366,1507` and
    `admin_tests.rs:1016` (`'player_id'`).
- (b) After Step 2. Every subscriber depends on it.
- (c) Subscription ids, DDL and locals wait for each module's step. Drop `asyncevents` locally before the tests (I7).
  Verify with `cargo build --workspace --all-targets`, `cargo test -p` for the touched crates, and
  `cargo run -p topiccheck`.
- (d) `[sonnet]` core-implementer.

### Step 4: accounts DTOs

- (a) `api/accounts/api/src/lib.rs`:
  - `player_id` fields (`:185,203,233,254`)
  - `UserSummary` (`:266`)
  - `Directory::users_by_id` (`:287`)
  - `TokenState.revoked_users` (`:352`)
  - `SubjectKind::User` (`:360`)

  Also `api/accounts/rpc` and every compile reference, including gateway `verifier.rs:152,212,246` and lore
  `grpc.rs:81,220`. `demos/webui/src/index.html:175` `me.player_id` → `me.user_id`, because it reads `MeView`
  (`:254`), I5. Steps 3 and 4 together cover about 166 hits in 69 files.
- (b) After Step 3.
- (c) As Step 3.
- (d) `[sonnet]` core-implementer.

### Step 5: authz contract

- (a) `api/authz/api`: reasons `MALFORMED_PLAYER_ID`, `UNKNOWN_PLAYER`, `PLAYER_DELETED` (`:102,119,123`) →
  `MALFORMED_USER_ID`, `UNKNOWN_USER`, `USER_DELETED`, plus `player_id` fields and the doc text. Also `api/authz/rpc`
  and every compile reference, e.g. `tools/splitproof/src/authz_checks.rs:11` and lore's default-role handler matches.
- (b) After Step 4.
- (c) As Step 3.
- (d) `[sonnet]` core-implementer.

### Step 6: per-module player traits, part A

- (a) For characters, friends, groups, storage and wallet:
  - `api/<m>/api` trait `Player` → `User`, DTO `player_id` fields and reason strings
  - `api/<m>/rpc` and `api/<m>/events` fields
  - the impls and slot contributions in `modules/<m>/src/lib.rs`
  - the `*api::player_rpc` entries in `tools/topiccheck/src/golden.rs:167-216` / `main.rs:197-199`
  - the conformance policy keys for the renamed fields (`tools/conformance/src/policy.rs`)
  - every compile reference, e.g. `cmd/gateway-svc/tests/stub_swap.rs:30-46`

  `api/inventory` has no `trait Player` and no `player_id` DTO field either (`Holding` carries `owner_type`/`owner_id`),
  so it needs nothing here; its internals are Step 17's.
- (b) After Step 5.
- (c) Verify with `cargo build --workspace --all-targets`, `cargo test -p` for every touched crate, and
  `cargo run -p topiccheck`.
- (d) `[sonnet]` core-implementer.

### Step 7: per-module player traits, part B, with the portal wire and the scheduler

- (a)
  - lore: `api/lore/api` trait `Player` → `User`; existing `User`/`Users` → `UserProfile`/`UserProfiles`
    (wire field `users` unchanged); `Member.user` (`:123`), `:322,:332`; `MAX_PLAYER_ID_BYTES` (`:50`) →
    `MAX_USER_ID_BYTES` with its conformance uses (`policy.rs:283,300,310,2377,2413,2530`); `MISSING_PLAYER` →
    `MISSING_USER` and `MALFORMED_PLAYER` → `MALFORMED_USER` (`reasons.rs:6,70`).
  - notifications, party and review traits and DTOs, the same way as Step 6. This covers
    `tools/splitproof/src/party_checks.rs:12` and `tools/apikeysctl/src/tests.rs:191-200`.
  - `core/push/src/lib.rs:77`: `Target::Player` → `Target::User`, with `tools/splitproof/src/main.rs:3760`, **and every
    consumer of the variant in the same step** (a compile reference, I2): `modules/gateway/src/push_ws/hub.rs:94`,
    `modules/notifications/src/service.rs:331`, `modules/gateway/src/push_ws_tests.rs` (about 20 sites). Grep
    `Target::Player` rather than trusting the list.
  - Scheduler: `api/scheduler/events/src/lib.rs:86` `PLAYER_PURGE = "player-purge"` → `USER_PURGE = "user-purge"`
    together with the seed row `modules/scheduler/src/lib.rs:196`. Drop the `scheduler` schema locally (I3, I7).
  - Portal wire and templates:
    - `portal/src/gateway.rs:105,405,419`
    - `portal/templates/**/repo-settings.html:16` `member.user`
    - `portal/src/manage_pages.rs:325,329,518,535`
    - `portal/src/fake_gateway/review.rs:217-390`, `fake_gateway/inbox.rs`
  - Topiccheck and conformance entries.
- (b) After Step 6.
- (c) lore's gRPC `User` (`modules/lore/src/grpc.rs:24,220`) is a third `User`. Qualify it at its use sites instead
  of renaming the generated type. Leaderboard is not touched (keep-list). Verify as Step 6, plus `cargo test -p portal`.
  Expect 2 parts.
- (d) `[sonnet]` core-implementer.

### Step 8: admin entity kind

- (a) The shared kind `"player"` → `"user"` in one step:
  - the owner, accounts (`modules/accounts/src/admin.rs:40-46,98`): `PAGE = "players"` → `"users"`, `KIND`/`ACCOUNT_KIND`
    → `"user"`, `NAV_PLAYERS` → `NAV_USERS`, `PLAYERS` → `USERS`; the page title "Users & players" → "Users" and the
    rest of the page prose at `:792,811,844,993`
  - every attaching `KIND`: storage `:23`, notifications `:34`, wallet `:39`, inventory `:30`, groups `:25`,
    friends `:24`, characters `:23`
  - **authz's attaching link kind `PLAYER_KIND` (`modules/authz/src/admin.rs:94`, "The entity kind a user principal
    links to")** — an attacher, not just prose: leave it and the Grants/Global pages link `/admin/e/player/<id>` to a
    kind no provider serves. In the same step decide its admin filter's query key and field id (`PARAM_PLAYER` `:44`,
    `FIELD_PLAYER` `:59`, the reason→field map at `:81-83`): rename with the kind, or keep the filter key `player` on
    a page titled Users. State the choice in the commit. authz's display label (`:308`) is part of this step too.
  - lore `PLAYER_KIND` (`:1346`) and the `player.repos.*` admin ids (`modules/lore/src/admin.rs:168-176`)
  - `core/controlplane/src/contract.rs:47` `("players","Players",10)` → `("users","Users",10)` and `order.rs:48-89`
  - `core/admin/src/render/cell.rs:103` and `form.rs:139`, collapsed to `"user"`
  - the module admin tests that assert these strings
  - not in this step: `tools/admindiff/accept/*` (ignored, see Exclusions). Its `player.<page>.txt` baselines and the
    `players.txt` page id go stale here, which is accepted.
- (b) After Step 7. Module steps then never touch the kind.
- (c) Core admin goldens are expected to fail (I7). Verify with `cargo test -p` for every touched crate.
- (d) `[sonnet]` core-implementer.

### Steps 9–22: module internals, one module per step

Each step renames, inside `modules/<m>` and its `cmd/<m>-svc`:
- DDL in place: tables, columns, indexes, `purged_players`
- store SQL
- subscription ids
- locals, log text and tests

Before the tests, drop the module's schema locally (I7). Verify with `cargo test -p <m> -p <m>-svc` (plus any other
touched crate) and `cargo run -p topiccheck`. All are `[sonnet]` core-implementer. Each hand-off includes the grep
showing no `player` hit left in the module outside the keep-list.

- **Step 9: accounts, src.** `accounts.players` → `accounts.users`; the `identities_/token_families_/refresh_/browser_sessions_/oidc_codes_/device_codes_player_idx`
  indexes; store, web, `jwt.rs` (no claim names player; confirm); the lock key (I8). About 1,100 hits, so expect 2 parts.
- **Step 10: accounts, tests** (`modules/accounts/src/tests`, 628 hits in 22 files).
- **Step 11: authz**, including the lock key (I8).
- **Step 12: wallet**, including `ledger_player_seq_idx` and the `wallet.player-registered/promoted/deleted` ids.
- **Step 13: groups** (`memberships_player_idx`).
- **Step 14: notifications** (`notifications.player-promoted.v1`).
- **Step 15: review** (`reviewers_player_idx`).
- **Step 16: party** (`party.player_revisions` → `user_revisions`).
- **Step 17: inventory.**
- **Step 18: characters** (`characters_player_idx`, `character_owners_player_idx`, and `src/tests`).
- **Step 19: friends.**
- **Step 20: lore**, src and `src/tests` (about 990 hits, 2 parts). Covers the `lore.player-registered/promoted` ids,
  `default_role.rs` and `members.rs`.
- **Step 21: gateway** (`modules/gateway`, `push_ws`): `MAX_PER_PLAYER` (`push_ws/limits.rs:251`) →
  `MAX_PER_USER` and its value `PUSH_MAX_CONNECTIONS_PER_PLAYER` → `PUSH_MAX_CONNECTIONS_PER_USER`, with the
  `max_per_player` field (`limits.rs:219`) renamed alongside (the `:122` anchor is only the import line), and the dev
  bearer `dev-<user_id>` (I5).
- **Step 22: the small modules**: storage, audit (`audit.player-*` ids), mail (`api/mail/events/src/lib.rs:77-78`
  fixtures `"verify-player-1"`/`"player@example.com"`), apikeys (`api/apikeys/api/src/lib.rs:40` doc prose, on top of
  the `op.auth` filter from Step 1), config and scheduler, plus the non-domain hits in match, rating and leaderboard
  (the keep-list stays: `ratings.player`, `scores.player`, `max_players` as a *setting name*, and the
  `unique_player`-style test locals).

### Step 23: portal internals

- (a) `portal/` (245 hits in 36 files): templates, handlers, session fields and tests, apart from the wire and template
  fields already done in Step 7.
- (b) After Step 20.
- (c) Verify with `cargo test -p portal`.
- (d) `[sonnet]` core-implementer.

### Step 24: admin core fixtures and the rest of core

- (a)
  - `core/admin` fixtures and testdata (649 hits in 76 files).
  - `core/controlplane` remainder, `core/httpmw`, `core/metrics`, `core/contrib`, `core/lifecycle`,
    `core/controlplane-rpc`.
  - `core/edge` and `core/app` residue that Step 2 left on purpose: game-domain prose and `player_id` prose in
    `client_plane.rs`, `tls.rs`, `boot.rs`, `client.rs`, `server.rs`, `lib.rs`, and the identity fixture literals
    (`"player-42"`, `"player-1"`). No later step listed these crates, so they land here.
  - `demos/webui` remainder.
  - The `UILayout` mockup labels (128 hits in 14 files).
- (b) After all modules, so the fixtures match the providers.
- (c) Core admin golden tests are expected to fail until Step 28 (I7). Verify with `cargo test -p admin -p controlplane`
  plus the other touched crates.
- (d) `[sonnet]` core-implementer.

### Step 25: tools

- (a) Strings, SQL and local names left in:
  - `tools/demoseed` (333 hits), `tools/loadgen`
  - `tools/conformance`, `tools/verifyctl/src/stages`
  - `tools/archcheck/src/main.rs:25,263,850,1041,1107`
  - `tools/apikeysctl`, `tools/checkmodules`, `tools/accountsctl`, `tools/authzctl`, `tools/adminctl`,
    `tools/eventctl`
- (b) After every code step.
- (c) Verify with `cargo test -p` for each touched tool.
- (d) `[sonnet]` core-implementer.

### Step 26: splitproof

- (a) Strings and SQL left in `tools/splitproof` (966 hits in 29 files; `main.rs` has 7,576 lines):
  - raw SQL, e.g. `:426` `wallet.balances WHERE user_id`
  - `lore_player_checks.rs` → `lore_user_checks.rs`
  - `accounts_admin_checks.rs:76-77` (I5)
  - `expected-red.txt`
- (b) After Steps 1–25 are final and reviewed.
- (c) A rename of existing assertions, not new assertions. Verify with `cargo test -p splitproof`. The live run is in
  Step 28. Expect 2 parts.
- (d) `[sonnet]` core-implementer.

### Step 27: docs

- (a)
  - `docs/reference` (68 files, 41 with a hit), `docs/todo` (30 files), `docs/roadmap/feature-tracker.md` (the `:246`
    row is closed by this plan), `docs/design`, the dated `docs/*-status.md`, `docs/reviews`, `docs/summaries`,
    `docs/rust-sketch`.
  - `api/*` doc prose that still names the old words (about 80 hits after Steps 6-7 renamed only the identifiers).
    No other step owns it: Steps 9-22 are `modules/<m>` only, so without this line the Step 28 I4 grep fails.
  - `README.md`, `.claude/rules/domain-modules.md`, `.claude/skills/add-game-module`,
    `.claude/hooks/tests/test_hooks.py`, `.agents/shared/gamebackend.md:189`, `.agents/skills` hits (the
    `add-game-module` "player operation" wording included).
  - `docs/reference/lore-deploy.md:43` and `hetzner-deploy-checklist.md:18,38-39,74`.
  - An erratum line noting the new names in each plan not yet run: tracker F1.1 (`tracker.user-deleted.v1`,
    `user-purge`), the agent-tracker roadmap, the sqlx→tokio-postgres sweep, and module split Parts C–F.
- (b) Last, against the landed code.
- (c) The keep-list areas keep their `player` prose. Archives are not edited.
- (d) `[docs]` docs-writer, sonnet.

### Step 28: bless, verify, wipe, redeploy

**Deferred by owner decision 10 (2026-12-11): not run in this pass.** Everything below stays owed; until it runs, the
goldens listed under I7 remain red rather than wrong, and the host is untouched.

- (a) The lead runs commands only and makes no hand edits to source. A failure goes to a diagnosed fix.
  1. Wipe the local DB: `DROP SCHEMA ... CASCADE` for every module schema, `asyncevents` and `admin`, on the
     `gamebackend` database. Tests use the same database. The schema list comes from `\dn`.
  2. Bless once, then hand-check that each diff is rename-only:
     - `verifyctl --bless-public-api`
     - `verifyctl --bless-contract-golden`
     - `verifyctl --bless-input-golden`
     - `ADMIN_BLESS=1 cargo test -p admin golden`
  3. Run `verifyctl --fast`, then the split proof.
  4. Run the I4 grep.
  5. Hetzner, only after an explicit owner go-ahead at that moment (host rule: ask before stopping or deleting
     anything):
     - edit `/etc/swarog/swarog.env` `PLAYER_*` → `CLIENT_*`
     - wipe the host's Swarog schemas and loreserver's data, which is keyed by the old account ids
     - redeploy with the host profile (`--no-default-features --features profile-lore`), following
       `hetzner-deploy-checklist.md`
     - re-provision through the `lore-install.sh` provisioning step: the OIDC clients, the portal apikeys role and
       key, the admin operator and the test users
     - check portal sign-in, the repository list, creating a repository and a CLI clone
- (b) Last.
- (c) Pre-flight per `safe-verification` before each rollout, one at a time.
- (d) `[inline]` (commands and blessed goldens only), followed by one `[review]` (opus) of the blessed diff.
