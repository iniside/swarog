# Promo codes in the shop
Version: 1

Priority: next
Area: store

## Context

Owner, 2026-12-23: "claude miales robic a nie czekac", with the standing order to take the next roadmap item when a plan ends. This takes the codes of SWG-611 and the code part of
SWG-617. The owner did not see this plan before the work started; see **Chosen without the owner**.

Outcome: an operator makes a code with a percentage, dates and limits; a customer types it in the cart, sees what it takes off, pays the lower price and finds the discount on the order and in the mail.

Excluded: bundles and any automatic discount (the next plan: they need lines split into pieces with and without the discount), amounts instead of percentages, free delivery by code,
two codes on one order, gift cards (SWG-612), points (SWG-613), codes tied to one person, the reason of a lower price in the ERP.

### What exists

- One function in `store` prices a checkout and writes the order. Later readers (payment, refund limits, returns, ERP jobs, mails) rely on: sum of quantity times `order_lines.unit_price`, plus delivery, equals
  `orders.total`, equals what is paid.
- `order_lines` cannot hold a negative line or one without a product, and an order of zero cannot be paid.
- The page sends `shown_total`; the server refuses a checkout whose total differs. A caller may leave it out.
- A repeated checkout with the same key returns the first order after comparing its content.
- Delivery prices came as an operator's table with a revision and a snapshot table per order. That is the pattern here.
- An older `store` process ignores a request field it does not know and prices without it.
- The ERP adapter sends product, quantity and unit price, nothing else.
- The mockup has the code field, its texts and the discount row; its free-delivery threshold is measured before the discount.

## Decisions

- **D0 Only new tables, indexes and functions.** No existing table or function changes: an older process that starts puts its own function bodies back.
- **D1 The discount goes into the unit price.** `order_lines.unit_price` is what the customer pays for a piece, so every later reader stays right, in older processes too, and the ERP needs no change.
  The list price per line, the code, its percentage and the sum taken off are kept in new tables beside the order.
- **D2 One rounding rule, in one place.** The discount of one piece is its price times the percentage, rounded to the nearest minor unit, halves up, and a priced piece never costs less than one minor unit. Only `store` calculates;
  the page shows its numbers. A code that takes nothing off a cart does not apply to it, since the total would hide an older process that ignored the code. Neither does one whose total would be below a smallest payable amount, a setting in minor units, 200 by default and the same number in every currency,
  as payment providers refuse tiny charges. It is measured on the total with delivery, so a quote without a method does not judge it. The quote says both.
- **D3 A code** has 4 to 32 ASCII letters, digits and hyphens, is compared without case, and is never reused or renamed. It has a percentage from 1 to 90, an optional start and end, an optional limit of uses, an
  optional limit of one use per account, an optional smallest sum of products with its currency, and applies to all products or to named ones. An operator can switch it off; it is never deleted.
  Named products are product ids; the family is never read, so a variant that joins later is not covered and one that leaves stays covered. The smallest sum counts the products the code applies to, at list prices; a cart in another currency gets "does not apply to this cart".
  A code is no secret: its dates and limits are the guard, and the admin page says so.
- **D4 A quote** is a public read: lines, a code and a delivery method give the list prices, the prices with the code, the sum taken off, the delivery price and the total, or why the code does not apply. Unknown, off, not
  started, ended and used-up codes get the same answer, "not valid", here and at the checkout, except as D6 says. A sum too small and no product it applies to are said plainly. It needs no session and never speaks of an account: that an account already used the code only the checkout tells.
  The delivery method is optional; without one the total is that of the products. It holds no stock, writes nothing, stops counting uses at the limit and has the limits of `checkProducts`.
- **D5 The checkout takes the code** and decides everything again. The order of locks is: products by id, the check whether the key was used, then the code's row; its settings, named products and uses are read by statements after that lock. The operator's save locks the code's row first and takes no product lock. A request with a code must carry `shown_total`. A code that does not apply refuses the checkout; it never falls back
  to the full price, and each refusal's message starts with a fixed word for its reason, a constant in `storeapi` that the contract documents and a test pins; the page reads that word only. `opsapi::Error` does not change. A repeated checkout also compares the code. An order keeps its price when the code ends before the payment.
- **D6 Uses are counted, not kept in a counter**: orders with the code whose state is not `cancelled`, read under the lock, for the limit and for the account rule. A pending order past its time counts until the store cancels it, because starting its payment can still renew it. So a cancelled order
  gives its use back, whichever process cancelled it; a refunded or returned one does not. A payment recorded after its order was cancelled can exceed both limits by that order.
  The customer's own unpaid order counts too. A quote never cancels anything. While this browser's attempt has a payable order for the same lines, method and code, the page shows that order's own numbers and goes on with it. For a changed cart, "order and pay" cancels the earlier order before the new checkout, as today.
  When the quote says "not valid" and the attempt's payable order has this code, the page says that this order holds it and offers to cancel it and ask again. For an order the page cannot cancel, the checkout answers "held by your unpaid order".
