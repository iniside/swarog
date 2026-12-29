# Swarog Admin redesign mockups

Static HTML mockups for the redesigned admin portal. They exist to design the
panel contribution API, so every screen is assembled only from named panel
primitives contributed by modules (`assets/registry.js` holds the mock module
manifests).

Open `index.html` directly, or serve `UILayout/` (the pages load `../design-system/`) and open `/redesign/`:

```bash
python -m http.server 8765 --directory UILayout
```

Topbar controls (mockup only):

- **Show contributions** outlines every fragment with its module, extension
  point and primitive (`?annot=1`).
- **State** forces every contributed panel into loading / empty / error /
  stale / read-only / denied.
- Theme toggle (`?theme=light|dark`).

| Screen | File |
| --- | --- |
| Dashboard | `index.html` |
| Users / user detail | `users.html`, `user.html?u=aiko.tanaka&tab=repositories` |
| Lore repositories (Visibility column) / detail | `lore-repos.html`, `lore-repo.html?r=ashfall-game` |
| Lore repository Access tab, Visibility panel states | `lore-repo.html?r=ashfall-game&tab=access` plus `&vis=public`, `&vis=not-configured`, `&vis=missing`, `&vis=managed` |
| LoreHub permissions, locks, server, events, billing | `lore-*.html` |
| API keys (secret reveal: `?reveal=1`), mail, scheduler, config, audit, event plane | `apikeys.html`, `mail.html`, `scheduler.html`, `config.html`, `audit.html`, `events.html` |
| Tracker vocabulary (types, flags, priorities; viewer: `?viewer=1`; Busy banner: `?busy=1`; refusal messages panel) | `tracker-vocabulary.html`, `tracker-vocabulary.html?viewer=1`, `tracker-vocabulary.html?busy=1` |
| Economy | `economy.html` |
| Characters / character detail | `characters.html`, `character.html?c=<id>` |
| Groups / group detail (members, pending, raw record) | `groups.html`, `group.html?g=<id>` |
| Item catalog (Economy) | `items.html` |
| Shop admin: orders (attention queue, the customer's choice on an order short of stock and its filter, refund by payment ref; `?stage=after` = after the verified refund of the mismatch payment), products and offers with the families' shop texts, payment providers (write-only secret; `?secret=unset`) | `store-orders.html`, `store-products.html`, `store-providers.html` |
| Payouts to the bank account (list, one payout with the order behind each line, paid orders in no payout, the pretended payout) | `store-payouts.html`, `store-payouts.html?p=ppo-31` |
| Extras a customer adds to a product: an engraving, a gift wrap (list with the closed switch and why, the form; `?extras=none` = before the first one) | `store-extras.html`, `store-extras.html?extras=none` |
| Subscriptions (list with what needs attention, one subscription with its deliveries, orders, mails, schedule and the operators' changes; paused by an operator; a deleted account) | `shop-subscriptions.html`, `shop-subscriptions.html?s=sub-41`, `?s=sub-38`, `?s=sub-22` |
| Gift cards (the switch, what is sold, the sales, the list, one card with its ledger and the operators' changes; the forms to issue, block and correct; `?issued=1` = a code shown once) | `gift-cards.html`, `gift-cards.html?c=gc-2`, `?c=gc-3`, `?issued=1` |
| Shipping (mark shipped with tracking, mark delivered) | `shipping.html` |
| Returns (list, one return with the extras and the customer's texts beside each line; its forms name them too, and the refund form says what was already given back of the order; `&store=away` = store does not answer) | `shop-returns.html`, `shop-returns.html?r=ret-31`, `?r=ret-30`, `?r=ret-31&store=away` |
| ERP (connection, write-only API key `?key=unset`, sync, attention, skipped products, the fake provider is the default and shows the fake ERP controls; `?provider=odoo` shows the Odoo connection and hides them) | `erp.html`, `erp.html?provider=odoo` |
| Storefront, buyer view (catalog, product, cart, checkout with address, my orders with shipment status; `?state=` variants listed at each page foot) | `shop-catalog.html`, `shop-product.html?p=KVN-PAN-26`, `shop-cart.html`, `shop-checkout.html`, `shop-orders.html` |
| **Primitive catalog** (API driver) | `catalog.html` |
| Panel states gallery | `states.html` |

Fake data lives in `assets/data.js` and is shared by every screen (deployment
`emberline-prod`, studio Emberline, game Ashfall).

Styles and primitives come from the design system in `UILayout/design-system/`:
`tokens.css` (built from `tokens.json` by `build-tokens-css.py`),
`components/bundle.css` and `components/bundle.js`. `assets/boot.js` adds the
mockup-only theme, annotation and forced-state preferences. Change the design
system, not copies here.
