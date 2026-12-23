# A customer's decision on a problem order
Version: 1

Priority: next
Area: store

## Context

Owner's standing order: take the next roadmap item when one ends. This is SWG-598. The owner did not see this plan before it was written; see **Chosen without the owner**.

Outcome: a customer whose paid order lacks stock is told so, and chooses on the order page between waiting and the whole money back; a customer whose payment did not match an unpaid order asks for it back there. The operator sees the choice.

Excluded: paying the rest (one payment per order everywhere, and no provider here can underpay), refunding only the missing item (the ERP cannot lower a confirmed order; a later plan), a button to cancel after a late payment, any change of the automatic refund timer's rule other than skipping a customer who waits, a deadline for a customer who does not answer.

### What exists

- `store` marks a paid order `out_of_stock` at the payment, or later when a stock update leaves a product short; the later mark is set on every paid order with that product. Which line is short is not stored, and only a whole refund clears the mark.
- A payment of a wrong amount or currency, or a second one, is kept as a mismatch; an unpaid order stays unpaid and expires.
- A whole refund is one job per payment, so a repeat does nothing; today only an operator or the timer starts it. The timer refunds marked orders and knows no choice.
- `store` does not know that a parcel was sent; `shipping` does, and learns it from the ERP with up to a minute's delay. A refund after sending already raises an ERP problem for the operator.
- The order page shows a banner that promises a contact nobody makes. No mail tells of a problem.
- Lists of reasons, states and mail kinds are closed by checks and by readers in older processes, so new values are impossible and new tables are the way.

## Decisions

- **D1 Two choices for missing stock: wait, or the whole order's money back.** The money back is asked for at once, without an operator, while the order is paid, marked `out_of_stock` and not sent. Waiting can be changed to the money back until it is sent; the money back is final.
- **D2 The customer asks `shipping`**, which checks the owner and refuses only a shipment that is shipped or delivered, then asks `store` through its contract. A cancelled shipment does not refuse. For an order without a shipment, `store` tells the owner. Once the owner is confirmed, `store` answers a repeat of the recorded choice before it checks the state, the mark or a refund. Every refusal of `store` is a typed answer, never `NotFound`, which means an older `store`; `shipping` tells the customer the same `NotFound` for another user's order and an unknown one. `store` decides again under the order's lock: state, mark, no refund or return payment already begun. It records the choice and, for the money back, starts the existing whole refund, never restarting a parked one.
- **D3 A mismatched payment of an unpaid order** can be asked back the same way: the amount received, to the way it came. It covers every mismatched payment the order holds while it is unpaid, one refund each. The order can still be paid correctly afterwards, and then has its full stock choice. The second payment of a paid order stays with the operator.
  The order's answer carries, for each mismatched payment, the amount, the currency, and whether its return was asked for or made. This stays after the mismatch is cleared.
- **D4 The stock choice is a new table in `store`**: one row per order, with the choice, its time and a revision. It concerns only the payment that paid the order. Asking back a mismatched payment is a separate request kept by payment (provider and reference). It never sets or blocks the stock choice. An answer for an order may carry it; older readers ignore it. A repeat of the same choice answers the same.
- **D5 The timer and "wait"**: this version's timer skips orders whose customer waits, through a new function, which reads the choice after it holds the order's lock, in a statement of its own. An older process still refunds them, so the docs say to keep the timer off until every `store` process is upgraded.
- **D6 Words that are true**: the page says the order "may be delayed because a product is short", not which product. A late payment gets the mockup's text and no button. The banner ends when the order was sent, delivered or refunded.
- **D7 One mail when an order is marked**, with a link to the order page and both choices in words. It needs a new durable event of `store`, once per order; an older `store` sends none. A choice needs no mail of its own. The refund of a paid order already has one; that of a mismatched payment has none, and the order page shows it.
  It is not sent once the order was sent, delivered, cancelled, refunded or charged back, a refund was asked for, or the customer has chosen. This is checked when it goes out. Orders marked before the upgrade get no mail, only the page. The mails share the hourly limit, so one stock drop can delay others.
- **D8 The operator** sees the choice and its time on the order, can filter orders whose customer waits, and keeps the refund button. A choice never blocks the operator.
- **D9 A server without the operation, or one that cannot be reached, is "try later"**, never a refusal. The storefront role gets the operation after every gateway, `store` and `shipping` process is upgraded.

### Chosen without the owner

The whole order only; the refund starts without approval; the mark also reaches orders the warehouse could still fill, and each of their customers may take the money back; silence means waiting, and the operator decides; no give-back of a promo code's use (the operator makes a new code). For a lawyer: how soon a customer must be told and refunded, whether silence may mean waiting, delivery costs, orders revived by a late payment, how a guest without the browser session chooses.

## Invariants

1. A customer's choice starts at most one whole refund per payment, and none for an order that `shipping` already knew as sent when it was asked. A dispatch recorded after that check may meet a refund; the ERP's `refund_after_shipped` then tells the operator.
2. Only the order's owner can choose, and nobody else learns that the order exists.
3. No choice changes an order's lines, prices, total or state by itself; only the existing refund does.
4. A stock choice "refund" has a refund job for the payment that paid the order, and a request for a mismatched payment has one for that payment, in the same transaction.
5. With this version alone running, no timer refunds an order whose customer waits.

## Steps

### Step 1 (SWG-875): The choice in `store` [core-implementer, opus, high]

D1 to D5 on the side of `store`: table, function, the wire method, the choice on an order, the timer. After SWG-867. Tests: each state and mark, a repeat, two choices at once, wait then refund, a parked refund, a mismatch on an unpaid, expired and paid order, a mismatch asked back, then a correct payment, then short of stock; two mismatches on one order, the answer before and after their refunds; a partial refund already begun; the timer, and a "wait" committed between its selection and its lock.

Done when the `store` and `storeapi` tests, `conformancecheck` and `archcheck` pass.

### Step 2 (SWG-876): The customer's operation in `shipping` [core-implementer, opus, medium]

D2 and D9 with the contract and the `apikeys` storefront role. After step 1. Tests: another user, also with a repeat on an order without a shipment, sent and delivered, an older or silent `store`, a repeat after the refund was made, a cancelled shipment, an order without an address, a dispatch recorded between the check and `store`'s decision.

Done when the `shipping`, `shippingapi` and `apikeys` tests, `conformancecheck` and `archcheck` pass.

### Step 3 (SWG-877): The event and the mail [core-implementer, opus, medium]

D7: the event with its topic, the mail job in a new table, the texts in both languages. After step 1. Tests: once per order although marked twice, a refund before the mail, sent before the mail, chosen before the mail, several hundred orders marked by one stock update, a deleted user, the hourly limit.

Done when the `store` and `shipping` tests, `topiccheck` except its golden, `conformancecheck` and `archcheck` pass.

### Step 4 (SWG-878): The choice in the admin [core-implementer, sonnet, low]

D8. After step 1 and SWG-868.

Done when the `store` tests and `archcheck` pass.

### Step 5 (SWG-879): The order page [core-implementer, sonnet, medium]

D1, D3, D6 and D9 on the live order page, with a question before the money back; the mockup loses "pay the rest" and "refund this item" and gets the true texts. After step 2 and SWG-870.

Done when typecheck, `npm test` and both builds pass, and waiting, the money back and a mismatch are followed in the browser on the local monolith.

### Step 6 (SWG-880): Split proof and goldens [test-author, opus, medium]

A `splitproof` check through gateway-svc: an order short of stock, wait, then the money back, the ERP order cancelled, the mail. Part of the owner's shared test run.

Done when splitproof and the full verify are green.
