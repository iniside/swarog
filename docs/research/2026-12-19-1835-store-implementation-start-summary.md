# Store implementation: where to start

Date: 2026-12-19

Status: research for the owner. Nothing is planned or approved. Inputs: the store decisions
(`docs/design/2026-12-12-1034-store-module-decisions-summary.md`), three code researchers (contracts, infrastructure
patterns, events/admin/demos) and one vendor-docs check. The code anchors were read, not LSP-confirmed, so a "nothing
exists" claim is a grep lower bound.

## What exists and can be reused

| Need | Existing template | Gap |
|---|---|---|
| Pay with virtual currency | `walletapi::Wallet::debit(Movement)` (`api/wallet/api/src/lib.rs:112`), wire-only, required idempotency key | runs in wallet's own transaction, not atomic with the order row; overdraft is a plain 409 |
| Currency-pack fulfillment | `Wallet::credit` keyed `order:{id}:{line}` | none, works today |
| Item fulfillment | `inventoryapi::Holdings::grant` | dev-gated (`INVENTORY_DEV_GRANT`), user-facing, no key, accumulates: a retry double-grants. Needs a new wire-only keyed grant on the inventory contract |
| DLC | none | `entitlements` module does not exist |
| Durable fulfillment subscriber | wallet starter grant on `user.registered` (`modules/wallet/src/lib.rs:258`, `projection.rs:64`) | none |
| Personal data purge (shipping address) | wallet `user.deleted` tombstone + `user-purge` sweep (`modules/wallet/src/lib.rs:277`) | none |
| Provider trait with a `fake` | mail `Sender` + `LogSender` (`modules/mail/src/providers.rs:54`) | mail allows one provider per process; payments need several at once, so a registry keyed by provider |
| Outbox / retry worker | mail outbox + worker (`modules/mail/src/store.rs`, `worker.rs`) | none |
| Public webhook endpoint | `ctx.mount` + gateway passthrough, as `/accounts/oidc` (`cmd/gateway-svc/src/addrs.rs:262`) | unverified: does `modules/gateway/src/proxy.rs` forward the raw body and all headers (signature checks need both); 1 MiB body cap |
| Webhook inbox deduped by provider event id | mail `ON CONFLICT (idempotency_key)` (`store.rs:164`) | new: `UNIQUE(provider, event_id)`, out-of-order state machine |
| Sealed operator secrets | accounts KEK seal/open (`modules/accounts/src/signing_keys.rs:301`) | `pub(crate)`; needs a shared leaf crate or a store-local copy |
| Outbound HTTP | `reqwest` per module (`modules/accounts/src/oidc.rs:145`, `core/remote/src/resolve.rs:289` conventions) | no shared client |
| Reconciliation / ERP polling | `scheduler.fired` + mail prune subscriber | schedule seeded in the scheduler's migration and `schedule_names`; HTTP must run outside the delivery transaction (worker) |
| Admin page | wallet's Economy page (`modules/wallet/src/admin.rs`, `core/controlplane/src/contract.rs:46`) | no store/orders mockups under `UILayout` |
| Storefront demo | `demos/webui` (static page, monolith-only) | no stateful web demo exists; `demoseed` must cover every new op |

## Vendor facts (checked 2026-12-19)

- **Odoo 19 Community:** CLI `--with-demo` (default is without); JSON-2 API `POST /json/2/<model>/<method>` with a
  bearer API key; XML-RPC/JSON-RPC removed in Odoo 22 (fall 2028). Outbound webhooks via Automation Rules
  (`base_automation`, community code). The docs say external API needs the Custom plan; read as Odoo Online only,
  unverified for self-hosted. To check first: JSON-2 on self-hosted Community, a stock/picking webhook from the
  Community UI, demo data through the Docker image.
- **ERPNext v16** (fallback): built-in demo data, REST `/api/resource/<doctype>`, HMAC-signed webhooks.
- **Stripe test mode:** BLIK in Checkout (PLN only, any 6-digit code in a sandbox), no Polish account needed;
  `Stripe-Signature` over the raw body, 5 min tolerance; unordered, retried deliveries (dedupe by event id);
  `stripe listen --forward-to` for local webhooks.

## Recommended order: thin demo slice first

The owner's goal is a demo that shows integration with an existing system. The shortest path to the Odoo scenario
needs neither Stripe nor DLC: a `fake` payment provider is enough to buy, and Odoo drives stock and shipping.

0. **Odoo spike** (outside the code, about half a day): Odoo 19 in Docker with demo data; check JSON-2 with an API
   key, read `stock.quant`, create a `sale.order`, see a picking go to `done`, try one outbound webhook. Kills the
   three unverified risks before any plan step depends on them.
1. **`store` contracts:** `api/store/{api,events,rpc}`. The order-paid event is a durable public contract from day
   one, so its line-item shape is settled here.
2. **`store` module core:** catalog, own stock, orders and their state machine, payment-provider registry with
   `fake` and `wallet`.
3. **`cmd/store-svc`**, fleet, splitproof assertions (add-game-module checklist).
4. **ERP adapter trait + `fake`**, then the **Odoo adapter**: products and stock projected through scheduler
   polling (webhooks where they work), order-paid pushed as a sales order, shipment status back.
5. **Storefront demo + admin pages + mockups**: catalog, cart, checkout, my orders; orders under Economy.

The demo works after step 5. Then, each independent:

6. Webhook ingress (gateway passthrough, inbox table), sealed secrets, outbound HTTP, **Stripe test-mode provider**.
7. Fulfillment subscribers: wallet currency packs (works today), inventory keyed grant (new contract method),
   `entitlements` for DLC, minimal `shipping` for the no-ERP case.

Steps 1 to 3 are one fortress and are split per the "plan steps fit one agent" rule.

## Questions for the owner

1. Put the ERP adapter right after the store core and before Stripe (demo on the `fake` checkout first)?
2. Do store-granted items go to the user holding or to a character?
3. Inventory keyed grant: a new method on `Holdings` or a new trait in `inventoryapi`?
4. Provider secrets: a shared sealing crate under `shared/` or a store-local copy of the accounts KEK code?
5. Admin: orders under the existing Economy section or a new Store section?
6. Still open from the decisions doc: refund policy for spent currency, and the first intermediary (Stripe proposed).
