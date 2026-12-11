# Tracker F1.0 feasibility findings

Last updated: 2026-12-11

Research for phase F1.0 of the [agent tracker roadmap](../plans/2026-12-10-1436-agent-tracker-roadmap-plan.md).
Two researchers and one code-scout (sonnet), plus a direct check of the Lore reference
source in `G:\References\lore`. "Confirmed" means read in code or command output;
"hypothesis" means not executed.

## 1. pg_trgm
- Confirmed: local PG 19.0 offers `pg_trgm` 1.6, `trusted = true`, relocatable; role
  `gamebackend` is not superuser and holds `CREATE` on the database.
- Hypothesis (not executed): `CREATE EXTENSION IF NOT EXISTS pg_trgm WITH SCHEMA tracker`
  runs as that role through `lifecycle::Ddl` (`core/lifecycle/src/ddl.rs:35`; the runner
  has no special case for extensions; archcheck rule 22 allows the statement only inside
  `*_DDL`), and `DROP SCHEMA tracker CASCADE` drops it. F1.1 step 2 proves both.
- An extension exists once per database: if another schema ever creates `pg_trgm`, the
  tracker's `IF NOT EXISTS` finds it there. Today no schema does (no `CREATE EXTENSION`
  in the workspace).
- Hetzner (checked 2026-12-11, read-only, `docker exec swarog-postgres-1 psql`): PostgreSQL
  17.11 (Alpine image) offers `pg_trgm` 1.6, trusted and relocatable, not installed; role
  `swarog` is not superuser and holds `CREATE` on database `swarog`; only `plpgsql` is
  installed. Same position as local, so the same F1.1 step 2 proof covers it. The
  installer itself installs no Postgres (`docs/reference/lore-deploy.md:18`), so another
  host's image must ship contrib.

## 2. Device-grant audience
- Confirmed: a public client created with a blank audience gets `swarog`
  (`modules/accounts/src/clients.rs:295-296`); the device grant mints with the client's
  audience (`modules/accounts/src/web/token.rs:270, 630, 653, 705-745`). A client created
  with an explicit audience keeps it.

## 3. Refusal status
- Confirmed: `opsapi::Status` has 8 variants and no 422; the gateway writes
  `Error{status,msg}` as plain text (`modules/gateway/src/reply.rs:52-56`).
- Decision for the plans: a closed-vocabulary refusal is `Error::invalid` (400) with the
  allowed set in the message. A new status would be a contract change (owner decision);
  not proposed.

## 4. Commit messages
- Confirmed: `BranchPushed` is emitted inside the reconcile transaction
  (`modules/lore/src/reconcile.rs:212-222`); the first push to a new branch emits only
  `BranchCreated` (`reconcile.rs:187`). Reconcile holds no pool connection during Lore
  reads, so any extra read happens before the transaction.
- Confirmed: swarog's lore reads revisions only through `RevisionList`
  (`modules/lore/src/client.rs:269-292`) and maps items to `Revision { signature, state }`
  (`client.rs:95-99`), dropping `RevisionItem.metadata`
  (`vendor/lore-wire/src/lore.model.v1.rs:133-142`, "Metadata hash associated with this
  revision"). The 320-byte state holds parents, not a message (`ancestry.rs:50-56`).
- Confirmed in the Lore source: the commit message is revision metadata key `message`
  (`G:/References/lore/lore-revision/src/metadata.rs:101`), readable per revision
  (`G:/References/lore/scripts/test/test_revision_metadata.py:54-110`). The storage service serves metadata
  blobs by address (`vendor/lore-wire/src/lore.storage.v1.rs:556-583`, `GetMetadata`).
- Hypothesis: lore can fetch the blob at the `metadata` hash through `GetMetadata` and
  decode the `message` key without a loreserver change. Not checked: the blob's encoding
  and whether the storage service authorises the bridge's credentials for it. The F1.5
  plan proves this first; if it fails, the owner decides on a loreserver read.
- Bounds: pushes fold A→C and may carry any number of revisions; lore's walks cap at
  `MAX_WALK` 500 / `MAX_CALLS` 32 and the ancestry walk at 100. No event payload bound
  exists in `core/bus` or asyncevents, so the event field caps itself (roadmap: 50
  revisions, 1 KiB per message, `truncated` flag).
- Event change is additive (`#[serde(default)]`/`Option`, `api/lore/events/src/lib.rs:30-31`,
  `.agents/shared/gamebackend.md` constraint 6): no DROP, no v2; samples, goldens and
  the public-api snapshot move with it.

## 5. Review events
- Confirmed: `review.*` events carry the merge request `title`, no description;
  `review.updated` `Change::Edited` carries the new title only; `Merged` carries
  `target_branch`. Adding `description` would be an additive field (owner question).

## 6. Subscribing without a producer
- Confirmed: nothing checks that a subscribed topic has a live producer; topiccheck flags
  only defined topics with no subscriber. `profile-game` already hosts audit and
  notifications without lore (`cmd/server/Cargo.toml:38-40`). Not checked: topiccheck's
  golden for tracker's `lore.*` subscriptions in `profile-lore` (F1.5 plan).

## 7. Registering a new module with HTTP ops
- The list, using friends as the pure-HTTP model:
  - `cmd/gateway-svc/src/lib.rs` `describe_peer` (friends at :137-144) and
    `cmd/gateway-svc/src/addrs.rs` `ADDR_SPECS` (friends at :199-204) plus `addrs_tests`;
  - `cmd/tracker-svc`;
  - `cmd/server/src/lib.rs` registration (friends at :81-82) and `cmd/server/Cargo.toml`
    feature, dependency and profiles (:34-79);
  - processctl `fleet.rs` and its tests; checkmodules; `weles/fleet.split.toml` and
    `manifest_tests`; splitproof; conformance `policy.rs`; topiccheck `golden.rs`;
    routecheck GATES;
  - `admin-svc` and `core/admin/src/fakes.rs` only when the module has an admin page (F1.3).
