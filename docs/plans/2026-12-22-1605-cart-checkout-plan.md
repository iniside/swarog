# Cart and checkout in the live shop
Version: 1

Priority: next
Area: store

## Context

Owner, 2026-12-22: "dobra claude mozemy dalej leciec z implementacja funkcji z roadmapy". This opens the milestone Shop 3 with
SWG-586, SWG-584 (couriers only), SWG-592 and SWG-595.
The owner did not see this plan before the work started; see **Chosen without the owner**.

Outcome: a visitor puts products in a cart on the KOVAN pages, gives an address and an email, picks a delivery method with its
price, sees the full amount, orders and pays, with or without an account. The order page shows a readable number, the
breakdown and the time left to pay. The delivery price reaches the ERP order.

Excluded: parcel lockers (SWG-585) and pickup in person, which need an order without a street address; card or BLIK choice
(SWG-589); engraving, gifts and service products (SWG-587, SWG-668); company and VAT id (SWG-588); extending a reservation
(SWG-594); discounts, which have no source yet; order mail (SWG-580); the list of past orders (Shop 4).

### What exists

- `store` can already check out, take a payment and expire an order; `shipping` takes the order's address; the ERP job waits for
  that address. The storefront key may call none of it, and no live page does.
- `orders.total` is the one amount every payment path charges and checks.
- `shipping` requires `store`; `store` calls nothing in `shipping`.
- A reservation lasts 35 minutes from checkout and starts again with a payment session. Only a payment session returns the expiry, an order does not.
- A guest is a real user and may order; no guest page exists and no order carries an email.
- The embedded page `GET /shop` is the only page that can buy.

## Decisions

- **D1 The order is made at the last step.** Cart, address and delivery method stay in the browser until the customer presses
  "Order and pay". That press makes the guest when nobody is signed in, starts the checkout, saves the address and the email,
  and opens the payment, in this order. So a stock hold starts there, and an unfinished checkout leaves nothing on the server.
  Each part can be repeated after a lost answer without a second order.
- **D1a The browser's key.** The page stores the checkout key with the user id, the cart and the method before it sends. It keeps the key while the
  answer is unknown or the order can still be paid, and makes a new one when the cart or method changes or the order is cancelled, expired
  or paid. If the user changed while an answer is open, the page does not resend under the new user; it says the earlier order may hold
  stock until it expires.
- **D2 Delivery methods belong to `store`**, in a new table an operator edits in the admin: names in both languages, price and
  currency, an amount from which it is free, estimated days, the ERP product it is sold as, on or off. A public read
  lists the active ones. The free amount is per method and compares with the sum of the lines. The first method is switched on only after
  every store and erp process runs the version of step 4; `docs/reference/shop.md` says so.
- **D3 The delivery price is part of the total.** Checkout reads the method inside its own transaction and keeps its key, names
  and price with the order in a new table, so a later edit changes no order. `orders.total` stays the amount due, now with delivery, and
  the payment code does not change. Checkout without a method stays allowed only when no active method exists in the order's currency, so
  existing callers keep working on a shop without methods.
- **D4 The customer pays what they saw.** Checkout takes the total the page showed and refuses, without an order, when the server's
  differs. Method and shown total are optional on the wire, so existing callers still decode. The same key with other lines or another method is refused; the same request again returns the same order.
- **D5 The order says more**: number, sum of lines, delivery, total, when it was made and until when it can be paid. The number is
  short, random and readable, in a new table; older orders have none and show their id.
- **D6 A customer can cancel an unpaid order**, so coming back from the payment to change the cart frees the stock at once. It cancels
  like an expired order and, in the same transaction, deletes the order's reservations. A late payment is handled as for an expired order.
  A session recorded for an order that is no longer pending is queued for expiry in the same transaction, under the order's lock, and
  `begin_payment` answers Conflict. Cancelling a cancelled order succeeds.
- **D7 Two small reads.** The payment providers that can be used now, by name; and price, stock, currency and source of up to 50 products
  in one public call (SWG-592).
- **D8 The email belongs to the order's address** in `shipping`: a new table, written with the address in one transaction, read only by
  the ERP over the wire-only read, deleted by the same purge. No public operation returns it and no event carries it. The wire answer
  gains it as an optional field beside the address, not inside `Address`, which the address book uses too.
- **D9 The ERP order equals the payment.** `store.order_paid` gains an optional delivery part (key, name, price, ERP product). Both adapters add it as
  a line when the price is above zero, and pass the email to the customer record. With Odoo, a priced method without an ERP
  product stops the job for an operator with a clear message; it never sends a smaller order.
  Before it creates the sales order, the ERP job compares the stored total with its lines plus delivery and parks with a clear message when they differ.
- **D10 The storefront role gains exactly the operations these pages call**, each in the step that adds or first uses it. The `dev-client`
  policy gains none: it is at its size limit.
- **D11 Pages never read error texts.** After a refusal the page reads the products or the order again and shows what changed.
- **D12 `GET /shop` goes away** once the live pages can buy.

### Chosen without the owner

