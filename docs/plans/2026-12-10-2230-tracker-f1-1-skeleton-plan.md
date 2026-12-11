# Tracker F1.1: module skeleton, schema, project registry

Status: approved 2026-12-11 (owner: "ok, moze tak byc"); not dispatched until the owner says so

Erratum (2026-12-11, before dispatch): the player → user rename landed first; the body below was updated to the new vocabulary and anchors (all cited line ranges re-checked at dc90354b, unchanged), and step 9 now waits for the rename's step 28. Vocabulary — the account is a `user` (`user_id`, `auth = "user"`), the durable topic is `tracker.user-deleted.v1` and its sweep is `user-purge`; see [the rename plan](2026-12-11-0930-player-to-user-rename-plan.md).

## Context

Phase F1.1 of the [agent tracker roadmap](2026-12-10-1436-agent-tracker-roadmap-plan.md)
(owner 2026-12-10: "roadmape popraw, i jak nie mamy planu do fazy 1, to tez trzeba
zrobic"). The owner's standing rule "jeszcze nie zaczynaj implementacji" holds: this plan
is not dispatched until the owner says so.

Outcome: a `tracker` module that boots in the monolith (`profile-lore` and default
features) and as `cmd/tracker-svc`, owns schema `tracker`, declares authz kind
`tracker`, and serves user ops for projects, project members and per-project areas.
No items yet (F1.2), no events, no portal, no CLI.

Inputs: the roadmap's decisions (module name, kind, visibility on the project row,
decisions A/B/C), the [F1.0 findings](../research/2026-12-10-2215-tracker-f1-0-feasibility.md)
and the 2026-12-06 vocabulary research.

Exclusions: items, links table, history, comments (F1.2); vocabulary admin page (F1.3);
public `auth="none"` reads (F1.2 step 6); durable `tracker.*` events (F4); any import
of `loreapi` or `reviewapi`; splitproof assertions (F1.6, after F1.5).

## Patterns to follow (read, not copied)

- Register/delete with a pending row and creator grant: `modules/lore/src/service.rs:153-384`
  (`register`, `REGISTRATION_PENDING`, `drop_resource`).
- Members with `keep`/`LAST_HOLDER`: `modules/lore/src/members.rs:6-8, 130-211` and the
  user ops `modules/lore/src/user.rs:304-327`.
- Kind declaration at `start`: `modules/lore/src/catalog.rs:165`, `modules/lore/src/lib.rs:442-460`.
- Purge tombstone + `user-purge` drain on `scheduler.fired`: `modules/review/src/purge.rs`,
  `modules/friends/src/lib.rs:212-214`; schedule `modules/scheduler/src/lib.rs:196`.
- pgpipe, one function per op: `modules/storage`.
- Schema DDL item: `modules/friends/src/lib.rs:39, 121`; `core/lifecycle/src/ddl.rs:35`.
- User op glue: `api/friends/rpc/src/lib.rs:22` (`friendsapi::friends_user_meta!(rpc_macro::generate_glue)`,
  module `friendsrpc::user_rpc`) and the `EDGE_SLOT` / `DESCRIBE_SLOT` contributions in
  `modules/friends/src/lib.rs:170-176`. Naming trap: `loreapi::User` is now lore's user-ops
  trait; the profile struct is `loreapi::UserProfile`.
- Split stubs for required capabilities: `cmd/lore-svc/src/lib.rs:9-25`.
- Pure-HTTP module routing: friends (`cmd/gateway-svc/src/lib.rs:137-144`,
  `cmd/gateway-svc/src/addrs.rs:199-204`, `cmd/server/src/lib.rs:81-82`).

## Steps

Each step: one mechanism, tests in the same step to the bar "revert the change and the
test fails", `cargo test` only for the crates the step touches (safe-verification, one
rollout at a time). No goldens and no `verifyctl` in F1.1 (step 9 dropped, owner 2026-12-11).

