# Orders after purchase
Version: 1

Priority: next
Area: store

## Context

Owner, 2026-12-22: "dobra claude mozemy dalej leciec z implementacja funkcji z roadmapy". This takes SWG-596 (order timeline and payment
details), SWG-597 (shipment of one order) and SWG-580 (order mail to customers), with the order part of SWG-605.
The owner did not see this plan before the work started; see **Chosen without the owner**.

Outcome: a customer finds their orders in the live shop, sees what happened to each one and where the parcel is, and gets a mail when
the order is paid, shipped, delivered and refunded.

Excluded: carrier events, estimates and an automatic "delivered", which need a carrier; several parcels per order; the customer's decision on a
problem order (SWG-598); partial refunds and returns (SWG-599, SWG-600); live push (SWG-602); a link that opens a guest's order in another
browser; mail for an order that was never paid; password reset mail, which exists.

### What exists

- `store` keeps the times of payment, cancel, refund request and refund, and the provider that took the payment; no customer read returns them.
- `my_orders` and `my_shipments` page a user's own records. The storefront key may call neither, and no live page lists orders.
- `shipping` keeps one shipment per order and a record with a time for each status, except a cancel by a refund, whose time is that of the refund. It has the order's email and address, and already handles
  `store.order_paid` and `store.order_refunded`. It requires `store`; `store` calls nothing in `shipping`.
- `mail` takes a finished text by event and drops a repeated key. It keeps no user and has no off switch. `accounts` writes its own mails in
  Polish and English this way.
- No order knows its customer's language.

## Decisions

- **D1 Each module returns its own times and the page puts them in one line.** `Order` gains optional fields: when it was paid and with which
  provider, when it was cancelled, when a refund was asked for and when it was made. A chargeback is told apart from a refund. No module
  copies another's times. Only the refund job of the payment that paid the order counts; a parked one is not shown as in progress.
- **D2 One order's shipment is one read** in `shipping` for the order's owner: status, tracking number, when it was shipped, delivered or
  cancelled, and the address. The time of a status is its first record, so a corrected tracking number moves nothing; a cancel by a refund takes the time
  of that refund. It never returns the email. An order with an address is answered whether paid or not. One without an address, a foreign one and an unknown
  one are the same `NotFound`, and the page shows no shipment.
- **D3 `shipping` writes the order mails.** It holds the recipient, the deletion lock and every trigger, so the email crosses no new wire. A new
  module would need the address over the wire and its own process; `notifications` would gain personal data; `store` cannot call `shipping`.
- **D4 A mail is a job.** The event handler only adds a row, one per order and kind, in its own transaction. A worker reads the number, the line titles and
  the amounts from `store` over a new wire-only read, then renders and emits `mail.send_requested` in one transaction with
  closing the job. No handler makes a remote call. The read answers an unknown order as an empty success; any error, `NotFound` from an older `store`
  included, leaves the job due again. The worker takes the user's lock, reads the email under it and closes the job when the user is deleted. A refund job
  for an order without a shipment closes at once, since a refunded order takes no address.
- **D5 Four kinds:** paid, shipped (with the tracking number when there is one), delivered, refunded. None for a chargeback and none for an unpaid order. A job that
  is overtaken still goes out if it is true: "shipped" is not sent once the order is refunded.
- **D6 The order remembers the language.** `set_address` takes an optional language, kept in a new table with the address. Without it the mail is in
  English, as account mail is.
- **D7 A setting with the shop's public address turns order mail on.** Empty, no job is made, so an upgrade sends nothing until the operator decides. It is turned on
  only after every store and shipping process is upgraded. The email is typed by the buyer and not verified, so order mails have an hourly limit for the whole
  deployment; over it a job waits and is not dropped.
  The mail links to the order page and says that without an account the page opens only in the browser that ordered.
- **D8 An order without an email gets no mail.** The job waits for the email for a day, then closes.
- **D9 The storefront role gains `store.myOrders` and the read of D2**, each in the step that first uses or adds it. The `dev-client` policy gains none.
  A live host gets the role change only after every store and shipping process is upgraded; `docs/reference/shop.md` says so.