A guest can buy, and no order needs a verified email. Stock is held from "Order and pay", not from the start of checkout as in the
mock. There is one free-delivery amount per method. The cart lives in this browser and is not shared between devices. The address of an order that
was never paid stays until its user is deleted, as today; deleting it on expiry needs a new event and is a leftover.

## Invariants

1. The amount charged is the sum of the lines plus the delivery price stored with that order, and equals what the page showed.
2. One press, repeated any number of times, makes at most one order and one stock hold.
3. The ERP order's lines add up to the amount paid.
4. The email of an order is read by the ERP only, appears in no public answer, event or log, and goes with the user; the ERP's own copy goes
   only with `ERP_ANONYMIZE_ON_DELETE` on, as the address does today.
5. An order, its number, its address and its payment are out of reach of every other user, signed in or guest.

## Steps

### Step 1 (SWG-769): Delivery methods in the store [core-implementer, opus, medium]

D2: table, admin section with audit, public read, its place in the storefront role. Tests: free amount and currency rules, an inactive method, the
admin's refusals, 403 for a role without the operation.

Done when the `store`, `storeapi` and `apikeys` tests, `conformancecheck` and `archcheck` pass.

### Step 2 (SWG-770): Checkout with delivery [core-implementer, opus, medium]

D3, D4 and the event field of D9, after step 1. Tests: total with and below the free amount, a price edited after the order, a differing shown total, the same key
with the same and with another method, two concurrent presses with one key, an old stored event without the delivery part.

Done when the `store`, `storeapi` and `storeevents` tests, `conformancecheck` and `archcheck` pass.

### Step 2b (SWG-771): Number, breakdown and time limit on an order [core-implementer, sonnet, medium]

D5, after step 2; the admin's order view shows the same. Tests: an order with and without delivery, an older order without a number, a number that collides.

Done when the `store` and `storeapi` tests, `conformancecheck` and `archcheck` pass.

### Step 3 (SWG-772): Cancel an unpaid order, payment providers and the product check [core-implementer, opus, medium]

D6 and D7. Tests: cancel while the provider is opening the session, against a payment that arrives at the same moment and one that arrives later, cancel of a paid or foreign order,
stock free after a cancel, a product that is unknown, retired or sold out in the check.

Done when the `store`, `storeapi` and `apikeys` tests, `conformancecheck` and `archcheck` pass.

### Step 4 (SWG-773): Email with the address, and delivery in the ERP order [core-implementer, opus, medium]

D8 and the ERP part of D9, after step 2. Tests: the purge deletes the email, another user cannot set it, no public answer carries it, an event whose total exceeds its lines and has no delivery part parks, both adapters add the delivery line and the email, a free
delivery adds no line, a priced method without an ERP product stops the job.

Done when the `shipping`, `shippingapi` and `erp` tests, `conformancecheck` and `archcheck` pass.

### Step 5 (SWG-774): Cart in the live app [core-implementer, sonnet, medium]

A cart in the browser, "add to cart" with quantity on the product page, the count in the header, and the cart page with quantities, removal, the sum and
the check of D7 on opening: a changed price is shown, too large a quantity lowered, a sold-out line marked. One currency and one source per cart. After step 3.

Done when typecheck, `npm test` and both builds pass.

### Step 6 (SWG-775): Address, email and delivery pages [core-implementer, sonnet, medium]

The checkout frame with its steps, saved or new address, email (filled in from the account), delivery methods with prices and what is missing to free delivery, for a member and a
guest. After steps 1 and 5.

Done when typecheck, `npm test` and both builds pass.

### Step 7 (SWG-776): Review, order and pay [core-implementer, opus, medium]

The summary and the press of D1 with its repeats, D4's refusal and D11, then the provider's page. The storefront role gains the operations, and `docs/reference/shop.md` lists all of
them for the operator of a live host. Tests also: ordering the same cart again after a cancelled and after an expired order, and a lost answer followed by a
sign-in. After steps 2b, 3, 4 and 6.

Done when typecheck, `npm test`, both builds and the `apikeys` tests pass.

### Step 8 (SWG-777): The order page after payment [core-implementer, sonnet, medium]

One page per order: waiting for the payment's confirmation, paid with its summary, unpaid with the time left, "pay again" and "cancel", expired with "back to cart". It
promises no email. The cart empties once the order is paid. After steps 3 and 7.

Done when typecheck, `npm test` and both builds pass, and a purchase as a guest and as a member is seen in the browser on the local monolith.

### Step 9 (SWG-778): Remove the embedded shop page [core-implementer, sonnet, low]

D12: the page, its route and its mentions; `docs/reference/shop.md` describes the new way to buy. After step 8.

Done when the demo's tests, `checkmodules` and `archcheck` pass.

### Step 10 (SWG-779): Split proof and goldens [test-author, opus, medium]

A `splitproof` check through gateway-svc with the storefront key: a guest orders with delivery, pays with the fake provider, and the fake ERP's order adds up to the amount paid; a
second guest reads none of it. Goldens for this plan. Part of the owner's next shared test run.

Done when splitproof and the full verify are green.
