# lore module, part 1: skeleton and the repository registry (roadmap B 5b)

Date: 2026-11-28
Parent: docs/plans/2026-11-24-0004-lore-integration-roadmap-plan.md, Phase B, Step 5b; consumes the authz module
(docs/plans/2026-11-28-1015-authz-module-plan.md).
Status: done (owner accepted the plan-end suite 2026-11-28; groups purge precondition and admindiff page-map drift
are pre-existing, not lore)
Plan review: core-reviewer (opus, high), REJECT with 3 findings and 6 smaller items; all applied below (L1, L3, L5,
Steps 1-4).

## Context

**Requested outcome (owner, 2026-11-28):** "mozemy kolejny etap planowac", the next roadmap phase after authz: 5b,
the `lore` skeleton and repositories. Owner decisions on the 5b research (2026-11-28, "ok zaczynaj"):
1. A repository comes into being only through Lore's `RepositoryRegister`; Swarog has no create op. The table
   holds Lore's id and the name; description and default branch stay in Lore (Step 9 reads them from loreserver).
   Register needs the global `create-repo` action and grants the creator role; Unregister needs `owner` and
   drops the resource.
2. 5b delivers the module, `cmd/lore-svc`, the schema, the boot-time kind declaration (retried in the background,
   readiness red until it lands) and register / unregister / list as `Service` methods with their authz checks,
   tests and a split proof that lore-svc reaches authz-svc. No HTTP op and no admin page; Step 6 mounts the
   methods behind `lore.user.v1`. The `authz` stub in `accounts-svc` moves to 5c, which first needs it.
3. A repository whose only owner is deleted stays ownerless; an operator re-grants on the authz page. lore keeps
   no player-keyed column, so it has no purge duty.

