---
name: decision-store-module
description: 2026-12-12 store/commerce module decisions — one shared model for a demo slipper shop and in-game DLC/microtransactions; payments only via external provider APIs
metadata:
  node_type: memory
  type: project
  originSessionId: a3f7a3ef-a045-40c4-80d9-9bafcd4b4305
  modified: 2026-12-12T09:33:44.585Z
---

Decided with the owner 2026-12-12 (roadmap seq #7, nothing planned or built yet):

- **One shared commerce model** for both a physical-goods shop (slippers) and in-game DLC / microtransactions: Product/SKU with a fulfillment kind, Offer/Listing (price, window, region, limits), Price in minor units with a source (virtual = wallet currency, fiat = ISO 4217 via a provider), Order (pending → paid → fulfilled / refunded / chargeback, idempotency key).
- **No own payment processing — out of scope.** Only standard API integrations: intermediaries (Stripe, PayU, Przelewy24, Tpay, PayPal, Adyen, a merchant-of-record like Paddle) or a bank's API if it has one. Hosted checkout only, we never touch card data. A provider registry with one trait (checkout, verify webhook, refund, status; IAP fits as validate_receipt).
- **Seams proposed:** `store` owns catalog/offers/orders/providers and emits a durable order-paid event; fulfillment is done by subscribers (inventory, wallet, a new `entitlements` for DLC, a minimal `shipping` holding the address PII). New infra: webhook passthrough in the gateway with signature check, deduped webhook inbox, scheduler reconciliation of pending orders, sealed provider secrets.
- **The slipper shop is a demo, not a real business** — but a demo shown to someone must look and work like a real shop end to end: a real provider in sandbox/test mode (e.g. Stripe test mode) on the demo host, plus a `fake` provider for tests/split-proof; stock counts, delivery address, order status visible to the customer, an admin page where the operator marks shipped (no carrier integration). DLC shown in the same web storefront or the demoseed client simulator (C# client stays out of scope, see [[owner-out-of-scope]]).
- Proposed first plan order (not yet approved): store core with fake + wallet providers → Stripe test mode + webhooks → entitlements → minimal shipping → demo storefront + admin pages (with mockups, see [[plans-update-mockups]]).

**Why:** the owner wants commerce as a showcase capability of the backend, without becoming a payment processor.
**How to apply:** when planning store/IAP/entitlements, start from this model and these seams; never propose building payment processing; treat demo realism (sandbox provider, visible order lifecycle) as a requirement. Open question for the owner: which intermediary to start with.
