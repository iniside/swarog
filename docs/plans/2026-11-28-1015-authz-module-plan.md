# authz module, part 1: module, contract, split proof (roadmap B 5a)

Date: 2026-11-28
Parent: docs/plans/2026-11-24-0004-lore-integration-roadmap-plan.md, Phase B, Step 5a.
Status: done (2026-11-28). Step 1 (204611f6); Step 2 (173391da, 3791b7c6, 4800c4e7, review fix 6a192f42); Step 3 (dadb02c7, a350bcf9; conformance cap-case follow-ups 489b8b3b, 0091814c, f551e6bf, 3e9f9349, 703fe2d4); Step 4 (3e575991, review fix 16481301); Step 5 (93310af6, 83f69df8); Step 6 (c1be418a, c90038a0). Plan end: cargo test --workspace on 2026-11-28 green except admindiff's real-mockup menu tests (red from the admin-second-pass mockup commits, outside this plan) and one shared-database flake in admin that passed on rerun.
Erratum (2026-11-28, Step 1): the `tools/conformance/src/policy.rs` rows and the `input-fields.golden.tsv` re-bless
move to Step 2, because conformance scans an `api/<name>` crate only once `modules/<name>` exists
(`rpc_contract_model::served_domains`). Step 2 also documents and tests that every catalog/write op naming an
undeclared kind answers `UNKNOWN_KIND`, and fixes the `AuthzWrite` doc so `PLAYER_DELETED` comes from the
`purged_players` check and a player gone from the Directory is `UNKNOWN_PLAYER`. Step 2 runs as 2a (module,
`cmd/authz-svc`, `cmd/server`, checkmodules, conformance) and 2b (opscatalog-gen, fleet, weles); crate-level tests
per part, the workspace suite at plan end.
Erratum (2026-11-28, Step 2): `authz.roles` has no FK to `kinds` (the cycle needs an ALTER TABLE, which the
create-only schema bans); `kinds.creator_role` keeps its DEFERRABLE FK to `roles`, and every role insert checks
the kind under the kind's row lock (kinds are never deleted). D7 also gains an index on `grants (kind, role)`
for the `delete_role` FK check. Step 2's tests go in a second dispatch after the module commit.
Research: three researcher passes (patterns and overlap; API surface; wiring and hand lists), 2026-11-28.
Plan review: core-reviewer (opus), changes required, 6 items and 3 minor; all applied below (gate lists
moved into the steps that create what they list; D2a, D6, D7, D8, D9a added or rewritten).

## Context

Owner (2026-11-27): "ok claude pozniej mamy rbac, jak szacunkowo duzy to bedzie plan"; the estimate split
roadmap Step 5a into two plans: this one (module, contract, split proof) and a later one (the admin page
from `UILayout/redesign/lore-permissions.html`). Owner (2026-11-28): "skoro juz sie testy robia to mozesz
zrobic resreach pod kolejny plan".

The outcome: an `authz` fortress module that answers "which actions may this principal take on this
resource of this kind", with grants, roles per kind, global roles and a creator role, booting as
`cmd/authz-svc` and in the monolith. It knows nothing of Lore. Its first consumers (`lore` 5b, the
token exchange 5c, `review`) come in later plans.