**Excluded (roadmap and owner):** loreserver changes, Weles/installer work, a Swarog-side repository create, admin
pages (Step 9), durable `lore.*` topics (Step 8), the gRPC face and token verification (Step 6), service-client
principals (5d), the loreserver address/secret config (first needed by Step 8's outbound calls).

**Corrections to roadmap 5b** (recorded as an erratum in Step 4): the schema is (id, name), not (id, name,
description, default branch); no `api/lore` crate yet (no consumer: Step 6's face lives in `modules/lore`, Step 8
adds `api/lore/events`); no admin-svc `peer_face` (Step 9); no accounts-svc authz stub (5c).

**What Lore expects (v0.14.0 source, G:/tmp/lore-latest, tag 317f48b9):**
- `lore-proto/proto/lore/user/v1/user.proto` `RepositoryRegistryService`: `RepositoryRegister{id: bytes, name}`,
  called before loreserver stores the repository, a failure refuses the create; a repeat with the same id and
  name succeeds "for any caller allowed to register it"; the id under another name answers `ALREADY_EXISTS`.
  `RepositoryUnregister{id}`: an unregistered id succeeds; a caller without delete permission gets
  `PERMISSION_DENIED`. `RepositoryList` streams `{id, permission[]}` for the repositories the bearer holds
  permissions on.
- The id is loreserver's `RepositoryId = Partition`, 16 bytes (`lore-base/src/types/mod.rs` `struct Partition`),
  rendered as 32 lowercase hex characters (`impl Display for Partition`), so the resource is `urc-<hex>`
  (`lore-server/src/authnz/repository_registry.rs`).

**Overlap (why not extend X):** nothing in the repo models repositories (UILayout lore mockups, admindiff
`NO_LORE` placeholders and a fake `lore-svc` row in `core/admin/src/fakes.rs` are fixtures only). Permissions are
authz's (`grant_creator`, `drop_resource`, `actions`, `resources_for`); lore holds no permission table. A
repository id registered in accounts (5c, `urc-*` → audience) is an audience map, not an inventory.

## Decisions

- **L1 ids.** `lore.repositories.id` is `bytea` with `CHECK (octet_length(id) = 16)`; the authz resource is its
  lowercase hex (32 bytes, under `authzapi::MAX_RESOURCE_BYTES`). Ids are chosen by the Lore client ("Caller-pre-generated repository id (typically a UUIDv7)",
  `lore-proto/src/grpc/lore.repository.v1.rs`; loreserver refuses only the all-zero id), so never-reuse is enforced by
  authz alone: a `grant_creator` on a dropped resource is Conflict `RESOURCE_DROPPED`. `name` is 1..=255 bytes, no control characters
  (Invalid otherwise).
- **L2 the kind.** `lore` declares kind `lore`, owner `lore`, actions `read, write, owner, admin, migrate,
  push-protected, obliterate, presign, create-repo` (roadmap 5b (c)). `start` spawns a loop calling
  `AuthzCatalog::declare_kind` (`#[retry_safe]`; redeclaring an unchanged set is a no-op) with a backoff capped at
  30 s until it succeeds; a `ReadyCheck("lore-catalog")` in `httpmw::READINESS_SLOT` is red until then
  (the gateway token-state shape: `modules/gateway/src/verifier.rs` `readiness_check`). `start` never blocks on it
  (`core/lifecycle/src/app.rs` `App::start` has no timeout). `stop` aborts the loop.
- **L3 register(caller, id, name).** The caller is a user `Principal`. Order (insert first, so only the caller
  whose insert won is ever granted):
  1. `AuthzQuery::actions(caller, "lore", None)`; `global` lacking `create-repo` is Forbidden.
  2. `INSERT … ON CONFLICT (id) DO NOTHING RETURNING id`. No row inserted: re-read; same name is Ok (nothing
     granted), another name is Conflict `REGISTERED_ELSEWHERE`.
  3. Inserted: `AuthzWrite::grant_creator("lore", hex, caller)`. On any error delete the row this call inserted
     and answer the error (`RESOURCE_DROPPED`, a re-used id of a deleted repository, passes through as Conflict).
  Invariant: a creator grant exists only for the caller whose insert won; no lore-side lock is held across the
  remote call. A process crash between insert and grant leaves an ownerless repository, which decision 3 already
  hands to the operator (re-grant on the authz page); a same-name retry does not grant.
- **L4 unregister(caller, id).** No row: `drop_resource("lore", hex)` (idempotent; finishes an interrupted
  unregister) and Ok. A row: `actions(caller, "lore", Some(hex))`, global ∪ resource lacking `owner` is
  Forbidden; else delete the row, then `drop_resource`. A failed drop answers its error; the retry finds no row
  and drops.
- **L5 list(caller, cursor, limit).** `limit` 1..=100 (0 Invalid, more clamped). A page of `(id, permissions)` for
  the repositories on which the caller holds `read` (a stated decision: Lore lists repositories the bearer "holds
  permissions on"; a role without `read` is not listed): `resources_for(caller, "lore", "read", …)`; `All` pages `lore.repositories` by id, `Only` keeps the
  listed resources that are 32 lowercase hex characters and have a row (anything else an operator granted is
  skipped, not Invalid). The cursor is tagged (`a:` + last id hex for `All`, `o:` + authz's cursor for `Only`); a
  cursor whose tag does not match the current answer, or malformed, is Invalid. Each entry's permissions are `actions(caller, "lore", Some(hex))` global ∪
  resource, one call per entry, sequential (at most 100 per page), without `create-repo` (Swarog-side, never sent to Lore, roadmap 5c). Step 6 streams pages.
- **L6 failure.** Every authz error passes through; Unavailable stays Unavailable. Nothing answers allow when
  authz is unreachable. Only `Principal::User` callers (a client principal is Invalid until 5d).
- **L7 topology.** `Lore::requires()` is `["authz"]`; `init` resolves `AuthzCatalog`, `AuthzWrite`, `AuthzQuery`
  under `key("authz", "authz_catalog"|"authz_write"|"authz_query")` (`modules/authz/src/lib.rs` `register`).
  lore-svc: HTTP 8101, edge 9019, a `remote::Stub("authz", peer_or("authz", "127.0.0.1:9018"),
  authzrpc::remote_factories())`; fleet dependency on authz-svc (authz-svc depends on accounts-svc only, so no
  cycle). lore-svc serves no edge face in 5b but passes `Some(edge::Server)` to `app::run` like every domain svc
  (`cmd/storage-svc/src/main.rs`), so Step 9 only contributes its `cp.*` face.

## Steps

### Step 1 [core-implementer, opus, high]: the module, the process and the kind
(a) `modules/lore/{Cargo.toml,src/lib.rs,src/catalog.rs,src/tests.rs}`, `cmd/lore-svc/{Cargo.toml,src/lib.rs,src/main.rs}`,
root `Cargo.toml` (members, deps), `cmd/server/{Cargo.toml,src/lib.rs}` (register `lore::Lore::new()`),
`tools/checkmodules/{Cargo.toml,src/lib.rs}` (`("lore-svc", lore_svc::modules(&w))`), `tools/conformance/src/policy.rs` (a
`lore()` entry with no wire inputs; `tools/conformance/src/checks.rs` fails on a module on disk without one), `tools/processctl/src/fleet.rs` (`service("lore-svc",
8101, Some(9019), vec!["authz-svc"])`, `peer(..,"AUTHZ",9018)`, the `FleetSpec` order) and `fleet_tests.rs` snapshot,
`weles/fleet.split.toml` (block after authz-svc, its `[[service.peer]]` authz) and `weles/master/src/manifest_tests.rs`.
Schema `lore` with `repositories (id bytea PRIMARY KEY CHECK (octet_length(id) = 16), name text NOT NULL,
registered_at timestamptz NOT NULL DEFAULT now())` via `Ddl`. L2, L7. About 18 files plus the loop: the brief
flags the size; it cannot split without leaving archcheck rule 12 or the conformance drift check red.
(b) Every later step needs the process, the schema and the declared kind; each gate that lists modules or
services from disk (checkmodules, archcheck rule 12, requirecheck, the PG session budget at
`tools/processctl/src/fleet.rs` `PG_SESSION_BUDGET`) lands green in this step.
(c) Tests: the loop declares once against a fake `AuthzCatalog` that fails twice then succeeds, the readiness check
red before and green after (no real clock: drive the loop with a test hook, per the timing doctrine); a Conflict
(another owner) keeps it red and logs; the DDL runs twice. Verification: `cargo test -p lore -p checkmodules
-p processctl`, the weles manifest tests, `cargo run -p verifyctl -- --fast`.

### Step 2 [core-implementer, opus, high]: register, unregister and list
(a) `modules/lore/src/{service.rs,store.rs,tests.rs}` (and `lib.rs` to hold the `Service`): L1, L3-L6.
(b) Needs the schema and the authz handles from Step 1; Step 6 mounts these methods.
(c) Tests against a real pool and fake authz traits recording calls: register refuses without `create-repo`
(Forbidden, no row, no grant), inserts then grants, a same-name repeat (another caller too) grants nothing, another
name is Conflict with no grant, a grant failure (Unavailable, and `RESOURCE_DROPPED`) deletes the row and answers
the error; unregister refuses without `owner`, deletes then drops, an
absent row drops and answers Ok, a failed drop answers its error and the retry drops; list answers `All` and
`Only` pages across two pages each with each entry's permissions and never `create-repo`, skips a non-hex or
row-less `Only` resource, refuses a malformed cursor and an `a:` cursor on an `Only` answer; an Unavailable authz answers Unavailable on
all three; a 15- or 17-byte id, an empty or 256-byte name, a client principal are Invalid before any authz call.
Verification: `cargo test -p lore`.

### Step 2b [core-implementer, opus, high]: settle the grant before a repeat answers Ok (review of Step 2)
Erratum (owner, 2026-11-28, "ok to popraw"): the Step 2 review found that L3 step 2 answers a same-name repeat
Ok while the winner's grant is still in flight; if that grant then fails, the winner deletes the row and Lore
holds a repository Swarog has no row or owner for. L3 and L4 change as follows; the rest of L3-L6 stands.
(a) Schema: `repositories` gains `registered_by text NOT NULL` (the inserting principal's id) and `granted boolean
NOT NULL DEFAULT false`. Contract break: DROP the lore schema and boot fresh (no migration bridge).
(b) Register: insert with `registered_by = caller`, `granted = false`. The winner calls `grant_creator`; on Ok it
sets `granted = true` (`WHERE id AND registered_by = caller`); on an error it deletes the row only `WHERE id AND NOT
granted` and answers the error. A loser re-reads: another name is Conflict `REGISTERED_ELSEWHERE`; same name and
granted is Ok; same name, not granted, `registered_by = caller` re-runs the idempotent `grant_creator` and marks the
row granted, answering Ok only if that update hit the row (else Unavailable); a terminal (non-Unavailable) error of that
repeat grant deletes the row `WHERE NOT granted`, like the winner's undo; same name, not granted, another
caller is Unavailable `REGISTRATION_PENDING`. Invariant: register answers Ok only when the row is granted at that
moment, and only the inserting principal is ever granted. A crashed register is repaired by the same caller's
repeat; a pending row nobody repairs is removed by a global `owner` unregister (this replaces L3's "re-grant on
the authz page" for a crash).
(c) Unregister: no row requires `owner` on global ∪ the resource (`actions(caller, "lore", Some(hex))`, else
Forbidden; a creator finishing its own failed unregister still holds `owner` on the resource), then `drop_resource`. A row that is not granted
is Unavailable `REGISTRATION_PENDING`, except for a caller holding global `owner`: it deletes the row `WHERE NOT
granted`, then `drop_resource` (the operator exit for a stuck pending row; an in-flight winner then gets
`RESOURCE_DROPPED` or a missed mark). A granted row keeps L4 (`owner` on global ∪ resource, delete, drop). `list` shows only granted rows (both
the `All` and `Only` paths).
(d) Tests (real pool, recording fake authz): a same-name repeat by another caller while the winner's grant is
pending is Unavailable and the winner's grant failure leaves no row; the same caller's repeat after a failed or
interrupted grant grants once and answers Ok; the winner's undo does not delete a row its repeat marked granted;
a repeat whose mark misses (row deleted) is Unavailable; unregister of an absent id without global `owner` is
Forbidden and drops nothing, with it drops; unregister of a pending row is Unavailable and drops nothing. Update
the Step 2 tests the change breaks.
Verification: `cargo test -p lore`.

### Step 3 [test-author, opus, high]: the split proof
(a) `tools/splitproof/src/lore_checks.rs`, its `mod` line and the calls in `main.rs` (monolith and split).
(b) The at-risk path is lore-svc → authz-svc over the edge.
(c) After boot: lore-svc's `/readyz` is green with the `lore-catalog` check; authz answers `actions` for kind
`lore` with the nine-action catalog (over authz-svc's edge, as `authz_checks.rs` does); a full-catalog creator
grant on a test resource yields all nine. Prove red by breaking lore's declaration (a wrong owner: lore-svc boots, `lore-catalog` stays
red), then green. In 5b only `declare_kind` crosses lore-svc's authz stub; `grant_creator`, `actions`,
`resources_for` and `drop_resource` through it are proven in the split by Step 6's split proof (the roadmap erratum
in Step 4 says so). The plan's only splitproof run. Then a proof-auditor (opus, high).

### Step 4 [docs-writer, sonnet, medium]: docs
(a) `.claude/rules/domain-modules.md` lore entry, `docs/roadmap/feature-tracker.md` "Hosted Lore" row, the
`modules/lore` header, README module list, and an erratum line under roadmap Step 5b recording this plan's
corrections (schema, no api crate, peer_face to Step 9, accounts-svc stub to 5c) and that Step 6's split proof
drives register / unregister / list through lore-svc's authz stub; Step 9 names the stale lore fixtures
(`core/admin/src/fakes.rs` lore-svc row, admindiff `NO_LORE`).
(b) The next phase (5c, 6) finds the registry semantics.

## Plan-end verification
The workspace suite only (the Step 3 test-author run is the plan's splitproof; no second splitproof, no full
verifyctl; admincheck is never run).

## Not checked
- Lore's own ordering: loreserver unregisters before it deletes its records, so a failed delete there leaves a
  repository whose resource is dropped (never listed, never grantable). Lore's behaviour, not ours.
- The PG session budget headroom after lore-svc (Step 1 checks the const assertion).
- That Lore's permission names match the nine actions; Step 6 checks the list answer against loreserver's
  `resource_grants_authorizer.rs`.
