# Module reference: `characters` + `inventory`

The blessed reference PAIR for building a fortress module (`.agents/shared/gamebackend.md`
"Adding a module"). Audience: a contributor about to add or extend a module. Anchors are
`file:line` (clickable), never pasted snippets, so they age against line drift
rather than going stale silently. Spot-check the cited line before trusting it;
if it moved, the surrounding symbol name still finds it.

## The pair and their roles

`characters` is the BASIC reference: a provider (a sync capability over the
registry) plus a durable-event emitter. It is honestly a minimal core wrapped in
advanced extras — a per-user advisory-lock cap gate, a dynamic config read on
every create, a user-deletion purge sweep — in one module, not a toy. It is split
across files so the reading order maps to files: module wiring
(`lib.rs`), SQL (`store.rs`), domain logic + capability impls (`service.rs`),
the purge sweep (`projection.rs`). `inventory` is the ADVANCED reference: it CONSUMES another
module's capability AND reacts to that module's durable events — the case that
usually breaks a modular monolith once you have more than three modules
(cross-module FK temptation, ordering assumptions, shared-helper temptation).

---

## Copy `characters` when… you add a plain provider + emitter

| What | Anchor |
|---|---|
| Capability contract, wire-only sync trait | `api/characters/api/src/lib.rs:49-54` (`#[rpc]` `Ownership`, `owner_of` `#[retry_safe]`, no `Identity`, no `#[http]`) |
| User-facing capability, HTTP-bound | `api/characters/api/src/lib.rs:61-79` (`User`: create POST 201, list GET 200 `#[retry_safe]`, delete DELETE 204; each takes a leading `Identity`) |
| Event payloads | `api/characters/events/src/lib.rs:20-26` (`Created`), `:30-34` (`Deleted`) |
| Event descriptors | `api/characters/events/src/lib.rs:46-52` (`define("character.created", 1, HistoryPolicy::KeepForever)`, `define("character.deleted", 1, HistoryPolicy::MinRetention{days:7})`) |
| `requires()` names capabilities only | `modules/characters/src/lib.rs:110-112` (`config`, a real sync dep — infra is never declared) |
| `register`: provide under EVERY key a consumer uses | `modules/characters/src/lib.rs:118-137` (offers the one `Service` under BOTH `characters.ownership` and `characters.user` in phase 1, no I/O) |
| `migrate`: own schema only, through `lifecycle::Ddl` | `modules/characters/src/lib.rs:46-60` (SCHEMA_DDL, plain `user_id` id column, no cross-module FK) + `:140-158` (`sql` for tables, `index(...)` without `IF NOT EXISTS`, `run()`). Copy the `Ddl` shape: DDL text in `*_DDL` consts (trigger SQL too, e.g. config's `SETTINGS_NOTIFY_TRIGGER_DDL`) or `index(...)`/`trigger(...)` args. Do NOT write `CREATE INDEX IF NOT EXISTS`, `ALTER TABLE` or `raw_sql` DDL, or pass a `*_DDL` anywhere but `Ddl`. Archcheck rule 22 is a textual tripwire that catches the common violations (see its banner in `tools/archcheck/src/main.rs`) |
| `init`: wire only, contribute unconditionally | `modules/characters/src/lib.rs:165-254` — user ops to the opsapi slots `:178-182`, edge faces to `EDGE_SLOT` `:189-195` (topology-blind: `app::run` applies them iff this process serves an edge) |

### The atomic pattern every later module copies

The domain write and its durable event append commit in ONE transaction, on the
SAME `&mut *tx` — the event is durable iff the row is:

- `create` = advisory-lock cap gate → INSERT → `emit_tx(CREATED)` → commit:
  `modules/characters/src/service.rs:106-190` (INSERT + emit at `:173-188`, cap
  gate at `:129-171`).
- `delete` = DELETE returning the canonical id → `emit_tx(DELETED)` → commit,
  with an EXPLICIT `tx.rollback()` on not-found (never a deferred drop):
  `modules/characters/src/service.rs:203-241` (rollback arm `:216-223`, DELETE
  `:210-214`, emit `:231-238`).

Note the `emit_tx` uses the DB-canonical `RETURNING` id/user_id, not the
client-echoed argument, so `created` and `deleted` match on both fields.

### The SQL layer worth studying

Write methods take `&mut PgConnection` so they run under the caller's tx; reads
use the pool:

- writes: `create_tx` `modules/characters/src/store.rs:44-61`, `delete_owned_tx`
  `:97-117`, `count_owned_tx` `:130-141` (counts UNDER the create tx's advisory
  lock — the cap gate is only race-safe inside one serialized tx).
- reads: `list_by_user` `:63-72`, `get` `:76-88`.

### Split composition root

`cmd/characters-svc/src/lib.rs:18-31` returns `metrics` + `Characters` + a
`remote::Stub` for the consumed `config` capability — the stub `provide`s an
edge-backed client under the SAME registry key the local impl would, so
`characters` code is unchanged between topologies.

---

## Copy `inventory` when… you consume a capability and/or react to durable events

| What | Anchor |
|---|---|
| Depend on the TRAIT, never the impl/rpc crate | `modules/inventory/src/lib.rs:217` (`require::<dyn Ownership>` under `characters.ownership`), rationale `:214-216` (real service in monolith, generated edge client in split — same call site) |
| 503 / 404 / 403 distinction at the consumer seam | `modules/inventory/src/service.rs:73-82` (transport `Err` → 503 unavailable, `Ok(None)` → 404, owned-by-other → 403) |
| Durable consumer: effect + checkpoint in ONE `on_tx` tx | `modules/inventory/src/lib.rs:231-259` (two INDEPENDENT subs, ids `inventory.character-created.v1` / `.character-deleted.v1`, `StartPosition::Genesis`) |
| Atomic effect bodies on the handed delivery conn | `modules/inventory/src/projection.rs:103-155` (`grant_starter`), `:165-179` (`wipe_character`, tombstone-before-delete) |
| Reordering guard across independent subs | tombstone check/skip `modules/inventory/src/projection.rs:104-116`, plant-before-delete `:166-178`, per-character advisory xact lock `lock_character` `:56-62`, namespaced FNV key `lock_key` `:33-48` |
| Unit-test a consumer against a FAKE of the trait | `modules/inventory/src/tests.rs:12-26` (`FakeOwnership`), the 503/404/403 mapping test drives it (no real producer needed) |

The subscription id is a durable CONTRACT and the `StartPosition` has no default
— both are chosen deliberately. Two subscriptions means `deleted` can arrive
before `created`; the tombstone (not an FK) is what keeps integrity, because
UUIDs never recur so a tombstone is permanent truth.

---

## Sending a push notification

Not part of the characters/inventory pair, but the smallest producer to copy:
`notifications` is the first module that sends one; `party` is the second. A
producer never touches sockets or topology — it resolves `ctx.push()` (always
present, `core/lifecycle/src/context.rs:106`) and calls `Push::send` with a
`push::Target` and a `push::Message`.

| What | Anchor |
|---|---|
| Resolve the handle at `register` | `modules/notifications/src/lib.rs:124` (`Service::new(pool, ctx.push().clone())`) |
| Send: synchronous, non-blocking, best-effort | `modules/notifications/src/service.rs:281-305` (`nudge`) |
| The topic constant lives in the producer's own api crate | `api/notifications/api/src/lib.rs:48` (`PUSH_NEW_TOPIC`) |
| The payload is id-free and why | `modules/notifications/src/service.rs:251-266` (doc on `PUSH_NEW_PAYLOAD`) |

`Push::send` never awaits: it is called from inside a durable-event handler
holding the delivery transaction's connection, and an `Err` (`NoSink`,
`Backlogged`) is dropped, never bubbled into a handler failure — a gateway
outage must not pause the subscription. See `docs/reference/push-hub.md` for
the wire contract a client sees on the other end.

