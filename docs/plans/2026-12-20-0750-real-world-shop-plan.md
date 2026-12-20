# Real-world shop: store core, shipping, ERP (Odoo) and Stripe
Version: 9

Priority: next
Area: store

## Context

Owner, 2026-12-19: the store starts with the **real-world shop** ("w pierwszej kolejnosci skupmy sie na modulach sklepu
realnego, a w drugiej kolejnosci sklep in game"); the ERP integration is its own module and the shop is a separate
composition from the in-game store ("czesc sklepu z erp, jest inna niz sklep z itemami do gry, wiec to raczej osobna
kompozycja"); the first ERP adapter must be demonstrable at once, free or with a free demo with sample data; the catalog
is arbitrary (no fixed product). Owner, 2026-12-20: "demoseed nie musi narazie przechodzic"; an order that can no longer
be filled is handled by hand, with an automatic option ("zazwyczaj to pewnie jest manualne. ale mozemy zostawic opcje na
automat"); on personal data in the ERP the owner asked "GDRP chyba wymaga usuniecie?" (answer given: erasure yields to
the seller's retention duty for sales documents, so the ERP keeps them; our own copies go; D8 and D11 put both defaults
up for approval); the first payment intermediary is the simplest one (Stripe test mode).

Decisions this plan builds on: `docs/design/2026-12-12-1034-store-module-decisions-summary.md` (Decided 1 to 9).
Research: `docs/research/2026-12-19-1835-store-implementation-start-summary.md` and the three researcher reports of
2026-12-19 summarized under **Facts** below.

Outcome: a `profile-shop` deployment (base + `store`, `shipping`, `erp`) sells products fed from a self-hosted Odoo 19
Community with its demo data: a change of stock in Odoo shows in the shop; a customer buys through a Stripe test-mode
Checkout (or the `fake` checkout); a sales order appears in Odoo and its stock drops; a delivery done in Odoo shows the
order as shipped. Without an ERP the operator keeps the catalog and stock in admin and marks shipments by hand.

Excluded: the in-game store (wallet currency packs, inventory items and character deliveries, `entitlements`, IAP, the
`virtual` price source), a second intermediary, courier integration (so "delivered" is set by hand), VAT handling,
offer regions, per-user limits and discounts (additive fields on the offer later, see D12), demoseed scenarios for the new
ops (demoseed may fail on the new ops until a later plan), the C# client, Weles, admindiff and admincheck. No change to
`wallet` or `inventory`.

### Facts the plan rests on

Anchors were read by the researchers, not LSP-confirmed; each step's implementer re-checks the ones it relies on.

- **Provider pattern:** mail's `Sender` trait, `SendError::{Rejected, Infra}`, a resolved `Provider` enum and the
  `LogSender` fake (`modules/mail/src/providers.rs:40-126`), env config with a guard (`modules/mail/src/config.rs:18-42`).
  Mail allows one provider per process; payments need several at once.
- **Outbox and worker:** `ON CONFLICT (idempotency_key) DO NOTHING` then read back (`modules/mail/src/store.rs:164-204`);
  claim with `FOR UPDATE SKIP LOCKED`, lease, `generation` CAS, 1 s doubling to 5 min backoff, `parked`
  (`store.rs:268-292`, `modules/mail/src/worker.rs:97,301`). A subscription handler that returns Err pauses the
  subscription for every consumer; data-quality rejects return Ok (`modules/mail/src/projection.rs:40-47`).
- **Durable subscriber in the delivery transaction:** wallet's starter grant (`modules/wallet/src/lib.rs:258-274`,
  `projection.rs:64-120`); `user.deleted` tombstone plus the shared `user-purge` sweep (`modules/wallet/src/lib.rs:277-330`).
- **Wire-only capability another module writes through:** `walletapi::Wallet` with a required idempotency key, no
  `#[http]`, no `Identity` (`api/wallet/api/src/lib.rs:50,106-136`); `authzapi::AuthzCatalog::declare_kind` used by lorehub
  (`api/authz/api/src/lib.rs:335-370`, `modules/lorehub/src/catalog.rs:177-186`).
- **Public webhook route:** a module mounts raw axum routes with `ctx.mount` (`core/lifecycle/src/context.rs:152`), as
  accounts does for `/accounts/oidc` (`modules/accounts/src/web/mod.rs:278-303`). In the monolith the mounted route wins
  and no proxy runs; in the split gateway-svc forwards an unmatched request by prefix (`cmd/gateway-svc/src/addrs.rs:262-285`,
  `modules/gateway/src/handle.rs:30-40`). The proxy keeps the raw body (streamed) and every header but hop-by-hop and
  `Host` (`modules/gateway/src/proxy.rs:58-70,194-240`); body cap 1 MiB (`modules/gateway/src/reply.rs:13`); per-IP limiter
  20 rps, burst 40, on every non-infra path (`core/app/src/boot.rs:509-538`).
- **Sealed secrets:** AES-256-GCM `seal`/`open` under `ACCOUNTS_SIGNING_KEK`, `pub(crate)` in
  `modules/accounts/src/signing_keys.rs:75-130,301-330`. **Outbound HTTP:** per-module `reqwest` (`modules/accounts/src/oidc.rs:145`),
  house conventions no proxy, no redirects, timeout, capped read (`core/remote/src/resolve.rs:289-319,358`). No SSRF guard
  exists (`docs/research/2026-12-15-2031-outbound-webhooks-summary.md`). A `shared/` crate may not pull tokio, tonic or sqlx
  (`.agents/shared/gamebackend.md:103-104`, enforced through Cargo.lock at `tools/archcheck/src/main.rs:484,880-882`).
- **Scheduler:** schedules are rows seeded in the scheduler's migration with a `schedule_names` constant
  (`modules/scheduler/src/lib.rs:173-197`, `api/scheduler/events/src/lib.rs:55-90`); consumers `on_tx_raw` `scheduler.fired`
  and filter by name (mail's prune). HTTP never runs inside the delivery transaction.
- **Compositions:** Cargo features on `cmd/server` (`cmd/server/Cargo.toml:15-88`, `cmd/server/src/lib.rs:56-96`),
  checked by `cmd/server/src/feature_tests.rs` (profile list at `:32-34`); `profile-full` must hold every module because
  checkmodules, conformance, requirecheck and topiccheck link the default build (`tools/checkmodules/src/lib.rs:31-85`,
  `tools/conformance/src/checks.rs:49-91`). The installer builds `--features <profile>` (`scripts/native-install.sh:98-125`).
- **Admin:** a module contributes `controlplane::Provider` to `PROVIDER_SLOT`; sections are a fixed list
  (`core/controlplane/src/contract.rs:18,46,80`), wallet's page sits in Economy (`modules/wallet/src/admin.rs:52`). No store,
  order or shipping mockup exists under `UILayout`.
- **Demos:** `demos/webui` is a static, monolith-only page wired only by `cmd/server` (`tools/archcheck/src/main.rs:763`);
  a demo feature is listed in `MAIN_ONLY` and `feature_states` (`cmd/server/src/feature_tests.rs:20,30`).
- **Verification:** a Postgres-touching crate test runs as `verifyctl test -- -p <crate>`, never a bare `cargo test`
  (`.agents/skills/safe-verification/SKILL.md`); goldens are blessed and `verifyctl` runs once at the end of the plan.
- **Topiccheck:** `ALLOW_UNSUBSCRIBED` (`tools/topiccheck/src/main.rs:82`, empty today) lets a topic ship before its consumer.
- **New fortress checklist:** `.agents/skills/add-game-module/SKILL.md` (api/events/rpc crates, module, `cmd/<name>-svc`,
  stubs, conformance entry, topiccheck, splitproof).
- **Vendors (checked 2026-12-19):** Odoo 19 `--with-demo`, JSON-2 `POST /json/2/<model>/<method>` with a bearer API key,
  XML-RPC/JSON-RPC removed in Odoo 22, Automation Rules can send a webhook (community `base_automation`); the docs limit the
  external API to the Custom plan, read as Odoo Online only (unverified for self-hosted). Stripe: Checkout Sessions, BLIK in
  PLN, test keys at once, `Stripe-Signature` over the raw body with a 5 min tolerance, unordered retried deliveries,
  `stripe listen --forward-to`.

### Overlap: why not extend X

- **`wallet`:** keeps virtual balances; real money never goes into it (Decided 1). The store's `wallet` payment provider
  belongs to the in-game plan; this plan registers no wallet provider.
- **`inventory`:** a game item catalog with three seeded items and no prices, offers or stock reservations. A real-world
  product is not an inventory item.
- **`mail`:** the template for providers and the outbox, not a host: payment and ERP calls are not messages.
- **Outbound webhooks (research 2026-12-15, a proposed `webhooks` module):** not built. This plan needs only the sealing,
  the HTTP client and the SSRF guard, which it puts in a `shared/` crate (step 6) that a later `webhooks` module can use.
- **`notifications`:** delivers the "shipped" notice Decided 3 asks for, as a new subscriber of
  `shipping.status_changed` (step 7d); no new channel.

### Decisions (proposed; approval of the plan approves them)

- **D1 One direction.** `erp` calls `store` and `shipping`; `shipping` calls `store`; `store` calls nothing and imports
  no ERP or shipping crate. Products and stock come in through a wire-only `storeapi::CatalogFeed` (no `#[http]`, no
  `Identity`, retry-safe); order facts go out as durable store events (`store.order_paid`, `store.order_refunded`);
  shipment status goes to `shipping` through a wire-only `shippingapi::Shipments::record_status`, which the no-ERP admin
  page calls too. `requires`: shipping → store; erp → store, shipping. No cycle.
- **D2 Product source.** A product carries `source` (`own` or a feeder name such as `erp`) and `external_ref`; it is
  keyed `(source, external_ref)`. Store never interprets the source name. A cart holds products of one source only
  (one shipment per order, one fulfiller per order).
- **D3 Stock and settle, enforced in store's transaction.** Per product: `level`, live reservations with an expiry,
  `committed` (paid lines not yet reflected in the level). Available = level - reserved - committed; a reservation is
  taken under the product row locks in product-id order and refused when available would drop below zero. An `own`
  product's paid lines lower `level` at once. A fed product's level comes only through
  `CatalogFeed::set_stock(source, levels, reflected_orders)`: one store transaction applies the level and drops the
  committed lines of every order in `reflected_orders` (orders the feeder knows the ERP already counts), so a level and
  the sales it includes always move together. Levels carry a feeder-monotonic `source_rev`; an older one is ignored.
  `erp` (D7) sends no level for a product while one of its orders for it is between "sent to the ERP" and "confirmed".
  For Odoo the level is `max(0, min(free_qty, virtual_available))`: `free_qty` alone misses confirmed but unreserved
  demand (spike, `docs/research/2026-12-20-0805-odoo-spike-summary.md`); an order counts as reflected once
  `action_confirm` returned.
- **D4 Order states and attention.** States (Decided 1): `pending → paid → fulfilled`, `refunded`, `chargeback`, and
  `cancelled` for a pending order whose checkout expired. An order carries an **attention** set of reasons (owner, 2026-12-20: a set, not one slot):
  `out_of_stock` (a paid line's product level is below its committed paid lines; other customers' pending reservations do not count), `paid_after_cancel` (a verified payment
  for a cancelled order: the order is revived as `paid` with the flag, never dropped), `refund_failed`, `payment_mismatch` (a verified payment whose amount or currency does not match the order: the order is not paid, the reason is set and the operator refunds; owner, 2026-12-20). The operator
  refunds or waits (clears a reason) in admin. `STORE_AUTO_REFUND_AFTER` (off by default) requests a refund for an
  `out_of_stock` order flagged longer than that many hours, on the `store-reconcile` schedule. A refund request goes to
  a store refund outbox and its worker; the order becomes `refunded` only on a verified provider event or a `status()`
  answer (D5). `fulfilled` is set through a wire-only `storeapi::Fulfillment::report_fulfilled(order_id, fulfiller,
  key)`.
- **D5 Payments.** `store` holds a registry of payment providers keyed by name (several at once), each behind one trait:
  `create_checkout(order, expires_at)`, `expire_checkout`, `verify_webhook(headers, raw_body)`, `refund`, `status`.
  This plan ships `fake` (a simulated hosted page under `/store/pay/fake` that posts a signed webhook) and `stripe` (test
  mode). The order state moves only on a verified provider event or `status()`, never on the customer's return redirect.
  One constant, `CHECKOUT_TTL` (35 min: Stripe's minimum session expiry is 30 min counted from its own session creation, so 5 min of margin; owner, 2026-12-20), sets both the reservation expiry and the
  provider session expiry: start checkout sets the order and reservation expiry to now + `CHECKOUT_TTL`, and begin payment
  moves both to now + `CHECKOUT_TTL` and gives the provider session the same instant (owner, 2026-12-20); cancelling a pending order also expires its provider session; the expire job asks `status()` first, a session counts as closed only when the provider confirms it expired or paid, and a paid answer revives the order with `paid_after_cancel` (owner, 2026-12-20). The provider `status(order, payment_ref)` answers two questions (owner, 2026-12-20, step 5 review): with no payment ref it is the order's combined answer over its sessions (paid if any is paid, expired only when none is open); with a payment ref it answers for that payment only, which the refund check uses. Webhooks land at
  `/store/webhooks/<provider>` in a store-owned inbox unique on `(provider, event_id)`; the state change and its event are
  emitted in the inbox insert's transaction. Pending orders and refunds are reconciled through `status()` on the
  `store-reconcile` schedule by a worker outside any delivery transaction; no transaction is held across a provider call.
- **D6 Shipping holds the address.** Checkout is: start checkout (store creates the pending order), set the delivery
  address for that order (`shipping`, which checks ownership through a wire-only `storeapi::Orders::order_owner`), then
  the redirect to the provider. Store events carry no address. `erp` reads it through a wire-only
  `Shipments::address_for(order_id)`. Shipment status: `awaiting`, `shipped` (optional tracking number), `delivered`,
  `cancelled` (on `store.order_refunded` before shipping); forward only; each change emits durable
  `shipping.status_changed`. A done outgoing Odoo picking means **shipped**; **delivered** is set by hand in admin (no
  courier integration). `delivered` reports `fulfilled` to store through a shipping outbox and worker, never inside
  `record_status`'s transaction. The address is purged on `user.deleted` (wallet tombstone pattern); status rows stay.
- **D7 ERP module.** `modules/erp` holds an `ErpAdapter` trait with `fake` (state in the `erp` schema, drivable from
  tests and admin: set a stock level, complete a picking) and `odoo` (JSON-2) implementations, one per process
  (`ERP_PROVIDER`, required when the module is composed), mirroring mail's providers. An `erp-sync` schedule drives a
  sync worker (products, levels with `reflected_orders`, picking states, `retire` of references the ERP no longer
  returns, tracked in erp's own table). An ERP webhook (Odoo's is unsigned and may repeat) is only a wake-up for an
  early sync, never trusted data; its secret sits in the URL path. Paid orders go through an `erp` outbox keyed by order id: the worker waits for the
  address, creates and confirms the sales order with the order id as its reference, searching first so a retry makes no
  duplicate; `store.order_refunded` cancels the sales order, or sets an erp attention row if it is already shipped.
- **D8 Personal data in the ERP.** The ERP is the seller's system and keeps its sales documents (retention duty).
  `ERP_ANONYMIZE_ON_DELETE` (off by default) makes `erp` anonymize the partner it created for a deleted user. `erp`
  subscribes to `user.deleted` unconditionally (the subscription set does not depend on env); the handler plants a
  tombstone and a worker makes the Odoo call when the flag is on.
- **D9 Shared code.** Secret sealing (pure crypto) moves from accounts to `shared/sealing`; the outbound HTTP client
  builder and an SSRF guard (resolve, validate, connect to the validated address; private and loopback ranges refused
  unless an operator allowlist names them, so a LAN or local Odoo works; metadata addresses can never be allowlisted).
  Public API (owner, 2026-12-20, shared with the outbound-webhooks plan): `validate(url, scheme policy)` returning a
  validated target, and a client builder that pins the validated address (no redirects, no proxy, timeouts, capped
  read); an extra root CA option is added later by outbound-webhooks step 2b go into a `core/outbound` crate, next to the conventions in
  `core/remote/src/resolve.rs`. Accounts switches to `shared/sealing` in the same step (one rail).
- **D10 Composition.** `profile-shop = [store, shipping, erp, notifications, shop demo]` (notifications for the shipped and delivered notices, owner 2026-12-20) in `cmd/server/Cargo.toml`; the modules join
  `profile-full`. One gateway-svc `AddrSpec` (`STORE_HTTP_ADDR`, prefixes `/store/webhooks` and `/store/pay`, blank
  default = 404, as accounts).
- **D11 Store keeps orders after account deletion.** Orders are sales records and hold no personal data beyond the
  opaque `user_id`; store does not purge them on `user.deleted`. The "my orders" view goes with the account.
- **D12 Catalog model (Decided 1).** Product (with fulfillment `kind`; this plan uses `physical` only) and offer (price
  in minor units with price source `fiat` and ISO 4217 currency, availability window, active). `store.order_paid` v1 lines
  carry `kind`, so in-game subscribers can pick their lines later. Region, per-user limit and discount are left for the
  in-game plan as additive offer fields; the `virtual` source is refused in this plan.
- **D13 Operator secrets.** Provider and ERP secrets are entered on the module's admin page (write-only fields) and stored
  sealed in the module's schema under a per-module KEK env (`STORE_SECRETS_KEK`, `ERP_SECRETS_KEK`), as accounts seals
  its keys.

## Steps

### Step 0 (SWG-368): Odoo 19 Community spike [main]

(a) `scripts/odoo-demo/compose.yml` (Odoo 19 + Postgres, demo data loaded with `--with-demo` on database creation),
`docs/research/<date>-odoo-spike-summary.md`. (b) First: D3, D7 and step 9 rest on what it finds. (c) On a local Docker,
check and record with the exact requests: a JSON-2 call with an API key on self-hosted Community (no plan restriction);
`search_read` of `product.product` with price and `free_qty` vs `qty_available`; create and confirm a `sale.order` with a
client reference and see `free_qty` drop; cancel a confirmed `sale.order`; find its outgoing `stock.picking` and see
`state` go to `done` after validation; the demo company's currency and whether it can be set to PLN (BLIK needs PLN);
one Automation Rule "Send Webhook Notification" on `stock.picking` from the Community UI, and its payload. A failed check
is reported to the owner before step 9 is dispatched. No Rust code.

### Step 1 (SWG-369): Store contracts [core-implementer, opus, medium]

(a) New `api/store/api` (D12 product with kind, source, external_ref, title, description; offer with price, price source,
currency, window, active; stock view; order with lines, state, attention; checkout session; caps), `api/store/events`
(`store.order_paid` v1: order id, user id, currency, total, per line index, product id, kind, source, external_ref,
quantity, unit price; `store.order_refunded` v1: order id, reason refund|chargeback, the lines; no address),
`api/store/rpc` (one-line meta glue). Traits: `Storefront` (`#[http]`, `Identity`: list products, get product, start
checkout (lines of one source, idempotency key), begin payment (order id, provider name) returning the redirect, my
orders, get my order); `CatalogFeed` (wire-only: `upsert_products(source, decls)`, `set_stock(source, levels,
reflected_orders)`, `retire(source, external_ref)`); `Orders` (wire-only: `order_owner(order_id)`); `Fulfillment`
(wire-only: `report_fulfilled`). (b) Everything later compiles against it; both events are durable public contracts from
their first version. (c) Per the add-game-module skill step 2. Every wire-only write is `#[retry_safe]` with its
idempotency rule in its doc comment (D3, D4). No golden bless in this step (step 13a). Tests: serde round trips, caps,
event descriptors. Verification: `cargo test -p storeapi -p storeevents` (no Postgres).

### Step 2 (SWG-370): Store schema, catalog and stock [core-implementer, opus, medium]

(a) New `modules/store` (`migrate` with schema `store`: products, offers, stock levels with `source_rev`, reservations
with expiry; `Ddl` only), `CatalogFeed::upsert_products` and `retire`, the `Storefront` catalog reads, the operator
service functions for `own` products and their levels, the reservation function (used by step 3), tests. (b) Before
orders, which reserve stock. (c) D2, D3, D12: newer `source_rev` wins; `retire` hides a product without deleting order
history; reservation locks the product rows in product-id order in one transaction; expired reservations are released by
a `store-reservations` schedule (seed row and `schedule_names` constant in `modules/scheduler` and
`api/scheduler/events`, additive). Tests: a stale `source_rev` is ignored; two connections reserving the last unit behind a
barrier leave exactly one reservation (fails without the lock); two multi-line reservations over the same products in
opposite order both finish; expiry releases; `retire` keeps the product readable from an order; a `virtual` price is
refused. Verification: `verifyctl test -- -p store`.

### Step 3a (SWG-371): Orders and the paid transition [core-implementer, opus, medium]

(a) `modules/store`: orders and lines tables, start checkout (reserve, create pending, keyed by the caller's
idempotency key, one source per cart), `Orders::order_owner`, the paid transition (one function taking a verified
payment fact; `emit_tx` of `store.order_paid`; own lines lower the level, fed lines become committed),
`CatalogFeed::set_stock` with `reflected_orders` (D3), the out-of-stock check on every level change of a product with
committed lines, the cancel of an expired pending order. (b) After step 2; before payments, which call the paid
transition. (c) A verified payment for a `cancelled` order revives it as `paid` with `paid_after_cancel` (D4). Tests:
double start with one key creates one order; a paid transition emits exactly one `order_paid` (count the log rows);
`set_stock` with a level that already includes an order and that order in `reflected_orders` leaves available
unchanged (without the reflected list it would drop twice); a level drop under committed
flags `out_of_stock`; a payment after cancel revives the order with the flag; a reflected order whose product gets no applied level in that call keeps its committed line, and an unknown or other-source order id is ignored; a cart mixing offer currencies is Invalid (contract rules from step 1). Verification: `verifyctl test -- -p store`.

### Step 3b (SWG-372): Payment registry, fake provider and refunds [core-implementer, opus, medium]

(a) `modules/store`: the provider trait and registry (D5), `CHECKOUT_TTL`, the `fake` provider (session store, hosted
page handler, signed webhook sender), begin payment, the refund request outbox and worker, `store.order_refunded` on a
verified refund or chargeback, release of committed lines of a refunded unsettled order, `STORE_AUTO_REFUND_AFTER`,
`Fulfillment::report_fulfilled`. First, the contract change the owner approved on 2026-12-20: the order's attention becomes a set of reasons in `storeapi` (no event change), the new reason `payment_mismatch`, and step 3a's paid transition sets it for a verified payment whose amount or currency does not match (order not paid, the fact kept for the operator's refund) and keeps `out_of_stock` beside `paid_after_cancel`. (b) After 3a; before the webhook route. (c) No transaction is held across a provider
call: the worker claims a row, calls, then records. Cancel expires the provider session. Tests: a cancelled order paid while short carries both `paid_after_cancel` and `out_of_stock`; a mismatched verified payment sets `payment_mismatch` and leaves the order unpaid; begin payment twice returns one session, at another provider while one is open is Conflict, for an order that is not pending is Conflict; a refund request survives a worker crash between call and record (the second attempt sees the
provider's answer); a refund of a committed line releases it; auto-refund fires only past the threshold and only when
the env is set; `report_fulfilled` twice with one key is one transition. Verification: `verifyctl test -- -p store`.

### Step 3c (SWG-407): Store trait implementations and wiring [core-implementer, opus, medium]

(a) `modules/store`: implementations of `storeapi::Storefront`, `CatalogFeed`, `Orders` and `Fulfillment` over the service
methods of steps 2 to 3b, their registration (`registry::provide`, `EDGE_SLOT`, the ops slot, the describe wiring the
add-game-module skill step 3 lists), and the trait-level tests. (b) After 3b, when every trait method has its service
method; before step 4 and step 5, which serve and route them. (c) The traits only forward: no behaviour moves into them,
and no service method stays reachable another way (one rail). Tests: each trait method reaches its service method through
the registered capability in the monolith (a call per method, including a wire-only one with no `Identity`), and a
Storefront call without an identity is refused. Verification: `verifyctl test -- -p store`.

### Step 4 (SWG-373): Webhook ingress, inbox and reconciliation [core-implementer, opus, medium]

(a) `modules/store`: `ctx.mount` of `/store/webhooks/<provider>` and `/store/pay/fake`, the inbox table unique on
`(provider, event_id)`, the per-provider signature check before any parse, the `store-reconcile` schedule (seed and
constant, additive) with its worker for pending orders, refunds and auto-refund. Also (owner, 2026-12-20, from the step 3b review): begin payment moves the order and reservation expiry to now + `CHECKOUT_TTL` and passes the same instant as the provider session expiry (D5); the refund outbox can target a payment by (provider, payment ref), so a `payment_mismatch` payment (and a session a provider opened after another provider took the row over) can be refunded; a refund or chargeback event that arrives before the paid event is recorded and applied when the payment lands, never dropped; a refund still in flight at the provider when the retry budget runs out stays pending for reconciliation instead of becoming `refund_failed`; reconciliation expires a provider session that was never recorded after a take-over when the provider can list it. (b) After 3c. (c) The handler verifies,
inserts into the inbox and applies the fact in one transaction; a duplicate event answers 200; any verified event answers
2xx fast; reconciliation calls `status()` outside any delivery transaction. Tests: begin payment several minutes after start checkout gives the session an expiry of now + `CHECKOUT_TTL` and moves the reservation; a mismatched payment is refunded by its payment ref; a bad signature is refused with no
inbox row; the same `paid` event delivered twice leaves one inbox row and one `order_paid`, and a `refunded` event
delivered before the `paid` one ends the order `refunded` with one of each event; reconcile moves a pending order whose
provider says paid. Verification: `verifyctl test -- -p store`.

### Step 6 (SWG-375): Sealing and outbound crates [core-implementer, opus, medium]

(a) New `shared/sealing` (moved from `modules/accounts/src/signing_keys.rs`, with neutral error text), new
`core/outbound` (client builder: no proxy, no redirects, timeouts, capped read; SSRF guard with an allowlist), accounts
switched to `shared/sealing` (the old functions deleted in this step). (b) Right after step 4 (owner, 2026-12-20; outbound-webhooks steps 2a to 2c build on it), before secrets and outbound calls in steps 8a, 9 and 12. (c) D9, including the public `validate(url, scheme policy)` and the pinned client builder, and the loopback allowlist (metadata never); `accountsctl rotate-kek` keeps working. Tests: seal/open round trip and tamper refusal (moved);
the guard refuses loopback, private, link-local and metadata addresses, allows an allowlisted private and an allowlisted loopback one, never a metadata address even when allowlisted, refuses http under an https-only policy, refuses a
host whose second resolution turns private (the connection goes to the validated address), and follows no redirect.
Verification: `cargo test -p sealing -p outbound`, `verifyctl test -- -p accounts`.

### Step 5 (SWG-374): store-svc and the shop composition [core-implementer, opus, medium]

(a) `cmd/store-svc`, `cmd/server` (`store` feature, `profile-shop` with its `# desc:` line, `profile-full`, `lib.rs`
cfg entry, `feature_tests.rs` profile list), `cmd/gateway-svc` (stub, `AddrSpec` `STORE_HTTP_ADDR` with prefixes
`/store/webhooks` and `/store/pay`), conformance entry, processctl fleet entry, opscatalog regeneration. (b) After 1 to 4, before the other
modules join the profile. (c) Per the add-game-module skill steps 4 and 5; `profile-shop` starts as `[store]`.
Also (owner, 2026-12-20, from the step 3c review): a test that pages `my_orders` across two orders with the same `created_at` (limit 1), a check that the ops, `EDGE_SLOT` and describe registrations of `store` are present (covered by this step's routing proof), and `store::Service` with the unscoped order loader leaves the crate's public surface. Also the payment provider trait documents `status()` as the order's combined answer over all its sessions at that provider: paid if any session is paid, expired only when none is open (owner, 2026-12-20, from the step 4 review); the fake follows it, with a test of an order with two fake sessions. Verification: `cargo test -p server` (feature tests), `cargo build -p store-svc -p gateway-svc`.

### Step 7a (SWG-376): Shipping contracts [core-implementer, sonnet, medium]

(a) New `api/shipping/{api,events,rpc}`: `Shipments` (wire-only `record_status(order_id, status, tracking, source,
key)`, `address_for(order_id)`; `#[http]` `set_address(order_id, address)`, my shipments), `shipping.status_changed` v1
(no address). (b) Before the module. (c) D6. Verification: `cargo test -p shippingapi -p shippingevents`.

### Step 7b (SWG-377): Shipping module [core-implementer, opus, medium]

(a) New `modules/shipping` (schema; `set_address` with the `order_owner` check; shipments created on the address;
`record_status` forward-only with `emit_tx`; `store.order_refunded` subscriber cancelling an unshipped shipment; the
fulfil outbox and worker calling `Fulfillment::report_fulfilled` on `delivered`; `user.deleted` tombstone and the
`user-purge` sweep). (b) After 7a and step 5. (c) D6; `requires`: `store`. Tests: another user's order id is refused;
status moves only forward; a replayed `record_status` is a no-op; refund cancels an `awaiting` shipment and leaves a
`shipped` one; a crash between `delivered` and the store call still reports once; purge removes the address and keeps
the status rows. `my_shipments` lists only shipments of paid orders; an address saved for a never-paid order stays stored but is not listed (owner, 2026-12-20, step 7a review). Verification: `verifyctl test -- -p shipping`.

### Step 7c (SWG-378): shipping-svc and composition [core-implementer, sonnet, medium]

(a) `cmd/shipping-svc`, `cmd/server` features (`shipping` in `profile-shop` and `profile-full`), gateway-svc stub,
conformance entry, topiccheck `ALLOW_UNSUBSCRIBED` for `shipping.status_changed` until 7d, processctl, opscatalog.
(b) After 7b. (c) Copies step 5's wiring. Verification: `cargo test -p server`, `cargo build -p shipping-svc -p gateway-svc`.

### Step 7d (SWG-379): Shipped notice [core-implementer, sonnet, medium]

(a) `modules/notifications`: a subscriber of `shipping.status_changed` that adds an inbox entry for the buyer on
`shipped` (with the tracking number) and `delivered`; topiccheck drops the allow entry. (b) After 7c (Decided 3).
(c) Keyed by shipment and status, so a replay adds nothing. Tests: one entry per status, replay is a no-op.
Verification: `verifyctl test -- -p notifications`.

### Step 8a (SWG-380): ERP module core with the fake adapter: orders out [core-implementer, opus, medium]

(a) New `modules/erp` (schema; adapter trait and `fake`; `ERP_PROVIDER` config; `erp.order-paid.v1` and
`erp.order-refunded.v1` subscribers writing the outbox; the worker: wait for the address, create and confirm the sales
order with the order id as reference after a search, cancel on refund, attention row when already shipped; the
`user.deleted` tombstone (D8)). (b) After 7c. (c) D7; `requires`: `store`, `shipping`; no HTTP in a delivery
transaction; the HTTP timeout stays below the claim lease. Tests: a worker that crashes after the fake created the order
and before the outbox mark creates no second order (the search branch runs); an order without an address waits; a refund
before confirmation cancels; a refund after the picking is done sets attention. Verification: `verifyctl test -- -p erp`.

### Step 8b (SWG-381): ERP sync: products, stock and pickings in [core-implementer, opus, medium]

(a) `modules/erp`: the `erp-sync` schedule (seed and constant, additive) and sync worker (`upsert_products`,
`set_stock` with `reflected_orders` and erp's own monotonic `source_rev`, no level for a product with an order between
sent and confirmed, `retire` of vanished references, done outgoing pickings to `record_status(shipped)`), `cmd/erp-svc`,
`cmd/server` features (`erp` in `profile-shop` and `profile-full`), gateway-svc stub if it has ops, conformance,
topiccheck (drop the store allow entries), processctl, opscatalog. (b) After 8a. Sync of one source never runs concurrently (one worker per source under the claim lease), because store's level and new-product upserts lock in input order for new rows and two writers of one source could deadlock (step 2 leftovers, owner 2026-12-20); a test pins that a second sync of the same source waits or skips while one runs. (c) D3, D7. Tests: a fake level change
reaches store; a product with an unconfirmed order gets no level until it is confirmed, and then the level and
`reflected_orders` arrive together (available does not dip twice); a vanished product is retired; a done picking marks
the shipment shipped once. The `record_status` idempotency key for a done picking is stable per (order, status, tracking), e.g. picking id plus status plus tracking, never a fresh key per sync pass (step 7a review). Also (owner, 2026-12-20, step 8a review): an order job whose buyer has a purge tombstone (address gone) parks at once with an attention reason `address_purged` instead of waiting for an address. Verification: `verifyctl test -- -p erp`, `cargo test -p server`.

### Step 9 (SWG-382): Odoo adapter [core-implementer, opus, medium]

(a) `modules/erp/src/odoo/` (JSON-2 client on `core/outbound`; products with price and free quantity; sales order
search, create, confirm and cancel; outgoing picking state; partner anonymize), config (base URL, database, allowlist),
the sealed API key (D13) and the anonymize worker behind `ERP_ANONYMIZE_ON_DELETE`. (b) After step 0 confirmed the
calls, and steps 6 and 8b. (c) Requests as step 0 recorded them. Tests: against a recorded-response double of each call;
one ignored test against `scripts/odoo-demo` when `ODOO_TEST_URL` is set. Verification: `verifyctl test -- -p erp`.

### Step 10a (SWG-383): Shop mockups [mockup-implementer, sonnet, medium]

(a) `UILayout/redesign`: store pages (products and offers with source and stock, orders with the attention queue and
refund / wait actions, providers with write-only secret fields), shipping page (shipments, mark shipped with tracking,
mark delivered), ERP page (connection, secret, last sync, attention rows, fake controls), registry entries; storefront
mockups (catalog, product, cart, checkout with address, my orders with shipment status). (b) Before the admin and
storefront code (the mockup is the spec). (c) Ugly is fine; republish the claude-artifacts copy. A verified refund of a `payment_mismatch` payment clears that reason and its `payment_mismatches` row automatically; the refund stays in the refund history (owner, 2026-12-20, step 5 review). Verification: open each
page.

### Step 10b (SWG-384): Admin providers for store, shipping and erp [core-implementer, opus, medium]

(a) `modules/store/src/admin.rs`, `modules/shipping/src/admin.rs`, `modules/erp/src/admin.rs` (control-plane
providers: the reads and writes the mockups show; refund and wait, and refund of a `payment_mismatch` payment by its payment ref; mark shipped / delivered through the `record_status`
service; sealed secret writes (D13); fake ERP controls). (b) After 10a and 9. (c) Each module contributes its own pages
(Decided 6). Tests: per write, the role check and the effect; a secret write never reads back. Also (owner, 2026-12-20): list the ERP products the sync skipped as invalid (SWG-522), with reference and reason. Also (owner, 2026-12-20, step 5 review; moved here from 10a): a verified refund of a `payment_mismatch` payment clears that reason and deletes its `store.payment_mismatches` row in the same transaction; the refund stays in the refund history. With D13 the fake provider's secret moves to the sealed store: remove the `STORE_FAKE_SECRET` env read, no fallback. "Wait" records nothing: it only leaves the order in the attention queue. Also (owner, 2026-12-20, step 9 review): the Odoo API key can be set before the first boot with ERP_PROVIDER=odoo by a new `tools/erpctl` (shaped like `tools/accountsctl`: DATABASE_URL, ERP_SECRETS_KEK) with `erpctl set-odoo-key`, which reads the key from stdin and seals it into `erp.secrets` (owner, 2026-12-20); the admin page only replaces it, and the adapter reloads the key without a restart. The ERP_PROVIDER env-validation case in tools/conformance must stop treating "odoo" as a bad value. Verification:
`verifyctl test -- -p store -p shipping -p erp`.

### Step 10c (SWG-385): Admin views [mockup-implementer, sonnet, medium]

(a) `core/admin` templates and `admin.js` for the 10b providers, per the mockup-implementation skill. (b) After 10b.
Also (owner, 2026-12-20): the ERP mockup's "Sync now" button (an erp admin action that marks the sync due so the sync worker runs the next pass within seconds; it never runs a pass inside the portal request, which has a 10 s deadline — erratum after the step 10c review) and the nav counter on the ERP entry (open attention rows). Verification: the admin golden test.

### Step 11 (SWG-386): Storefront demo [core-implementer, sonnet, medium]

(a) New `demos/shop` (embedded HTML and JS like `demos/webui`: catalog, product, cart, checkout with address, my
orders), wired by `cmd/server` behind its own feature in `profile-shop`, listed in `MAIN_ONLY` and `feature_states`.
(b) After 7c and 10a. (c) Calls only gateway ops and the provider's hosted page, in D6's order; login as webui does.
Verification: `cargo build -p server --no-default-features --features profile-shop`, `cargo test -p server`, and a manual
run against the fake ERP and fake checkout.

### Step 12 (SWG-387): Stripe test-mode provider [core-implementer, opus, medium]

(a) `modules/store/src/providers/stripe.rs` (Checkout Session create with the order id in session and payment intent
metadata and `expires_at` from `CHECKOUT_TTL`, session expire, `Stripe-Signature` verify with tolerance over the raw
body, refund, status), the sealed keys (D13), docs for `stripe listen`. (b) After step 6 and 10b; before the demo is shown
to anyone (Decided 8). (c) D5; card and BLIK (PLN) through Checkout. Tests: signature vectors (valid, wrong secret,
expired timestamp, tampered body); mapping of `checkout.session.completed` (paid and unpaid),
`checkout.session.async_payment_succeeded` and `_failed`, `checkout.session.expired`, `charge.refunded`,
`charge.dispute.created`. The Stripe adapter's `status()` follows the combined-answer rule of step 5 (lists the order's sessions). Verification: `verifyctl test -- -p store`. Also (owner, 2026-12-20, step 11 review): begin_payment takes a return_url, checked against an allowlist of storefront origins so it cannot redirect a buyer to a foreign site; Stripe Checkout's success and cancel URLs and the fake provider's hosted page both send the buyer back to it; the storefront demo passes it.

### Step 13a (SWG-388): Goldens and verifyctl [core-implementer, sonnet, medium]

(a) Contract golden and public-API baseline for the new crates, topiccheck golden, `verifyctl --fast` per the
safe-verification skill. (b) After all code steps. (c) A blessed line not caused by this plan stops the step (core-rules
Git Safety).

### Step 13b (SWG-389): Split proof of the shop loop [test-author, opus, medium]

(a) `tools/splitproof` assertions on the split fleet through gateway-svc with the fake provider and fake ERP: a fed
product appears; start checkout, address, begin payment and a signed fake webhook through the gateway passthrough mark the
order paid (raw body and signature survive the proxy); the sales order reaches the fake ERP once and the level arrives
with the order reflected; a fake level drop under a paid unconfirmed order sets `out_of_stock`; a refund cancels the fake
sales order and the shipment; a done picking marks shipped and the buyer gets the notice; delivered by admin fulfils the
order; `user.deleted` removes the address. (b) After 13a. Verification: splitproof per the safe-verification skill, once.

### Step 14 (SWG-390): Docs [docs-writer, sonnet, medium]

(a) `docs/roadmap/feature-tracker.md` (store, shipping, erp rows), `docs/reference/module-reference.md`, a
`docs/reference/shop.md` (composition, Odoo and Stripe setup, env vars), the decisions doc (status line, and mark its
"Proposed" Seams, Order of work and first-cut providers as superseded by this plan). (b) Last. Also (owner, 2026-12-20): document every ERP_* variable (ERP_PROVIDER, ERP_ODOO_URL, ERP_ODOO_DATABASE, ERP_OUTBOUND_ALLOWLIST, ERP_SECRETS_KEK, ERP_ANONYMIZE_ON_DELETE) and STORE_SECRETS_KEK in the docs, installers, compose files and .env.example; state that Odoo product prices must be tax-included (the adapter sends the paid gross price as price_unit) and check it in the live Odoo test. Also (owner, 2026-12-20): step 11's manual run of the storefront against the fake ERP and fake checkout moves here, at the plan's end (a local devctl rollout and a browser walk of /shop: catalog, cart, address, the provider page, my orders, then the admin marks the shipment).
