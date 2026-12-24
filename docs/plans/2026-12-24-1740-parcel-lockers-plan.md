# Parcel lockers in the shop
Version: 1

Priority: next
Area: store

## Context

Owner, 2026-12-24: "I możemy zrobić kolejne", the go for the next roadmap items. This takes SWG-585. The owner did not see this plan before the work started; see **Chosen without the owner**.

Outcome: a customer picks "parcel locker" as the delivery, finds a locker by town, postal code or its code, and orders without typing a street. The operator, the ERP and the order page all name that locker.

Built and tried with a fake source of lockers. The real InPost one is an issue of its own, because it needs the owner: its documents contradict each other on whether a token is needed, and say nothing about caching and limits. Excluded as well: a map, creating the parcel or its label at the carrier, an uncollected parcel, Odoo's own pickup field, pickup in person (SWG-890).

### What exists

- `store.delivery_methods` has no kind; an order keeps a copy of its method. The quote uses only the price of a method.
- `shipping.addresses` keeps the address of an order; `set_address` works while the shipment is waiting, also after the payment. `shipping` reads the order through `Orders::find_order`. The purge deletes the address, and rows that cascade from it go with it.
- The ERP job reads the address once, when it makes the sales order, and writes name, two street lines, code, town, country and phone. A later change of the address never reaches the ERP.
- The live page asks for the address first, then the delivery. After "order" it makes the order, sends the address, then opens the payment.
- The mockup picks a locker on a drawn map.

## Decisions

- **D0 Only new tables, indexes and functions.**
- **D1 A delivery method has a kind**, `courier` or `locker`, kept in a new table by the method's key; no row means courier. An order keeps the kind of its method in a new table, written with the order. Both contracts name it as an optional field, left out for courier.
  The kind is chosen when a method is made and cannot be changed later. The admin form says that every `store`, `shipping` and gateway process and the page must run this version, and that lockers must be searchable, before a locker method is switched on.
- **D2 `shipping` owns lockers.** A provider trait gives two answers: a search, and one locker by its code. A locker is a carrier, a code, a name, two address lines, postal code, town, country and an optional note on where it stands. `SHIPPING_POINTS_PROVIDER` names the provider; unset means there are none, and the host starts as today. The only value now is `fake`, with invented lockers in a few towns. Like the fake ERP it can be set anywhere and logs a warning at start; every name it gives says "test".
- **D3 Search** is a public operation of `shipping` with the shop's key and without a sign-in: one text of 2 to 60 characters, at most 20 lockers back. It has a time limit and a cap on calls running at once. The lookup of one code for an order (D4) has a time limit and a share of calls of its own, which searches cannot use up. "No provider" and "no answer now" are told apart from "nothing found".
- **D4 The locker of an order.** `set_address` takes an optional locker code. `shipping` reads the order, with the kind of its method and its paid time, from `store` before it looks anything up. For an order whose method is a locker the code and a phone number are required; for any other order a code is refused.
  With a code the caller sends the street lines, postal code, town and country empty, and they are not checked; the name, phone and email are. `shipping` looks the code up itself, before its transaction opens, and writes the locker's own lines as the address. The second line is the code, then the locker's second line where both fit the limit; the code is never the part cut off. The locker is also kept as a row of a new table that cascades from the address, with carrier, code and name.
  So the ERP and an older service see a correct destination without knowing about lockers.
  Each refusal starts with a fixed word, a constant in `shippingapi`: code needed, code not allowed, unknown locker, phone needed, locker fixed (D5) are refusals of the request; no provider and no answer now are "unavailable". None of them can be read as "the order may have been made".