### Snapshot pushes with a global revision (party)

`notifications` sends a nudge; `party` pushes state, so a late or reordered frame
must be recognisable. The pattern, all in `modules/party/src/`:

- **Push after commit, never inside the transaction.** Mutating ops commit, then
  load the snapshot and call `Push::send` per member (`service.rs` `respond`,
  `fan_out`). A rolled-back mutation pushes nothing. The one in-transaction caller
  is the `user.deleted` purge, which does not push at all.
- **One global `revision` sequence** (`party.revision_seq`), drawn only after the
  transaction's `members` writes, and written to the party and to every user
  whose membership changed (`party.user_revisions`), so a "no party" view still
  carries a revision (`party.create`, `party.accept` and `party.settle_removal` in `modules/party/src/lib.rs`; `next_revision_tx` in `store.rs` for `stamp_tx`).
- **One-statement snapshots** (`store.rs` `user_view`/`party_view`/`party_view_tx`),
  so an equal revision means equal membership and ready state.
- **The client applies a snapshot only when `revision >= hw`**, then sets
  `hw = revision`, for op responses and pushes alike; the pushed payload is the
  same DTO an op returns, and the authority is the plain `get` op. The rule is
  documented on the contract (`api/party/api/src/lib.rs`).
- A failed handle lookup after commit yields empty handles, not an op failure.

