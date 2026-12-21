# Store module: decisions so far

Date: 2026-12-12

Status: the real-world shop has landed per [the plan](../plans/2026-12-20-0750-real-world-shop-plan.md) (steps 0-14);
Decided 1-9 stand. The in-game store is not planned or built. The roadmap rows are "Store / storefront" and
"IAP receipt validation" in `docs/roadmap/feature-tracker.md`.

## Decided

1. **One shared commerce model** serves both a physical-goods shop and in-game DLC and
   microtransactions:
   - **Product / SKU**: what is sold, with a fulfillment kind (`item`, `currency`, `entitlement`, `physical`)
     and its data.
   - **Offer / Listing**: price, availability window, region, per-user limit, discount.
   - **Price**: always in minor units, with a source: `virtual` (a `wallet` currency, paid through
     `wallet.debit`) or `fiat` (ISO 4217, paid through an external provider). Real money never goes into
     `wallet`; wallet keeps balances, a player's real money is never held.
   - **Order**: line items, state (`pending → paid → fulfilled`, plus `refunded` and `chargeback`),
     idempotency key.
2. **We do not process payments ourselves; that is out of scope.** Only standard API integrations: an
   intermediary (Stripe, PayU, Przelewy24, Tpay, PayPal, Adyen, or a merchant of record such as Paddle) or a
   bank's own API where it has one. Payment always happens on the provider's page (hosted checkout, redirect,
   BLIK, widget); we never touch card data.
3. **The physical-goods shop is a demo, not a real business, and its catalog is arbitrary**: no fixed product
   (an early example used slippers; it means nothing). With an ERP connected, the demo sells whatever the ERP's
   sample data holds. A demo shown to someone must look and work like a real shop from start to finish:
   - a real provider in sandbox/test mode (for example Stripe test mode) on the demo host: a real payment page,
     test cards or test BLIK codes, real webhooks;
   - stock counts ("3 left", "sold out");
   - a delivery address in checkout;
   - an order status the customer sees: paid → shipped → delivered;
   - an admin page (under Economy & Store) where the operator marks an order shipped and enters a tracking
     number, and the customer is notified. No courier integration.