**Owner answers (2026-11-28, "1. wyjasnij, 4. dopisz do todo, reszta ok z rekomendacja"; then on 1: "ok,
narazie zrobimy opcje A"):**
1. A kind's owner is self-declared: the first `declare_kind` stores its `owner`, a later one with another
   owner is refused. It catches a name clash, not a hostile peer (the internal edge carries no module
   identity). Revisit later: docs/todo/authz.md.
2. `resources_for` answers "all of this kind" when a global role covers the action, else an explicit
   list; `actions` returns global and per-resource actions apart.
3. The principal type (user or service client) is fixed in the wire contract now.
4. No durable events in this plan (no `api/authz/events`): docs/todo/authz.md.
5. A grant to a user checks the user exists through `accountsapi::Directory`, as wallet does.
6. Holder answers leave out tombstoned users at answer time.
7. The first `declare_kind` of a kind creates a default role holding the full catalog and makes it the
   kind's creator role. `grant` and `revoke` are internal wire ops.
8. Three traits (query, write, catalog) under the one `authz` prefix.
9. An undeclared kind answers NotFound, distinct from Unavailable.
10. Monolith parity of the wire ops is proven by an in-process test through the wire glue.

**Explicit exclusions:**
- The admin page, role editing UI, effective preview (part 2 plan). Part 1 leaves the `Service` methods
  part 2 wraps.
- Service-client principals in use (5d): the type exists; a `Client` principal is refused for now.
- Durable authz events; an audit sink for grant changes.
- Groups, conditions, inheritance (roadmap 5a(c)).
- Any consumer (lore, accounts token exchange, review), and the consumer's declare-at-start loop.
- Moving portal operator roles onto authz. The C# client.

## Overlap: why not extend X

- **apikeys roles** (modules/apikeys/src/store.rs:42-71,165-180): a gateway wire-method allow-list per
  client class, with no resource or principal dimension. Not extended; its shape is copied: roles by name
  with a foreign key, effective actions by JOIN (editing a role re-scopes every holder at once), a
  `revision` column with compare-and-swap.
- **`controlplane::Role` and the portal role check** (core/controlplane/src/lib.rs:350-360,
  core/admin/src/engine/actions.rs:96,104-107): operator ordering inside `core/`; `core/` cannot depend on
  a module. Stays apart.
- **accounts OIDC scopes** (api/accounts/api/src/lib.rs:116-126): protocol scopes that grant nothing.
  Stays apart.
- **groups `role_of`, characters ownership**: per-domain predicates over the wire; nothing to reuse.
- **Purge machinery** (characters, wallet): copied per module, never shared; the schedule name
  `PLAYER_PURGE` is shared.

## Facts (HEAD 649b398a; from the three research reports, read 2026-11-28)

- Wire-only ops: `#[rpc(prefix)]` on the trait, `#[retry_safe]` and `#[http]` on methods, an `Identity`
  first parameter is stripped (tools/rpc-contract-model/src/lib.rs:255-270,343-441). Wallet is wire-only
  (api/wallet/api/src/lib.rs:96-140) but has no `remote_factories`; rating has one
  (api/rating/rpc/src/lib.rs:25-27) and match-svc stubs it (cmd/match-svc/src/lib.rs:15-20). Two traits under
  one prefix need distinct method names (api/wallet/api/src/lib.rs:6-9).
- Errors are `opsapi::Error { status, msg }` (core/opsapi/src/lib.rs:146-167,216-250). The edge maps an
  unknown method to NotFound, an undecodable body to Invalid, anything else to Unavailable
  (core/edge/src/lib.rs:120-133); NotFound and Invalid are never replayed (opsapi :207-209).
- Conformance collects every rpc argument (tools/conformance/src/input_inventory.rs:150-207). A request
  argument may not be a data-carrying enum or a tuple/newtype struct (:375-387); a struct's fields become
  `field.child` keys; `Vec<String>` is one key. Every key needs a row in `policy.rs`
  (`input_policies()` :88-96; wallet's wire rows :170-178; the module list :30-55; wallet's entry
  :1498-1580) and the golden `tools/conformance/input-fields.golden.tsv` is re-blessed.
- Paging precedent (player-facing): `MAX_PAGE_LIMIT`/`DEFAULT_PAGE_LIMIT` and a byte-capped cursor
  (friends api :28-31). No wire-only paged op exists. Edge frames cap at 16 MiB (core/edge/src/frame.rs:12).
- `accountsapi::Directory::players_by_id(Vec<String>) -> Vec<PlayerSummary>` leaves unknown ids out, is
  `#[retry_safe]` (api/accounts/api/src/lib.rs:254-271). Wallet's `player_exists`
  (modules/wallet/src/service.rs:231-248): malformed id → Invalid with no call, any directory error →
  Unavailable. wallet-svc stubs accounts (cmd/wallet-svc/src/lib.rs:38-44).
- Purge pattern: `PlayerDeleted { player_id, handle }` on `player.deleted` v1
  (api/accounts/events/src/lib.rs:74-85); a Genesis `on_tx` that only plants a tombstone on the delivery
  connection; a `scheduler.fired{player-purge}` sweep, 64 players per fire, 5 s budget, SKIP LOCKED, one
  per-player advisory lock (modules/characters/src/lib.rs:~214-245, projection.rs:14-110,
  store.rs:54,236-295); writers take the lock, then check the tombstone, then answer Conflict
  (characters service.rs:93-112; wallet commits 39e2f802, b6108348). The `player-purge` schedule is seeded
  (modules/scheduler/src/lib.rs:193).
- Tests: wallet calls its `Service` directly through `wired(pool)` (modules/wallet/src/tests.rs:44-52) with
  a `FakeDirectory` (:56-83); the in-process wire-glue test shape is tools/rpc-macro-tests/tests/roundtrip.rs
  :130-145 (dev CA, edge server with `register_server`, dialled client, generated `Client`).
- apikeys revision CAS: `revision bigint NOT NULL DEFAULT 1` (modules/apikeys/src/lib.rs:72,87);
  `UPDATE … SET …, revision = revision + 1 WHERE … AND revision = $n`, zero rows → Conflict
  (store.rs:376-395).
- Gates that derive the module set from disk: archcheck, requirecheck, routecheck, verifyctl fortress,
  devctl. archcheck rule 2 (tools/archcheck/src/main.rs:336-370) forbids any module importing another's rpc
  crate; rule 12 (:867-894) needs `cmd/authz-svc` in the same commit as `modules/authz` and its lib.rs to
  name `authz::`.
- Hand lists backed by a check: cmd/server/src/lib.rs:48-68; tools/checkmodules/src/lib.rs:39-61;
  tools/processctl/src/fleet.rs (`service()` entry, rating at :849; ordered start list :1076-1079; the
  Postgres session budget :180-300, checked :605-616, 116 of 131 with authz); the exact snapshot
  tools/processctl/src/fleet_tests.rs:182-247; weles/fleet.split.toml:77-83 (file order is boot order) with
  weles/master/src/manifest_tests.rs:345-349,693-707; tools/topiccheck/src/golden.rs:112-255 (self-check
  :592-604); tools/opscatalog-gen/src/main.rs:66-89; the contract golden and the public-api baselines
  (discovered from crates, verifyctl/src/stages/public_api.rs:19-29).
- Ports: HTTP 8080-8098 and edge 9000-9017 are taken, also 8099, 9100, 8300, 8190, 9108. Free: 8100 / 9018.
- Split proof: account deletion runs in both topologies (the deletion section of
  tools/splitproof/src/main.rs, called once for the monolith and once for the split) with two hard-coded
  per-module schema arrays in that section; per-module checks in the shape of
  tools/splitproof/src/storage_checks.rs:117-170. The direct internal-edge call shape is GR4e (main.rs
  around :2500-2539), split only. main.rs line numbers drift; briefs cite symbols.
- Gates that read `api/*` from disk go red the moment an `#[rpc]` trait exists: the topiccheck rpc hand
  list (tools/topiccheck/src/golden_tests.rs:26-31 → `self_check_rpc_list`, golden.rs:592), the contract
  golden (golden_tests.rs:13) and the conformance input inventory; opscatalog-gen's hand list
  (tools/opscatalog-gen/src/tests.rs:27) goes red once a domain is served.

## Decisions

- **D1 Contract crates.** `api/authz/api` (`authzapi`: types, traits, caps, message constants; transport-free)
  and `api/authz/rpc` (`authzrpc`: glue and `remote_factories()` for all three traits). No events crate.
- **D2 Types.** `PrincipalKind { User, Client }` (no data); `Principal { kind: PrincipalKind, id: String }`
  (a struct, so conformance accepts it). Answers: `Actions { global: Vec<String>, resource: Vec<String> }`;
  `Resources { All, Only { resources: Vec<String>, next: Option<String> } }`;
  `Holder { principal: Principal, role: String, global: bool }`; `HoldersPage { holders: Vec<Holder>, next:
  Option<String> }`.
- **D2a User ids.** A `User` principal's id is a player uuid, parsed and written in canonical form
  (lowercase, hyphenated) before every write, lock and query; anything else is Invalid
  `MALFORMED_PLAYER_ID` with no Directory call. The advisory-lock key namespace is `authz.player/`
  (characters uses `characters.player/`, store.rs:54-57). `Client` ids are stored as given.
- **D3 Traits** (method names distinct across the three):
  - `AuthzCatalog`: `declare_kind(kind, owner, actions: Vec<String>) -> ()`, `#[retry_safe]`.
  - `AuthzWrite`: `grant(kind, resource, principal, role) -> ()`, `revoke(kind, resource, principal) -> ()`,
    `grant_creator(kind, resource, principal) -> ()`, `drop_resource(kind, resource) -> ()`; all
    `#[retry_safe]` (each is an idempotent upsert or delete: a replay gives the same answer and state).
  - `AuthzQuery`: `actions(principal, kind, resource: Option<String>) -> Actions`,
    `resources_for(principal, kind, action, cursor: Option<String>, limit: u32) -> Resources`,
    `holders(kind, resource, cursor: Option<String>, limit: u32) -> HoldersPage` (that resource's grants),
    `holders_of_kind(kind, cursor: Option<String>, limit: u32) -> HoldersPage` (D8); all `#[retry_safe]`.
- **D4 Caps and vocabulary** (constants in `authzapi`, checked in the impl, a conformance row each): kind,
  owner, action and role names `MAX_NAME_BYTES = 64`, ASCII `[a-z0-9][a-z0-9._-]*`; resource
  `MAX_RESOURCE_BYTES = 256`, any non-empty UTF-8 without control characters; `principal.id`
  `MAX_PRINCIPAL_ID_BYTES = 64`; `MAX_ACTIONS = 64` per declaration, no duplicates; pages
  `DEFAULT_PAGE_LIMIT = 100`, `MAX_PAGE_LIMIT = 500` (a larger limit is clamped, 0 is Invalid);
  `MAX_CURSOR_BYTES = 512`, an opaque cursor the module encodes and refuses (Invalid) when malformed.
- **D5 Errors** (each NotFound / Conflict carries a fixed message constant so a caller can tell it from the
  edge's unknown-method NotFound): `UNKNOWN_KIND` (NotFound), `KIND_OWNED_ELSEWHERE` (Conflict),
  `UNKNOWN_ROLE` (NotFound), `MALFORMED_PLAYER_ID` (Invalid), `RESOURCE_DROPPED` (Conflict),
  `FULL_CATALOG_ROLE` (Invalid, an edit of a `full_catalog` role), `UNKNOWN_ACTION` (Invalid, an action outside the kind's catalog in
  `resources_for`), `UNKNOWN_PLAYER` (NotFound), `PLAYER_DELETED` (Conflict), `CLIENT_PRINCIPALS_NOT_YET`
  (Invalid, any `Client` principal in a write until 5d; a query for a client answers empty). A Directory
  outage is Unavailable, never "no such player".
- **D6 Catalog semantics.** The first `declare_kind` inserts the kind with its owner and actions, creates
  the role `creator` with `full_catalog = true` (it holds every current catalog action at answer time, no
  stored list) and sets it as the kind's creator role, in one transaction. A later declaration by the same
  owner replaces the action set (roles keep their rows; answers are filtered by the current catalog, no
  cascade delete); by another owner → `KIND_OWNED_ELSEWHERE`. A redeclaration with an unchanged set is a no-op, so every
  consumer boot leaves the row untouched. `declare_kind` never touches `kinds.revision`; only
  `set_creator_role` bumps it and compares on it.
- **D7 Schema `authz`** (one `Ddl`, no cross-module FK):
  - `kinds (kind PK, owner, actions text[], creator_role, revision)`, with FK `(kind, creator_role)` →
    `roles` DEFERRABLE INITIALLY DEFERRED, so D6's first declaration inserts the kind and its `creator`
    role in one transaction and the creator role can never be deleted;
  - `roles (kind FK, name, actions text[], full_catalog bool, revision, PK (kind, name))`;
  - `global_roles (kind, principal_kind, principal_id, role, PK (kind, principal_kind, principal_id),
    FK (kind, role) → roles)`;
  - `grants (kind, resource, principal_kind, principal_id, role, PK (kind, resource, principal_kind,
    principal_id), FK (kind, role) → roles)`, plus an index on `(principal_kind, principal_id, kind)`;
  - an index on `global_roles (principal_kind, principal_id)` for the sweep;
  - `dropped_resources (kind, resource, dropped_at, PK (kind, resource))`, permanent;
  - `purged_players (player_id PK, deleted_at, swept_at)`.
  One role per principal per resource and one global role per principal per kind: a grant replaces.
- **D8 Answers.** `actions` = (global role's actions) and, with a resource, (that resource's role
  actions), each filtered by the catalog; an undeclared kind → `UNKNOWN_KIND`. `resources_for` → `All` when
  the principal's global role holds the action, else `Only` paged by resource. Holder answers leave out
  user principals present in `purged_players`. `holders` is ordered by `(principal_kind, principal_id)`.
  `holders_of_kind` has one row per principal, role and scope: a principal holding `editor` globally and on
  some resources gets two rows (`global` true and false; the resource row is distinct over resources). It
  is ordered by `(principal_kind, principal_id, global desc, role)` over the union of both tables; the
  cursor encodes that tuple of the last row.
- **D9 Writes on a user principal.** `grant`, `grant_creator` and the part-2 `Service` method
  `set_global_role` check existence through `Directory::players_by_id` before the transaction (the
  wallet `player_exists` shape), then in one transaction take the per-player advisory lock, check
  `purged_players` (`PLAYER_DELETED`), and write. `revoke` and `drop_resource` take no lock (deletes cannot
  resurrect).
- **D9a Dropped resources.** `drop_resource` takes a per-resource advisory lock (namespace
  `authz.resource/`, key over kind and resource), deletes the resource's grants and plants a
  `dropped_resources` row, in one transaction. `grant` and `grant_creator` take the same lock and refuse a
  dropped resource with `RESOURCE_DROPPED`. A late grant cannot survive the drop, and a resource id is never
  reusable: a consumer that re-creates a resource gives it a new id (stated on the `drop_resource` and
  `grant` doc comments, a hard invariant for 5b). Lock order: resource lock, then player lock.
- **D10 Purge.** Subscription `authz.player-deleted.v1` (Genesis) only plants the tombstone on the delivery
  connection. Subscription `authz.purge-on-scheduler.v1` on `scheduler.fired{player-purge}` claims up to
  64 unswept tombstones (SKIP LOCKED, 5 s budget), and per player takes the same lock, deletes that user's
  `grants` and `global_roles`, and stamps `swept_at`. Copied from characters, not shared.
- **D11 Part-2 seam.** `Service` (one `Arc`, implements the three traits) also exposes, not on the wire:
  `create_role(kind, name, actions)`, `update_role(kind, name, actions, revision)` (CAS),
  `delete_role(kind, name)` (refused while held, by the FK), `set_global_role(kind, principal, role)`,
  `clear_global_role(kind, principal)`, `set_creator_role(kind, role, revision)` (CAS). A role's actions
  must be inside the kind's catalog. `update_role` and `delete_role` on a `full_catalog` role are refused
  (`FULL_CATALOG_ROLE`); an operator who wants a narrower creator role creates one and sets it. Roles cannot be created for an undeclared kind.
- **D12 Wiring.** `modules/authz` `requires()` = `["accounts"]`; `register` provides the three traits under
  `key("authz", …)`; `init` requires `Directory`, contributes `authzrpc::*::register_server` to EDGE_SLOT, an
  empty DESCRIBE manifest and the two subscriptions. `cmd/authz-svc` (rating-svc shape plus wallet-svc's
  accounts `Stub`), HTTP 8100, edge 9018, after accounts-svc in the fleet and weles order. No gateway entry
  (no `#[http]`).
- **D13 Proof.** Monolith parity of the wire ops: a test in `modules/authz` through the generated glue over
  an in-process edge (roundtrip.rs shape). Split: splitproof dials authz-svc's edge directly (GR4e shape).
  Deletion: `authz_checks.rs` seeds by SQL, runs in both topologies.

## Steps

Each step adds every gate-backed hand list for what it creates, so no gate is red between steps.

### Step 1 [core-implementer, opus, high]: the contract crates and their gate lists
(a) New `api/authz/api` and `api/authz/rpc` (D1–D5); workspace `Cargo.toml` members and deps;
`docs/reference/public-api-baseline/authzapi.txt` (`cargo +nightly public-api -p authzapi -s
--color=never`, stdout only); `tools/topiccheck/src/golden.rs` `rpc_modules()` and the contract golden
`docs/reference/contract-golden/contracts.txt` (bless); `tools/conformance/src/policy.rs` one row per input
key (D4 caps; `principal.kind` Opaque, closed vocabulary) and `tools/conformance/input-fields.golden.tsv`
(re-bless).
(b) Every later step compiles against it; a contract change after Step 2 would be churn.
(c) Doc comments state each op's semantics from D2a, D3, D5, D6, D8, D9a. A unit test pins the message
constants and that the three traits' method names are distinct. Then `cargo test -p topiccheck -p
conformance`.

### Step 2 [core-implementer, opus, high]: schema, catalog and writes, the service binary and its lists
(a) `modules/authz/{Cargo.toml,src/lib.rs,service.rs,store.rs,conformance.rs,tests.rs}`: D7 DDL,
`AuthzCatalog`, `AuthzWrite`, the D11 `Service` methods, D2a, D9 and D9a (the tombstone check reads an empty
`purged_players` until Step 4); `cmd/authz-svc/{Cargo.toml,src/lib.rs,src/main.rs}`; `cmd/server`
(Cargo.toml, lib.rs:48-68); `tools/checkmodules` (Cargo.toml, lib.rs:39-61); the conformance module list and
the authz entry's cap cases for the catalog and write ops; `tools/opscatalog-gen/src/main.rs`;
`tools/processctl/src/fleet.rs` (`service()` entry, start order after accounts-svc, session budget) and
`fleet_tests.rs:182-247`; `weles/fleet.split.toml` (after accounts-svc) and its env golden.
(b) archcheck rule 12 needs the svc in the same commit as the module; the lists check what this step
creates.
(c) Tests (`wired(pool)` with a `FakeDirectory`): first declaration creates `creator` with full catalog;
an unchanged redeclare is a no-op, a changed one replaces the set and leaves `kinds.revision`; another owner
→ Conflict; bad names and caps → Invalid; grant to an unknown user, a malformed id, a non-canonical uuid
spelling (stored canonical), a Directory outage, a `Client` principal; grant replaces the role; revoke is
idempotent; drop_resource deletes, plants the tombstone, and a later grant gets `RESOURCE_DROPPED`; a grant
racing drop_resource (a `blocked_query` barrier, never a clock) leaves no grant; role CAS and
`set_creator_role` CAS; delete of a held role and of the creator role refused; `full_catalog` edits refused;
roles outside the catalog refused. Then the workspace suite.

### Step 3 [core-implementer, opus, high]: the query ops
(a) `modules/authz/src/{service.rs,store.rs,conformance.rs,tests.rs}`: `AuthzQuery` (D8), the cursor encoding,
page limits, the conformance cap cases for the query ops.
(b) Needs the writes to have data.
(c) Tests: global plus resource actions, catalog filtering after a redeclare drops an action, `full_catalog`
picks up an added action, `All` vs `Only`, paging across two pages for each list op (including a principal
with a global and a resource row in `holders_of_kind`) and a malformed cursor, holder answers leave out a
tombstoned user (row planted by SQL), undeclared kind → `UNKNOWN_KIND`.

### Step 4 [core-implementer, opus, high]: purge
(a) `modules/authz/src/{lib.rs,projection.rs,store.rs,tests.rs}`: D10 subscriptions and sweep.
(b) Needs the writes that take the lock (Step 2); the split proof in Step 5 checks it.
(c) Tests: the tombstone handler only plants; the sweep deletes the user's grants and global roles and
leaves another user's; a grant racing the sweep (a `blocked_query` barrier) ends with no row and
`PLAYER_DELETED`; a non-canonical spelling in a stored row cannot exist (D2a), so the sweep's delete by the
event's canonical id is complete. Then the workspace suite.

### Step 5 [test-author, opus, high]: the parity test and the split proof
(a) `modules/authz/src/wire_tests.rs` (in-process edge, generated `Client`, D13);
`tools/splitproof/src/authz_checks.rs` and `main.rs` (the deletion section's two schema arrays, the deletion
checks, a GR4e-style edge check).
(b) Proves the at-risk topology and the monolith wire path.
(c) Wire test: each op once through the envelope, `UNKNOWN_KIND` stays NotFound with its message,
`PLAYER_DELETED` stays Conflict. Split: declare_kind, grant, actions, holders over authz-svc's edge;
deletion in both topologies (seed a deleted player and a survivor by SQL; rows gone, survivor kept, both
cursors past the delete). Prove each red with a hand-injected fault (skip the tombstone check, skip the
catalog filter, drop the sweep's delete), then green. Then a proof-auditor (opus, high) review.

### Step 6 [docs-writer, sonnet, medium]: docs
(a) `.claude/rules/domain-modules.md` (an authz entry; the module count; the accounts entry's "Seven modules
subscribe to `player.deleted`" becomes eight), `README.md` module list, `docs/roadmap/feature-tracker.md`,
`.agents/skills/add-game-module/SKILL.md` closing self-check (add the gate-backed lists it misses: weles toml
and golden, topiccheck and opscatalog lists, baselines, the conformance golden, the fleet snapshot).
(b) The next module and the 5b consumer find the contract and the lists.

## Plan-end verification
Workspace suite, then `verifyctl` (with the public-api stage), then splitproof once after Step 5.