---

## Do NOT copy

The single most important section. These four are shipped, working, and
DELIBERATELY not reference-grade. Copying them propagates a known defect class.

### 1. The dev-only grant is NOT a mutation pattern

`Holdings::grant` in `modules/inventory/src/service.rs` carries an explicit
"NOT a reference-grade mutation pattern" doc block; the gate is the
`dev_grant` check at its top, the boot warn is in `modules/inventory/src/lib.rs`.
Why it's wrong to copy: NO idempotency key, an accumulating `ON CONFLICT …
quantity = quantity + EXCLUDED.quantity` writer, and the final `list` read runs
after the grant commits — so a failed `list` reports an error for an applied
grant and a manual retry double-grants. **The real pattern is `grant_starter`**
(`modules/inventory/src/projection.rs:103-155`): one handed delivery tx,
exactly-once via the durable subscription.

### 2. The tombstone table grows without GC

Do not copy the unbounded-table shape into a module that expects to run for
years. Open item: [docs/todo/inventory.md](../todo/inventory.md).

### 3. List endpoints have no cursor / pagination

The inventory holdings list silently truncates beyond a hard ceiling, with no
`has_more` / cursor. A new list-bearing module should design pagination in from
the start, not copy the ceiling. Open item: [docs/todo/inventory.md](../todo/inventory.md).

### 4. No create-idempotency key on `characters::create`

Copy `match::report`'s REQUIRED `ReportId` shape, not the un-keyed create. Open
item: [docs/todo/characters.md](../todo/characters.md).

---

## Sending your module's events as webhooks

A module becomes an outbound webhook source with `webhooksevents` alone: it declares its event types and requests a
dispatch in the transaction of the fact, and takes no `requires("webhooks")`. Copy
`modules/lorehub/src/webhook_source.rs` or `modules/review/src/webhook_source.rs`; the recipe and the receiver
contract are in [webhooks](webhooks.md).

## Shop modules: store, shipping, opinions, wishes, companies, erp, shop

The real-world shop is a seven-module set; setup, order loop and limits are in [shop](shop.md). Entry points:
`StoreModule` `modules/store/src/lib.rs:347` (`requires` :378, `register` :382), `ShippingModule`
`modules/shipping/src/lib.rs:107`, `OpinionsModule` `modules/opinions/src/lib.rs`, `WishesModule` `modules/wishes/src/lib.rs`, `CompaniesModule` `modules/companies/src/lib.rs`, `ErpModule` `modules/erp/src/lib.rs:184`, the storefront app host `demos/shop/src/lib.rs:21`.
Copy `PaymentProvider` (`modules/store/src/payments.rs:162`) to add a payment provider and `ErpAdapter`
(`modules/erp/src/adapter.rs:113`) to add an ERP; the order states are `OrderState` (`api/store/api/src/lib.rs`). Another module asks for a partial
refund and reads its state through `PartialRefunds` (`api/store/api/src/lib.rs`); what each answer means is in [shop](shop.md).

## Payments

`payments` (`PaymentsModule` `modules/payments/src/lib.rs`) charges real money for any product: it keeps
the secrets of its providers, receives their webhooks, saves cards on the page of the provider, removes them again and charges them once per key for another module (`paymentsapi::Charges`), has a person pay on that page without a saved card (`paymentsapi::Pages`) and tells it when the next period is due (`paymentsapi::Schedules`). It has only a pretended provider yet. Every provider is reached through `PaymentProvider`
(`modules/payments/src/border.rs`) and has its place in `modules/payments/src/registry.rs`. See [payments](payments.md).

## Subscriptions

`subscriptions` (`SubscriptionsModule` `modules/subscriptions/src/lib.rs`) delivers products of the shop again and again: it keeps the
offers and the subscriptions, brings each delivery to a paid order of `store` and has its pages in the admin. See [subscriptions](subscriptions.md).

## Loyalty

`loyalty` (`LoyaltyModule` `modules/loyalty/src/lib.rs`) keeps points for what a person buys in the shop and takes them back
with refunds, and tells the person how they stand; the operator switches it on and sets the levels in the admin. See [loyalty](loyalty.md).

## Gift cards

`giftcards` (`GiftcardsModule` `modules/giftcards/src/lib.rs`) keeps gift cards that customers will pay with in the shop: an account
adds one by its code and reads what is on it, and operators issue, block and correct them; a customer buys one for somebody, who gets its code by mail on a chosen day, and an operator takes an unused sale back; they start switched off. See [giftcards](giftcards.md).

## Reading order

Post-split, numbered, maps to files:

1. `api/characters/api/` (`charactersapi`) — the trait surface.
2. `api/characters/events/` (`charactersevents`) — payloads + descriptors.
3. `modules/characters/src/lib.rs` — Module wiring (register/migrate/init, SCHEMA_DDL, edge/ops contributions).
4. `modules/characters/src/store.rs` — SQL layer (`&mut PgConnection` writes vs pool reads).
5. `modules/characters/src/service.rs` — Service, the atomic `create`/`delete`, the cap gate.
6. `modules/characters/src/projection.rs` — the user-deletion purge sweep handler.
7. `cmd/characters-svc/src/lib.rs` — the split composition root (module list + stubs).
8. `api/inventory/` (`inventoryapi`) — the consumer's own contracts.
9. `modules/inventory/src/lib.rs` — `init` / the two durable subscriptions.
10. `modules/inventory/src/service.rs` — the consumed-capability seam + 503/404/403.
11. `modules/inventory/src/projection.rs` — the durable effect bodies + reordering guard.
12. Both composition roots (`cmd/characters-svc`, `cmd/inventory-svc`).
13. The standout tests (below).

---

## Proof it works in the split topology

The pair is exercised end-to-end in the real split fleet, not just the monolith.

Split-proof assertions (`tools/splitproof/src/main.rs`):

| Scenario | Anchor |
|---|---|
| `[2]` starter-grant via cross-process event | `:4593-4595` |
| `[3]` cross-wire 403 (owner_of over QUIC gates) | `:4596-4600` |
| `[5]` DB-verified wipe via `character.deleted` | `:4610-4618` |
| `[5t]` tombstone planted in the delivery tx | `:4619-4628` |
| `[4ca]`-`[4cc]` and `[4c]` canonical-id emitted despite non-canonical URL spelling | `:4634-4662` |
| `[P1-P3]` client-QUIC create/list/authz | `:4912-4921` |
| `[RDY-BASE]`/`[RDY-ALIVE]`/`[RDY-DEAD]`/`[RDY-BACK]` characters-svc kill → `/readyz` flip → recover | `:6342-6562` |
| `[I-GATE]` dev-grant guard survives a restart WITHOUT the env | `:6260-6340` |

Fleet wiring (`tools/processctl/src/fleet.rs:789-798`): characters-svc
:8080/:9000 depends on config-svc; inventory-svc :8081/:9001 depends on
characters-svc + config-svc; peer edge addresses injected as `*_EDGE_ADDR` env.

Standout tests to study:

- characters: `modules/characters/src/tests.rs:264-293`
  (`create_rolls_back_domain_row_when_durable_append_fails` — a failing transport
  proves the `emit_tx` failure rolls back the domain INSERT).
- inventory: `modules/inventory/src/tests.rs:414` (`grant_on_created_via_on_tx`,
  real delivery plane), `:544` (`deleted_before_created_tombstones_and_skips_late_grant`,
  reordering), `:637` (`concurrent_grant_and_wipe_serialize_on_advisory_lock`),
  `:691` (`concurrent_grant_and_wipe_serialize_across_uuid_spelling`).

---

## Maintenance note

Blessing this pair means a substantive edit to `characters` or `inventory` may
require updating this doc. Anchors are `file:line` (not snippets) precisely to age
slower — a body edit that leaves a symbol in place needs no change here. But if
you re-split, move code between the four characters files, or renumber the
split-proof scenarios, recompute the affected anchors in this doc in the same
rollout.