### Chosen without the owner

Invariant 4 of the cart-checkout plan said that only the ERP reads an order's email. SWG-580 asks for order mail, so `shipping` now also puts it
in the mail request, the one event allowed to carry it. The ERP reference that SWG-596 mentions is not shown: it is an internal id of the adapter
and says nothing to a customer. The list has no state filter or counts. "Delivered" stays an operator's action.

## Invariants

1. An order, its times, its shipment and its address are out of reach of every other user, signed in or guest.
2. The email of an order appears in no public answer, log or event except `mail.send_requested`.
3. One order gets at most one mail of each kind, whatever is repeated or restarted.
4. Once a user's deletion is recorded in `shipping`, no new mail is requested for them; their language rows go with the purge, their jobs with it or closed by the worker. A mail already
   handed to `mail` can still go out.
5. An amount or number in a mail is the one `store` keeps for that order.

## Steps

### Step 1 (SWG-792): Payment details and times on an order [core-implementer, opus, medium]

D1, the wire-only read of D4 and `store.myOrders` in the storefront role. Tests: every state from unpaid to refunded, a refund asked for and not yet made, a chargeback, a payment after
a cancel, an old stored answer without the new fields, a foreign order.

Done when the `store`, `storeapi` and `apikeys` tests, `conformancecheck` and `archcheck` pass.

### Step 2 (SWG-793): The shipment of one order [core-implementer, sonnet, medium]

D2 with its place in the storefront role. Tests: not shipped yet, shipped with and without a tracking number, a corrected number, delivered, cancelled by a refund,
an unpaid order, a foreign and an unknown order, no email in the answer.

Done when the `shipping`, `shippingapi` and `apikeys` tests, `conformancecheck` and `archcheck` pass.

### Step 3 (SWG-794): Language of an order and mail jobs [core-implementer, opus, medium]

D6, the job table and its triggers from D4 and D5, the purge, and the setting of D7, which `processctl` passes to the monolith and shipping-svc. A set value has no effect in this step
beyond a clear startup message, so no jobs pile up. After steps 1 and 2. Tests: each trigger, a repeated event, paid and refunded in either order, a chargeback, the setting empty, the purge, a call without a language.

Done when the `shipping`, `shippingapi` and `processctl` tests, `conformancecheck` and `archcheck` pass.

### Step 3b (SWG-795): Sending the order mails [core-implementer, opus, medium]

The worker, the texts, the wait of D8 and the hourly limit; from here the setting works, and the proof fleet sets it. After step 3. Tests: each kind in both languages, two workers on one job, `store` away and
`store` too old, the email saved after the payment, no email at all, a refund before "shipped" goes out, a user deleted between event and mail, the limit reached, a title with characters
that mean something in mail.

Done when the `shipping` and `processctl` tests, `conformancecheck` and `archcheck` pass.

### Step 4 (SWG-796): My orders in the live shop [core-implementer, sonnet, medium]

The list in the account pages: number, date, products, amount and state, with "show more", empty and error states, for a member and for a guest during the visit. After step 1.

Done when typecheck, `npm test` and both builds pass.

### Step 5 (SWG-797): What happened to the order [core-implementer, sonnet, medium]

The order page gains the timeline from D1 and D2, the payment provider, the refund in progress and made, the address and the shipment with its tracking number. Checkout sends
the page's language with the address. The page promises no mail. After steps 1 to 4.

Done when typecheck, `npm test` and both builds pass, and an order is followed from payment to delivery and to a refund in the browser on the local monolith, with its mails in the
admin's mail outbox.

### Step 6 (SWG-798): Split proof and goldens [test-author, opus, medium]

A `splitproof` check through gateway-svc: a guest's paid and shipped order gives one mail of each kind to its email, the owner reads the shipment, a second guest does not. Goldens for this
plan. Part of the owner's next shared test run.

Done when splitproof and the full verify are green.