### Step 1: contracts `api/tracker/{api,events,rpc}` [core-implementer, opus]
- `api`: project type, key rule (2-10 ASCII uppercase letters, unique), visibility; the
  authz kind name, actions (`read`, `write`, `decide`, `admin`, global `create-project`)
  and default roles (`viewer`, `contributor`, `maintainer`, `admin`; authz adds
  `creator` itself, `api/authz/api/src/lib.rs:91-93, 326-332`) as constants; `#[http]`
  user op signatures for the step 3 ops only (`POST …/list` for lists). The state list
  and link code lists come with their first use in F1.2.
- `rpc`: the user glue (`generate_glue`, friends model). `events`: exists and is empty
  on purpose until F4, with a header saying why.
- Tests: the key rule accepts/refuses the boundary cases; role declarations name only
  declared actions.

### Step 2: module, schema, migrate [core-implementer, opus]
- `modules/tracker` on pgpipe; `requires()` = authz, accounts. Schema `tracker` with
  project (key, name, description, public, pending registrant), area (per project,
  archived flag), global vocabulary tables (type, flag, priority, archived flag) and the
  `pg_trgm` extension in a `*_DDL` item; `migrate` seeds the default vocabulary from the
  2026-12-06 research, idempotently.
- Tests: fresh boot creates the schema and the extension; a second `migrate` changes
  nothing; `DROP SCHEMA tracker CASCADE` + boot recreates both (F1.0 hypothesis 1).
  If the extension cannot be created by the app role, stop and report (owner question).

### Step 3: authz kind, op wiring, project registry [core-implementer, opus]
- Kind `tracker` and its roles declared in the background with capped backoff and a
  `/readyz` check, as lore does (`modules/lore/src/catalog.rs:62-63`,
  `modules/lore/src/lib.rs:442-460`); `start` never waits. `init` contributes the
  user glue to `EDGE_SLOT` and `describe()` to `DESCRIBE_SLOT`.
- Ops: project create (needs global `create-project`, as lore gates register on
  `create-repo`, `modules/lore/src/service.rs:161-164`; the kind also declares a global
  role `project-creator` holding `create-project`, as lore declares `repo-creator` (owner
  2026-12-11); creator gets authz `creator`
  through `grant_creator`), delete (confirm key; row removed, then `drop_resource`),
  list (projects the caller can read), get, set visibility (`admin`, with the shown
  value to refuse a stale form).
- Invariants: the project row is the only record of visibility; a crash between insert
  and grant leaves a pending row that the same caller's retry completes and another caller
  sees as Unavailable; authz unreachable or the kind not yet declared means Unavailable,
  nothing allowed; a project the caller cannot read answers NotFound, never Forbidden
  (no enumeration oracle).
- Tests: both pending branches; delete of a pending row; a non-member gets NotFound on a
  private project; a reader without `admin` gets Forbidden on set visibility; missing
  `create-project` refused; duplicate key refused with `Invalid` naming the key.

### Step 4: members and areas [core-implementer, opus]
- Adds its op signatures to `api/tracker` and implements them. Members list, add (by
  handle, resolved through `accountsapi::Directory` before the transaction), change role,
  remove, each needing `admin` and passing `keep` = `admin`; areas list, add, rename,
  archive (project `admin`, decision B).
- Invariants: the last holder of `admin` (a `creator` or an `admin` role holder) cannot
  be removed or demoted (`LAST_HOLDER` mapped to Conflict with a readable message); an
  archived area stays readable and is refused for new use; area names unique per project;
  an unknown value is `Invalid` with the allowed set (F1.0 answer 3).
- Tests: last-admin refusal on remove and on demote, for a `creator` holder and for an
  `admin` holder; non-admin refused; unknown handle; rename to an existing name; archive
  then use.

### Step 5: user deletion purge [core-implementer, opus]
- `user.deleted` plants a tombstone in the delivery transaction (subscription
  `tracker.user-deleted.v1`, `Genesis`); the drain runs on `scheduler.fired` under the
  shared `user-purge` name (`schedulerevents::schedule_names::USER_PURGE`; subscription `tracker.purge-on-scheduler.v1`), review's
  pattern. These ids are a durable contract. In F1.1 the drain clears the user's
  pending project registrations; each F1.2 step that adds a table with user references
  extends the drain in that step (decision A: comments and history stay, shown as
  "deleted user").
