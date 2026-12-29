# Real-world shop: store, shipping, ERP

The real-world shop sells physical goods. Six modules carry it: `store` (catalog, stock, orders, payments),
`shipping` (delivery address and shipment status), `opinions` (product reviews), `wishes` (the products a
customer keeps on a list and the alerts they ask for), `companies` (the companies that buy and who may buy for them) and
`erp` (a sync with the seller's ERP). A seventh, `shop`
(`demos/shop`), serves the built storefront app. The profile also hosts `payments`, which belongs to no product:
[payments.md](payments.md), and `subscriptions`, which customers start on a product's page and manage in their account: [subscriptions.md](subscriptions.md), and `loyalty`, whose points start switched off: [loyalty.md](loyalty.md), and `giftcards`, whose cards are switched off: [giftcards.md](giftcards.md). The plan is
[2026-12-20-0750-real-world-shop-plan.md](../plans/2026-12-20-0750-real-world-shop-plan.md); the decisions it builds on
are in [the store decisions](../design/2026-12-12-1034-store-module-decisions-summary.md). The in-game store (wallet
currency packs, inventory items) is not built. The Stripe provider has its own page:
[store-stripe.md](store-stripe.md).

## Composition

| Module | Does | `requires` | Contracts |
|---|---|---|---|
| `store` (`modules/store`) | Catalog, offers, stock and reservations, orders, the payment-provider registry (`fake`, `stripe`), webhook inbox, refunds, the prices of a company | `companies`, `payments`, `giftcards` | `api/store`: `Storefront` (customer HTTP ops), `CatalogFeed`, `PriceLists`, `Orders`, `Fulfillment`, `PartialRefunds`, `OrderProblems`, `RecurringOrders` (wire-only); events `store.order_paid`, `store.order_refunded`, `store.partial_refund_settled`, `store.order_short_of_stock`, `store.company_approval_changed` |
| `shipping` (`modules/shipping`) | Delivery address with the order's email, the customer's address book, shipment status `awaiting`/`shipped`/`delivered`/`cancelled`, forward only; the mails about an order and its returns | `store` | `api/shipping`: `Delivery` (customer HTTP ops), `Shipments` (wire-only); event `shipping.status_changed` |
| `opinions` (`modules/opinions`) | Product reviews: a customer, a guest too, reads, writes and deletes their own review of a product they received, and an operator accepts, rejects, hides and answers them, and a visitor reads the public ones of a family; the "verified purchase" mark follows refunds and a deleted user's reviews go. The live shop shows the reviews on the product page and takes them there and on the order page; the listing's answer carries the stars, which its pages do not show yet. The rest is in [the plan](../plans/2026-12-23-0030-opinions-plan.md) | `store` | `api/opinions`: `Author` (customer HTTP ops), `Reviews` (public HTTP read); event `opinions.totals_changed` |
| `wishes` (`modules/wishes`) | The products a customer, a guest too, keeps on a list, at most 100, and the alerts they ask for, at most 50 open; a deleted user's go. See **The list of wishes** and **Product alerts**. The live shop keeps and shows the list (hearts and a list page) and takes, lists and stops alerts. The rest is in [the plan](../plans/2026-12-23-0240-wishlist-alerts-plan.md) | `store` | `api/wishes`: `Wishlist` (customer HTTP ops), `Alerts` (customer HTTP ops and the public stop by link) |
| `companies` (`modules/companies`) | Companies with a name, a Polish VAT number (one company per number) and an address, on or off, and the people in them: managers, buyers and accountants, one role per person and company, at most 50 companies per account and 200 people and open invitations per company. An accountant may not buy. A deleted account leaves them and cannot be added again. The operator makes and changes companies and says who buys for them on the Companies page of the admin's Shop section. `store` asks it who may buy for a company (**The prices of a company**). The rest is in [the plan](../plans/2026-12-24-1930-company-prices-plan.md) and [the one about people](../plans/2026-12-28-1710-company-people-plan.md) | `accounts` | `api/companies`: `Buyer` (`GET /companies/mine`, the companies the caller may buy for; `GET /companies/memberships`, every company they are in with their role; `GET /companies/{id}/people`, for its managers and accountants; a manager's changes and invitations under **The people of a company**), `CompanyDirectory` (wire-only: may this user buy for this company and up to which limit, their role in it, the company with this number, and names and numbers by ids) |
| `erp` (`modules/erp`) | Product and stock sync from the ERP, paid orders out as ERP sales orders, picking state back | `store`, `shipping` | none of its own; it calls `CatalogFeed`, `PriceLists`, `Orders` and `Shipments` |
| `shop` (`demos/shop`) | The built storefront app at `/kovan/` | none | none |

Anchors: `api/store/api/src/lib.rs:216-340`, `api/store/events/src/lib.rs:57-60`, `api/shipping/api/src/lib.rs:92-154`,
`api/shipping/events/src/lib.rs:36`, `modules/shipping/src/lib.rs:112`, `modules/erp/src/lib.rs:248-250`.

The calls go one way: `erp` calls `store` and `shipping`, `shipping`, `opinions` and `wishes` require `store`, `wishes` also `accounts`, `companies` only `accounts`, and `store` asks `companies` only when a request names a company. Products and
stock reach `store` through `CatalogFeed`; order facts leave it as the four durable events, which carry no address.

`profile-shop` in `cmd/server/Cargo.toml:42` is `store`, `shipping`, `opinions`, `wishes`, `companies`, `payments` ([payments.md](payments.md); `store` charges the orders of subscriptions through it), `subscriptions`, `loyalty`, `giftcards`, `notifications` (the shipped and delivered notices),
`mail` (password reset, order mail, product alerts, invitations to companies), `erp` and `shop`; `profile-full` holds all of them too. `shop` is monolith-only: it has no `cmd/shop-svc`
(`demos/shop/src/lib.rs:1-5`).

### The split

Each of the six is its own process: `cmd/store-svc`, `cmd/shipping-svc`, `cmd/opinions-svc`, `cmd/wishes-svc`,
`cmd/companies-svc`, `cmd/erp-svc`.

| Process | Dials | Notes |
|---|---|---|
| `store-svc` | `COMPANIES_EDGE_ADDR` (default `127.0.0.1:9028`) | an optional peer: without it `store-svc` stays ready and only the requests for a company are refused; `cmd/store-svc/src/lib.rs` |
| `store-svc` | `PAYMENTS_EDGE_ADDR` (default `127.0.0.1:9029`) | an optional peer: without it only the charges of subscriptions' orders and the copying of payouts wait |
| `store-svc` | `GIFTCARDS_EDGE_ADDR` (default `127.0.0.1:9032`) | an optional peer: without it no gift card is put on an order, and holds wait to be released or spent ([giftcards.md](giftcards.md)) |
| `shipping-svc` | `STORE_EDGE_ADDR` (default `127.0.0.1:9022`) | `cmd/shipping-svc/src/main.rs:16` |
| `opinions-svc` | `STORE_EDGE_ADDR` | `cmd/opinions-svc/src/main.rs:16` |
| `wishes-svc` | `STORE_EDGE_ADDR`, `ACCOUNTS_EDGE_ADDR` (default `127.0.0.1:9003`) | `cmd/wishes-svc/src/main.rs:16-18` |
| `companies-svc` | `ACCOUNTS_EDGE_ADDR` | `cmd/companies-svc/src/main.rs` |
| `subscriptions-svc` | `STORE_EDGE_ADDR`, `PAYMENTS_EDGE_ADDR` (default `127.0.0.1:9029`), `SHIPPING_EDGE_ADDR`, `ACCOUNTS_EDGE_ADDR` | `cmd/subscriptions-svc/src/main.rs` |
| `giftcards-svc` | `ACCOUNTS_EDGE_ADDR`, `PAYMENTS_EDGE_ADDR` | optional peers: without `accounts` only adding a card, buying one and issuing one to an account are refused, without `payments` only buying one; `cmd/giftcards-svc/src/lib.rs` |
| `erp-svc` | `STORE_EDGE_ADDR`, `SHIPPING_EDGE_ADDR` (default `127.0.0.1:9023`) | `cmd/erp-svc/src/main.rs:17-18` |
| `admin-svc` | `STORE_EDGE_ADDR`, `SHIPPING_EDGE_ADDR`, `ERP_EDGE_ADDR` (default `127.0.0.1:9025`), `OPINIONS_EDGE_ADDR`, `WISHES_EDGE_ADDR`, `COMPANIES_EDGE_ADDR`, `PAYMENTS_EDGE_ADDR`, `SUBSCRIPTIONS_EDGE_ADDR` (default `127.0.0.1:9030`), `LOYALTY_EDGE_ADDR` (default `127.0.0.1:9031`) | the shop's admin pages; `cmd/admin-svc/src/main.rs` |
| `gateway-svc` | `STORE_EDGE_ADDR`, `SHIPPING_EDGE_ADDR`, `OPINIONS_EDGE_ADDR` (default `127.0.0.1:9026`), `WISHES_EDGE_ADDR` (default `127.0.0.1:9027`), `COMPANIES_EDGE_ADDR` (default `127.0.0.1:9028`), `PAYMENTS_EDGE_ADDR` (default `127.0.0.1:9029`), `SUBSCRIPTIONS_EDGE_ADDR` (default `127.0.0.1:9030`), `LOYALTY_EDGE_ADDR` (default `127.0.0.1:9031`), `GIFTCARDS_EDGE_ADDR` (default `127.0.0.1:9032`); `STORE_HTTP_ADDR`, `PAYMENTS_HTTP_ADDR` | `PAYMENTS_HTTP_ADDR` is the origin of `/payments/pretended` and `/payments/webhooks` ([payments.md](payments.md)); `STORE_HTTP_ADDR` is the origin that serves `/store/webhooks`, `/store/pay` and `/store/media`; blank (the default) answers 404. `cmd/gateway-svc/src/addrs.rs` |

The provider's webhook therefore reaches `store-svc` through gateway-svc, and `STORE_HTTP_ADDR` must name store-svc's
HTTP address. The fleets of `tools/processctl` run store-svc's HTTP on 8105.

Scheduled work (`modules/scheduler/src/lib.rs:198-204`): `store-reservations` every 60 s (expires reservations),
`store-reconcile` every 300 s (asks the provider about pending orders and refunds), `store-payouts` once a day (**Payouts beside the
orders**), `erp-sync` every 60 s.

## The order loop