4. **DLC** goes through the same purchase flow; after payment an entitlement appears and shows as owned. It is
   shown in the same web storefront or the `demoseed` client simulator (the C# client stays out of scope).

## Decided 2026-12-19

5. **Real-world shop first, in-game store second.** The first plan covers the modules of the physical-goods shop
   with an ERP; in-game fulfillment (wallet currency packs, inventory items, entitlements) comes after.
6. **Compositions, not one fixed set.** `store` is the shared core; a real-world shop deployment composes it with
   the ERP integration, `shipping` and a payment intermediary, a game deployment with `wallet`, `inventory` and
   later `entitlements`. Each module contributes its own admin pages, so the portal shows only what the
   composition holds; no admin section is decided up front.
7. **ERP integration is its own module**, not an adapter trait inside `store`: a game composition leaves it out,
   and `store` does not know whether an ERP exists. (This replaces the "Same pattern as payments" line below.)
8. **Order of work for the real-world shop:** `store` core with the `fake` checkout, then the ERP module with
   Odoo (demo on the fake checkout), then a real intermediary in test mode before the demo is shown to anyone.
9. **Item destination is per product** (in-game, second): a product grants to the user (account-wide) or to a
   character; a character item arrives as a delivery the player claims onto a character in the game.

## Proposed, not yet approved

"Seams", "Order of work" and the provider list under "Payment-provider trait" are superseded by the plan above.

### Seams (superseded)

- **`store`** owns the catalog, offers, stock, orders and the payment-provider registry. After payment it emits a
  durable order-paid event with the line items and grants nothing itself.
- **Fulfillment is done by subscribers**, not by a `match` on the kind inside `store`: `inventory` (items),
  `wallet` (currency packs), a new `entitlements` module (DLC), a minimal `shipping` module (physical goods).
  A new product kind is a new subscriber with no change to `store`. Each fulfiller keys its write as
  `order:{id}:{line}`, so a replay is a no-op.
- **`entitlements`** is its own module because DLC ownership has other sources too (Steam ownership sync, codes,
  operator grants).
- **`shipping`** holds the delivery address (personal data, purged on `user.deleted`) and the shipment status;
  `store` never sees the address.

### Payment-provider trait

One trait per provider, roughly:

- `create_checkout(order) → redirect/session` (fiat);
- `verify_webhook(headers, body) → PaymentEvent`: check the provider's signature, map to our order state;
- `refund(order, amount)`;
- `status(order)` for reconciliation.

IAP (Steam, Apple, Google) fits the same shape: `validate_receipt` instead of a checkout, with refund
notifications arriving as webhooks. Providers in the first cut: `fake` (a simulated checkout page that sends a
signed webhook, for tests and split-proof, like `mail`'s `log` sink), `wallet` (virtual currency), and one
intermediary in sandbox mode. The first cut shipped `fake` and `stripe`; there is no wallet provider.

### New infrastructure

1. A public webhook endpoint: a gateway passthrough (like `/accounts/oidc`), no user token, mandatory provider
   signature check.
2. A webhook inbox table deduplicated by the provider's event id (providers deliver at least once and out of
   order).
3. Reconciliation through `scheduler`: orders stuck in `pending` are polled with `status()`.
4. Operator secrets (API keys, webhook signing secrets) sealed like `ACCOUNTS_SIGNING_KEK`.
5. The order state is driven by provider events, never by the user's return redirect.

### Order of work (superseded)

1. `store` core: catalog, offers, stock, orders, provider trait with `fake` and `wallet`.
2. One intermediary in test mode, with webhooks through the gateway.
3. `entitlements` for DLC.
4. Minimal `shipping`.
5. Demo storefront (a `demos/*` app: catalog, cart, checkout, my orders) and admin pages, with mockups.

## ERP integration (proposed, not yet approved)

**Why it matters:** a real customer will already have some stock/order system, and integrating with it will be
the actual job. So the store is designed around external systems from the start, not as a self-contained shop
with integrations bolted on later.

- **Superseded by Decided 7:** ~~Same pattern as payments: one ERP adapter trait with implementations (`fake` for tests and split-proof,
  then real ones). `store` itself does not change per ERP.~~
- **With an ERP connected, the ERP is the source of truth** for products and stock: they reach `store` as a
  projection (polling through `scheduler`, webhooks where the ERP has them). Reservations at order time stay in
  `store`.
- **Orders out:** after payment, a subscriber to the order-paid event pushes the order into the ERP as a sales
  order, with an idempotency key. The ERP can send the shipment status back, replacing the manual "mark shipped"
  in admin.
- **Without an ERP**, `store` runs its own simple stock behind the same trait.

**Selection rule (owner, 2026-12-19):** the first adapter must be demonstrable at once: free, or with a free
demo that ships sample data. That proposes **Odoo Community 19, self-hosted in Docker**, adapter on the JSON-2 API
(new in 19; XML-RPC/JSON-RPC are deprecated, removal reported postponed to about Odoo 22), with **ERPNext** as the
fallback. Not Odoo Online: its external API is reported to need the top (Custom) plan. Unverified, check first when
planning: the demo-data option on the official Docker image and the JSON-2 scope in Community.

Candidates, from our knowledge and not yet checked against current vendor docs:

| System | API access | For the demo |
|---|---|---|
| Odoo Community | open source, Docker, external JSON/XML-RPC API (newer versions add a JSON API) | first adapter |
| ERPNext (Frappe) | open source, REST API, Docker | alternative |
| MS Dynamics 365 Business Central | REST/OData, trial and sandbox tenants | possible, trials expire |
| SAP S/4HANA | OData; the public SAP Business Accelerator Hub sandbox is mostly read-only | real system needs a licence |
| NetSuite | REST, needs an account (partner programme) | hard |
| Comarch Optima/XL, Symfonia, enova365, Subiekt | mostly Windows, SDK/COM or paid add-ons (e.g. Sfera for Subiekt), usually done through vendor partners | effectively closed |
| BaseLinker | open token API, common in Polish e-commerce | not an ERP but an order/stock hub; good demo value |

**Demo scenario:** Odoo in Docker on the demo host next to Swarog. Load Odoo's demo data; change a product's stock in Odoo and the shop
shows the new count; a customer buys; a sales order appears in Odoo and its stock drops; mark it shipped in Odoo
and the customer sees "shipped".

## Known hard parts

- Refunds and chargebacks: revoking DLC and taking back items is easy; currency already spent is not, because
  `wallet.debit` refuses to go below zero. Needs a policy (debt or account lock), not just code.
- VAT on real-money sales: a merchant of record removes it from our side; otherwise use the provider's tax
  service.
- Platform rules: Apple and Google require IAP for digital content and forbid it for physical goods.
- Stock reservation at order time, released on timeout, under an advisory lock.
- Receipt validation needs outbound HTTP with operator secrets.

## Open questions for the owner

- Which intermediary to start with (Stripe has the best test mode and supports BLIK; PayU or Przelewy24 are the
  local options).