- Invariants: a lost deletion is never silent; a register racing the deletion is refused
  after the tombstone, both taking the user's advisory lock as review does
  (`lock_users_tx` / `USER_LOCK_NS`, `modules/review/src/store.rs:17, 233`); the drain
  is bounded per fire.
- Tests: tombstone then register refused; drain clears pending rows; redelivery
  idempotent.

### Step 6: `cmd/tracker-svc` and monolith registration [core-implementer, opus]
- `cmd/tracker-svc` with `remote::Stub::new` for authz and accounts
  (`cmd/lore-svc/src/lib.rs:9-25`); `cmd/server/src/lib.rs` registration;
  `cmd/server/Cargo.toml` feature `tracker`, in `profile-lore` and `profile-full`
  (decision C).
- Tests: the server builds and boots with `--no-default-features --features
  profile-lore` and with defaults (existing boot tests extended, not new harnesses).

### Step 7: gateway routing [core-implementer, opus]
- `describe_peer` in `cmd/gateway-svc/src/lib.rs` and the `ADDR_SPECS` entry in
  `addrs.rs` (friends model), with `addrs_tests` naming the tracker ops.

### Step 8: self-check lists [core-implementer, sonnet]
- processctl `fleet.rs` and the `fleet_tests.rs` snapshot; checkmodules;
  `weles/fleet.split.toml` and `manifest_tests`; conformance `policy.rs` and
  `tools/conformance/input-fields.golden.tsv`; topiccheck `golden.rs` (tracker
  subscribes `user.deleted`, `scheduler.fired`); `tools/opscatalog-gen/src/main.rs`
  rpc list (lore at :84-85, friends at :91); `docs/reference/contract-golden/contracts.txt`.
  No routecheck entry: the tracker has no route-gating env var.
- Tests: each tool's own tests pass with tracker present.

### Step 9: goldens and full verification [main session] — dropped by the owner 2026-12-11
- Owner 2026-12-11: no step 9 in F1.1 ("odpusc ten punkt 9"). The goldens stay unblessed for
  the tracker additions and no `verifyctl` runs here; the first later `verifyctl` will show the
  public-api, topiccheck and contracts goldens red for tracker, to be blessed then.
- Prerequisite met 2026-12-11: the player-to-user rename's step 28 landed (bless
  183f58e8, clippy fix e94a3dcb), so the goldens start green and step 9 blesses only the
  tracker's additions.
- Bless goldens once (public-api snapshot for `api/tracker`, topiccheck, contracts), then
  `verifyctl` once with the split manifest `weles/fleet.split.toml`, under
  safe-verification. Its split-proof stage runs the existing assertions with tracker-svc
  in the fleet (boot and routing); tracker assertions come in F1.6.

## Review

core-reviewer after each code step commit (that commit plus the cumulative diff);
architecture-review once after step 8 (new module, new seams).

## Owner questions

1. Decided 2026-12-11: project creation is gated on a global `create-project` action,
   like lore's `create-repo`; the tracker declares the global role `project-creator` that
   holds it (owner 2026-12-11, like lore's `repo-creator`).
2. Hetzner Postgres: checked 2026-12-11, `pg_trgm` 1.6 available and trusted in the
   Docker PG 17.11, role `swarog` has `CREATE` (F1.0 findings).

## Not checked

- `CREATE EXTENSION` through `lifecycle::Ddl` as the app role (step 2 proves it).
- Whether the monolith boot tests cover `profile-lore` already or need one more case.
- Whether a demoseed or conformance gate fails when new `#[http]` ops exist without
  client coverage (the roadmap defers demoseed to F1.2; step 8 finds out).
- The default vocabulary values are taken from the 2026-12-06 research as they stand.