1. **Checkout.** `POST /store/checkout` reserves the lines and creates a `pending` order. All lines must come from one
   product source and one currency. The optional `delivery_method` and `shown_total` are under **Delivery methods**, `code` under **A checkout with a promo code**. `PUT /shipping/orders/{id}/address` sets the delivery address and the optional `email` (**The order's email**); `shipping`
   checks the order belongs to the caller. The customer's saved addresses (`/shipping/addresses`, at most 10, one default) are a list
   of their own: an order keeps its copy. The wire-only `Shipments::set_address_from_book` copies one of them to an
   order of that person for a caller without them (`modules/shipping/src/book_address.rs`). `POST /store/orders/{id}/pay` names a provider and an optional `return_url`, and
   returns where to send the customer. `CHECKOUT_TTL` (35 min) is the
   end of the order and its reservations; a provider session ends with the order, or after 23 hours when that is earlier.
   An order answered by `/store/orders` carries `lines_total`, `total` (the amount due), `delivery` (key, both names,
   price, and `kind` unless it is a courier) when it was made with a method, `code` when it was made with a promo code, `sets` when the cart had product sets, `created_at`, and `payable_until` only while it can still be paid. `number` is
   8 random characters without look-alikes, unique, in `store.order_numbers` (`modules/store/src/order_number.rs`); an
   order made before the numbers has none. The admin Orders page shows number and delivery and searches by number.
   `paid_at`, `paid_provider`, `paid_method`, `cancelled_at`, `refund_requested_at`, `refunded_at` and `charged_back_at` tell what happened
   and are absent while it did not; an order paid after its cancel has both times. `refund_requested_at` is the first request
   for the payment that paid the order: without `refunded_at` the refund is in progress, and a parked request is not told.
   `refunded_in_parts` is the sum of the partial refunds the provider made so far, absent while there is none; it shrinks when
   one of them fails later and `state` does not follow it.
   The wire-only `Orders::find_order` answers the same order to another module, and nothing for an unknown one.
   Two more wire-only reads (`modules/store/src/received.rs`) serve other modules: `Orders::received_products` tells for up to
   100 products whether a user has a delivered piece that was not refunded, and `Orders::family_product_ids` gives every product
   id of a product's family, those off sale or retired too. Both have no route.
2. **Payment.** The provider calls `POST /store/webhooks/{provider}`. The order moves only on a verified provider event
   (or a `status()` answer during reconciliation), never on the customer's return. The inbox is unique on
   `(provider, event_id)`, so a redelivery changes nothing. A paid event moves the order to `paid` and emits
   `store.order_paid` in the same transaction. A verified payment whose amount or currency differs from the order does
   not pay it: the order gets the `payment_mismatch` reason, and the operator refunds or the customer asks it back
   (**What the customer chooses**).
3. **ERP sales order.** `erp` writes an outbox row for the order in the delivery transaction. Its worker waits for the
   delivery address, searches the ERP for the order id, then creates and confirms the sales order, so a retry makes no
   duplicate (`modules/erp/src/lib.rs:1-9`). What the sales order holds is under **The delivery in the ERP order**.
4. **Picking, shipped.** On the `erp-sync` schedule `erp` reports a done outgoing picking to
   `Shipments::record_status` as `shipped`. Without an ERP the operator marks the shipment shipped, with a tracking
   number, on the Shop → Shipping admin page. `notifications` sends a `shipping.shipped` notice
   (`modules/notifications/src/projection.rs:13`).
5. **Delivered, fulfilled.** There is no courier integration: the operator marks the shipment delivered by hand. A
   `shipping` worker then calls `Fulfillment::report_fulfilled` and the order becomes `fulfilled`; a
   `shipping.delivered` notice goes out.

Order states (`api/store/api/src/lib.rs:82-89`): `pending`, `paid`, `fulfilled`, `refunded`, `chargeback`,
`cancelled`. An order also carries a set of attention reasons (`:95-100`): `out_of_stock`, `paid_after_cancel`,
`refund_failed`, `payment_mismatch`.

### The shipment of one order

`GET /shipping/orders/{id}/shipment` (`shipping.getMyShipment`) answers the order's owner, paid or not: status, tracking
number, address, and when it was shipped, delivered or cancelled. A time is the first one the shipment took that status,
so a corrected tracking number moves nothing; a cancel by a refund has the refund's time. It never answers the email. An
order without an address, another user's and an unknown one are the same `NotFound` (`modules/shipping/src/shipment.rs`).

The optional `parcel` is what the carrier told (**The carrier of a parcel**): `carrier`, `number`, `state`, `estimated_at`, `answered_at`,
`page_url` and `events`, the newest first, each with `state`, `place` and `at`. It is left out without a parcel of the current number and for a
parcel that is somebody else's. A state can be old, so it is shown with `answered_at`, the time of the carrier's last answer. The carrier's
words, an event that has only such a word, and the errors of the questions are never in it.

### Returns

The owner of a delivered order asks for a return, withdraws it and reads it (`modules/shipping/src/returns.rs`):

| Operation | Route | What it does |
|---|---|---|
| `shipping.myReturns` | `GET /shipping/orders/{id}/returns` | The last day to ask, whether another return can be asked for, the pieces held by returns, and the returns with their states and texts, the amount refunded and whether the shop opened it |
| `shipping.askReturn` | `POST /shipping/orders/{id}/returns` | `{"request": {"lines": [{"index", "quantity"}], "reason", "note"}}`; the `index` is the order line's |
| `shipping.withdrawReturn` | `POST /shipping/returns/{id}/withdraw` | Takes back a return still `requested` |

- **The last day** is the UTC day of the first `delivered` record plus `SHIPPING_RETURN_DAYS`, to its end. A changed setting counts for
  orders already delivered.
- **The pieces.** A return holds its pieces until it is rejected, withdrawn or closed. An order has one open return at a time, and its customer
  asks at most 3 times in 24 hours. `shipping.ask_return` decides all of it under the user's lock and the order's row in `order_facts`.
- **Extras.** The price of a piece in a return is what was paid for it with its extras, so the value, the proposed refund and its limit count
  them; store parts the refund into goods and extras. A line with an extra that takes away the right to return comes back for its customer only
  as `damaged`, `wrong_item` or `not_as_described`; a return that names it with another reason is a 409 whose text starts with
  `return_only_faulty`, and the other lines go in a return of their own. An operator who opens the return is not held by it; the form names
  the extras and the rule (`modules/shipping/src/return_extras.rs`). The page of a return and its forms name the extras of each line with the
  customer's texts. They are read from store each time and never kept in `shipping`; after a second without an answer the page and the forms open without them and
  say so. For a deleted account the texts are left out.
- **What was bought and paid** comes from `Orders::find_order`. A store that is away or does not know the method is a 503, never a refusal.
- **A refund or a chargeback of the whole order** stops a return that is `requested`, `accepted`, `received` or `refund_asked`. A partial refund
  stops none.
- **Another user's order or return** is the same `NotFound` as an unknown one.
- **Two optional fields of a return.** `refunded` is what was given back for it, the delivery price included, only while store says that
  the refund is made: it is absent before that and again when the refund failed later. `opened_by_shop` says whether an operator opened the
  return; an older process leaves both out.
- **The operator** works on the Shop → Returns admin page (`modules/shipping/src/admin_returns.rs`): accepts a requested return with a text on
  how and where to send the parcel, or rejects it with a reason; marks an accepted one received; closes an accepted or received one with a
  reason and without a refund; or refunds a received one (below). The customer reads these texts with the return; each holds at most 2000
  bytes and no invisible character.
- **One return** has its own page, the `return` entity kind of the `shipping` provider (`modules/shipping/src/admin_return_page.rs`), linked from
  the queue's Ref column: its lines and value, the note it was opened with, the times, and every change with who made it and the text written
  with it. It offers the moves and the refund of the queue, by the same code under action ids that begin with `page-`, and lists every refund
  asked for with its state, both amounts and what became of it. No panel of it is cached. Once the customer's account is deleted the page hides the note and the texts, before the purge deletes
  them, and says so.
- **Opening for a customer.** "Open a return…" on a delivered shipment of Shop → Shipping (`modules/shipping/src/admin_return_open.rs`) shows
  the free pieces of each line of the order as store has it. The last day and the daily limit do not hold the operator; one open return at a
  time and the free pieces do: more pieces than are free is an error on that line of the form. The form carries the number of returns the
  order had, so a form sent again opens nothing, also after its return has ended. A store that is away or too old is an error to try again. The history names the operator; the audit log names the order and holds
  no note.
- **A move** is made only while the return has the state and the number of changes that the form showed. `shipping.move_return` decides it under
  the locks of `shipping.ask_return`, and stops the return instead when `order_facts.refunded_at` says that the whole payment was given back,
  which holds also beside an older process that left the return open. The return of a deleted user can be finished, and no text is kept for it.
- **The ERP** is not told about a return: its return and its credit note are made there by hand.
- **The tables.** Every state is a row of `return_changes`; the note and the operator's texts are in `return_texts`. Each press of the refund is
  a row of `return_refunds` with its pieces in `return_refund_lines`, and with what of it goes to a gift card in
  `return_refund_card_shares`. `shipping.left_on_card` sums the shares of the failed ones: the next press gives at most the rest.
- **Mails** go out when a return is accepted, rejected and refunded (**The mails about a return**).

#### The refund of a return

*Refund…* on a received return names an amount for the products, at most what they cost, and one for the delivery, at most its price, both
without what a failed refund left on a gift card. The form says how much of the order was given back outside its returns, for example by a refund of an
extra on Shop → Orders: `refunded_in_parts` of store's order without what the returns gave back. What it was for is not known here, so the full price stays
proposed; only a return that holds all that was paid, without a delivery price, proposes what is left of the payment. An amount for the products below that needs a reason, which the customer reads. The press only stores these with a key and moves the return to
`refund_asked` (`shipping.press_refund`); a worker then asks store (`modules/shipping/src/return_refund_worker.rs`).

| What store says | The return |
|---|---|
| An error, no answer in 10 seconds, or `NotFound` of an older store | Stays `refund_asked`. Asked again under the same key, after 1 second and up to 5 minutes; other returns go on |
| Refused, or an unknown order | Back to `received` with the reason on the Returns page and the return's own. A new press has a new key. The customer reads neither the press nor the refusal (`shipping.return_doc`) and gets no mail; an older process still answers both states |
| Accepted | Stays `refund_asked`; read again every 5 minutes |
| Parked | Stays `refund_asked`. Both pages say so: look it up on Shop → Orders, Partial refunds |
| The event `store.partial_refund_settled` with `made` | `refunded`, with the amounts of the event |
| The same event with `failed` | Back to `received`, also after `refunded` and beside a newer open return |

- **Made or failed comes only from the event**, matched by key, since the events come in order. It counts also before the worker has its answer.
  `made` after `failed` makes the return `refunded`, also a closed one.
- **`shipping.follow_refunds` decides the state** from all presses of the return: one that was made makes it `refunded`; else it is `stopped` when
  the whole payment was given back, `refund_asked` while one is open, and `received` otherwise. So the order of the events does not matter.
- **A whole refund or a chargeback meanwhile** stops the return. A refund never sent to store is dropped; one that may have reached store is
  still asked for under its key, because only store knows whether it took it, and store refuses a new one. If that refund was made, the return
  is `refunded`.
- **A deleted user.** A refund asked for finishes, and one can still be asked for, both without a text.

**Upgrade order.** First every store process, so that each outcome has its event; then the refund events at the payment provider
([store-stripe](store-stripe.md)); then every shipping process; and only then is the first return refunded. With an older store a press waits
and is refused nothing. An older shipping process that starts again after a newer one puts back its own `shipping.stop_open_returns`, which leaves
`refund_asked` alone; the worker of a newer one stops such a return at its next call.

### Stock

An ERP-fed product's level comes only through `CatalogFeed::set_stock`; a sale is counted as committed until the ERP's
level includes it. From Odoo the level is `floor(max(0, min(free_qty, virtual_available)))` (`modules/erp/src/odoo/mod.rs:128-130`). A paid order whose product level is below its committed paid lines stays `paid` and gets
`out_of_stock`: the operator refunds it in the Orders admin page, or sets `STORE_AUTO_REFUND_AFTER` so the store
requests the refund after that many hours on the `store-reconcile` schedule. That refund skips an order whose customer
chose to wait (**What the customer chooses**).

### Price lists

A feeder gives the store its price lists for companies through the wire-only `PriceLists` (`modules/store/src/price_lists.rs`).
`erp` feeds them, and the calls under **The prices of a company** read them. The rest is in [the plan](../plans/2026-12-24-1930-company-prices-plan.md). A list has a source, a
reference, a name and a currency; a row is a product, a least quantity and a gross price.

- **A run** is any number of `put_price_lists` calls and one `finish_price_run`. The feeder numbers its runs upwards. The rows of a run
  count only once it is finished, all at once; a run that breaks off changes nothing, and the next run deletes what it left.
- **`closed`** answers a call of a run that a newer one has overtaken, and rows that come after their run was finished.
- **A list no longer named** by the finished run is gone, so a run finished without any list takes them all away.
- **A row for an unknown product** is left out and comes with a later run. Of two rows of one product and least quantity the lower price counts.
- A reader takes `store.price_feeds.finished_run` and the rows of that run in one statement.

### The prices of a company

`store.company_price_lists` names the list of a company by its source and reference. The operator writes it on the admin's
Price lists page (`modules/store/src/admin_price_lists.rs`): gives a list by the company's NIP, changes or removes it from the
company's row. A list in another currency than the offers can be given and prices nothing; the page says so. The checkout and two calls take a
`company_id` and need a signed-in user who may buy for it (`modules/store/src/company_prices.rs`, `modules/store/src/company_quote.rs`):
`POST /store/company/prices` (`store.companyPrices`) answers up to 100 products with their breaks, and `POST /store/company/quote`
(`store.quoteCompanyCart`) what a cart costs, both with the net amounts.

- **The price** of a product is the lowest of the public one and of every row of the list, in the currency of the offer, whose least
  quantity all its pieces in the cart reach (`price_company_cart` in `modules/store/src/cart_rule.rs`). When the total would be below
  `STORE_SMALLEST_PAYABLE`, the public prices count for the whole cart. The delivery is free from its amount at the prices that count.
- **No product set and no code** applies; a code is in `refusal` as `code_not_for_company`.
- **`obstacle`** with `company_vat_unknown` names the lines, and the delivery when it costs something, that have no known VAT rate: such
  a cart cannot be ordered for a company. With `company_over_limit` it carries the buyer's `limit` (`amount` in minor units, `currency`): the
  net total of the VAT breakdown, with the delivery once a method is chosen, is above it, or the cart is in another currency. An unknown VAT
  rate is told first. The checkout judges by the same `judge` (`modules/store/src/company_obstacle.rs`).
- **Refusals** start with a word, as those of the checkout: `company_not_allowed` (403) alike for a stranger, a company that is off and
  one that does not exist, and `company_no_answer` (503) when `companies` gave no answer within 8 s. A quote without a company never asks it.
- **The checkout.** `POST /store/checkout` with `company_id` prices the locked products by the same `price_company_cart`
  (`modules/store/src/company_checkout.rs`) and writes the order with its company in one transaction. It needs `shown_total`
  (400, `shown_total_missing`). A code is a 409 with `code_not_for_company`, a line or a paid delivery without a known VAT rate a 409 with
  `company_vat_unknown`, an order over the limit the buyer has at that moment a 409 whose message starts with
  `company_over_limit: <amount> <currency>: `. A key that has its order answers it without asking `companies`, also after the buyer was removed; the
  same key with another company, or once with and once without one, is a 409 (`key_used`). Otherwise `companies` is asked before the
  transaction opens, and `company_no_answer` then means that this request made no order: repeat it under the same key.
- **The live shop** (`UILayout/shop/src/live/company.ts`, `UILayout/shop/src/live/companyPrices.ts`) sends the chosen company with the quote and the checkout. It keeps
  the checkout's key after `company_not_allowed` and `company_no_answer`, and begins no payment of an order whose answer lacks the chosen company.

### The people of a company

A manager changes the others of their company (`modules/companies/src/manager.rs`); every call of this table answers 204:

| Call | Operation |
|---|---|
| `PUT /companies/{id}/people/{user_id}/role` with `role` | `companies.setPersonRole` |
| `PUT /companies/{id}/people/{user_id}/name` with `name`; an empty one takes it away | `companies.setPersonName` |
| `PUT /companies/{id}/people/{user_id}/limit` with `limit` (`amount` in minor units, `currency`) | `companies.setPersonLimit` |
| `DELETE /companies/{id}/people/{user_id}/limit` | `companies.clearPersonLimit` |
| `DELETE /companies/{id}/people/{user_id}` | `companies.removePerson` |

- **Refusals** start with a word: `not_a_manager` (403), `own_person` (403), `no_person` (404) and `limit_only_for_buyer` (409).
  A company the caller is not in, one that is off and one that does not exist are one 404 without a word.
- **Invitations** (`modules/companies/src/invitations.rs`) are made, read and withdrawn by managers only:

  | Call | Operation |
  |---|---|
  | `GET /companies/{id}/invitations`: the open ones, and `can_invite` | `companies.companyInvitations` |
  | `POST /companies/{id}/invitations` with `name`, `email`, `role` and optional `order_limit` (a buyer's) and `language` (`en`, the default, or `pl`); answers 201 with the invitation | `companies.invitePerson` |
  | `DELETE /companies/{id}/invitations/{invitation_id}`; answers 204 | `companies.withdrawInvitation` |

  One is valid for 7 days. A new one to the same address replaces the open one, which keeps its id. The mail (`mail.send_requested`, kind
  `company-invitation`) links to `<COMPANIES_SHOP_BASE_URL>#/invitation?token=<43 characters>`; the table has only the token's digest, and the
  mail itself stays in the event log and the outbox. The page behind the link does not exist yet.
- **Accepting one** (`modules/companies/src/accepting.rs`). Both calls take the `token` in the body, since paths are logged:

  | Call | Operation |
  |---|---|
  | `POST /companies/invitations/look`, without a sign-in; answers `company_name`, `role` and `expires_at`, never the invited address or name | `companies.lookAtInvitation` |
  | `POST /companies/invitations/accept`; answers `company_id`, `company_name`, `role` and `joined` | `companies.acceptInvitation` |

  The account needs the invited address as its verified contact email, and the sender must still manage the company. Somebody who is in the
  company already keeps their role, name and limit, the invitation ends and `joined` is false; so it is when the account that used the
  invitation asks again. `no_invitation` (404) stands alike for one that was used, replaced or withdrawn or ran out, a sender who is no manager any more, a company
  that is off and an unknown token. `email_not_verified` (403), `other_email_invited` (403), `too_many_companies` (409, 50 per account),
  `company_full` (409) and a 503, when `accounts` gave no answer within 8 s, leave the invitation open.
- **Refusals of an invitation:** `no_invitation` (404), `company_full` (409, 200 people and open invitations together), `too_many_invitations`
  (409, 20 a day per company), `invitation_mails_spent` (409, the hourly limit of the installation, `companies_invitation_mail_limited_total`) and
  `invitations_off` (409, no `COMPANIES_SHOP_BASE_URL`).
- **An address that had 3 of these mails today**, from every company together, gets no more: the manager gets the usual answer, an open
  invitation keeps its token, and `companies_invitation_mail_withheld_total` counts it. Nor does an answer tell whether the address has an
  account or is in the company. Without a module that reads `mail.send_requested` each mail logs an error, adds to
  `companies_invitation_mail_unread_total` and is lost.
- **The limit** is net and per order, and only a buyer has one: a change to another role deletes it. The person sees theirs in
  `GET /companies/memberships`, managers and accountants see it in the list of people, and `CompanyDirectory::company_for_buyer` answers it in
  `Company::order_limit`, which no other answer fills. `store` refuses an order over it (**The prices of a company**). Two orders under it are allowed, also
  when their sum is above it.
- **The operator** (`modules/companies/src/admin_people.rs`) sees every person on the company's page with name, role, limit and since when, adds existing
  accounts with a role and a name, changes role, name and limit, and removes anybody, the last manager too after being told what that means. A company
  without a manager is marked in the list and on its page. A change or a removal of somebody who is not as the operator was shown any more is a conflict
  (`modules/companies/src/operator_people.rs`). The operator invites nobody, and an open invitation takes a place of the 200 when the operator adds.
- Set limits only once every companies, store, admin and gateway process and the page run the version that knows them: an older
  `store` ignores a limit. Name the first manager or accountant only once every companies and admin process does.

- **In the live shop** the page is `/account/company` (`UILayout/shop/src/live/account/CompanyPage.tsx`), and the entry shows only to somebody in a
  company. A refused change says why, and the list and the caller's own role are read again. The currencies offered for a limit are
  those of the delivery methods and the one the limit has now. Managers and accountants find the orders of the company there too, and the
  cart and the checkout tell a buyer over the limit the limit, the net amount and what to do.

### Requests for approval

A buyer whose order is over their limit can ask the managers of the company to approve it (`modules/store/src/company_approvals.rs`). The
buyer sends, revises and withdraws a request, a manager decides, and the buyer then orders and pays what was approved like any other order. In the live shop
the buyer sends, follows and orders requests, and managers decide on the page of the request.

| Call | Operation |
|---|---|
| `POST /store/companies/{company_id}/my-approvals` with `lines`, `idempotency_key`, `delivery_method`, `shown_total` and optional `note`; answers 201 with the request | `store.askCompanyApproval` |
| `POST /store/companies/{company_id}/my-approvals/list` with `cursor` and `limit`: the caller's own, newest first | `store.myCompanyApprovals` |
| `GET /store/companies/{company_id}/my-approvals/{id}`: one of them | `store.myCompanyApproval` |
| `POST /store/companies/{company_id}/my-approvals/{id}/revise` with `seen_state`, `seen_revision` and the fields of the first call: new contents, which wait again | `store.reviseCompanyApproval` |
| `POST /store/companies/{company_id}/my-approvals/{id}/withdraw` with `seen_state` and `seen_revision` | `store.withdrawCompanyApproval` |
| `POST /store/companies/{company_id}/approvals/list` with `cursor`, `limit` and optional `state`: those of everybody in the company, newest first | `store.companyApprovals` |
| `GET /store/companies/{company_id}/waiting-approvals`: how many wait, as `count` | `store.waitingCompanyApprovals` |
| `GET /store/companies/{company_id}/approvals/{id}`: one of them | `store.companyApproval` |
| `POST /store/companies/{company_id}/approvals/{id}/decide` with `verdict` (`approved`, `rejected`, `changes_wanted`), `seen_revision` and `comment` | `store.decideCompanyApproval` |

- **What it keeps.** The lines with title, quantity and price, the delivery, the net and gross total, the limit of that moment and the note
  (1000 bytes). No address, phone or email. It holds no goods, and stock is not looked at.
- **Refusals** are those of the checkout, from the same code (`modules/store/src/cart_products.rs`, `modules/store/src/company_checkout.rs`), but for
  the limit and the stock. Two are its own: `company_approval_not_needed` (409) for a cart the caller may order, and `company_approvals_full` (409)
  from the eleventh open request of a buyer for a company. A key used with other contents is `key_used` (409).
- **How it stands** is `waiting`, `changes_wanted`, `approved`, `ordered`, `rejected`, `withdrawn` or `expired`. A request waits 14 days. Running out is read from the
  time (`store.company_approval_standing`), and an approval counts as ordered while an order made with it is not cancelled.
- **Changes by the buyer.** A request that is `waiting` or `changes_wanted` takes a new revision, and one that is `approved` can also be withdrawn. Both count
  only from the state and the revision the buyer saw; else the answer is `company_approval_changed` (409) with the state and revision of now after the word.
- **Deciding** (`modules/store/src/company_approval_decisions.rs`). Only a manager, asked from `companies` right before the write, and never about their own
  request (`company_approval_own`, 403). A verdict but an approval needs a `comment` (1000 bytes). It counts only for a request that waits at `seen_revision`,
  judged once the request is locked; else the answer is `company_approval_changed`. The same verdict and comment of the same manager again answers the request and sends no second event; the first
  one sends the event below in its transaction. An approval is
  good for 7 days, and the buyer has 14 days to send what a manager wants changed.
- **Ordering with it** (`modules/store/src/company_approval_fit.rs`). `POST /store/company/quote` and `POST /store/checkout` take an optional `approval_id`. The limit
  does not count while the request is approved, has not run out, has no order that is not cancelled, has the same products, quantities, delivery method and
  currency, and neither the gross nor the net total is higher now. A lower limit since then changes nothing. Everything else is checked as without it.
  - The quote answers `approval`: empty when it fits, else a `reason` with the `lines` and `missing` products that differ or the `order_id` made with it. The
    checkout refuses with the same word (409): `company_approval_unknown`, `_not_approved`, `_expired`, `_used`, `_other_lines`, `_other_delivery` or
    `_higher_total`. It does so also for a cart within the limit, so no other order is made unnoticed; without `approval_id` that cart is ordered as usual.
  - An order made with it names it in `approval_id`, also when it is under the limit, and the idempotency key names it too. One approval has one order at a
    time: the next one is possible once that is cancelled without a payment. A payment that comes after that goes to the operator (`paid_after_cancel`).
  - The live shop orders a request on pages of its own, `#/checkout/request/{company_id}/{id}`, which take the lines from the request and leave the stored cart
    as it is (`UILayout/shop/src/live/requestOrder.ts`). Other lines or another delivery there are ordered without `approval_id`, or asked about anew.
  - The checkout locks the products and then the request, a late payment locks the products too, so each sees what the other did.
- **Who reads.** Managers and accountants read all requests of the company with `decision.decided_by`; everybody else gets `company_approvals_not_allowed` (403),
  whether the company exists or not.
- **What goes** (`modules/store/src/company_approval_purge.rs`). `user.deleted` (`store.user-deleted.v1`) withdraws the open requests of the account, empties the notes and
  comments it wrote, empties the texts of the extras in its orders and leaves its id in `store.purged_users`, after which it sends and decides nothing. The `store-reservations` fire empties the notes and
  comments of requests that ended 90 days ago, 256 requests at a time. An emptied text is stored as `''` and read as none; a repeated key with an emptied note
  still answers its request.
- **Event.** `store.company_approval_changed` with the ids, the revision and the state, in the transaction that stores a first or a new revision. A repeated key
  and a withdrawal send none. `audit` listens, and `companies` keeps a mail to be sent (`modules/companies/src/approval_jobs.rs`, a row of
  `companies.approval_mails` per person): to every manager but the buyer when a request waits, to the buyer when it was decided, if they are in the company.
  Their text (`modules/companies/src/approval_mail.rs`) names the company and links to `#/account/company/{company_id}/requests/{id}`.
- **Sending these mails** (`modules/companies/src/approval_sending.rs`, kind `company-approval`). A worker in every process that hosts `companies` takes them one by
  one and asks `accounts` for the address. Right before the hand-over it looks again: a company that is off, a person who left it, and one who is no manager
  any more when a request waits get nothing (`ended_as` `void`). Whether the request still stands is not looked at, so the mail says to see how it stands.
  - Without a verified address the mail is tried again after pauses from a minute to 6 hours, with `accounts` away from a minute to 15 minutes. After 3 days it is `void`.
    The 3 days count from when `companies` read the event, which has no time of its own: an event read late is mailed late.
  - `COMPANIES_APPROVAL_MAILS_PER_HOUR` is for the whole installation; over it the mails wait, and `companies_approval_mail_limited_total` counts the hour. A
    person gets 20 a day about one company; the next ones are dropped (`dropped`) and counted in `companies_approval_mail_dropped_total`. Invitations have limits of their own.
  - Without `COMPANIES_SHOP_BASE_URL` none goes out, and those of the last 3 days go once it is set. Without a module that reads `mail.send_requested` each mail logs an error,
    adds to `companies_approval_mail_unread_total` and is lost.
- The buyer's answer never says who decided (`decision.decided_by` is absent).
- `companies` is asked at every call, a repeated key included: somebody who may not buy for the company any more gets `company_not_allowed` (403)
  also for their own requests, and `company_no_answer` (503) means that it is not known now.
- **Tables.** `store.company_approvals` has the state, `store.company_approval_revisions` with `store.company_approval_lines` each content that was sent with its key
  and what was decided about it, and `store.company_approval_orders` the orders made with a request.

### The company of an order

- `store.order_companies` keeps the company's id, name, VAT number and address as they were when the order was made
  (`modules/store/src/order_company.rs`). `Order::company` answers them to the buyer and to `Orders::find_order`, and the lines and the
  delivery then have their net amounts.
- `erp` keeps the `company_id` of `store.order_paid` in `erp.order_job_companies` and asks `find_order` for the rest when it makes the
  sales order. An error, an unknown order and an order without that very company all make the job wait and ask again, so the order is
  never sold as a private one (`told_by_store` in `modules/erp/src/worker.rs`). A private order asks nothing.
- The fake ERP keeps the company in `erp.fake_sales_order_companies` and shows it in "Fake ERP: sales orders". The Odoo adapter cannot
  write a company yet: the job parks, says so, and Odoo gets nothing.
- The admin's Orders page shows the company under the buyer, and the net amount and the VAT of every order whose rates are known under
  its total. Refunds and returns of such an order work on the gross prices it paid, as for a private one.
- The company on the order and at the ERP stays when the buyer's account is deleted.
- **Who sees it.** `POST /store/companies/{company_id}/orders/list` (`store.companyOrders`, pages, newest first) and
  `GET /store/companies/{company_id}/orders/{id}` (`store.companyOrder`) answer the managers and accountants of the company
  (`modules/store/src/company_orders.rs`): number, time, state, the id of who made it, lines, net, VAT and gross amounts and what was
  refunded; no address, phone, email or payment. `companies` is asked for the role at every call, before a connection is taken.
  Anybody else, a buyer included, gets a 403 with `company_orders_not_allowed`, alike for a company that is off or does not exist, and
  `company_no_answer` (503) means that the role is not known now. Paying, cancelling and returning stay with the person who made it.
- An older `store`, gateway or `erp` takes such an order for a private one, so every process runs this version before the first company is made.

### Product families

A feeder can put products of its source in one group: they are one family, and the values on up to three axes (size, wood,
finish) tell them apart. The fields are optional on `ProductDecl` (`api/store/api/src/families.rs`) and are written in the
transaction that upserts the product (`modules/store/src/families.rs`). A declaration replaces the earlier one: without a
group the product leaves its family, without a category, VAT rate or texts those are cleared. Retiring keeps the
membership. A family is keyed by source and group reference and its row is never deleted, so its id survives a group that
empties.

| Field | Limit (bytes, per language where it has two) | Constant in `storeapi` |
|---|---|---|
| Group reference, name | 128, 200 | `MAX_GROUP_REF_BYTES`, `MAX_GROUP_NAME_BYTES` |
| Axes per product | 3 | `MAX_PRODUCT_AXES` |
| Axis, value | 32, 48 | `MAX_AXIS_BYTES`, `MAX_AXIS_VALUE_BYTES` |
| Axis label, value label | 48 | `MAX_AXIS_LABEL_BYTES` |
| Category reference, name | 64, 80 | `MAX_CATEGORY_REF_BYTES`, `MAX_CATEGORY_NAME_BYTES` |
| Title, description in `texts` | 200, 600 | `MAX_LOCAL_TITLE_BYTES`, `MAX_LOCAL_DESCRIPTION_BYTES` |
| VAT rate | 10000 basis points | `MAX_VAT_RATE_BP` |
| Products per group | 100 | `MAX_FAMILY_VARIANTS` |

One product that breaks a rule makes the whole `upsert_products` call `Invalid`, so a feeder checks before it sends:

- A present text, reference or label is not empty and has no control character. Only the description in `texts` may hold
  newlines and tabs; a carriage return is refused there too. The older `title`, `description` and `external_ref` refuse
  only a NUL byte.
- Axis values need a group, and no axis appears twice on one product.
- No two products of one group have the same axis values, whatever the order of the axes; having none counts as a value.

The limits keep a call of 500 products with every field full under the edge's 16 MiB frame, so raising one needs that
test (`modules/store/src/families_tests.rs`) to stay green.

Across calls the incoming product wins: a stored product that holds the same axis values leaves the family until it is
declared again. A family that grows past 100 drops products the call does not name, retired ones first, then the longest
undeclared. When products of one call name a group or a category differently, the last one counts.

An operator writes the shop's own words on Shop → Products & offers, in "Families and shop texts" (role operator or admin;
`modules/store/src/shop_texts.rs`, table `store.shop_texts`). No feed call writes them, and both reads below show them over the
feed's. An empty field shows the feed's text in its language, or else the text in the other language. The feed's text of no
stated language shows only while both languages are empty; the form's empty name and description fields say which of these applies.

| Text | Limit (bytes, per language) |
|---|---|
| Name, tagline, badge | 200, 200, 40 |
| Description, care | 4000; newlines and tabs allowed |
| Tags | 12 of 40 |
| Specs | 24 lines, label 60, value 120; the form takes 4096 bytes in all |

- Texts are kept under the family's id, or under the product's while it stands alone. A family without texts of its own shows
  those of the member with the lowest product id that has some and lends them.
- **An unreleased member lends nothing**: not while its sale starts in the future, nor while it is switched off. One that is
  sold out, past the end of its sale or retired by the ERP still lends, so the family keeps its words. Retiring a product
  that lent nothing does not make it lend. Lent texts are the only thing of a group's off-sale variant a family read shows.
  The form names a member whose texts are held back, and until when.
- When the product leaves, its own texts show again. Editing the family writes the family's row, never the product's.
- Emptying every field of a family also turns down the texts its members lend then. A member that joins or is released
  later, or whose texts were edited since, still brings its own.
- Two operators at once: the save names the revision its form was opened at. The second one is refused, its form stays on
  screen with what was typed, and nothing of the first is lost.

Two public reads show them, `modules/store/src/family_cards.rs` and `modules/store/src/family_reads.rs`. The first is one statement
while nothing is asked beside a page and two otherwise (**Listing: filters, order, search**), the second always one:

- `POST /store/families/list` answers cards, paged by family id (a product in no group is a family of one under its own
  id). A card has no long text: name, tagline, badge, category, `rating`, and each variant's axis values, price, stock, VAT
  rate and reduction. Each variant also has its `code` (the feeder's `external_ref`), its own `title` and `titles`, and the labels of its
  axis values. An older store leaves these out, and so do the last cards of an answer in which they would take more than an eighth of
  the internal edge's frame (`modules/store/src/card_words.rs`).
- `GET /store/families/{id}` takes a family id or the id of any of its products, so a product link keeps working when the
  product joins a group. The answer's `id` is the family's; the caller finds its own product id among `variants`.

The page of a family also gets `sets` (`modules/store/src/family_sets.rs`, read in the same statement): at most three product sets in
force, the highest percentage first and then by id, that can be bought whole now with a product of this family. It is absent when
there is none and from an older store.

- A set has `id`, `name`, `text`, `percent`, `currency` and `parts`; a part has the `products` on sale and in stock that fill it, and
  nothing tells of the set's others. Each product has `product_id`, the `family_id`, `name` and `names` of its own family, `axes` with
  their labels, its own first picture as `image`, `available`, `price` alone and `set_price` in the set.
- Every product of a part has its own two prices, whichever is chosen for the other parts; a choice costs the sum of its products.
- An order takes one source and one currency, so a set is answered in one pair of them. When it could be bought in several, it is that
  of the family's product with the lowest id.
- A set of which the family's own products cannot be bought now is left out, though another product could fill their part. So is one
  that would take nothing off.
- The quote decides what a cart costs: its other sets, a code and the smallest payable total are not judged here.
- The live product page (`UILayout/shop/src/live/SetOffers.tsx`) shows a card for each set. The part that holds the viewed product
  follows the variant of the page, a part with several products gets a choice, and one press puts one more piece of every part in
  the cart, or nothing when one does not fit.

`POST /store/families/cards` (`store.familyCards`, no user) is for a page that keeps product ids, such as a list of wishes. It takes
up to 50 `product_ids` and answers each family of theirs once, in family id order: `product_ids`, those of the asked ones that are
in it, and `card`, the listing's card. Unlike the listing it keeps a family with nothing on sale, with a name and no variants. An asked
product that is not in `card.variants` is not on sale; an id that is unknown, malformed or a family's is left out. A 404 is a gateway
or store that does not know the call yet, never an answer about a product.

`POST /store/products/by-code` (`store.productsByCode`, no user, `modules/store/src/codes.rs`) finds products on sale by the code the
ERP gave them. It takes up to 50 `codes` and answers one entry for each, in the order asked: `products`, at most five, by source and then
by code, and `more` when others fit too.

- ASCII letters match in either case and spaces around a code do not count, so one code can fit products of two sources, or of one source
  that tells the cases apart.
- No `products` means that nothing on sale has the code. The answer does not tell whether something ever had it, and an empty or an
  over-long code gets the same one.
- A product has `product_id`, `source`, `code`, its family's `family_id`, `name` and `names`, its own `title` and `titles`, `axes` with
  their labels, the public gross `price`, `currency`, `available` and, when known, `vat_rate_bp`. The prices of a company come only from
  `store.companyPrices` and `store.quoteCompanyCart`.
- A 404 is a gateway or store that does not know the call yet.

### The list of wishes

A user, a guest too, keeps up to 100 products (`modules/wishes/src/keep.rs`). Products of one family are one wish.

| Call | Does |
|---|---|
| `GET /wishes/mine` | The product ids, newest first. |
| `PUT /wishes/mine/{id}` | Adds the product, on sale or not, and answers the wish that stands for its family: another `product_id` than the one sent means the family was there already. 409 when the list is full, 404 for an unknown product. |
| `DELETE /wishes/mine/{id}` | Removes the product and every other one of its family. |
| `POST /wishes/mine/import` | Adds up to 100 `product_ids` of a list kept in the browser, newest first, and never removes any. `did_not_fit` names those the full list had no room for, which the browser keeps, and `unknown` the ids of no product; the rest is on the list. A repeat changes nothing. |

When two families are joined after a product of each was added, both stay, count as two of the 100 and leave together. A write
asks `store` for the families; while it is away the answer is 503 and nothing changed.

The live shop (`UILayout/shop/src/live/wishes.ts`) keeps a visitor's list, a guest's too, as product ids in the browser and
makes no account for a heart. In a session with a real account it imports that copy, takes out of it what the server
confirmed (the ids of no product too) and keeps what did not fit, with a message. As soon as `/accounts/me` says the account
is real, and before its list is read, the copy is marked with that account's user id, and a heart of that account kept in the
browser is marked too: what is marked is shown to that account only and handed over when its owner signs in again, and a
visitor or another account neither sees nor receives it. What a visitor or a guest hearted carries no mark and goes to whoever
signs in. A press belongs to the user who made it and does nothing once they have left. Against a server or a key without the
list (404 or 403 to reading it) the hearts stay in the browser, a real account's marked; the list page needs `store.familyCards`.

### Product alerts

A user, a guest too, asks for one mail when a product can be bought again (`stock`) or costs less (`price`)
(`modules/wishes/src/alerts.rs`). An alert is about one variant. Without
`WISHES_SHOP_BASE_URL` asking answers 409, `can_ask` is false, no product is read and no mail is sent.

| Call | Does |
|---|---|
| `GET /wishes/alerts` | The open alerts, newest first, and `can_ask`, false in a shop that takes none. |
| `POST /wishes/alerts` | Takes `product_id`, `kind` and, for `price`, an optional `target` in minor units below the price now; without one any price below the one now counts. The price now is the store's. |
| `DELETE /wishes/alerts/{id}` | Stops one alert; 204 also when it is not the caller's. |
| `POST /wishes/alerts/stop` | Needs no user: takes the `token` of the stop link in an alert mail and stops every open alert of its user. |

- **One per product and kind.** The same alert asked for twice is one, with its first price. A price alert with another
  `target`, or asked for after the product's currency changed, takes the place of the open one under a new id. After its mail an alert asked for again is a new one.
- **Noticing** (`modules/wishes/src/notice.rs`). A pass runs every 5 seconds in each process that hosts `wishes` and asks
  `store.checkProducts` at most 4 times for 50 products. A product with a waiting alert is read every
  `WISHES_ALERT_READ_SECONDS`, the longest due first. It counts as back when two reads that far apart, and every answered one
  between them, could sell it. Then its stock alerts are met, and its price alerts whose `target` the price reached or, without
  one, whose price at asking it is below. A met alert gets one row in `wishes.alert_mails` and stays open until its mail.
  An answer that does not come, or leaves the product out, changes nothing.
- **Sending** (`modules/wishes/src/sending.rs`). A pass every 5 seconds takes at most 20 met alerts, the longest due first and of those
  noticed together the oldest. It asks `store` for the product again: when the alert is not met any more it waits on, and a product
  that is gone needs two good reads again. Then it asks `accounts` for the address (`Contacts::contact_of`) and `store` for
  the product's family (`Storefront::get_family`), for its names; without an answer the mail goes all the same. In one transaction under the user's
  lock it requests the mail (`mail.send_requested`, key `wishes-alert-<id>`), ends the alert (`ended_as` `mailed`) and keeps the
  digest of the stop token. An alert stopped before that sends nothing.
- **What waits.** A user without a verified address, or a product `store` does not know: tried again after pauses that double from a
  minute to 6 hours, so an address verified later is enough. `store` or `accounts` away, one too old to know the call too: from a minute to
  15 minutes. `wishes.alert_mails.last_error` has the reason, never an address.
- **The hourly limit.** All processes together send `WISHES_ALERT_MAILS_PER_HOUR` alert mails in an hour that starts with its first mail
  (`wishes.mail_quota`). Only a mail handed over counts. Over it the rest keep their place; it logs a warning and adds to
  `wishes_alert_mail_limited_total`. Without a module that reads `mail.send_requested` each mail logs an error, adds to
  `wishes_alert_mail_unread_total` and is lost.
- **Turning the mails off.** `WISHES_ALERT_MAILS=off` in every process that hosts `wishes`: alerts are still taken and noticed, and once it
  is on again those still met are mailed.
- **In the admin.** The Shop → Alerts page (`modules/wishes/src/admin.rs`) shows the open alerts per product, the two kinds
  apart, the met alerts that wait for their mail counted by why they wait, the mails of the limit's current hour and in total, and
  whether mails are on and the shop's address is set. It names no user and changes nothing. The total counts the alerts that
  are kept, so those of a deleted user leave it with the purge.
- **The mail** is in the language of the user's profile, English when none is chosen. It names the product as its page does in that language, a
  variant with its values on the family's axes, and by its title when the shop has no name in that language or does not
  answer; then its price when sent, "while stock
  lasts", `<shop>/#/product/<product id>` and the stop link, and no earlier price and no reduction (`modules/wishes/src/mail_text.rs`).
- **The stop link** is `<shop>/#/stop-alerts?token=<token>`. Its page takes the token out of the address and posts it to
  `/wishes/alerts/stop` when the customer presses the button.
- **Ends without a mail.** After `WISHES_ALERT_DAYS` (`ended_as` `expired`), and a price alert when the product's currency is
  no longer that of its price (`currency`); the user may ask again.
- **Refusals.** 409: a stock alert while the product can be bought and none is open, 50 open alerts, a shop that takes none. 400: a wrong
  `target` or no `kind`. 404: an unknown product. 503: `store` is away, nothing changed.
- **In the live shop** (`UILayout/shop/src/live/alerts.ts`). The product page asks (stock only for a sold-out variant, a price
  with an optional target) and leads a visitor to sign in, making no guest account. `/account/alerts` lists and removes the
  open ones, and `/stop-alerts` is the page of the stop link. A user without a verified address is told that no mail comes
  before. With `can_ask` false, or a 404 or 403 to reading them, the asking is hidden.
- **The address.** Asking does not check for a verified contact email. A page reads `contact_email_verified_at` from
  `GET /accounts/customer-profile`, as the profile page does.
- **The stop token** is 32 random bytes, 43 characters in base64url. `wishes.stop_tokens` holds only its SHA-256. It works for 365 days,
  also after its alert ended and more than once. The page takes it from the URL fragment and posts it in the body; a GET changes
  nothing. A wrong or old token and one of a deleted user get the same 404. The front's limit per client address
  (`RATE_LIMIT_RPS`) holds for it as for every public call.

The store decides what is on sale: an active offer whose window holds the database clock, on a product not retired. A
variant off sale is not in `variants`; a sold-out one is, with stock 0. A family with nothing on sale is not listed.

A caller that opened a product link tells the cases apart so:

- 404: the id is unknown or malformed.
- The id is in `variants`: that variant is on sale.
- The id is neither the answer's `id` nor in `variants`: the product exists and is not on sale; the family's others are.
- `variants` is empty: nothing of the family is on sale. The name is still answered, so an old order's link can say so.

None of these answers gives anything of a group's variant that is off sale (id, axis values, texts, category, VAT rate, media): the
browser key is public, and `GET /store/products/{id}` shows an unreleased product to whoever holds its id.

`name` has no stated language. `names` and `description` per language come from the feed only for a product standing alone:
a group's variants carry their own `texts`, and none of them speaks for the group. A family's category is that of its first
variant on sale that has one, in product id order. Its card's `image` is the first picture of the first such variant that has
one; `GET /store/families/{id}` gives every variant's whole `media` list.

### Listing: filters, order, search

`POST /store/families/list` takes four optional fields beside `cursor` and `limit`; a request without them is the plain listing
in id order. The contract is `api/store/api/src/listing.rs`, the caps are its constants.

- **`filter`**: `categories` (source and reference), `currency`, `price_min` and `price_max` (they need the currency),
  `in_stock`, `axes`, `stars_min` (1 to 5). One variant must satisfy all but the category and the stars, which are the card's.
  Values of one axis are alternatives, axes add up; at most 100 values in all.
- **`sort`**: `price_asc`, `price_desc` or `rating`. By price currencies always go by code, and a family stands once, by the
  lowest price among its matching variants in stock, or among the sold-out ones when none is in stock. By rating the highest
  average comes first, of equal ones the family with more reviews, then the id; families without a review come last.
- **`query`**: at most 200 bytes and 10 words. Each word must start a word of the family: a name it shows or the feed gave it,
  its category, or a variant's title, axis or value, in either language. Words only a variant has must meet on one variant that also
  passes the filter. Case and accents do not matter (`noz` finds "Nóż"), and any character that is no letter or digit only parts
  words. Without a `sort` the families whose name holds every word come first. Word forms are not known: "noże" does not find "nóż".
- **`facets`**: `true` adds the total and, for the whole listing, the number of families per category and axis value, those in
  stock, the price range per currency, and how many have at least 5, 4, 3, 2 and 1 stars. A facet ignores its own filter and respects the others and the query. Each list
  holds at most 200 entries: the ones the filter names, then those of the most families.

The answer marks a card's variants that do not match with `filtered_out`. When the query finds nothing even without the
filter, `suggestion` may hold a close query that does find something. Nothing of a variant that is off sale enters a match, a
count, a price range or a suggestion, except its reviews, which count for the family.

The cursor of the plain listing is the last family's id, with or without `facets`. Any other holds a digest of the filter, sort and
query and the last family's place, so a cursor from another question is `Invalid`. While nothing changes, a walk gives each family once.
A family whose price or rating changes during a walk in that order can come twice or not at all; the others still come once.

**Stars.** A card's `rating` is the number of public reviews of all products of the family, off sale and retired ones included,
and their average in hundredths, the set and the rounding of the product page; without a review it is absent. `stars_min`
compares that rounded average. The numbers come from `store.review_totals` (`modules/store/src/ratings.rs`): the newest totals
`opinions.totals_changed` told of each product, by revision, so late and repeated events change nothing. They are added up per
family on every read, so a product that changes family takes its stars along, and totals of a product `store` does not know yet
wait for it. The topic is read from its beginning, so nothing has to be filled by hand. The listing can be some seconds behind
the product page, which asks `opinions`. While the subscription is paused the listing keeps its last totals.

**Upgrade order for the stars.** First every `store` process, then every gateway, then the page. An older process ignores
`stars_min`, so the listing would come back unfiltered, refuses the `rating` order as a malformed request, and leaves
`rating` and the star counts out of the answer. The operations of reviews themselves join a live role only once `opinions` and
the gateways run (**The storefront key**).

How it works (`modules/store/src/listing_read.rs`): one statement reads every variant on sale, plain code filters, sorts, counts and
matches off the async threads, and a second statement adds the names, picture and category of the page's families. A card's
price, stock, reduction and stars are therefore of one moment. A variant that joins a family between the two shows on the next request; a
family with nothing left on sale is dropped from the page. Words are split and folded in `modules/store/src/search.rs`, for the
query and the texts alike. At most three such requests are read at once in a process, one with a pool of two; one that waits
over a second is `Unavailable`. The design is for up to 10,000 variants on sale; above that the store logs a warning.

**Its time grows with committed order lines.** Stock is the level minus live reservations minus the committed lines, summed
in every listing over the index `order_lines_committed_quantity_idx`. Those are paid orders the ERP has not counted yet, not
the order history: `set_stock` releases a line when it reports the order as reflected, a refund releases it, and an `own`
product never has one. If the ERP stops reflecting orders, they pile up: with 300,000 committed lines the statement
over the variants alone went from about 17 to 70 ms for 3,000 products, and from about 60 to 125-200 ms for 9,000. The cure is the ERP sync. If so many must ever be normal, the way out is a
table of committed totals per product, kept in the transactions that set and release the lines; it needs a one-time fill.

### Delivery methods

An operator keeps them on Shop → Delivery methods (role operator or admin; `modules/store/src/admin_delivery.rs`), in the table
`store.delivery_methods` (`modules/store/src/delivery.rs`). The store checks every rule itself, not only the form.

| Setting | Rule |
|---|---|
| Key | 1 to 32 lowercase letters, digits and hyphens, not starting with a hyphen; it never changes |
| Kind | `courier` (the customer's address) or `locker` (a parcel locker the customer picks); chosen when the method is made, it never changes |
| Name (Polish), name (English) | both required, 80 bytes each |
| Price, currency | minor units, tax included, 0 to 1,000,000,000; an ISO 4217 code |
| VAT rate | optional, basis points of the price, 0 to 10000; empty is not known, 0 is known (**VAT**) |
| Free from | optional, minor units, at least 1; empty is never free |
| Estimated days | 0 to 90, counted from the payment |
| ERP product | 128 bytes: the reference of the ERP product the delivery is sold as. A method with a price above zero is not switched on without one. While a method names it, on or off, the shop does not show or sell it as goods. No public read answers it |
| On | a new method starts switched off |

- **Do not switch on the first method before every store and erp process runs the release that puts the delivery price into the ERP
  order** (step 4 of [the cart and checkout plan](../plans/2026-12-22-1605-cart-checkout-plan.md)). An older process would send the ERP
  an order without the delivery the customer paid for.
- **Kind.** `store.delivery_method_kinds` keeps it by the method's key; no row means a courier. An order keeps the kind its method had when
  the order was made in `store.order_delivery_kinds`; no row, as for every order of an older store, means a courier. A method and an order's `delivery` carry
  it as the optional `kind` (`DELIVERY_KIND_LOCKER`), left out for a courier. The price, the free delivery and the quote do not depend on it.
  A word this version does not know is never read as a courier: the method is not listed and a checkout that names it is a 409, the admin
  shows the word as a warning, and an order answers the word as it is.
- **Days.** An order keeps the estimated days its method had when the order was made in `store.order_delivery_days`; its `delivery` carries them as
  the optional `estimated_days`, counted from `paid_at`. An order made by an older store has none, and the page then shows no estimate of the shop.
- **Before a locker method is switched on** every store, shipping and gateway process and the shop page must run this version, and lockers must be
  searchable. An older store would keep the order as one by courier.
- From the first method that is on in a currency, a checkout in it must name one. A caller that sends none is refused from then on.
- **Checkout.** `POST /store/checkout` takes the method's key as `delivery_method` and the total the page showed as `shown_total`, both
  optional. The method is read in the transaction that makes the order; its key, names, price for this order and ERP product are kept in
  `store.order_deliveries` (`modules/store/src/order_delivery.rs`), so a later edit changes no order. `orders.total` is the lines plus
  that price: what the provider charges, a payment must match and a refund returns.
- **Refusals.** Nothing is reserved when `shown_total` differs from the order's total (409, `total_changed`), or the method is missing or in another
  currency (400), unknown (404) or off (409). The same key with other lines or another method is a 409 (`key_used`); the same request again answers
  its order, whatever `shown_total` it carries and whatever changed since.
- `store.order_paid` carries the delivery as the optional `delivery`: key, Polish name as `title`, price and ERP product. It is `null`
  for an order without a method, as `erp_ref` is for a method without an ERP product. An order for a company adds `company_id` and never
  the company's name or number.
- A method is switched off, never deleted, and the store holds at most 50.
- **VAT.** Prices are gross; net and VAT are counted from them (`modules/store/src/vat.rs`). The gross amounts of one rate are summed over the
  whole document, the net is that sum divided by one plus the rate, rounded half up, and the VAT is the difference. The quote and the order
  answer it as the optional `vat`: `net`, `vat`, `gross` and the same per rate in `rates`, the highest first. `gross` is the `total`, so a quote
  without a method gives it for the products. It is left out when the rate of a line, or of a delivery that costs something, is not known. A
  line's rate is the product's `vat_rate_bp`, a method's is in `store.delivery_method_vat_rates`. An order keeps its rates in
  `store.order_line_vat_rates` and `store.order_delivery_vat_rates`, so a later change of a rate changes no order; one made before
  these tables has no `vat`. No public read answers the rate of a method.
- A product of the source `erp` that a method or an extra (**Extras**) names, on or off, is not goods: no catalogue read or product check knows
  it and a checkout refuses it as off sale, until none names it (`is_goods!` in `modules/store/src/delivery.rs`).
- `DeliveryMethod::price_for` in `storeapi` is the one rule of free delivery: a sum of the lines equal to the amount or above it
  makes the price 0. The amount is in the method's currency.
- The save names the revision its form was opened at, so the second of two operators is refused. The row keeps who saved it last and
  when; the audit log records each action and its operator, not the values.
- `GET /store/delivery-methods` (`store.listDeliveryMethods`) answers the methods that are on, by currency, price and key: key,
  `names` in both languages, `price`, `currency`, `free_from` when there is one, `estimated_days`, and `kind` unless it is a courier.

### Extras

An extra is something done to a piece of a product for a price, such as an engraving or a gift wrap. It belongs to a line of the cart and is no
product. An operator keeps the extras on Shop → Extras (role operator or admin; `modules/store/src/admin_extras.rs`), in the table
`store.extra_offers` (`modules/store/src/extra_offers.rs`). The shop has none until an operator adds one and switches it on.

**Before an extra is switched on** every store, erp, loyalty and shipping process and the shop page must run this version: an older one does not
count the price of an extra. The page and the switch say so (`SWITCH_WARNING` in `modules/store/src/admin_extras.rs`).

| Setting | Rule |
|---|---|
| Key | as a delivery method's; it never changes |
| Name, description, each Polish and English | required, 80 and 300 bytes |
| Price, currency | for one piece, minor units, tax included, 0 to 1,000,000,000; the extra is for products in this currency |
| VAT rate | required, basis points, 0 to 10000 |
| ERP product | 128 bytes: the reference of the ERP product the extra is sold as. Required, for a free extra too, while the shop has a product of the source `erp` that is not retired |
| Longest text | optional, 1 to 100: how many characters the customer can write; empty is an extra without a text |
| Takes away the right to return | the piece then comes back only when it is damaged, wrong or not as described |
| Applies to | every product, 1 to 50 categories (`store.extra_offer_categories`; a product that joins one later is covered) or 1 to 500 products (`store.extra_offer_products`) |

- `GET /store/families/{id}` answers in `extras` those that are on, each once with the `product_ids` of the variants it is for, by price and
  key. The rule of what an extra applies to is `extra_applies!` in `modules/store/src/extras_for.rs`. An extra saved without an ERP product is
  not for a product of the source `erp`.
- A cart line asks for up to 10 in its optional `extras` (`key`, `text`). `POST /store/cart/quote` and a checkout without
  a company take them (**A checkout with extras**); a checkout for a company, `POST /store/company/quote` and a request for approval answer any
  of them with a 400 and `extras_not_taken`.
- A save that makes an ERP product on sale that of an extra or a delivery method names in its message the product it hides.
- The save names the revision its form was opened at, so the second of two operators is refused. An extra is switched off, never deleted, and
  the store holds at most 50.

### Before and after the order: product check, payment providers, cancel

- `POST /store/products/check` (`store.checkProducts`, no user) takes up to 50 `product_ids` and answers, in one query, `product_id`,
  `title`, `source`, `price`, `currency`, `on_sale` and `available` of each product it knows, once each and in id order
  (`modules/store/src/product_check.rs`). An unknown or malformed id is left out; a retired product is there with `on_sale` false. It
  holds no stock, so the checkout can still refuse.
- `POST /store/cart/quote` (`store.quoteCart`, no user) takes the `lines` of a cart, an optional promo `code` and an optional
  `delivery_method`, and answers every number the cart shows (`modules/store/src/quote.rs`): per line `list_price`, `unit_price`,
  `list_total` and `total`, then `list_total`, `taken_off`, `products_total`, `delivery` and `total`. It holds and writes nothing and
  knows no account; the stock and the lines' sources are the checkout's to judge.
  - The product sets the cart has whole lower its prices without a code. `sets` then holds each one (`id`, `name`, `percent`, `times`,
    `taken_off`) and every line its `pieces` (`quantity`, `list_price`, `set_price`, `unit_price`, `set`); both are absent when no set
    applies. A line's `unit_price` is the highest of its pieces, its `total` their sum, and `taken_off` of the quote is the code's part
    alone. No set applies when the total with the sets would be below `STORE_SMALLEST_PAYABLE`.
  - What a code does beside a set is one setting, the row of `store.code_with_sets` (`modules/store/src/code_with_sets.rs`, the rule in
    `modules/store/src/cart_rule.rs`). Without a row it is `both`; a word this version does not know fails every quote and checkout.

    | Word | A cart with a set and a code |
    |---|---|
    | `both` | The code's percentage is taken from the prices in the set. |
    | `one_of_them` | The sets alone or the code alone, whichever makes the products cheaper; the sets when equal. |
    | `dearest_piece` | The code lowers one covered piece, that of the highest list price, from its list price; the other pieces keep their price. |
    | `cheapest_piece` | The same for the covered piece of the lowest list price. |
  - The extras of a line are in its `extras` (`key`, `names`, `price` of a piece, `total`, `no_return`) and their sum in `extras_total`, all absent
    without them. No other price of the line or the products counts them, nor do sets, codes and the free delivery; `total`, `vat` (each at its
    own rate) and the smallest payable total do. One that cannot be had is in the line's `refused_extras` with a `reason` and is not counted:

    | `reason` | Meaning |
    |---|---|
    | `extra_not_offered` | There is none with this key, or it is off. |
    | `extra_not_for_product` | It does not apply to the product. |
    | `extra_other_currency` | It is in another currency than the product. |
    | `extra_twice` | The line names it already; the first one counts. |
    | `extra_text_wrong` | The text is too long, has a character that is no letter, digit, space or simple punctuation, or the extra takes none. A missing text is not refused. |
  - A line that is not on sale is not counted; `left_out` has its position. No line on sale, or two currencies, is a 400.
  - `delivery` is measured on the sum at list prices, before the discount. It is absent while a method is still to be chosen. A method
    that is unknown, off or in another currency is a 409.
  - A code that does not apply is in `refusal`, with the prices without it. `reason` is a fixed word of `storeapi`, and `least` the
    amount that is not reached:

    | `reason` | Meaning |
    |---|---|
    | `code_not_valid` | Unknown, off, not started, ended or used up; the answer does not tell which. |
    | `code_other_currency` | Its smallest sum is in another currency than the cart. |
    | `code_no_product` | It is for named products and the cart has none of them. |
    | `code_sum_too_small` | The products it applies to come to less than `least` at list prices. |
    | `code_takes_nothing` | It would take nothing off this cart. |
    | `code_total_too_small` | The total with it, delivery included, would be below `least` (`STORE_SMALLEST_PAYABLE`). Not judged while a method is to be chosen. |
    | `code_sets_cheaper` | By the setting above the cart costs no less with it than with its sets alone. |

  - An older gateway or store answers 404, which the quote itself never does.
- **A checkout with a promo code.** `POST /store/checkout` takes the optional `code`, judges it again and lowers the
  `unit_price` of the lines it applies to (`modules/store/src/orders.rs`, `modules/store/src/order_promo.rs`). `unit_price` is what
  is paid, so the event, the refunds, the returns and the ERP order need no knowledge of the code; free delivery is still
  measured on the list prices.
  - The locks are taken in this order: the products by id, then, after the check of the key, the row of the code. The uses are
    counted under that lock: every order with the code that is not `cancelled`, a pending one past its time included.
  - A refusal's message starts with a fixed word and a colon, and a page reads only the word. A code that does not apply is a
    409 with its word from the table above, or with one of the two that speak of the account: `code_already_used`, and
    `code_held_by_unpaid_order` when cancelling the account's own unpaid order would free the code. The order is never made at the
    full price instead.
  - The other words, for orders without a code too: `total_changed` (409) for a total that is not `shown_total`, `key_used` (409)
    for a used key with other lines, another method, another code or another company, none included, and `shown_total_missing` (400)
    for a request with a code, extras or a company and no `shown_total`, a repeat too.
  - An order made with a code answers `code` (`code`, `percent`, `taken_off`) and a `list_price` on every line, to the customer and
    to other modules (`find_order`). They are absent on every other order and from an older store.
- **A checkout with product sets.** The checkout prices the cart with the function the quote uses (`modules/store/src/cart_rule.rs`) and
  the sets in force, read with the setting in one statement after the products are locked. It takes no lock on a set: `shown_total`
  refuses the order when a price moved, and a caller without it and without a code pays the price in force.
  - One line of the cart whose pieces differ in set or price becomes neighbouring lines of the order. Every reader names a line by its
    `index`, so a refund, a return and the ERP order take each piece at what was paid for it. The stock is reserved for the cart as sent.
  - A repeat is compared with neighbouring lines of one product taken together on both sides, and looks at no set again.
  - The order answers `sets` (`id`, `name`, `percent`, `times`, `taken_off`), and a line in a set its `set` and `price_before_set`. A
    `list_price` stays the price before the code: that in the set. All of it is kept with the order (`modules/store/src/order_sets.rs`), so a
    later change of a set changes no order. A set can be there with 0 taken off, when the code took a piece out of it.
- **A checkout with extras.** `total` is the goods, the extras and the delivery, as in the quote, and `shown_total` is required.
  - What was sold is kept per line of the order in `store.order_line_extras` (`modules/store/src/order_extras.rs`): key, names, price of a piece,
    VAT rate, ERP product, right to return and the text, so a later change of an offer changes no order. The parts of a line that a set or a
    code parted each carry the extras for their own pieces.
  - An extra that cannot be had is a 409 with its word from the table above, and so is one without its text (`extra_text_missing`), which
    a quote does not ask for. No order is made without the extra instead.
  - A repeat is the same request only with the same extras and texts, in any order within a line. The offers are looked at after the search for
    the earlier order, so an extra switched off or priced anew since does not refuse a repeat.
  - A checkout with a text first takes the lock of the purge of deleted accounts, before the products, and is a 403 for a deleted account.
  - The order answers the `extras` of each line by price and then by key (`key`, `names`, `unit_price`, `text`, `no_return`) and their sum in
    `extras_total`, 0 when all were free and absent for an order without extras. `lines_total` stays the goods; `vat` counts each extra at its own rate.
  - The operator's Orders page writes the sum of the extras under the total, and under it each extra with its pieces, its price for them and its text.
  - The live shop compares the extras and texts of the order it gets with those it asked for, by product and pieces (`extrasIgnored` in
    `UILayout/shop/src/live/checkout/attempt.ts`). When they differ, as from an older store that passed over a free extra, it sends no address
    and opens no payment, and offers to cancel the order.
  - `user.deleted` empties the texts (`store.purge_texts_of`): stored as `''`, answered as none. The event of an order paid later still says
    `has_text`, so the ERP order waits instead of leaving without the text. A repeated key then takes any text for that of the order.
- `GET /store/payment-providers` (`store.listPaymentProviders`, no user) answers the names `begin_payment` takes now, such as
  `[{"provider": "stripe"}]`. A provider without its secrets is left out and no reason is given. It needs no user because the
  customer chooses how to pay before "Order and pay" makes a guest. With several store replicas it speaks for the one that answers (SWG-528).
- **Card or BLIK** (`modules/store/src/payment_methods.rs`). A provider that can restrict a session to one method has a switch in
  `store.payment_method_choices`. Without its row, or off, nothing below happens. The fake provider and Stripe can restrict a
  session; what to enable at Stripe first is in [store-stripe](store-stripe.md), Card or BLIK.
  - An operator with the admin role turns it on and off on Shop → Payment providers → Card or BLIK
    (`modules/store/src/admin_methods.rs`). A provider that cannot restrict a session is listed without a switch.
  - Shop → Orders writes "paid by card" or "paid by BLIK" under the payment of an order that has a known method.
  - While it is on, the provider's entry has `methods`: the word (`card`, `blik`) and, where there is one, the currency and the
    smallest and largest total. BLIK is for PLN, 2.00 to 999,999.99.
  - `begin_payment` takes a `method`. It decides again: an unknown word is a 400, a method that is not offered for the order a 409. A
    call without one opens a session without a restriction. The answer names the session's `method`.
  - An open session is given out for its own method and for a call without one.
  - **Another method** closes the open session and opens a new one (`modules/store/src/method_change.rs`), at the same provider only.
    `store` writes a mark in `store.payment_session_closings`, asks the provider to expire the session, then asks how it stands.
    Only the provider's own "expired" replaces it. Otherwise the call is a 409 whose message starts with `session_paid`,
    `session_still_open` or `session_no_answer`, and the session stays the order's.
  - The mark stays until the session is replaced, since an expiry can arrive late. While it is there every call, also one without a
    method, asks the provider first: an expired session is replaced, an open one given out as above. So a crash in between leaves no dead page.
    A session that is recorded although its expiry was already asked for, or although it was already replaced, gets the mark too.
  - When an order is paid and the provider names the paid session, the order's other sessions in `store.payment_session_methods` at
    that provider are queued for expiry.
  - Of two first calls with different methods at once, one session is recorded. The other caller gets a 409, and its session is
    queued for expiry. When an earlier call's answer was lost, the sessions open at the provider are listed two minutes later
    and all but the recorded one are expired.
  - A paid order has `paid_method` when the provider's webhook or status answer told it (`store.payment_methods`). The customer's
    choice is never shown as the way it was paid.
  - **Upgrade every `store` process before the switch is on**: an older one ignores the method.
- `POST /store/orders/{id}/cancel` (`store.cancelOrder`, a user) cancels the caller's `pending` order and answers it. In one
  transaction under the order's lock the order becomes `cancelled`, its reservations are deleted and its recorded provider session is
  queued for expiry (`modules/store/src/orders.rs`). A repeat answers the cancelled order; any other state is a 409, another user's order a 404.
- **A payment and a cancel at once** take turns on the order's lock. After a payment the cancel is a 409. A payment after the cancel
  makes the order `paid` with `paid_after_cancel`, as after an expired checkout.
- **A session opened during the cancel.** `begin_payment` holds no lock while the provider answers. When it records the session and the
  order is no longer `pending`, it queues that session for expiry in the same transaction and answers a 409.
- An order carries `payable_until` only while it can be paid: a page needs no other call to know that. While a session is open at one
  provider, `begin_payment` at another one is still a 409.
- **The end of a session** (`modules/store/src/session_end.rs`, table `store.payment_session_ends`). A provider session ends with its
  order, or 23 hours after it was opened when that is earlier: Stripe keeps one for at most a day. An ordinary order ends after 35 minutes, so
  only an order with more time sees the difference.
  - A session that ended while its order is open is replaced at the next `begin_payment`, at any provider. It is closed as in
    **Another method**: only its own provider's "expired" lets a new one be opened, and the 409s are the same.
  - A payment that still arrives for a replaced session pays the order as any late payment does.
  - A session without a row, one that an older `store` opened, ends with its order.
  - **Upgrade every `store` process before orders get more time than 23 hours**: an older one gives out an ended session.
- **What a session is opened for** (`modules/store/src/order_cards.rs`). A gift card can pay a part of an order (`store.order_cards`). The total stays, and two functions tell the rest. Without a card both answer the total.
  - `store.provider_due(order)` is what a provider outside is asked for: the total less the amount of the card. A card in `asking`,
    `releasing` or `released` pays nothing. New sessions, charges and the limits of the methods read it.
  - `store.payment_amount(order, provider)` is what the payment at that provider has to be, or was, worth: the card's part for the
    provider `giftcards`, else `provider_due`. The check of a payment, whole refunds, returned payments and payouts read it. A caller that
    decides by one of them reads it in a statement after the one that locks the order.
  - `store.payment_session_amounts` keeps what each session was opened for. A session without a row, one that an older `store` opened, was
    opened for the total. One for another amount than is due is replaced as an ended one is: at any provider, once its own one says "expired".
  - When the amount changes while a provider opens the session, that session is queued for expiry and the call is a 409: the next press opens
    one for what is due.
  - No provider can be registered as `giftcards`.
- **A gift card on an order** (`modules/store/src/card_on_order.rs`, `card_worker.rs`, `card_payment.rs`). An order with a card
  can be refunded whole and in part; what of it goes back to the card is below and in **Partial refunds**.
  - `POST /store/orders/{id}/gift-card` (`store.putCardOnOrder`, a user) with `card_id` holds what the card has for the caller's `pending`
    order, and `POST /store/orders/{id}/gift-card/remove` (`store.takeCardOffOrder`) lets it go. Both answer the order, may be repeated, and
    refuse with a word of `api/store/api/src/order_card.rs`. `Order.card` tells the card, its part and what is left to pay, and after partial
    refunds in `refunded_in_parts` what of `Order.refunded_in_parts` went back to it; an older store leaves that out.
  - What the card does not cover is at least the smallest amount a provider takes. An order of a company or of a subscription takes no card.
  - The open session is closed first, as in **Another method**. When its provider does not say that it is closed, nothing changes and the
    call has the same 409s and 503.
  - An error of `giftcards` is a 503 with `gift_card_no_answer`. The attempt stands, a repeat goes on with it, and `begin_payment` is a 409 with
    `gift_card_changing` until it ends: by an answer, by taking the card off, or after five minutes by the worker.
  - A card taken off pays nothing from that moment. `giftcards` is told until it answers; until then no other card can be put on.
  - The worker looks at the order of a held card every 30 seconds. The hold of a cancelled order is released once every session that was
    to be expired is, none is looked for, and one whose answer was lost has ended two minutes ago. This loop is apart from the others. A
    session the store gave up looking for counts as open until two minutes after its end too; its row of `store.session_takeovers` stays till then.
  - The payment of the rest pays the order as any payment does. `POST /store/orders/{id}/gift-card/pay` (`store.payOrderWithCard`, a user) pays
    one the card covers whole, with `giftcards` as its provider and the row of the card as the reference; `Order.paid_provider` leaves that
    name out. It asks no other module. 409s: `gift_card_not_enough` and the words of the calls above. Stock, events and mails are those of any order.
  - Marking the order paid makes the card `spending` in the same transaction, and the worker tells `giftcards` until it lands. When that
    says that the hold is not there or was for another amount, the card is `refused`, the order stays paid and the operator sees it among
    the refund problems.
  - A payment that comes for a cancelled order that ever had a card and is not what is due is a mismatch that is refunded by itself.
  - A whole refund asks each side for its own part: the provider for what it was paid, and `giftcards` for what is left of the card's
    part once the order is refunded (`modules/store/src/card_returns.rs`). A return that gets no answer or is refused is shown among the
    refund problems. After a dispute the card gets nothing by itself: an operator gives its part back, once, with
    *Give the gift card its part back…* on the order. The Payment column of the Orders page tells what the card paid and what of it went back
    (`modules/store/src/admin_order_cards.rs`).
  - The mails about a whole refund and about the refund of a return say what goes back to the card and what to the payment method, and
    name the bank only for the latter (`refunded_to` in `modules/shipping/src/order_mail_text.rs`).
- **After a mismatched payment** (`modules/store/src/payments.rs`). The order still has one recorded session. When the order got a mismatched
  payment at the session's provider, `begin_payment` first asks that provider how the session stands. A session that brought such a
  payment is spent, whether or not the money was asked back: the press opens a new one for the full amount, at any provider. Any other
  session is given out again. A provider that does not answer is a 503 and changes nothing. A mismatch the store no longer lists (one an
  older store cleared without a refund job, see **What the customer chooses**) does not spend the session.
  - The new session expires at least a second after the spent one. Stripe keeps a key and its answer for at least 24 hours, and the key names the
    order and the expiry in whole seconds, so a repeated key would answer with the spent session.
  - Two presses at once can open two sessions at Stripe. Both get the one recorded first, and the other is queued for expiry.
  - The expiry of a session and the payment check of a pending order ask about that one session, not about the whole order: the earlier
    mismatched payment would hide it.
  - **Upgrade every `store` process.** An older one still gives out the spent session, and its worker can end the expiry job of a new
    session without closing it: that session can then be paid until it expires, and the order comes back as `paid_after_cancel`.

### Orders of a subscription

`RecurringOrders` of `api/store` (wire-only, `modules/store/src/recurring.rs`) prices, opens, charges and gives up an order of one product, 1 to
1000 pieces, for a person who is not there. `subscriptions` calls it for each delivery.

- **The price** (`recurring_price`): the public price less a discount of 0 to 50 %, rounded per piece to the nearest unit with a half in the customer's
  favour, and a delivery method to an address, free or not by the discounted products. No sets, codes or company prices. It answers
  a definite refusal as an `Ok`: not on sale, no such delivery, or a total below the smallest that can be paid. It does not look at the stock.
- **Opening** (`open_recurring_order`) computes the same price under the product's lock and makes a `pending` order with its stock held for 35 minutes. It
  is refused above the total the caller names, without enough stock, and for a deleted account. One key makes one order per person: a repeat
  answers it at the price it was made with, and a key of another cart or of a checkout is `KeyUsed`.
- `store.recurring_orders` keeps the discount and the full price. The order then has `recurring` (`percent`, `list_price`, and `charging`: whether
  a saved card is being charged for it, absent from an older store), and the admin
  Orders page writes "subscription -10%" under its total. Everything else is as for any order.
- **Charging** (`charge_recurring_order` with the order and a saved method; `modules/store/src/recurring_charges.rs`, table
  `store.recurring_charges`). `store` records the charge as the order's payment session at the internal provider `payments`, asks
  `payments` for it with the order's id as the key, and follows it to its end. Repeat the call until the answer is not `charging`:
  - `paid`: by the same way as any order, once.
  - `given_up`: the order is cancelled, with `declined` when the bank refused.
  - `by_hand`: the bank wants the customer. The charge is surely cancelled and the customer has three days to pay the order as any other.
  - `checkout_open`: the customer opened a checkout first, and nothing is charged.
  - `refused`: no such method, a card that has run out, a deleted account, or an amount that cannot be charged. The order keeps the time
    it had, and another method can be charged.
- **While a charge stands** the order and its stock end at `infinity`, so neither the sweep nor an older `store` ends them, however long
  the answer takes. The customer can neither pay nor cancel the order (409 `order_being_charged`) and reads no `payable_until`. The event
  `payments.charge_changed` only makes `store` ask; without it the worker asks at least every five minutes. Charges are followed beside the
  other work of the worker, so a `payments` that does not answer delays no refund, expiry or check, and an error on one charge ends only its own turn.
- **The internal provider** is in no list, takes no checkout and no webhook, and an order paid by it has no `paid_provider` for the customer. The
  admin Orders page shows its payment as `payments:<order id>`, and until the charge has ended that it is being charged or cancelled, when that was
  asked for and the last error. A search there for the id or number of one order opens the tab of its state.
- **Money that comes too late.** A payment of a recurring order that was given up or already paid, by a charge or by hand, never revives or pays
  it: it is kept as mismatched and its refund is queued at once. The same goes for one that comes when the account is deleted, also of an
  order that is still open; an order paid before the deletion stays paid.
- **Money back** (`modules/store/src/charge_returns.rs`). A refund of a charge, whole or in part, goes the ordinary ways of **Refunds and
  chargebacks** below, with the store's id of it as its key at `payments`. The event `payments.charge_reversed` only makes `store` ask.
  - These refunds have passes of their own beside those at other providers, so a `payments` that does not answer delays no other refund.
  - A refund made for the whole marks the order `refunded`. An open or a lost dispute marks it `chargeback`, and one won later leaves it
    so; one that was won before `store` asked changes nothing.
  - Money that has to go back while a dispute is open waits for its end: it goes back when the dispute is won and not when it is lost.
  - A whole refund that fails after it was made is in `store.failed_returns` (a mismatched payment is held again), the order stays `refunded` and
    has `refund_failed`. Only the operator repeats it, with **Refund**, and that request has a new key.
  - A part returned at the provider itself is shown to the operator, as for other providers.
  - A charge `payments` can no longer give back, as after its provider account was replaced, parks for the operator after eight tries.
- **Upgrade every `store` process before the first charge**: an older one sends a paid order that was given up.
- **Giving up** (`give_up_recurring_order`) cancels an open order. While a charge stands it only asks for that to be cancelled, and the order
  ends with it. `Closing` means its provider session or charge may still bring a payment: ask
  again until `GivenUp`. `Paid` means the order was paid, also when it was refunded since. An expiry job that is parked keeps the answer at `Closing`.

### Promo codes

An operator keeps them on Shop → Promo codes (role operator or admin; `modules/store/src/admin_promo.rs`). A code is never
deleted or renamed; it is switched off.

- **A code is no secret**: anyone who knows it can type it, so its dates and limits are the guard.
- **Switch the first code on only after every gateway and `store` process runs a release that takes codes.** An older `store`
  ignores the code, and the check of `shown_total` then refuses the order. **Switch every code off before going back** to an
  older version.
- Times are typed and shown in UTC. Amounts are in minor units.
- Named products are product ids. "Add all variants of families" adds the ids of the variants a family has at that moment.

### Product sets

An operator keeps them on Shop → Product sets (role operator or admin; `modules/store/src/admin_sets.rs`).

- A set has a name and a text in Polish and English, a percentage from 1 to 50, an optional start and end, on and off, and 2 to 5
  parts. A part takes products by reference or id, or all variants a family has at that moment; a part left without products is
  dropped. A set is never deleted: switch it off. An edit is refused when another save came first and changes no order already made.
- A new set whose Polish name another set has is refused (`store.add_product_set`), so a form sent again adds nothing.
- The same page shows the setting of a code beside a set (`store.code_with_sets`, **A checkout with product sets**) with an example
  of each value. It acts only when the cart holds a full set; with `dearest_piece` or `cheapest_piece` a customer with a code can
  pay more for a full set than the code alone would give.
- Switch the first set on only after every gateway and store process and the shop page run a release with sets: an older one refuses
  the order. Switch every set off before going back to an older one.
- The orders page shows an order's sets with what each took off, and each line in a set with its price before it.

### Ordering in the storefront app

A customer buys in the live app at `/kovan/#/`: the cart (`#/cart`), then the checkout (`#/checkout`: sign in or go on without an
account, then `#/checkout/delivery`, `#/checkout/address` with the email and `#/checkout/review` with the payment choice), then the
provider's payment page and the order's page (`#/orders/<id>`).

`POST /store/orders/{id}/pay` answers `redirect_url` in one of two forms. The `fake` provider answers a path on the app's own origin
(`/store/pay/fake/{session}`); Stripe answers an absolute URL. The app follows an absolute http(s) URL, or a path that stays on its
origin, and refuses anything else (`payPage` in `UILayout/shop/src/live/orders.ts`).

"Order and pay" on `/checkout/review` (`UILayout/shop/src/live/checkout/placeOrder.ts`) makes a guest when nobody is signed in, then starts the
checkout with the total shown, sets the address with the email and begins the payment. It returns to `#/orders/<id>` of the app.

- **One order per press, however often it is repeated.** The checkout's key is kept in the browser's local storage with the user id, the lines and
  the method, before it is sent (`checkout/attempt.ts`), and one tab at a time runs the sequence. The same cart, method and user go on with the same
  order while its answer is unknown or it can still be paid.
- **A new key** comes with another cart or method, or when the order was cancelled, expired or paid. An unpaid order that is replaced is cancelled first, so its
  stock is free. An earlier order that turns out to be paid is shown before anything new is ordered.
- **The stock its own order holds.** `POST /store/products/check` counts it as gone for everyone, so the page adds the lines of this browser's
  order back for the same user, in the cart and on the product page (`ownHold.ts`), until the order ends, 35 minutes at the longest.
- **Another user** never gets the earlier order sent under their name. While it may hold stock the page says so.
- **After a refusal** the page reads the products and delivery methods again and shows what changed; the customer presses again.
- The address, the email and the present leave the browser's storage once the order holds them.
- **The order's page** (`#/orders/<id>`, `OrderPage.tsx`) reads an order that waits for its payment again with growing pauses, about 80 seconds in
  all, and then offers to check again. No field tells a declined payment from an unfinished one, so it only says the payment is not confirmed.
  An order that can no longer be paid, while this browser had opened its payment page, gets one such round first, as the payment may still be on its way.
  The time left is counted against the `Date` header of the answer. "Pay again" goes to the provider this browser remembers; "Cancel the order" frees the stock.
- **A problem on that page** (`OrderProblem.tsx`; the operation is in **What the customer chooses**). A paid order marked `out_of_stock` is told as one that may be
  delayed, until its shipment is sent or delivered or a refund is asked for, with a button for each of `open_stock_choices`; without that field there are none. The money back is asked about first.
  `return_mismatched` is offered on an unpaid order with a `held` payment. After every answer the order is read again, and after a 409 its shipment too; every other failure
  says to try later. A `paid_after_cancel` order is told that it is back, unless it is also short of stock.
- **The points of a paid order** stand on that page (`useOrderPoints.ts`): how many it brings, from when they can be used and what was taken back. They are asked for with every
  read of the order, and up to four times more while `loyalty` may not have heard of the payment, the delivery or a refund, one of a part too. Without an answer, and for a company's order,
  there is no line. A guest reads that the points last only as long as the visit unless they register, which keeps their user and so the points ([loyalty.md](loyalty.md)).
- **A guest and an account.** Registering at `/register` keeps the user, so orders, returns, points, reviews and alerts stay ([accounts-oidc.md](accounts-oidc.md), A guest registers).
  Signing in to an account the guest already has (`/signin`, also offered from `/register` and after its 409 for a taken email) moves nothing: the page first says what stays behind and that mails
  about an order still go to its address, and asks for a yes (`account/GuestQuestion.tsx`). A guest with neither an order nor a product alert is not asked; when that cannot be read, they are.
  Both are read again just before the login is sent, so an order made meanwhile in another tab is asked about too.
  The cart, with its code, and the wish list go along, since the browser holds them. After it the customer lands on the page asked for, or on their orders when that was an order of the guest.
  A guest who opens an order that is not theirs, as from a mail of their account, is offered the same way in and lands on that order;
  one who registers instead lands on their orders.
- **The cart is emptied on that page** once the order is seen paid, by that order's lines only. A customer who never opens it keeps the lines
  until the next press of "Order and pay", which shows the paid order first. The page sends no mail and shows no address.

### The extras in the ERP order

- An order line can carry extras, such as an engraving or gift wrap. `store.order_paid` tells of each its key, its price for one piece, its
  ERP product and whether the customer wrote a text (`has_text`), never the text itself. A line without extras has no `extras` field.
- `erp` keeps them in `erp.order_job_extras`, beside the job and apart from its lines, so the sync waits for the stock of the goods only.
- The sales order gets a line for each extra, a free one too, right after its goods and with their quantity. The description of that line is
  the extra's name, Polish when there is one, with the text after a colon: `name` in Odoo, `description` in the lines of the fake ERP.
- **The text is asked for when the order is sent**, from `Orders::find_order` (`told_by_store` in `modules/erp/src/worker.rs`). Until the store
  answers every extra of the event, and a text for each that has one, the job waits, says which is missing and asks again. Once the
  buyer's account is deleted such an order parks with the `address_purged` attention.
- An extra without an ERP product parks the job. So does a job written by an `erp` that did not know extras: its lines do not add up to the
  amount paid. Such an order is made by hand as below, with the texts from the shop's order. A job whose extras were all free cannot be told
  apart, so extras are offered only when every `erp` process knows them.
- With `ERP_ANONYMIZE_ON_DELETE` on, the texts go when the buyer's account is deleted: see **Personal data**.

### The present in the ERP order

- An order that is a present (**An order that is a present**) is told to the ERP right after its sales order is confirmed: that it is a present, no
  prices in the parcel, the wished day and the message. The job counts as confirmed only then. When the call fails it is tried again and adds nothing twice.
- **In Odoo** it is the note of the order's pickings (`note` of `stock.picking`, found by `origin`; `modules/erp/src/odoo/present.rs`), after what a
  person wrote there. Odoo prints that note on the Picking Operations sheet and on no document of the customer. The note of the sales order is not
  used: Odoo prints it on the order and copies it to the invoice. **In the fake ERP** it is `present` in `address` of `erp.fake_sales_orders`.
- A confirmed sales order without any picking parks the job, which says so. Make its delivery in Odoo and press "Try again".
- The customer record of a present is made from the recipient's name, so the buyer's email is not written on it.
- An order made by hand gets the present too when the job finds it, unless it has shipped.
- The API user needs the right to read and change transfers (`stock.picking`). Without it Odoo answers 403 and the job is tried again until it has it.

### The delivery in the ERP order

- `erp` keeps the delivery of a paid order in `erp.order_job_deliveries`, beside the job. When its price is above zero the sales
  order gets one more line: the method's ERP product, quantity 1, the price the order paid. A free delivery adds no line. This holds
  for both adapters, and a retry finds the sales order by the order id, so it adds no second line.
- **The sum is checked first.** Before it creates the sales order the job compares the amount paid with its lines, their
  extras and the delivery (`ClaimedJob::sales_lines` in `modules/erp/src/worker.rs`). When they differ, or a paid delivery names no ERP product, the job
  parks and the ERP gets nothing.
- **A reference the ERP does not know** parks the job with a message that names it. Create the product in Odoo with that internal
  reference, then press "Try again" on the job in Shop → ERP, "Order jobs needing attention" (role operator or admin; only a parked job has the button).
  The fake ERP takes any reference, as it does for products.
- When the job says to create the sales order in the ERP, make it there with the order id as its customer reference and press
  "Try again": the job finds it, confirms it if it is a draft in the order's currency, and adds nothing to it. The customer record you
  make for it has no reference of ours, so `ERP_ANONYMIZE_ON_DELETE` never reaches it: when the user is deleted, clear it by hand, with the texts of the extras.
- In Odoo make the delivery product a service with a price-included tax (or none), like the products. The sync lists storable products only, so
  a service does not appear in the shop.

### Parcel lockers

`POST /shipping/lockers/search` (`shipping.searchLockers`, no user) takes `{"query": "..."}` and answers at most 20 lockers whose town,
postal code or code fits it: `carrier`, `code`, `name`, `line1`, `line2`, `postal_code`, `city`, `country` and an optional `note`. Case and
the accents of Polish letters do not matter (`modules/shipping/src/points.rs`).

| Answer | Means |
|---|---|
| 200 | The lockers; an empty list when nothing was found |
| 400 | The text has, trimmed, fewer than 2 or more than 60 characters |
| 503 `no_locker_provider` | This server has no source of lockers (`SHIPPING_POINTS_PROVIDER` is unset) |
| 503 `no_locker_answer` | The source failed or was silent for 5 seconds, or 16 searches already run in this process. Try again |
| 404 | A gateway or shipping process without the operation |

The words are `LOCKER_*` of `api/shipping/api/src/lockers.rs`, and the message starts with one and a colon. A 503 with neither is read as
"try again". The lookup of one code has a limit and 16 calls of its own, which searches cannot use up. With `fake` the lockers are
invented, in Warszawa, Kraków, Łódź, Gdańsk and Nowy Sącz, and every name says "test".

**The locker of an order** (`modules/shipping/src/order_locker.rs`). `PUT /shipping/orders/{id}/address` takes an optional `locker_code` beside
`address`, in any case and with or without spaces. An order whose `delivery.kind` is `locker` needs it and a phone number; any other order
refuses it. With a code the caller sends `line1`, `line2`, `postal_code`, `city` and `country` empty. They are not read: `shipping` looks the code
up itself and keeps the locker's own address, with the code first in the second line. So the ERP gets a correct destination in the fields it knows.

| Answer | Means |
|---|---|
| 400 `locker_code_needed` | The order goes to a locker and the call names none |
| 400 `locker_code_not_allowed` | The order does not go to a locker |
| 400 `unknown_locker` | No locker has this code, or the one that has it lacks a usable address |
| 400 `locker_phone_needed` | The phone number is missing |
| 409 `locker_fixed` | The order is paid, or the ERP was given its address: it keeps its locker |
| 503 `no_locker_provider`, `no_locker_answer` | As for the search |
| 503 with no word | The store cannot be asked, or the order has a kind of delivery this version does not know |

- **None of these changes the order**, which was made before. A repeat of the same call is safe.
- **Until when it changes.** Until the payment, as an address does. `shipping.hand_out_order`, which answers the ERP's read, also marks the order
  in `shipping.handed_lockers` under the lock that a change takes, so the ERP is never given a locker the customer then replaces. After either,
  the same locker is still taken with another name, phone or email, which reach only `shipping`; its address stays as it was. A paid order without
  a locker can still take its first.
- **Who sees it.** `shipping.getMyShipment` has an optional `locker` (`carrier`, `code`, `name`), left out for a courier, and Shop → Shipping shows the name with
  the code under **Ship to**. The orders page of the store shows none, and the mails have no address. It is kept in `shipping.order_lockers`, deleted with the address.
- **Upgrade.** No page may send `locker_code` before every gateway and shipping process runs this version: an older one drops it. An older shipping
  process also reads the address for the ERP without the mark. `shipping.setAddress` reads `Orders::find_order`; with a store too old for it the answer is 503.

### An order that is a present

`PUT /shipping/orders/{id}/address` takes an optional `present` beside `address`: `{"message": "...", "wished_day": "2027-01-15", "hide_prices": true}`
(`modules/shipping/src/present.rs`). A field left out is empty.

- **Told, kept, taken away.** Without `present` the order keeps the one it has; one with every field empty takes it away. The answer of the call and
  `shipping.getMyShipment` repeat what the order has. A page that sent one and reads none asked an older process, which dropped it, and has to say so.
- **The message** has at most 300 characters, trimmed; newlines are allowed, control and invisible characters are not.
- **The wished day** is a wish and no promise: from tomorrow to 60 days ahead, by the days of Warsaw. The day the order already has is taken also when it has come,
  so a repeat the next morning passes.
- **Until when it changes.** Until the order is paid or `shipping.hand_out_order` gave its address to the ERP, which marks every order in `shipping.handed_orders`
  under the lock a change takes. After either only the same present is taken; the one that comes with the first address always is.
- **Who sees it.** `Shipments::address_for` answers it with the address and the email as of one moment. Shop → Shipping marks the order as a present, and the page of the shipment,
  which such an order always has, shows the three fields. No event, log, refusal or mail carries the message, and no mail goes to the recipient. It is kept
  in `shipping.order_presents` and deleted with the address.

| Answer | Means |
|---|---|
| 409 `present_fixed` | The order is paid, or the ERP was given its address: its present stays as it is |
| 400 `present_not_allowed` | An order of a company takes no present |
| 400 `present_message_refused` | The message is too long or has characters it may not have |
| 400 `present_day_refused` | The wished day is not a day from tomorrow to 60 days ahead |

The words are `PRESENT_*` of `api/shipping/api/src/present.rs`. None of these changes the order or its address.

**In the live shop** (`presents.ts`, `PresentParts.tsx` and `PresentOnOrder.tsx` in `UILayout/shop/src/live`):

- The address step asks for it, for a courier and a locker alike, and says that the mails go to the buyer only and that the carrier may use the number
  given with the address. The tab keeps what was said until the order holds it. An order for a company is not asked and is sent none.
- "Order and pay" sends it with the address. After a refusal nothing is paid and the same order goes on. When the answer tells no present, an older
  shipping dropped it: the page says so and opens no payment; the next press pays the order as an ordinary one.
- The order's page shows it. Until the payment it can be changed or taken away there alone: the page reads the shipment again and sends its address back with
  the email, which it asks for, since the call replaces both. A locker chosen on that page takes the present along. For this the page reads
  the shipment of an unpaid order by courier too, once. A present typed there and not saved is told beside the payment, which still can be made. A locker
  the shop could not check or no longer knows is told as such.
- The form refuses the characters the server refuses, such as the joiner inside an emoji made of several, before the order is made.

### The carrier of a parcel

`SHIPPING_CARRIER_PROVIDER` names the carrier `shipping` asks about a shipped order's tracking number (`modules/shipping/src/carrier.rs`). While it is
set, an order gets a parcel (`shipping.parcels`) when it is shipped with a number or its number is corrected; white space alone is no number. Unset, no
order gets one.

- **Asking** (`parcel_worker.rs`). A worker of every `shipping` process with a carrier asks about the parcels that are due, each under a lease of a minute, and
  the carrier says how long to wait for the next question. No answer changes nothing: the last state stays, the error is kept, and the parcel is asked about again
  after a pause that grows to 5 minutes. An answer is stored only while the order is shipped with that number, not wholly refunded and its account exists.
- **The end.** Nobody asks after delivered or returned, after an event that shows somebody else's parcel, and after the first question that ends 30 days
  or more after the making of the parcel (`gave_up_at`). A corrected number starts a new parcel.
- **Orders shipped before the setting.** A real carrier takes those shipped with a number in the 30 days before the start of the process; the pretended one takes none.
  A parcel is asked about only by the carrier it was made for (`shipping.parcels.carrier`), so one made under another setting waits until that is back.
- **A parcel delivered by the carrier** makes the order delivered in the transaction that stores the answer, as if an operator did it, with the source
  `carrier` in `shipping.status_records`: one mail, one notice, one report to `store`, whoever was first. The days for a return count from then. A parcel sent
  back, one that is somebody else's and one of a wholly refunded order deliver nothing. A process of an older version stores a delivery without
  recording it; each process records such ones at its start and every 10 minutes.
- **The operator** opens the page of a shipment (the `shipment` entity kind, `modules/shipping/src/admin_shipment_page.rs`) from the status in its row on Shop →
  Shipping: the parcel with our state, the last answer and the error since, every event with the carrier's own word, and who recorded each status. The events of a
  number that was corrected are not shown, and nothing of the parcel, the number included, once the account is deleted. "Parcels needing attention" on Shop → Shipping lists
  the parcels that went back, were given up or are not believed; one leaves it when the order is delivered or wholly refunded, the number is
  corrected, an operator marks it as seen or the account is deleted. While no carrier is set there is no list, and only an order that has a parcel from before
  or is a present opens its page.
- **The operator's actions** (`modules/shipping/src/admin_parcel_actions.rs`). "Correct the number" on a shipped order, in its row and on its page,
  with or without a carrier: it records `shipped` with the new number, and is refused when the shipment's number is no longer the one the form showed. "Mark as
  seen" on a row of the list and on the page, with a carrier. With the pretended carrier the page also has its clicks.

`fake` is a pretended carrier, "Test Express" (`modules/shipping/src/carrier_fake.rs`), and logs a warning at start. **It marks real orders as delivered**, so it is
for trying the shop out only. It takes any number and keeps the way of each parcel in `shipping.fake_carrier_parcels`:

- **The way.** Registered, accepted (Poznań), in transit (Stryków, then the town of the address), out for delivery, delivered; to a locker, ready to collect
  comes before delivered.
- **The time.** One step every `SHIPPING_FAKE_CARRIER_STEP_SECONDS`; steps nobody asked about are made up for, each at its time. The estimate is when the last
  one comes. At 0 only a click moves a parcel, and there is no estimate.
- **Clicks**, on the page of a shipment (`FakeCarrier::click`). One step; a failed attempt, while the parcel is out for delivery and at most three
  times; back to the sender, once the carrier has it. Only the clicks that fit are offered, and a press is refused when the parcel has moved since the form was
  shown. A click makes the parcel due at once and drops an answer that is on its way.

### The order's email

- **No page may send an email with an address before every gateway and shipping process runs the release that added it.** An older
  process drops the email, or replaces the address and leaves the earlier email in place.
- `PUT /shipping/orders/{id}/address` takes `email` beside `address`. It is trimmed, its ASCII letters are lowered, and it must be one bare
  address that mail can be sent to: the rule of the account's contact email and of `mail` itself (`shared/email-address`), at most 318 bytes.
- **Each call replaces the address and the email together.** A call without `email`, or with a blank one, leaves the order without
  one, so a page that lets the customer edit the address sends the email again.
- It is kept in `shipping.order_emails`, written in the address's transaction. Only the wire-only `Shipments::address_for` answers it, as an
  optional field beside those of the address, so an older `shipping` or `erp` process still decodes. No public operation, event, log or error text holds it.
- Both adapters write it to the ERP's customer record of the order (Odoo: `email` of the `res.partner`). It is read when the
  sales order is made; a later change does not reach the ERP.

### The language of an order and its mails

- `PUT /shipping/orders/{id}/address` also takes `language`, `pl` or `en`; anything else is `400`. Like the email it is replaced by each
  call, and a call without it leaves the order without one, which means English. No page may send it before every gateway and
  shipping process runs the release that added it: an older process drops it. It is kept in `shipping.order_languages`.
- **What is sent.** With `SHIPPING_SHOP_BASE_URL` set, `shipping` mails the order's email, at most once per order and kind, in the order's language:

  | Mail | After | Says | Not sent |
  |---|---|---|---|
  | `paid` | `store.order_paid` | The lines with quantities and amounts, the delivery with its price, the total. With a promo code the lines are at list prices and one row says what the code took off. The extras of a line stand under it with their price and never with the customer's text; above 50 of them are one row with their sum | Once the payment was refunded or charged back; it waits while a refund is in progress |
  | `shipped` | The first `shipped` status; a corrected tracking number sends nothing | The tracking number, when there is one | Once the payment was refunded or charged back |
  | `delivered` | The `delivered` status | That the order is marked as delivered | Once the payment was refunded or charged back |
  | `refunded` | `store.order_refunded`, never a chargeback | The total, and that the bank may take a few days | For an order without a shipment, which has no email |

  Nothing is sent for an order that was never paid. A customer whose order was refunded before the `paid` mail went out gets only `refunded`.
- Each mail links to `<shop>/#/orders/<id>` and says that without an account the page opens only in the browser that ordered, until someone signs out
  there or signs in to another account, and that an account created during that visit opens it after signing in. Titles,
  names and numbers are put on one line without invisible characters (`modules/shipping/src/order_mail_text.rs`).
- **How it is sent.** The change adds a row to `shipping.order_mail_jobs` in its own transaction. A worker reads the order from store
  (`Orders::find_order`), then, under the user's lock, reads the email and the language, requests the mail (`mail.send_requested`) and marks the
  job `sent`. `sent` means handed to `mail`, whose outbox has what became of it. A deleted user's job is closed.
- **What waits.** While store does not answer, is too old or does not know the order, the job is tried again without end, after pauses that
  grow from 5 seconds to 15 minutes. A job waits for the email, the payment or the end of a refund for a day after its trigger and is then `closed`.
  `last_error` has the reason.
- **The hourly limit.** The deployment, all its processes together, sends `SHIPPING_SHOP_MAILS_PER_HOUR` mails about orders and returns in an hour, since a buyer types the email and
  nobody verifies it. Over it the jobs wait for the next hour and none is dropped; it logs a warning and adds to `shipping_order_mail_limited_total`. Without a
  module that reads `mail.send_requested` each mail logs an error and adds to `shipping_order_mail_unread_total`, and is lost.
- **Turning it on.** Upgrade every store process first, then every shipping process, have `mail` running, and only then set
  `SHIPPING_SHOP_BASE_URL`, the same in every process that hosts shipping. Changes from before it was set are not mailed.
- **Turning it off.** Unset it and restart those processes. No job is added and none is sent. The waiting jobs stay, the purge of a deleted user still
  removes theirs, and once the setting is back the ones still true are sent, however old. To drop them instead, run
  `UPDATE shipping.order_mail_jobs SET state = 'closed' WHERE state = 'pending'` while it is off, and the same on `shipping.return_mail_jobs`, `shipping.return_notice_jobs` and `shipping.short_mail_jobs`.

#### The mail that an order is short of stock

The same setting turns it on. When `store` first marks a paid order `out_of_stock`, at the payment or in a later stock update, it emits
`store.order_short_of_stock` in that transaction, once per order (`modules/store/src/short_orders.rs`). `shipping` keeps one job per order in
`shipping.short_mail_jobs` (`modules/shipping/src/short_mail.rs`) and mails, as `order-short`, that the order may be delayed because a
product is short, not which one, and that the customer can wait or have all the money back, with the link to the order page.

- **Not sent**, as checked when the mail goes out: once the order was sent, delivered, refunded or charged back, its shipment was cancelled,
  the customer has chosen, or `open_stock_choices` of the order is empty (**What the customer chooses**). The job is then `closed` for good,
  also when a choice opens again later. An order whose choices are open again after a failed refund, when the mail goes out, still gets its one mail.
  An older `store` does not send that field: then a refund that was asked for, a part already refunded or the reason `refund_failed` closes the job, and a partial
  refund on its way or a parked refund the operator has marked as settled is not seen.
- **The hourly limit** is the one of the other mails, so one stock drop can delay them and these by hours.
- **Upgrade order.** An older `store` marks orders without the event, and those are never mailed; an older `shipping` does not read it, and a
  newer one started within 30 days reads what it missed. The text sends the customer to the page only if the page shows the choice, so the mail
  may go out before the page has its buttons; until then only the operator can give the money back.

#### The mails about a return

The same setting turns these on. They go to the email of the order in its language, link to its page, wait as the order mails do and count in
the same hourly limit and metrics (`modules/shipping/src/mail_job.rs`).

| Mail | After | Says | Not sent |
|---|---|---|---|
| `accepted` | The operator accepts the return | The operator's text on how and where to send the parcel | Once the return has left `accepted` or the payment was given back, so nobody is told to send a parcel that is no longer awaited |
| `rejected` | The operator rejects it | The reason | |
| `refunded` | `store.partial_refund_settled` with `made` | The amount of that event, for the products and the delivery together; the operator's text when it is lower than both cost | While that refund does not stand as made |
| `closed` | The operator closes an accepted or received return, each time it is closed | The reason | Once the return has left that closing: a refund made after all takes it out of `closed` |
| `refund-failed` | `store.partial_refund_settled` with `failed`, when the last mail about that refund said it was made | That this refund, with its amount, has failed; what other refunds of the same return stand; no date | Once the refund stands otherwise, or the whole payment was refunded or charged back |

- **One mail per press.** A job is a row of `shipping.return_mail_jobs` by return, kind and press of the refund, written in the transaction of the
  move. A refund that failed before its mail closes the job, and `made` later opens it again. A new press has its own mail.
- **What can happen again** has its jobs in `shipping.return_notice_jobs`, by return, kind, press and turn: the number of the closing among the
  return's changes, or the generation of the refund, which each new word of store raises. A failure after the `refunded` mail is mailed, and so is the same
  press made after all, as `refunded` under a key of its own. Of several changes between two mails only the last is told, and only when it differs from the last mail.
- **Stopping and a parcel received** send no mail; the customer reads them with the return.
- The operator's text keeps its lines, without invisible characters. The mail is plain text, so markup in it is shown as typed.
- **A deleted user** gets no job, a waiting one is closed and the purge deletes them all.
- **An older shipping process** queues no such mail for a move it makes, and nothing sends it later: upgrade every shipping process before operators
  answer returns. An older one also closes a return and takes a failed refund without a mail, and its purge leaves the rows of `return_notice_jobs`, which hold
  no personal data; the worker closes them.

### Refunds and chargebacks

A refund request goes to a store refund queue and a worker; the order becomes `refunded` only on a verified provider
event or `status()` answer, and `store.order_refunded` follows (at most one per order and reason, so a refund and a
later chargeback are two events). `shipping` cancels a shipment that has not shipped. `erp` cancels the sales order,
or raises an attention row when the picking is already done. A refund that fails repeatedly parks and sets
`refund_failed`.

#### Payouts beside the orders

`store` copies what the providers paid out from `payments` (**Payouts** in [payments.md](payments.md)) and puts each line beside its order
(`modules/store/src/payouts.rs`, tables `store.payouts` and `store.payout_lines`). Nothing here moves money or changes an order.

- **Copying.** The event `payments.payout_changed` only makes a payout due. A worker asks how it stands and takes one page of lines per transaction,
  with the place to go on. It has a pass of its own, so a `payments` that does not answer delays no refund and no charge. Any error, a `NotFound` of an
  older process included, is asked again with pauses of up to five minutes. A payout in `reading` waits for its next event.
- **Complete** is a payout in `closed` with `copied_at`: all lines are here and add up to its net. One that fails later keeps its lines.
- **Whose line.** A line of a charge the store asked for is found by the provider `payments` and the charge's **key**, which is the order's id and what the order
  keeps as `payment_ref`; the plan says the charge's id, which the store does not keep. A charge of another module is `not_ours`. Any
  other line is found by the provider and its reference of the payment. The own amount and currency of the payment are compared, never those of the payout.
- **Differences** (`difference`):

  | Word | Means |
  |---|---|
  | `no_order` | Nobody here knows the payment |
  | `amount` | The payment, or the refund, has another amount or currency than here, or the provider did not tell it |
  | `mismatch` | A payment that did not pay its order: a wrong amount or a second one. It stays one after the money went back |
  | `unknown_refund` | Neither a partial refund with this reference nor a whole refund of the order, or of the mismatched payment, explains it. A part returned at the provider is one |

  A whole refund can come in several pieces, so each piece only has to fit into the payment. A `fee`, and an `other` that names no payment, need no order.
- **Checked again** (`modules/store/src/payout_checks.rs`). The schedule `store-payouts` only makes the walks of `store.payout_walks` due; the worker takes a
  page of 200 per transaction with the place to go on. Lines with a difference of the last 60 days are matched again, so a payment whose webhook came
  late finds its order. A line without a difference is not touched.
- **Paid, but in no payout.** Orders paid longer ago than 14 days are walked once and those whose payment no payout carries go into
  `store.payout_missing`. A later line takes the row away. A failed payout carries nothing: its orders are put there when it fails, or by the walk when that has not
  come to them yet. At Stripe they stay there, as a later payout is understood to bring their money in one sum without the payments
  ([payments.md](payments.md), **Stripe**). The orders of a provider count from the day (UTC) its first payout known here arrived, so a provider without payouts has none
  missing; an order paid before that day is shown only when the payout with it fails. For an order paid by a charge `payments` is asked for the
  provider of the charge, and until it answers the row has no `provider` and is no finding yet.
- **The page Payouts** (section Shop, `modules/store/src/admin_payouts.rs`; a viewer reads, an operator presses) lists the payouts with net, fees,
  differences and the state in plain words. One payout has its sums and its lines, each with a link to its order and with what does not fit and what to do
  about it; both can show only differences. Sums of two currencies are never added. The number in the menu is the differences of the last 60 days
  and the orders in no payout. "Check again" makes the walks due now. Above the list, and above an empty page, it says when the last look for payouts at a provider failed, why, and what to
  do (`modules/store/src/admin_payout_looks.rs`); it asks `payments` for that on every opening, for a second at most, and shows its copy also without an answer.
- **A provider that pays out once a month** makes most orders look missing between two payouts, as 14 days are fewer than its month. That is no fault, and
  the page says so; nothing is to be done unless an order stays after the next payout.
- **A pretended payout** (`modules/store/src/pretended_payout.rs`). Where the store's own pretended provider is registered, the page has a button that hands the payments and
  refunds of its pretended checkout that are in no copied line to `Payouts::pretend`, the oldest 200 first. A chargeback is not handed over, only
  the payment it took back. `payments` pays each out once, so a press after a lost answer, or before the copy is here, pays nothing twice.
  A full 200 that bring nothing new, as a payout with them stays unread, are followed by the next 200 in the same press.

#### What the customer chooses

The wire-only `OrderProblems::choose_on_problem` (`api/store/api/src/lib.rs`, `modules/store/src/order_choices.rs`) takes a
customer's choice from another module, with the user's id. The caller, `shipping`, checks that the parcel was not sent, which the store does
not know. The store decides under the order's lock. The customer's own operation is `shipping.chooseOnProblem` (below).

| Choice | Taken for | Effect |
|---|---|---|
| `wait` | A `paid` order marked `out_of_stock`, with no refund begun | Recorded; the automatic refund skips the order |
| `refund` | The same, also after `wait` | Recorded, and the whole refund is queued in the same transaction; final |
| `return_mismatched` | An unpaid order (`pending` or `cancelled`) that holds mismatched payments | One refund for each of them; the order can still be paid in a new session (**After a mismatched payment** above), and then has its stock choice |

- **Answers.** `Accepted` with the order, `Refused` with a reason (`ProblemRefusal`), or `UnknownOrder`, the same for another user's
  order. Any `Err` is unclear, and `NotFound` is an older store: the caller tells the customer to try later and may repeat.
- **A repeat** of the recorded choice is `Accepted` whatever became of the order since. No choice starts a parked refund again.
- **A begun refund** refuses `wait` and `refund`: a job of the whole payment in any state, a partial refund that has not failed,
  or money the provider returned outside the store. A choice never blocks the operator.
- **On the order.** `stock_choice` holds the decision, its time and a revision (`store.stock_choices`). `mismatched_payments` lists the
  amount and currency of each such payment and whether it is `held`, `asked` back or `returned`. `store.mismatch_returns` keeps it
  after the mismatch is cleared; one that an older store process cleared without a refund job is not listed.
- **What is open now.** `open_stock_choices` of an order lists which of `wait` and `refund` the store would newly take: both, only
  `refund` after `wait`, or none. It is there, maybe empty, for a `paid` order marked `out_of_stock`, and absent for any other order and
  from an older store. One function, `store.stock_choice_answers`, serves the field and the decision under the lock. The store does not
  know of a sent parcel, so `shipping` can still refuse an open choice.
- **A second payment of a paid order** stays with the operator.
- **On the Orders page** an order shows the choice and its time, the "Customer: waits" filter lists the `paid` orders whose customer
  waits, and a mismatch the customer asked back says so. The refund buttons stay.

The customer asks `shipping.chooseOnProblem`, `POST /shipping/orders/{id}/problem-choice` with `{"choice": "wait" | "refund" | "return_mismatched"}`
(`modules/shipping/src/problem_choice.rs`):

| Answer | Means |
|---|---|
| 204 | Recorded, now or by an earlier call. The state is read from `store.getMyOrder` (`stock_choice`, `mismatched_payments`): a mismatched payment may stay `asked` while its refund waits for an operator |
| 409 | Refused; the message starts with a `PROBLEM_*` word of `api/shipping/api/src/order_problems.rs` and a colon. `already_sent` is shipping's own, for a shipment `shipped` or `delivered`, also for a repeat; the others are the store's |
| 404 | Another user's or an unknown order; a gateway or shipping process without the operation answers the same |
| 403 | The key's role does not hold the operation, as a live role before it is added |
| 400 | No choice, or an unknown one |
| 503 | The store is away, too old, or silent for 10 seconds. Not a refusal: the choice may have been taken, and the same one can be sent again |

A cancelled shipment refuses nothing, and neither does an order without an address. A dispatch recorded after shipping's check may meet
a refund; the ERP's `refund_after_shipped` then tells the operator.

#### Partial refunds

A partial refund is a row of `store.partial_refunds` with its own key, beside the refund queue
(`modules/store/src/partial_refunds.rs`). Another module asks for one through `PartialRefunds`, an operator on the Orders
page (below). Under the
order's lock the store keeps what was asked for and made within the paid total, the bought pieces and the delivery price;
only a failed one gives its part back, without the share of it that is back on a gift card. A whole refund and a partial one exclude each other: every request for a whole
refund, `STORE_AUTO_REFUND_AFTER` included, goes through `store.queue_refund`, which refuses while a partial one stands.
One case is let through: a whole refund that is parked beside a part the provider made. The provider cannot hold both, so the rest
is refunded as an amount (`store.standing_whole_refund`).
A mismatched payment's refund is outside this rule. A chargeback fails the partial refunds not sent yet and sets
`refund_failed` while one that may have been sent has no known outcome.

The store's worker sends them (`modules/store/src/partial_refund_worker.rs`):

- A refund becomes `sent` under the order's lock, committed before the provider is called, and only while the order is
  `paid` or `fulfilled` with no open refund of its whole payment. Otherwise one never sent becomes `failed` with the
  reason, and one sent before is not sent again.
- The refund's id goes to the provider. A `sent` refund is looked up by that id first and sent again, under the same id,
  only when the provider surely holds none. After eight unclear answers it is `parked` with `refund_failed`: its part
  stays taken, and it is only looked up again, never sent.
- A request whose answer was lost may still land, so a refund that was ever sent is taken as not made only when a lookup
  finds none more than 2 minutes after its last request ended. A refused repeat alone does not say so.
- It is `done` or `failed` by the provider's word, from an event or a lookup. A failure after `done` makes it
  `failed` and frees its part. `refund_failed` then stays until a later refund of the same lines was made.
- On an order with a gift card the provider gives its part back first and the card the rest (`modules/store/src/card_shares.rs`).
  The row keeps the whole amount. The card's share is fixed with the request as a row of `store.card_returns` in the state
  `waiting`, under the id of the refund; it goes to `giftcards` once the provider's part is made. When nothing is left for the
  provider, the refund is `done` without asking it. Refunds of an order paid wholly by the card are made at `giftcards`.
- When the provider's part fails after that, the refund is `failed` and the share stays on the card. Limits, what is shown as left or
  refunded and a later whole refund count it, all by `store.refunded_in_parts` and `store.card_left`. `store.refund_on_card`
  splits the share: the lines first, then the delivery. Shares above what the card paid count once: a refund that failed and is found made
  later may meet a newer one that took its share, and `giftcards` refuses the second.
- **For extras.** A caller can say with `extras_amount` what part of `lines_amount` is for extras: at most those of the order not yet given
  back and, with named pieces, those of the pieces. The goods of named pieces take at most their price. A caller that does not say it, as every
  call of `PartialRefunds`, gets the goods first and then the extras; what is above both is refused with named pieces, and without them is as for
  an order without extras. The part is fixed with the request in `store.partial_refund_extras` (`modules/store/src/refund_extras.rs`), and a
  repeated key compares what was said, or that nothing was. `store.left_of_lines` tells what is left, `store.extras_of_refund` how much of
  a share on a gift card is for extras, the goods first. The event tells both in `extras_amount`, absent when there is none.
- It never changes the order's state and emits no `store.order_refunded`. Each time it becomes `done` or `failed` the same
  transaction emits `store.partial_refund_settled` with `outcome` `made` or `failed`, so one made and failed later gives two
  events, in that order. The optional `card_share` tells what of the amounts goes to the gift card; of a `failed` one it stays there. A `parked` one gives none, also when a failed refund is taken back: a consumer then sees `failed` and,
  once the provider confirms the refund, `made`. `audit` logs the event.

The wire-only `PartialRefunds` (`api/store/api/src/lib.rs`) is how another module asks and reads:

| Answer | Means | The caller |
|---|---|---|
| `Ok(Accepted { refund_id, state })` | The store holds the refund under this key, from now or from before | Waits for the event, or reads the state |
| `Ok(Refused(reason))` | The store asks for nothing; the reason is a code (`RefundRefusal`) | Stops; asking again takes a new key |
| `Ok(UnknownOrder)`, `Ok(None)` from a read | The store has no such order, or keeps nothing under the id or key | Stops |
| any `Err`, `NotFound` included | Unclear: the request may have been taken. An older store answers `NotFound` | Repeats under the same key |

A refusal is kept under its key in `store.partial_refund_refusals`: the same request stays refused with the same reason, also
when the limit is free again. So a first attempt that arrives after its repeat was refused moves no money. Other content
under the key is `KeyUsed`. `Malformed`, `NoSuchLine` and `UnknownOrder` are not kept. One key belongs to one request over
all orders, accepted or refused. `find_partial_refund_by_key` answers `Accepted` with the refund or `Refused` with the reason.

A read tells `asked` (`pending` or `sent`), `made`, `failed` or `waiting_for_operator` (`parked`). `failed` gives the amount, without the
card's share, and the pieces back. It is not surely final: a refund the provider holds after all becomes `waiting_for_operator`, and `made` once the provider confirms it.

A report that the whole payment was returned does not refund the order by itself while the order has a partial refund that
has not failed, or a failed one the provider had accepted (`provider_ref` is set): parts can add up to the whole, and the
report can come after they failed. A failed refund without `provider_ref` was surely never made and does not count, so a whole
refund made in the provider's dashboard then refunds the order at once. The report is kept in `store.returned_payments`
(`modules/store/src/returned_payments.rs`) and the worker reads every refund of the payment. It ends in one of these:

- Nothing was returned outside the store's refunds: the order stays as it was. A failed refund stays shown as before.
- Money was returned outside them: `refund_failed` is set, with the amount in `outside_amount`. When it covers the whole
  payment, the operator requests the whole refund; it sends nothing, and the order becomes `refunded` after one more lookup.
- That money covers the whole payment, the whole refund was already requested and no partial refund stands: the order
  becomes `refunded`, with its event and mail.
- A refund that had failed stands at the provider after all: it is `parked` and its part counts as spent again.

A whole refund requested after an accepted partial one failed goes the same way: its job stays open until the lookup
shows the money returned, and parks with `refund_failed` when eight attempts did not show it. The `fake` and `stripe`
providers make partial refunds ([store-stripe](store-stripe.md), Partial refunds).

**On the Orders page** (`modules/store/src/admin_refunds.rs`, role operator or admin) the panel "Partial refunds" lists them, parked ones
first, and finds them by order id or number:

- *Refund an amount…*, on the newest refund of an order with something left, and in the queue on a paid order with extras that has no
  partial refund yet. For an order whose extras cost something the form lists them and asks for the part for extras. It names no products. The key is the id of the open form, so
  a form sent twice is one refund. A refusal ends the form, because its key stays refused; a new form has a new key. On an order with a
  gift card the form tells how much the provider gives back first and how much can go to the card.
- *Look up at the provider*, on a parked refund. It sends nothing.
- *Refund problem handled…*, on an order with `refund_failed` in the queue. The form shows what is open (`store.open_refund_problems`,
  `modules/store/src/refund_problems.rs`) and takes a note of at most 500 bytes, kept in `store.refund_settlements` and shown on the order.
  It clears the flag: a parked refund keeps its amount taken. A part of a gift card that `giftcards` gave no answer about is not asked
  for any more; a request already on its way can still land. A problem that changes later sets the flag again.

A parked refund of a whole payment becomes `done` when the payment was returned another way.

**Upgrade order.** A store process from before partial refunds queues a whole refund without looking for a partial one.
All store processes are upgraded before anything can ask for a partial refund: an older one also records an outcome without its event.

A reversal can arrive before its paid event. If the provider's event names the order, the store keeps it in
`store.early_reversals` and applies it right after the paid transition (`modules/store/src/refunds.rs:471-487`,
`modules/store/src/orders.rs:428-449`). If it names only the payment and no order holds that payment yet, the webhook
answers an unavailable error so the provider redelivers (`ingest_webhook` in `modules/store/src/webhooks.rs`), unless the
payment is one of the module `payments` ([store-stripe.md](store-stripe.md#webhooks)).

### Media files

A feeder gives a product its pictures and 3D model in two calls of `CatalogFeed`. `replace_media` sets one product's whole
list by SHA-256 with an alt text per language (`modules/store/src/media_lists.rs`); `upload_media` stores one file. When the
store lacks files, `replace_media` changes nothing and names all of them: the feeder uploads those and repeats the call.

- A product has at most 8 pictures (2 MiB each) and one model (8 MiB); an alt text has at most 200 bytes per language, on one line. A
  list that breaks a rule or repeats a file is `Invalid`, a product the source does not have `NotFound`. An empty list
  removes all. A retired product is accepted and shows the list once it is declared again.
- The store decides from the stored bytes what is a picture and what a model; the feeder does not say.
- A file no product links is deleted 24 h after its last upload or unlink.
- In the family reads an entry is `{path, kind, alt}` with `kind` `image` or `model`. `path` is `/store/media/<sha256>`, to be
  resolved against the origin the client calls. A product without media has no such field, and the product reads
  (`/store/products`) never have one.

`GET` or `HEAD /store/media/{sha256}` answers one file a feeder uploaded (`modules/store/src/media_route.rs`). It needs no
API key, serves any accepted file whether or not a product links it, and names no product. In the split gateway-svc
forwards `/store/media` to `STORE_HTTP_ADDR`.

- **Address.** 64 lowercase hex digits, not percent-encoded. Any other spelling is a 404 without a database read; an
  unknown hash is a 404 too. Answers that are not the file carry `Cache-Control: no-store`.
- **Headers.** The type the store recognised at upload, `X-Content-Type-Options: nosniff`, a content policy that loads and
  runs nothing (the shop shares its origin with the admin), `ETag: "<sha256>"` and a year of immutable caching.
  `If-None-Match` answers 304. There are no range requests.
- **Memory.** One store process holds at most 48 MiB of models and 16 MiB of pictures for answers, so models never take the
  pictures' share. A file takes its stored size, read before its bytes; the driver briefly holds a second copy.
- **Database.** The route uses at most 4 connections at once and leaves one of the pool free: with the split fleet's
  pool of 2 it reads one file at a time. Only a pool of 1 has none to spare. The exception is brief: a client that
  disconnects during a read frees its place while the driver still drains that connection.
- **Waiting.** A request that has waited 5 s for a read or for memory gets a 503 with `Retry-After`. A client that has not
  taken a file after 120 s is cut off. `HEAD` and 304 read no bytes.
- **Gateway.** It streams the answer. Its 1 MiB cap is for request bodies, its 30 s limits are for the response head and for
  a gap between chunks, and a file counts as one request of the 20 a second per address.

## Price history and reductions

- `store.price_history` has one row per product and period: price, currency, price source, sale window, whether the
  product could be bought, and when the period began and ended. `store.price_claims` has at most one row per product: the
  lowest price of the 30 days before its last reduction, and the 30 days during which that reduction may be shown.
- `store.record_prices` writes both. `store.declare_families` calls it for every product of a feed call, and
  `store.retire_product` for a retired one (`modules/store/src/prices.rs`). The same values again write no row.
- A claim needs a complete record: every day of the 30, or every day since the recorder saw the product being created.
  A product older than the recorder has none until 30 full days are recorded. A price in another currency inside
  the 30 days, or no price on sale in them, also leaves no claim.
- The product reads and the family reads answer the claim as `reduction`: `{lowest_price, starts_at}`, beside `offer` in a
  product and beside `price` in a card's variant. The field is absent before `starts_at`, after 30 days and without a claim; the
  database clock decides. `GET /store/products/{id}` also answers it for a product off sale, whose offer still states the price.
- The live pages strike through `lowest_price`, labelled as the lowest price of the 30 days before the reduction, and count
  the percentage from it, rounded down (none at 0). A card shows the reduction of the variants at its shown price, only
  when all of them have the same one and the card has one currency. The pages read only the family reads, which list
  variants on sale.
- The store's sweep deletes periods that ended more than 400 days ago, at most 1000 per fire of `store-reservations` (every
  60 s). A claim looks back at most 31 days from its start and shows for 30, so neither it nor the next one needs them.
- Not recorded: a price written by direct SQL, a retirement made by a release older than the recorder, and any price
  written after such a release boots.

**Booting an older release.** Every boot replaces the store's functions with its own, so a release older than the recorder
turns it off for every process on the database, and the history then names prices that no longer apply. A process
of the older release that was already running calls the new function, so only its retirements go unrecorded. After such
a boot, in this order:

1. Stop the older release.
2. Empty both tables: `TRUNCATE store.price_history, store.price_claims`. On the live host this needs the owner's go: it
   deletes the record of past prices.
3. Start the new release. No product shows a reduction until 30 full days are recorded again, except one created after that.

## Environment

| Variable | Process | Default | Meaning |
|---|---|---|---|
| `ERP_PROVIDER` | erp | none; **required** when erp is composed | `fake` or `odoo`. Another value fails `register` (`modules/erp/src/lib.rs:257-259`); unset or empty fails `migrate` (`modules/erp/src/lib.rs:268`). |
| `ERP_ODOO_URL` | erp | none; required with `odoo` | Odoo base URL: `http` or `https` with a host, no user, password, query or fragment. Plain `http` is accepted only for an address `ERP_OUTBOUND_ALLOWLIST` names. |
| `ERP_ODOO_DATABASE` | erp | none; required with `odoo` | The Odoo database name, sent as `X-Odoo-Database`. Visible ASCII only. |
| `ERP_OUTBOUND_ALLOWLIST` | erp | empty | Comma- or whitespace-separated addresses and CIDR networks the Odoo host may resolve to although they are loopback, private, link-local or shared. Needed for a LAN or local Odoo. |
| `ERP_SECRETS_KEK` | erp | none; required with `odoo` | Base64 key (`openssl rand -base64 32`) the Odoo API key is sealed under in `erp.secrets`. With `fake` it is optional and only enables storing a key. A changed value strands the stored key. |
| `ERP_ANONYMIZE_ON_DELETE` | erp | off | `1`, `true`, `yes`, `on` or `0`, `false`, `no`, `off`; another value fails `migrate`. On: erp anonymizes the ERP customers it created for a deleted user and clears what the user wrote on the sales orders. |
| `STORE_SECRETS_KEK` | store | none | Base64 key (`openssl rand -base64 32`) the provider secrets are sealed under in `store.secrets`. The code accepts it unset, but then no secret can be stored and neither `fake` nor `stripe` is registered, so nothing can be paid. A changed value strands the stored secrets. |
| `STORE_RETURN_ORIGINS` | store | empty | Comma-separated storefront origins (`scheme://host[:port]`) a `return_url` may point at. Unset refuses every `return_url`; a malformed entry fails startup. |
| `STORE_AUTO_REFUND_AFTER` | store | off | A positive whole number of hours; a paid `out_of_stock` order flagged longer than that is refunded automatically, unless its customer chose to wait. Keep it off until every store process knows that choice: an older one refunds such an order. Anything else fails startup (`modules/store/src/refunds.rs:27-37`). |
| `STORE_SMALLEST_PAYABLE` | store | 200 | The smallest total, delivery included, an order with a promo code or a product set may have: a whole number of minor units from 1 to 1,000,000,000, the same in every currency. Another value fails startup. An order with neither is not judged by it. |
| `SHIPPING_SHOP_BASE_URL` | shipping | empty | The shop's public address for the links in the mails about orders and returns: an absolute `http` or `https` URL with no user, query or fragment. Another value fails startup. Set, it turns these mails on (**The language of an order and its mails**); unset, none is sent. |
| `SHIPPING_SHOP_MAILS_PER_HOUR` | shipping | 100 | How many mails about orders and returns the whole deployment sends in an hour, together, a whole number from 1; the others wait. Another value fails startup. |
| `SHIPPING_RETURN_DAYS` | shipping | 30 | How many days after the delivery a customer can ask for a return, a whole number from 1 to 365. Another value fails startup. |
| `SHIPPING_POINTS_PROVIDER` | shipping | none | Where parcel lockers come from (**Parcel lockers**). `fake` has invented ones and logs a warning at start; unset or empty there are none. Another value fails startup. |
| `SHIPPING_CARRIER_PROVIDER` | shipping | none | The carrier asked about parcels (**The carrier of a parcel**). `fake` is a pretended one, logs a warning at start and marks real orders as delivered; unset or empty no parcel is followed. Another value fails startup. |
| `SHIPPING_FAKE_CARRIER_STEP_SECONDS` | shipping | 30 | The seconds between two steps of a parcel of the pretended carrier, a whole number from 0 to 86400; at 0 a parcel moves only by a click. Another value fails startup, also without that carrier. |
| `WISHES_SHOP_BASE_URL` | wishes | empty | The shop's public address for the links in the alert mails, by the rule of `SHIPPING_SHOP_BASE_URL` (`shared/shop-address`). Another value fails startup. Unset, no alert can be asked for (**Product alerts**). |
| `WISHES_ALERT_READ_SECONDS` | wishes | 300 | The seconds between two reads of a product with a waiting alert, a whole number from 1 to 86400; a pass runs every 5 seconds, so less than that is no faster. Another value fails startup. |
| `WISHES_ALERT_DAYS` | wishes | 365 | After how many days an open alert ends, a whole number from 1 to 3650. Another value fails startup. |
| `WISHES_ALERT_MAILS` | wishes | on | `1`, `true`, `yes`, `on` or `0`, `false`, `no`, `off`; another value fails startup. Off, no alert mail is sent; met alerts wait. |
| `WISHES_ALERT_MAILS_PER_HOUR` | wishes | 100 | How many alert mails the whole deployment sends in an hour, together, a whole number from 1 to 1000000; the others wait. Another value fails startup. |
| `COMPANIES_SHOP_BASE_URL` | companies | empty | The shop's public address for the links in the invitations to a company, by the rule of `SHIPPING_SHOP_BASE_URL`. Another value fails startup. Unset, nobody can be invited (**The people of a company**) and no mail tells of a request for approval. |
| `COMPANIES_INVITATION_MAILS_PER_HOUR` | companies | 100 | How many invitations the whole deployment makes in an hour, together, a whole number from 1; one over it is refused. Another value fails startup. |
| `COMPANIES_APPROVAL_MAILS_PER_HOUR` | companies | 100 | How many mails about requests for approval the whole deployment sends in an hour, together, a whole number from 1; the others wait. Another value fails startup. |
| `SUBSCRIPTIONS_SHOP_BASE_URL` | subscriptions | empty | The shop's public address for the links in the mails about subscriptions, by the rule of `SHIPPING_SHOP_BASE_URL`. Another value fails startup. Unset, nobody can start a subscription, no mail goes out and nothing after a first delivery is charged ([subscriptions.md](subscriptions.md)). |
| `SUBSCRIPTIONS_MAILS_PER_HOUR` | subscriptions | 100 | How many mails about subscriptions the whole deployment sends in an hour, together, a whole number from 1 to 1000000; the others wait, and so do the charges they tell of. Another value fails startup. |
| `GIFTCARDS_SHOP_BASE_URL` | giftcards | empty | The shop's public address for the link in the mail with the code of a gift card, by the rule of `SHIPPING_SHOP_BASE_URL`. Another value fails startup. Unset, an operator can issue cards but send none by mail, and none is sold ([giftcards.md](giftcards.md)). |
| `STORE_EDGE_ADDR`, `SHIPPING_EDGE_ADDR`, `OPINIONS_EDGE_ADDR`, `WISHES_EDGE_ADDR`, `ERP_EDGE_ADDR`, `STORE_HTTP_ADDR` | split only | see **The split** | Peer addresses. |

The module variables are also listed in `.env.example`, `compose.yaml`, `compose.dev.yaml` and the installers' hints.

`scripts/lib/env.sh` writes `ERP_PROVIDER=fake` and `STORE_RETURN_ORIGINS` for a host that selects erp and store; it writes
no KEK, so a host installed that way sets `STORE_SECRETS_KEK` (and `ERP_SECRETS_KEK` for `odoo`) itself.

## Local run: the fake provider and the fake ERP

- **Fake ERP.** `ERP_PROVIDER=fake` keeps the ERP's state in schema `erp`. The Shop → ERP admin page has "Fake ERP:
  products" (add, edit, remove, set stock level, "Load demo catalogue"), "Fake ERP: price lists" (add, edit, remove; the
  prices are lines of product, least quantity and gross price in minor units) and "Fake ERP: sales orders" (complete
  picking); "Sync now" runs a pass at once. The demo button adds KOVAN products with their families, categories, VAT
  and Polish and English texts, and two pictures per product and one 3D model; it leaves a reference the fake ERP already
  holds as it is, and gives it the demo media when the fake ERP keeps none for it. The files are renders of the design
  system's own models (`modules/erp/demo-media/`, written by `UILayout/shop/tools/demo-media/render.mjs`). It also adds two
  price lists for companies with quantity breaks.
- **Media in the sync.** A pass of its own, marked due by each sync pass and claimed apart from it, sends the lists that
  changed (`modules/erp/src/media.rs`): a hung or failed media call delays no product or stock. It uploads only files the
  store does not have yet. A product the store answers `NotFound` for is tried again. A file the store refuses is left
  out of its list and not sent again until the ERP gives it another key; the ERP page shows "Last media error" and "Media
  files refused". A list the ERP cannot give changes no picture in the store. A pass starts no further product after 60 s; the
  rest follow at the next tick, or at the next sync when the pass sent nothing and only products that failed before are left.
- **Price lists in the sync.** Another pass of its own, marked due by each sync pass, sends every list the ERP has in one
  run (`modules/erp/src/prices.rs`). The run is finished only when the ERP gave its whole answer and the store took every
  batch; otherwise the last finished lists stay and the next sync tries again. A list or row the store would refuse is left
  out. The ERP page shows either as "Last price list error", also for a store that does not know the call yet. The run
  number follows the clock, so it stays above the last one when `erp.sync_state` is lost. An adapter that reads no lists,
  as the Odoo one, sends nothing: lists fed before stay in the store.
- **What a sync leaves out.** A product with a bad reference, title or currency, or a price that is missing or out of range, is listed under "Skipped invalid
  products" and not sent. A bad optional detail is shortened or dropped, the product is sent, and "Products with notes"
  says what was left out; of products with equal axis values, or past a group's limit, the ones the ERP lists later
  are sent alone (`modules/erp/src/feed.rs`).
- **When only the details cannot be read.** Families, texts, categories and VAT rates are a second read of their own. When it fails, the products are still
  sent with their fresh price, on-sale state and stock and the last details read, a new one on its own, and the ERP page
  shows the error (`modules/erp/src/sync.rs`, `fill_details`).
- **Fake payment provider.** It is registered only when `STORE_SECRETS_KEK` is set and a webhook secret is stored. Enter
  the secret on Shop → Payment providers → Webhook secret. The hosted page is `/store/pay/fake/{session}`: a GET shows
  it, a POST pays and posts a signed webhook to the store.
- **Public catalogue reads.** `POST /store/products/list`, `GET /store/products/{id}`, `POST /store/families/list`,
  `GET /store/families/{id}`, `POST /store/families/cards`, `POST /store/products/by-code`, `GET /store/delivery-methods`, `POST /store/products/check`, `POST /store/cart/quote`, `GET /store/payment-providers`, `GET /giftcards/selling`, `POST /opinions/products/{id}/list`, `POST /shipping/lockers/search` and the calls `POST /wishes/alerts/stop` and `POST /companies/invitations/look` are `auth = "none"`: they need an `X-Api-Key` but no signed-in user. Every other storefront op is `auth = "user"`. The dev seed (`APIKEYS_DEV_SEED`) has
  the key `dev-key-storefront`, whose role `dev-storefront` allows exactly the operations of **The storefront key** below, for a key that sits in a browser.
  `dev-key-client` does not reach the family reads, the lookup by code, the delivery methods, the product check, the quote, the payment providers, the search for lockers and the cancel: its role's policy is at the 4096-byte cap.
- **The storefront key.** A real host makes its own role and key on the API keys admin page. The role holds these operations and no others:

  | For | Operations |
  |---|---|
  | Catalogue and cart | `store.listProducts`, `store.getProduct`, `store.listFamilies`, `store.getFamily`, `store.familyCards`, `store.checkProducts`, `store.quoteCart` |
  | Buying for a company | `companies.myCompanies`, `store.companyPrices`, `store.quoteCompanyCart`, `store.productsByCode` |
  | The people of a company | `companies.myMemberships`, `companies.companyPeople`, `companies.setPersonRole`, `companies.setPersonName`, `companies.setPersonLimit`, `companies.clearPersonLimit`, `companies.removePerson`, `companies.companyInvitations`, `companies.invitePerson`, `companies.withdrawInvitation`, `companies.lookAtInvitation`, `companies.acceptInvitation` |
  | The orders of a company | `store.companyOrders`, `store.companyOrder` |
  | Requests for approval | `store.askCompanyApproval`, `store.myCompanyApprovals`, `store.myCompanyApproval`, `store.reviseCompanyApproval`, `store.withdrawCompanyApproval`, `store.companyApprovals`, `store.waitingCompanyApprovals`, `store.companyApproval`, `store.decideCompanyApproval` |
  | Ordering and paying | `store.listDeliveryMethods`, `store.listPaymentProviders`, `store.startCheckout`, `shipping.searchLockers`, `shipping.setAddress`, `store.beginPayment`, `store.myOrders`, `store.getMyOrder`, `store.cancelOrder` |
  | Paying with a gift card | `giftcards.myCards`, `giftcards.addCard`, `giftcards.cardHistory`, `store.putCardOnOrder`, `store.takeCardOffOrder`, `store.payOrderWithCard` |
  | Buying a gift card | `giftcards.selling`, `giftcards.buyCard`, `giftcards.purchase`, `giftcards.myPurchases`, `giftcards.sendAgain` |
  | The customer's account | `accounts.me`, `accounts.customerProfile`, `accounts.updateCustomerProfile`, `accounts.listSessions`, `accounts.revokeSession`, `accounts.beginDelete`, `accounts.deleteAccount` |
  | The address book | `shipping.myAddresses`, `shipping.addAddress`, `shipping.updateAddress`, `shipping.deleteAddress` |
  | Following an order | `shipping.getMyShipment` |
  | Saved payment methods | `payments.providerStatus`, `payments.savingConsent`, `payments.startSaving`, `payments.saving`, `payments.myMethods`, `payments.removeMethod` |
  | Subscriptions | `subscriptions.listOffers`, `subscriptions.startConsent`, `subscriptions.deliveryPrice`, `subscriptions.startSubscription`, `subscriptions.mySubscriptions`, `subscriptions.keptPrice`, `subscriptions.changeSubscription`, `subscriptions.skipDelivery`, `subscriptions.pauseSubscription`, `subscriptions.resumeSubscription`, `subscriptions.endSubscription` |
  | Points | `loyalty.myPoints`, `loyalty.myHistory`, `loyalty.orderPoints` |
  | Returns | `shipping.myReturns`, `shipping.askReturn`, `shipping.withdrawReturn` |
  | An order with a problem | `shipping.chooseOnProblem` |
  | Reviews | `opinions.listReviews`, `opinions.myReview`, `opinions.saveReview`, `opinions.deleteReview` |
  | The list of wishes | `wishes.myList`, `wishes.addWish`, `wishes.removeWish`, `wishes.importWishes` |
  | Product alerts | `wishes.myAlerts`, `wishes.askAlert`, `wishes.stopAlert`, `wishes.stopAlertsByLink` |

  Add the ordering ones to a live role only once every gateway, store, shipping and erp process runs the release that has them (**The order's email**,
  **Delivery methods**), and list the app's origin in `STORE_RETURN_ORIGINS`: without it no payment opens and the order waits unpaid.
  Add `store.familyCards`, `store.quoteCart` and `store.productsByCode` only once every gateway and store process runs the release that has them, and the other three for a company, those for its people, the two for its orders and the nine for approvals once every companies process does too.
  Add `store.myOrders` only once every store and shipping process runs the release that shows the order's times. Upgrade store
  first: an older one leaves the times out and answers `Orders::find_order` with `NotFound`.
  Add `shipping.getMyShipment` and the returns only once every gateway, store and shipping process runs the release that has them, and
  the reviews ones only once every gateway, store and opinions process does: with an older store saving a review and reading
  the public ones answer 503.
  Add `shipping.chooseOnProblem` only once every store, shipping and gateway process runs the release that has it: before that it answers 503 or 404.
  Add `shipping.searchLockers` only once every gateway and shipping process runs the release that has it: before that it answers 404.
  For the list of wishes and the alerts upgrade store and accounts first (a wishes process is not ready without both), then the wishes processes, then the gateways and `admin-svc`; then add the wishes operations to a
  live role, and put out the page that calls it last. A gateway of an older release does not know the wishes processes and answers 404.
  Add those for subscriptions only once every gateway and subscriptions process runs the release that has `subscriptions.keptPrice`: before that the page shows no total for a change and takes none of quantity or delivery.
  Add `subscriptions.startConsent`, `subscriptions.deliveryPrice` and `subscriptions.startSubscription` together: without the first the product page shows no offer, and without the other two it leads to a start that is refused.
  Add the three for points only once every gateway knows the loyalty processes: before that they answer 404 and the page leaves the points out.
  Add the six for gift cards together, and only once every gateway, store and giftcards process runs the release that has them: with
  `giftcards.myCards` alone the checkout offers a card that cannot be put on the order. Without them the pages say nothing about gift cards.
  Add the five for buying one together, and only once every gateway and giftcards process runs the release that has them: before that the page offers none and lists none.
  A visitor orders as a guest, which needs the shop session routes ([accounts-oidc.md](accounts-oidc.md)).
- **Built storefront app.** Symbolic links inside the directory are followed. With `SHOP_APP_DIR` (the app's build directory, best absolute) the monolith serves its
  files at `/kovan/`, redirects `/kovan` there and answers `GET /kovan/config.json` with
  `{"api_key": SHOP_APP_API_KEY}`, a key visible to the browser. These routes ask for no key. Without
  `SHOP_APP_DIR` they do not exist; with it, a missing directory or an unset or empty key fails startup. Every
  `/kovan` answer refuses framing (`X-Frame-Options: DENY`, `frame-ancestors 'none'`), type sniffing and referrers; no
  script policy is sent. `devctl up
  monolith` passes both variables through from the shell. The app is `UILayout/shop`'s live build
  (`npm run build:live` writes `dist-live/`; its README).
- **Caching.** Files under `/kovan/assets/` carry a hash in their name and are kept for a year; for the page and `config.json`
  the browser asks each time whether they changed (`no-cache`), so a release reaches a customer on the next load.

## Odoo setup

Odoo 19 Community over the JSON-2 API: `POST <base>/json/2/<model>/<method>`, headers `Authorization: bearer <key>` and
`X-Odoo-Database` (`modules/erp/src/odoo/client.rs:123-140`). A local instance with demo data:
`scripts/odoo-demo/compose.yml`; what the spike found is in
[the spike summary](../research/2026-12-20-0805-odoo-spike-summary.md).

1. In Odoo, the products to sell are storable (`is_storable`), `sale_ok` set, and carry an internal reference
   (`default_code`), which is the product's external reference. The price read is `lst_price`, Odoo's price of the variant (the template's sales
   price plus the variant's extras), before pricelists; a product whose answer holds no number for it is skipped
   (`modules/erp/src/odoo/mod.rs:507-549`).
   The variants of a product template are one family, with an axis per attribute that creates variants and has more than
   one value; a template that lists an attribute twice or has more than three axes leaves its variants on their own. A
   variant's title is the product's name with its values after it (`modules/erp/src/odoo/details.rs`).
   Texts are read in Polish and English when those languages are active in Odoo (for English `en_US`, else `en_GB`, else
   the first active one by code); the title, description and family name of no stated language are Polish, else English,
   else the text Odoo stores as `en_US`, which it keeps for every translated field whether or not English is active. The category is the product's own (`categ_id`), without its parents.
   A VAT rate is sent only for exactly one active percentage tax included in the price (`modules/erp/src/odoo/taxes.rs`).
   A product has at most one picture: the variant's own, else its template's (`modules/erp/src/odoo/pictures.rs`). The
   full size (1920 pixels) is used up to the store's 2 MiB, else the 1024-pixel one; when that is too big as well, the
   product has no picture and the file counts as refused. PNG, JPEG and WebP are taken; Odoo also keeps other types, such as GIF
   and SVG, which the store refuses. The alt text is the variant's name with its values, in Polish and English. The API
   user must be an internal user who can read the products: Odoo's attachments follow the access to their record, and
   one it hides looks like a product without a picture.
2. The company currency must equal the shop's order currency: the adapter refuses an order in another currency
   (`modules/erp/src/odoo/mod.rs:345-354`).
3. **Product prices must be tax-included.** The adapter sends the price the customer paid, gross, as `price_unit` of each
   sales order line (`modules/erp/src/odoo/mod.rs:391`) and sends no tax of its own. Set the products' taxes to
   price-included (or none) so Odoo does not add tax on top of it. Checked on 2026-12-21 against a local Odoo 19: with a price-included tax the Odoo total equals the paid total; with a price-excluded tax Odoo adds the tax on top.
4. Create an API key for the Odoo user the shop acts as (Preferences, Account Security).
5. Set `ERP_PROVIDER=odoo`, `ERP_ODOO_URL`, `ERP_ODOO_DATABASE`, `ERP_SECRETS_KEK` (and `ERP_OUTBOUND_ALLOWLIST` for a
   local or LAN Odoo).
6. Store the key, with the env erp runs with (`ERP_SECRETS_KEK`, `DATABASE_URL`):
   `printf '%s' "$ODOO_KEY" | erpctl set-odoo-key` (`tools/erpctl`). It reads stdin, drops one trailing newline and never
   prints the key. erp refuses to start with `odoo` while no key is stored (`modules/erp/src/odoo/mod.rs:50-59`).
7. To replace the key later use Shop → ERP → Odoo API key (admin role): it takes effect at once in the erp process
   that handled the form (`modules/erp/src/admin.rs:722-752`); other erp replicas keep the old key until restart. `erpctl` does not reach a running process; it applies at the next start.

Also in Odoo:

- An active pricelist in the shop's currency, in one of the API user's companies or company-less: Odoo lets a user
  see the pricelists of every company they belong to, so give the API user only the shop's company (see the last point
  below). The adapter creates each sales order with the first such pricelist in Odoo's own pricelist order
  (`sequence, id`) as `pricelist_id` (`modules/erp/src/odoo/mod.rs:355-381`, `:453`), so the company's and the
  customer's default pricelists do not matter. With none, the order job parks with "the ERP
  has no active pricelist in <currency>" and nothing is created. After the create the adapter reads the order's
  currency back; an order in another currency is cancelled and the job parks (`:454-477`). When that read-back fails
  and the job retries, the retry finds the draft by the order id and checks its currency the same way before it
  confirms it (`modules/erp/src/worker.rs`, `process_job`).
- A sale tax for price-included prices is configured "Included in price". Creating an `account.tax` over JSON-2
  needs a `tax_group_id`.
- The API user should see only the shop's company: the sync reads every storable product the user can see, across
  companies, and the adapter picks the order's pricelist from every pricelist it can see.

Not yet seen on a running Odoo, only read in the source of Odoo 19 and tested against a double:

- The note of a present shows on the transfer and on the Picking Operations sheet, with its line breaks, and not on the delivery slip, the
  order or the invoice.
- With delivery in two or three steps, every transfer made at the confirm has the sales order's name as `origin`, so the first one gets the
  note. A transfer made later, when the one before it is done, does not get it.
- A backorder keeps the note.
- After a deletion the line of an extra has its product's name, and a locked order answers 422 and keeps its text.

## Stripe test mode

Details are in [store-stripe.md](store-stripe.md). In short: set `STORE_SECRETS_KEK`; enter the `sk_test_` key and the
webhook signing secret on Shop → Payment providers → Stripe (test mode); point a Stripe webhook endpoint (or
`stripe listen`) at `https://<host>/store/webhooks/stripe`; and list the storefront's origin in
`STORE_RETURN_ORIGINS`, because `begin_payment` with `stripe` needs a `return_url` at an allowed origin. In the split the
passthrough `STORE_HTTP_ADDR` must be set on gateway-svc. The admin forms for secrets are plain text fields, not
masked (SWG-525).

## Reviews: the operator's queue

The Shop → Reviews admin page (`modules/opinions/src/admin.rs`) lists every review, those that wait first and each
group in the order it came. The stars neither sort it nor change how a row looks, because visitors are told that good and
bad reviews are treated alike. An edit of a review sends it to the end of those that wait.

- **Accept** and **reject** name the version the form showed; when the author sent another meanwhile, or another operator
  made a move on the review, the answer is a conflict. The author reads the reason of a rejection. Rejecting an edit leaves
  the version accepted before.
- **Hide** takes the review and its stars away from visitors, with a reason kept while it is hidden, which the author
  reads with their review. Only **show again** ends it: an edit accepted meanwhile stays hidden.
- **Reply** writes the shop's one public answer or changes it, for a review with an accepted version.
- For a deleted user nothing is stored: their reviews leave the queue at once and a form still open changes nothing.
- The audit log names the review of every move. The review, its signature, the reasons and the reply are not in it.

The moves are `opinions.move_review` (`modules/opinions/src/schema.rs`), which recounts the product's totals in the same
transaction when a public version changes.

## Public reviews and their totals

`POST /opinions/products/{id}/list` (`modules/opinions/src/public.rs`) answers one page of the public reviews of the
product's whole family with their average and the count per star. It asks `store` for the family on every call, off-sale
products included, so a product that changes family takes its reviews along; nothing is cached, as with the catalogue reads.

- Waiting, rejected and hidden reviews are left out, and those of a deleted user from the tombstone on, in the counts too.
- A review names its variant only when that one is on sale or is the product asked about.
- While `store` is away, or too old to know the question, the answer is 503. An empty page means there are no reviews; an
  unknown product is 404.

`opinions.recount_product` appends the event `opinions.totals_changed` in the transaction that changes the totals of a
product: the count per star and a revision that only grows, at zero reviews too. The topic is kept forever and names no
person. `store` keeps the newest per product for the listing (**Listing: filters, order, search**). `opinions.sent_totals` holds the revision sent for each product; a worker compares it with
`opinions.product_totals` every 5 seconds and sends what a release without the event changed, so a host that had reviews
before needs no step by hand. Until the sweep the event still counts a deleted user's stars.

## The "verified purchase" mark of a review

Every save, `store.order_refunded` and `store.partial_refund_settled` record a check in `opinions`
(`modules/opinions/src/checks.rs`). Its workers ask `store` whether the user still has a delivered piece that was not
refunded and set the mark to the answer, either way, since a refund can fail after it was made and the other way round.
While `store` is away, or too old to know the question, the check waits, 5 seconds at first and at most 15 minutes,
and the mark stays as it was. The checks that wait are the rows of `opinions.refund_checks` (by order) and
`opinions.review_checks` (by review), with `attempts` and `last_error`.

## Personal data

- `shipping` stores the address. `user.deleted` plants a tombstone and the shared `user-purge` sweep deletes the
  user's addresses, those of the orders with their emails, languages and parcel lockers and those of the address book, and the user's
  mail jobs, the parcels of the user's orders with their events, and the note and the operator's texts of the user's returns; shipment status rows stay, and so do a
  return's lines, states and amounts (`modules/shipping/src/lib.rs:1-5`).
- `opinions` stores the reviews with their signatures. `user.deleted` plants a tombstone, from which on the user's
  reviews are neither read by them nor written, and the shared `user-purge` sweep deletes the reviews with their texts,
  stars and replies and recounts the products (`modules/opinions/src/purge.rs`).
- `wishes` stores the ids of the products on a user's list and of those they ask an alert for, with its price and target, and digests of
  stop tokens, but no email: it reads the address from `accounts` for each mail. `user.deleted` plants a tombstone, from which on the list and the alerts read empty and take nothing and
  a stop link is dead, and the shared `user-purge` sweep deletes them (`modules/wishes/src/purge.rs`). It also deletes stop tokens that are too old.
- `companies` stores the ids of the people of a company with the names they have there, and the address and the name of whoever was
  invited. `user.deleted` deletes the rows of the account at once, with the address and the name in the invitations it accepted and the
  mails about requests for approval that wait for it, which hold ids only. The shared
  `user-purge` sweep clears both 30 days after an invitation was used, withdrawn or ran out, and deletes the day-old counts of invitation mails, which hold
  digests of addresses, and the 30 days old mails about requests (`modules/companies/src/purge.rs`).
- `store` keeps orders: they are sales records and hold only the opaque `user_id`. It has no `user.deleted`
  subscription for them; the one it has empties the notes and comments the account wrote about requests for approval and withdraws its
  open ones (**Requests for approval**).
- `erp` subscribes to `user.deleted` always and plants a tombstone. Only with `ERP_ANONYMIZE_ON_DELETE` on does a
  worker anonymize the customer records it created in the ERP, the email included. The ERP keeps its sales documents.
  On the sales orders the worker also clears what the buyer wrote: the present, and the text on the line of an extra, which then has the
  name of its product (in the fake ERP no description). In Odoo it clears the whole note of a picking that tells a present.
  Not reached: what Odoo copied elsewhere, such as the lines of invoices and moves, and the lines of a locked order, which Odoo refuses to
  change. A refusal does not keep the customer record from being anonymized; erp logs a warning with the number of the
  sales order (`sale.order`) and does not ask again. Clear those by hand.
  An order job that sent the user's data counts 3 minutes after its last run, and the worker runs again for each one
  that comes to count later, so a record created while the user was being deleted is anonymized too.

## Proof

`tools/splitproof/src/shop_checks.rs` and `shop_order_checks.rs` run `[SHOP0]`-`[SHOP8]` and `[SHOPA]` on the split fleet: an ERP product in the
storefront, a signed paid webhook through gateway-svc, the ERP sales order exactly once after erp-svc restarts, an
`out_of_stock` order, a done picking shipping the order, delivered by the admin, a refund, and the address purge on
`user.deleted`. They have no monolith twins.

Two passes run before them on the same fleet, also without twins. `[SF1]`-`[SF8]` (`shop_storefront_checks.rs`) read the
catalogue with the storefront key and no bearer: a product, the 401 and 403 of the key, a fake ERP family of two variants,
its picture's bytes, a filtered and a text listing, and a price cut shown as a reduction. `[SU1]`-`[SU4]`
(`shop_account_checks.rs`) register on `/accounts/session`, refresh by cookie, save an address and delete the account, which
empties the address book. The split proof fleet sets `ACCOUNTS_SHOP_*` for them (`tools/processctl/src/fleet_shop.rs`). It also
sets `SHIPPING_SHOP_BASE_URL`, `WISHES_SHOP_BASE_URL`, `COMPANIES_SHOP_BASE_URL`, `SUBSCRIPTIONS_SHOP_BASE_URL` and `GIFTCARDS_SHOP_BASE_URL`, as `devctl up monolith` does with its own shop's address. Every fleet sets `SHIPPING_POINTS_PROVIDER=fake`.
`devctl up monolith` sets `SHIPPING_CARRIER_PROVIDER=fake`; the split proof fleet sets it with `SHIPPING_FAKE_CARRIER_STEP_SECONDS=0`, so that a parcel moves
there only by a click, and the proof monolith has no carrier.

The live Odoo check passed on 2026-12-21 (local Odoo 19 demo, server run directly with `ERP_PROVIDER=odoo`): a
product with a price-included 23 % tax at 123.00 PLN, paid 123.00, gave a sales order line with `price_subtotal`
100.00 and `price_tax` 23.00, order total 123.00 = 100.00 + 23.00.

## Known limits

- SWG-525: admin secret fields are not masked.
- SWG-526: `store` and `erp` each carry a copy of the per-product checks.
- SWG-527: the own-product admin actions (new, edit offer, set stock, retire) are disabled.
- SWG-528: a secret written in the store admin arms the provider only in the process that took the write; other
  replicas pick it up at their next start.
- Odoo API key replicas: a key stored through Shop → ERP reloads only the erp process that handled the form; other
  replicas keep the old key until restart (the same shape as SWG-528).
- SWG-530: two erp sync tests flake under load.
- SWG-542: Stripe `status()` lists every account session of the last 25 h.
- SWG-543: Stripe minor units for ISK, UGX and three-decimal currencies.
- SWG-544: the store 503-on-outage conformance stance is not exercised.
- SWG-545: no test runs the `fake_sessions.return_url` migration against an old table.
- `devctl` cannot run `ERP_PROVIDER=odoo`: it pins `fake` for the dev monolith and split erp-svc
  (`tools/processctl/src/fleet.rs:1442`, `:1269`). Run the server directly for a live Odoo.