- **D7 The free-delivery threshold is measured before the discount**, as in the mockup.
- **D8 Offers do not change.** Listings, price alerts, "was" prices and the price history ignore codes.
- **D9 A return is worth what was paid** for the piece. Nothing is taken back from the pieces that stay.
- **D10 The first code is switched on only after every gateway and `store` process runs this version.** An older `store` ignores the code, and `shown_total` then refuses the order. Going back to an older version means switching all codes off first. The admin page and `docs/reference/shop.md` say so.

### Chosen without the owner

No money below 2.00 through a code; percentages only; one code per order; it also applies to products already reduced; a use per account, so a guest can repeat it with a new visit and the limit of uses is the real guard; a refund does not give the use back; the ERP shows the lower price without its reason, the
code is on the shop's order page in the admin, so SWG-611 stays open for that reason and for bundles. Questions for a lawyer before real sales: whether a public code must show the lowest price of 30 days, whether its price counts as one later, what the terms of a code must state.

## Invariants

1. For every order: quantity times unit price over its lines, plus delivery, equals the total, equals the amount asked of the payment provider.
2. No caller that sends `shown_total` pays another price than the one shown: the order has the discount the customer saw, or there is no order. A caller that sends a code without `shown_total` is refused by every process of this version; an older process ignores the code (D10).
3. When an order with a code is made, its uses, this one included, are within the limit and the account rule in force at that moment.
4. The list price less the discount equals the unit price on every line, and an order's code data never changes after it was written.
5. An order without a code is priced, stored and answered as today.

## Steps

### Step 1 (SWG-865): Codes in `store` [core-implementer, opus, high]

D0, D2, D3 and D6: the tables, indexed for counting by code, the operator's save function with a revision, the rule that prices lines and says why a code does not apply. No public call yet. Tests: rounding at the edges, a code that takes nothing off, the smallest payable amount, each reason, named products and a variant that joins
or leaves a family, two currencies, two saves at once.

Done when the `store` tests, `conformancecheck` and `archcheck` pass.

### Step 1b (SWG-866): The quote [core-implementer, opus, medium]

D4, D7 and D8 with the contract and the storefront role. After step 1. Tests: each answer, the same words for every code that is not valid, a delivery product, a sum around the free-delivery threshold, no method, a small cart without a method and with one, a caller without an account.

Done when the `store`, `storeapi` and `apikeys` tests, `conformancecheck` and `archcheck` pass.

### Step 2 (SWG-867): A checkout with a code [core-implementer, opus, high]

D1, D5, D6 and D9, with the optional code and list prices on the answers for an order. After step 1b. Tests: two checkouts for the last use, the same request twice at once for the last use, one account twice at once, the start of a payment racing the last use at the expiry, the caller's own unpaid order, a repeat with the same, another and no code, a code switched off or changed between quote and checkout, no `shown_total`, an expired order giving its use back,
a late payment, whole and partial refund, a return, the ERP job of a discounted order.

Done when the `store`, `storeapi`, `shipping` and `erp` tests, `conformancecheck` and `archcheck` pass.

### Step 3 (SWG-868): Codes in the admin [core-implementer, sonnet, medium]

A page in the Shop group after the delivery methods page: list, new, edit with the revision, on and off, uses so far, the warnings of D3 and D10; adding all present variants of a family; the code, list prices and discount on an order. After step 2.

Done when the `store` tests, `conformancecheck` and `archcheck` pass.

### Step 4 (SWG-869): The discount in the order mail [core-implementer, sonnet, low]

Lines at the list price, one row with the code and what it took off, delivery, total, in both languages; an older `store` or an order without a code gives the mail of today. After step 2.

Done when the `shipping` tests pass.

### Step 5 (SWG-870): The discount on orders in the live shop [core-implementer, sonnet, low]

The order page and the list of orders show list prices, the code and what it took off. After step 2.

Done when typecheck, `npm test` and both builds pass.

### Step 5b (SWG-871): Codes in the live cart and checkout [core-implementer, sonnet, high]

The code field in the cart and the discount in the cart, the checkout summary and the review step, with the mockup's look and texts; the numbers come from the quote, never from the mock's own rule. The code stays with the cart in the browser, belongs to the remembered attempt, and leaves with the order.
Only a press cancels the earlier unpaid order (D6). Each refusal has its answer: "already used" takes the code off, a changed price asks for a new quote. A server without the quote shows no code field. After step 5. Tests: the cart changed after the payment was opened, for a last-use code and a once-per-account code; opening the cart or the review step while a payment is open cancels nothing; coming back with the same cart and the last use goes on with the same order.

Done when typecheck, `npm test` and both builds pass, and a purchase with a code, its mail and a return are followed in the browser on the local monolith.

### Step 6 (SWG-872): Split proof and goldens [test-author, opus, medium]

A `splitproof` check through gateway-svc: a purchase with a code, the amount paid, the ERP order's lines, a return's value, a used-up code. Goldens for this plan. Part of the owner's next shared test run.

Done when splitproof and the full verify are green.
