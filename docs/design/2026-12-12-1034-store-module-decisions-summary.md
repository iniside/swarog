# Store module: decisions so far

Date: 2026-12-12

Status: decisions from a discussion with the owner. Nothing is planned or built yet. The store is roadmap seq #7
(`docs/roadmap/feature-tracker.md`, rows "Store / storefront" and "IAP receipt validation").

## Decided

1. **One shared commerce model** serves both a physical-goods shop (slippers) and in-game DLC and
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
3. **The slipper shop is a demo, not a real business**, but a demo shown to someone must look and work like a
   real shop from start to finish:
   - a real provider in sandbox/test mode (for example Stripe test mode) on the demo host: a real payment page,
     test cards or test BLIK codes, real webhooks;
   - stock counts ("3 left", "sold out");
   - a delivery address in checkout;
   - an order status the customer sees: paid → shipped → delivered;
   - an admin page (under Economy & Store) where the operator marks an order shipped and enters a tracking
     number, and the customer is notified. No courier integration.
4. **DLC** goes through the same purchase flow; after payment an entitlement appears and shows as owned. It is
   shown in the same web storefront or the `demoseed` client simulator (the C# client stays out of scope).

## Proposed, not yet approved

### Seams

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
intermediary in sandbox mode.

### New infrastructure

1. A public webhook endpoint: a gateway passthrough (like `/accounts/oidc`), no user token, mandatory provider
   signature check.
2. A webhook inbox table deduplicated by the provider's event id (providers deliver at least once and out of
   order).
3. Reconciliation through `scheduler`: orders stuck in `pending` are polled with `status()`.
4. Operator secrets (API keys, webhook signing secrets) sealed like `ACCOUNTS_SIGNING_KEK`.
5. The order state is driven by provider events, never by the user's return redirect.

### Order of work

1. `store` core: catalog, offers, stock, orders, provider trait with `fake` and `wallet`.
2. One intermediary in test mode, with webhooks through the gateway.
3. `entitlements` for DLC.
4. Minimal `shipping`.
5. Demo storefront (a `demos/*` app: catalog, cart, checkout, my orders) and admin pages, with mockups.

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
