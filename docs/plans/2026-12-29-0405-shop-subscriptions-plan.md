# Shop: subscriptions
Version: 1

Priority: next
Area: store

## Context

Owner, 2026-12-29: "subskrypcje i stripe przydadza sie tez do innych rzeczy, wwiec sa istotne". The second of three plans of SWG-614 and SWG-604, after `2026-12-29-0110-payments-module-plan.md`, whose cards, charges and schedules it uses. The shop is a showcase to sell the shop itself; everything works on the pretended provider. The owner did not see this plan before the work started; see **Chosen without the owner**.

Outcome: a customer subscribes to a product that wears out, gets it every few months at a lower price, skips a delivery, changes the rhythm, the card or the address, pauses and ends it. Each period makes one ordinary order that is paid from the saved card, and is told by mail before. When the card fails, the customer learns what to do and nothing is lost.

Excluded: services such as sharpening with a collection (SWG-668), several products in one subscription, parcel lockers, companies, guests, promo codes and sets on these orders, an ERP's own recurring orders, a trial period, paying a year in advance.

### What exists

- `payments` (its plan): saved methods with consent, charges by key without the customer, refunds, `payments.charge_changed`, schedules with `payments.period_due`.
- `store`: `create_pending_on` makes an order for a plain user id with prices, stock hold and an expiry of its own per order; `mark_paid_on` checks the amount and sends `store.order_paid`, which `shipping`, `erp` and the mails follow; a payment that comes after the order was given up revives it today and sends it; providers have names and references. A payment session lives as long as the order, and Stripe allows 24 hours at most. `store` may not call `shipping`.
- `shipping` keeps the customer's address book (`saved_addresses`) and an address per order; without one the ERP waits. `set_address` needs the signed-in person.
- The mockup's page `UILayout/shop/src/pages/account/Subscriptions.tsx` has the list, skip, pause, rhythm, cancel with undo and the start; it has no card, address, failed payment or price change.

## Decisions