- **D5 Changing the locker.** Before the payment it works as changing an address does. A paid order refuses another locker. Because the payment can land between that check and the write, the guard that decides is in `shipping`: when the ERP asks for the address of a locker order, `address_for` writes a mark "handed out" in a new table under the row lock that `set_address` takes, and `set_address` refuses another locker once the mark is there. `address_for` reads the address after it holds that lock, in the transaction that writes the mark. The same locker sent again is a success, and a changed name, phone or email is then written in `shipping` only, as today. Setting a locker for the first time stays possible after the payment.
- **D6 Who sees it.** The customer's order page and `shipping`'s pages in the admin name the locker with its code. The orders page of `store` does not: it asks nothing of `shipping`. Mails stay without an address, as today.
- **D7 The page.** The steps become delivery, address, review. With a courier the address step is as today. With a locker the delivery step has the search and a list, and the address step asks only for name, email and phone.
  - The chosen locker is part of the personal draft and is cleared with it. An order already made counts as addressed only while no locker, method or address was picked since; otherwise the address step is asked again and the address sent again before the payment.
  - A saved address of an account only copies its name and phone. It is not remembered as the picked one, and saving to the address book is not offered. A street typed before the change to a locker is dropped from the draft when the order is made, and never sent.
  - The words of D4 lead somewhere: code needed and unknown locker to the choice of a locker, phone needed to the address step, no answer to "try again", no provider to another method, which cancels and replaces an unpaid order as today, while a paid one says that lockers cannot be chosen now and to try later, code not allowed to the delivery step with the methods read again, locker fixed to the order page.
  - The order page of a locker order reads the shipment also before the payment. When it has no locker, the page offers the choice of one with name, phone and email instead of the payment, and offers the same on a paid order.
  - When lockers cannot be searched now, the locker method says so and another method can be chosen.

### Chosen without the owner

Delivery before address, so that nobody types a street that is not used. A courier order that was paid without an address keeps the gap it has today. With a locker the customer's own street is not kept, so an invoice in the ERP carries the locker's address; companies come with the business accounts (SWG-618). A phone number is required for a locker. No change of locker after the payment. A list without a map.

## Invariants

1. An order with a locker method never gets a street address of the customer, and a courier order never gets a locker.
2. The locker's lines come from the provider, never from the browser.
3. Without a provider and without a locker method every answer is that of today.
4. The locker the customer and the admin see is the one the ERP was given.

## Steps

### Step 1 (SWG-911): The kind of a delivery method in `store` [core-implementer, opus, high]

D0 and D1 with the contract, the admin form and the copy on the order. Tests: a method without a row, a made method of each kind, the order's copy when the method is later switched off, an order made before, the quote and the free delivery threshold unchanged.

Done when the `store`, `storeapi` and `shipping` tests, `conformancecheck` and `archcheck` pass.

### Step 2 (SWG-912): Searching lockers in `shipping` [core-implementer, opus, high]

D2 and D3 with the fake provider and the setting in the tools that start the local stack. Tests: no provider, a search by town, postal code and code, too short and too long a text, nothing found, a provider that does not answer in time, the cap, a lookup while searches fill theirs. The storefront role gets the operation: `DEV_STOREFRONT_POLICY` and both lists in `docs/reference/shop.md`; the `dev-client` role stays as it is.

Done when the `shipping`, `shippingapi` and `apikeys` tests, `conformancecheck` and `archcheck` pass.

### Step 3 (SWG-913): The locker of an order [core-implementer, opus, high]

D4 to D6 in `shipping`. After steps 1 and 2. Tests: a missing, unknown and unasked-for code, a missing phone, lines from the page that differ from the locker's, a provider that does not answer, a change before and after the payment, one that races with the ERP reading the address in both orders, the same locker twice, each fixed word, the purge, the address the ERP job reads, an order of an older `store` without a kind.

Done when the `shipping`, `shippingapi` and `erp` tests, `conformancecheck` and `archcheck` pass.

### Step 4 (SWG-914): Delivery before address in the live shop [core-implementer, sonnet, medium]

The new order of steps of D7, for couriers only and in both languages. It needs no other step.

Done when typecheck, `npm test` and both builds pass.

### Step 4b (SWG-915): Lockers in the checkout [core-implementer, opus, high]

D7 without the order page. After steps 3 and 4. Tests: each word of D4, another locker picked after the order was made and the browser's back button, a change between courier and locker, a saved address, a reload.

Done when typecheck, `npm test` and both builds pass.

### Step 4c (SWG-916): Lockers on the order page and in the mockup [core-implementer, sonnet, medium]

The locker on the order page, the choice for an order without one, and in the mockup the list beside the map and the new order of steps. After step 4b.

Done when typecheck, `npm test` and both builds pass, and an order to a locker and one by courier are followed in the browser on the local monolith, as a guest and with an account.

### Step 5 (SWG-917): Split proof and goldens [test-author, opus, medium]

A `splitproof` check through gateway-svc: a search, an order with a locker, its address at the ERP. Goldens for this plan. Part of the owner's next shared test run.

Done when splitproof and the full verify are green.