- **D0 A module of its own, `subscriptions`**, above `store`, `shipping`, `payments` and `accounts`, which none of them requires back. It keeps what is wanted and when; orders stay in `store`, addresses in `shipping`, cards in `payments`.
- **D1 What can be subscribed to.** The operator switches it on per product with a discount (0 to 50 %) and the rhythms to choose from (1, 2, 3, 6 months). Only physical products that are on sale. The storefront asks for the offers of up to 100 products at once.
- **D2 Starting.** A person with an account, no guest, a verified email, a saved card, a saved address in a country the shop sends to, a delivery method to an address, a quantity (1 to 10) and a rhythm. They see the price of a delivery with everything and agree to a text with its version and language kept. The first delivery is due at once: the start opens period 1 itself and the schedule begins with the second. One key makes one subscription. At most 20 that are not ended per person. Until step 4c is merged every start is refused.
- **D3 A period makes one order.** `period_due` makes one row per subscription and period number, and a worker with a lease takes it through: tell the customer, wait for the day, ask the price, open the order, copy the address, ask `store` to charge it, wait until `store` says paid. It reads the order's state from `store`, which sends no event for an order given up. Each step can be repeated after a stop and does nothing twice; the order's key is made of the subscription, the period and the try. A period is paid at most once. One period is open per subscription: one that comes due meanwhile is skipped, counted and told to the customer.
- **D4 Told before, and never more than was told.** The schedule of `payments` runs three days ahead of the delivery: `period_due` opens the period, the customer gets a mail with the day, the total and how to skip, and the charge comes on the delivery day, but not before three full days after the mail was handed over. Without a mail there is no charge; an address that is no longer verified counts as D8. When the total at the time of the charge is higher than the last one told, nothing is charged: a new mail tells it and the three days start again. A lower total is simply charged. For the first delivery the total agreed to at the start counts as told. Days are in the zone of the schedule.
- **D5 The order.** `store` gets calls without a route: the price of a recurring order, opening it for a person with a discount, charging it with a saved method, and giving it up. The discount lowers the unit price, rounded to the nearest minor unit, and is kept in a table of its own; free delivery is judged after it, and the smallest payable total of the shop holds. No sets, codes or companies, on a path of their own. The stock is held until the order's own end: 35 minutes, or three days once the customer has to pay by hand. While a charge of the order stands, the order does not end and its stock stays held, however long that takes; the sweep leaves it alone, and the 35 minutes count only without one. A payment session ends with the order or after 23 hours, whichever is earlier, and an ended one is replaced while the order is open. Otherwise it is an ordinary order in every list, with a word that it came from a subscription.
- **D6 `store` charges through `payments`.** `store` is the caller there and the order's id is the key, so `subscriptions` neither charges nor says that something was paid. Before the charge is asked for, `store` records it under the order's lock as the order's payment session at an internal provider. While it stands, any other payment of the order is refused, and giving the order up asks `payments` to cancel the charge first. Paying by hand opens only after `payments` confirmed the cancellation and `store` let go of the session. The internal provider answers state, refunds and disputes from `payments`; an event only makes `store` ask. Refunds whole and in part, reversals and disputes go the ways they go today. It is left out of the payment options, of a checkout, of the switches of methods and of the public webhook route. A payment for a recurring order that was given up or already paid never revives or pays it again: `store` keeps it as a mismatched payment and queues its refund in the same transaction. `store` now requires `payments`, which knows no shop.
- **D7 When the charge fails.** Declined: the order is given up, the customer gets a mail, and a new try with a new order follows after three and after seven days; after the third the subscription pauses. A new try starts only after `store` answers that the old order is given up and no charge or session can pay it any more. Changing the card tries again at once. The customer is needed: the charge is cancelled, and once that is confirmed the order stays open for three days and the mail leads to it, to be paid as any order; paid there the period is done, otherwise it counts as a failed try. While it is not known how a charge ended, nothing else is tried.
- **D8 Out of stock, off sale, no address, no card, no verified email, no method of delivery.** Nothing is charged. The customer gets a mail that says which, where one can be sent; the worker looks again each day for a week, then the period is skipped, after a second one in a row the subscription pauses. A card that was removed or expired marks the subscription at once, by the events of `payments`, since a schedule without a method tells no period; a new card is put on the schedule again.
- **D9 What the customer can do.** Skip the next delivery and take it back, change rhythm, quantity, address, card, delivery method, pause, resume, end. A skip is a mark on the next period, which then opens and closes without an order; until its day it can be taken off, and the schedule does not move. Nothing changes while the period's charge is on its way; the answer says so. Quantity, address and delivery method hold from the next period that was not told yet, or tell the open one anew. Ending needs no reason and stops everything that was not charged; for 30 days it can be taken up again. Orders already made stay as they are and are returned as any order.
- **D10 Deleted accounts.** The subscription ends, an open order without a charge is given up, texts and references of the person are emptied, a mark stops late writes. A recurring order whose charge succeeds after the deletion is refunded whole by `store`, since nothing can be sent any more. Orders stay as `store` keeps them.
- **D11 Mails**, in the customer's language to the verified address: started, coming, failed with the next try, the customer is needed, cannot be sent, a period skipped, paused, ended. Paid, shipped and refunded are the order's own mails, so `shipping` gets the email and the language together with the address. One row per mail, sent once, and not at all when it no longer holds. The links need the shop's address in the settings; without it no subscription can be started.
- **D12 The admin.** The offers, the list of subscriptions with state, next day and last error, what needs attention, the page of one with its periods and orders, and pause and end with a reason. No start in the customer's name.
- **D13 The pages.** The product page offers "one time" or "subscribe" with rhythm and saving; a start page with card, address, delivery and consent; the account's list as in the mockup with the missing states; the order says it came from a subscription. Polish and English. The mockup gets every state.

### Chosen without the owner

The module of its own instead of a part of `store`, since `store` may not ask `shipping` for the address. The first delivery at once. Three tries in a week. Three days of notice. No lockers at first. The discount of the example data is 10 %.

## Invariants

1. A period is paid at most once, and never without an order that will be sent or given back.
2. No charge above the total last told to the customer, nor without having told it, three days before for all but the first.
3. After the end or a pause no new charge starts; one already on its way ends in an order or in money given back.
4. `store` marks an order paid only by what the provider or `payments` answers, and an order given up is never sent.
5. The internal provider can be neither seen nor chosen by a customer.
6. Without `payments` armed the shop works as today and offers no subscription.

## Steps

### Step 1 (SWG-1016): The module, empty [core-implementer, opus, high]

The contract of the offers' reading, the module, its service and every list. Tests: it boots alone and in the monolith, no offers.

Done when the touched tests, `conformancecheck`, `archcheck` and `requirecheck` pass.

### Step 1a (SWG-1017): The offers [core-implementer, opus, medium]

D1 with its admin page. Tests: a product that went off sale, no provider armed, limits, two operators.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 2 (SWG-1018): Recurring orders in store [core-implementer, opus, high]

D5 without the charge, and the length of a payment session for every order. Tests: the price against the order, the discount, rounding and VAT, a total too small, the same key twice, the last piece with two orders at once, an end of three days against the sweep, a session replaced after 23 hours, a deleted person, an older reader of the order.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 2a (SWG-1019): Charging the order through payments [core-implementer, opus, high]

D6 up to paid, given up and open for paying by hand. After SWG-1006. Tests: another tab paying or cancelling at each moment, another amount, an event twice, early or lost, a cancellation that is not confirmed, a charge without an answer for longer than the order's end and then a success or a decline, a late success after the order was given up, the provider hidden and refused everywhere.

Done when the touched tests, `conformancecheck`, `archcheck` and `requirecheck` pass.

### Step 2b (SWG-1020): Money back for these orders [core-implementer, opus, high]

The rest of D6 and D10 in `store`. After SWG-1007. Tests: refunds whole and in part, one that fails later, a dispute opened, won and lost, a success after the deletion of the account and before it.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 2c (SWG-1021): The address of a recurring order [core-implementer, sonnet, high]

A call without a route in `shipping` that copies an address of the person's book to their order, together with the verified email and the language the caller gives. Tests: another person, a deleted address or account, twice, an order already sent, the order's mails go out.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 3 (SWG-1022): Starting [core-implementer, opus, high]

D2 with the schedule in `payments`, still refused from outside. After steps 1a and 2c and SWG-1008. Tests: each refusal, the same key twice, a lost answer of `payments`.

Done when the touched tests, `conformancecheck`, `archcheck` and `requirecheck` pass.

### Step 3a (SWG-1023): Changing, ending, deleted accounts [core-implementer, opus, high]

D9 and D10. Tests: two changes at once, a skip and its taking back around the day, ends of months, ending and taking up again, a deleted account in both orders.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 4 (SWG-1024): The period's way to a paid order [core-implementer, opus, high]

D3 and D4 for the good way, with the rows of the mails it needs. After step 2a. Tests: a stop after each step, two workers, a period told twice, a stop over the day of the mail, a higher and a lower total, a skip, pause and end at each step.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 4a (SWG-1025): A charge that fails [core-implementer, opus, high]

D7 and the one open period of D3. Tests: each card of the pretended provider, all three tries, the card changed between them, paid by hand and by hand too late, a second period due while the first waits.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 4b (SWG-1026): Mails [core-implementer, opus, medium]

D11: texts and sending. Tests: each text in both languages, sent once, no longer true, an unverified address, no address of the shop.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 4c (SWG-1027): A delivery that cannot be made [core-implementer, opus, high]

D8, and starting is opened. After step 4b. Tests: each reason and its end, the card removed and a new one, two skipped in a row.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 5 (SWG-1028): The admin [core-implementer, opus, medium]

D12 without the offers. Tests: each reason for attention, two operators at once, a deleted account.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 6 (SWG-1029): The account's page [core-implementer, opus, high]

The list and the changes of D13, with the mockup's missing states. Tests: each state, each refusal, two tabs, an older service, sign-out, both languages.

Done when typecheck, `npm test` and both builds pass.

### Step 6a (SWG-1030): Subscribing from a product [core-implementer, opus, high]

The product page, the start page and the word at the order. After step 6. Tests: no offer, no card yet and back from saving one, no address, a price that changed, both languages.

Done when typecheck, `npm test` and both builds pass, and in the browser on the local monolith a subscription is started, its order paid from the saved card, skipped, paused and ended, and a declined card is replaced.

### Step 7 (SWG-1031): Split proof and goldens [test-author, opus, medium]

A `splitproof` check through gateway-svc: a start, its order paid over the wire, a refund. Part of the owner's next shared test run.

Done when splitproof and the full verify are green.
