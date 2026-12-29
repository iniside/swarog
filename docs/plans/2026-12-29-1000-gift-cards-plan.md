# Shop: gift cards
Version: 1

Priority: later
Area: store

## Context

SWG-612 of the shop's roadmap. The owner, 2026-12-28 and 29: finish the roadmap items one after another; the shop is a showcase to sell the shop itself. The owner did not see this plan before the work started; see **Chosen without the owner**.

Outcome: a signed-in customer adds a gift card to the account by its code, sees what is left on it and pays with it at the checkout, alone or together with the payment provider. Money given back returns to the card. A customer buys a card for somebody, who gets it by mail on a chosen day. The operator issues, blocks and corrects cards. Loyalty points can then be spent on a card (SWG-1041).

Excluded: cards that run out, cards in company orders and recurring orders, more than one card per order, cards for guests, cards as a stocked product, printed cards, telling the ERP which part was paid by card.

### What exists (code of git `aaf1fbba1`)

- `store` takes one payment for the whole total: the amount sent to the provider and the limits of methods (`modules/store/src/payments.rs:279,475,541`), the check of a payment (`orders.rs:532`), a whole refund (`refunds.rs:147,174`), a returned payment (`returned_payments.rs:50`), the operator's texts (`admin_orders.rs:396,525`, `refund_problems.rs:61`). A partial refund names one provider and compares the whole amount of its row (`partial_refund_worker.rs:88,301`).
- Nothing compares the amount of an open provider session with the order: a repeat gives the session back (`payments.rs:570,645`), and the pretended provider does the same.
- `Providers` has one place for an internal provider, taken by `payments` (`payments.rs:253,398`); refunds run in two lanes, `payments` and the rest (`refunds.rs:32`).
- The store cancels orders in SQL and tells nobody. `store.order_paid` and `store.order_refunded` name no provider. The ERP job parks an order whose lines and delivery do not add up to `total`.
- `store` cannot sell a card as a product: `products.kind` allows only `physical`, the contract as well, and every order takes stock and a delivery.
- `payments` charges only a saved card and has no page for a single payment; the consent given to saving covers repeated orders only. `payments.charges.method_id` is text without a foreign key.
- The body of a mail stays in the event log for a day; this is accepted (`api/mail/events/src/lib.rs:11`). Contract calls get no IP address; the front door allows 20 requests a second per address.
- Mockup: `UILayout/shop/src/pages/account/GiftCards.tsx`, the card field of the cart in `features/browse/CartParts.tsx`. It folds the card into the discount, which this plan corrects.

## Decisions

- **D0 A card is a means of payment, not a discount.** Total, lines, VAT, `store.order_paid`, points and the ERP order do not change. Only what the provider is asked for gets smaller.
- **D1 A module of its own, `giftcards`**, owns cards, codes, balances and holds, with one ledger that is only added to. `store` and later `loyalty` ask it; it asks `payments` to sell a card and `accounts` for the confirmed email of a buyer, and hears both through events. It does not require `store`. `wallet` is not used.
- **D2 A card belongs to an account.** A card is made without an owner and with a code, or for an account at once and without a code. Adding a code to the account gives the card to it for good; after that the code opens nothing. Paying, the balance and the history need the owner. Guests are refused.
- **D3 The code** is random, at least 100 bits, in groups that are easy to read. Only its digest is kept; the code itself exists in the mail or in the operator's one answer. It is made when it is sent, so a card that waits for its day has none yet. Sending again makes a new code and ends the old one, as long as nobody has added the card. Every wrong code has the same answer; wrong ones are counted per user, and after 10 in an hour the call is refused for the rest of it. A code is never logged.
- **D4 Holding.** An order takes money from a card by a hold with a key: `hold(key, card, user, order's currency, at most)` answers the amount held, the smaller of the balance and the limit; the caller also names the least that must be left to pay when the card does not cover all, and the hold is that much smaller; a hold of nothing is refused and kept as released. A hold lowers what is left at once and never runs out by itself. It ends in one of two ways, both final and repeatable: released, or spent. Releasing a key that is not known is kept as released, so a hold that arrives later under it is refused. Releasing always works, on a blocked or closed card too; on a closed one the value is removed in the ledger at once. `give_back(key of the hold, key of the return, amount)` returns value of a spent hold to the card, together never more than was spent; asked of a hold that is not spent yet, it spends it first. The store gives as key the id of its own row, a new one for each attempt.
- **D5 One place in the store knows the split:** `store.order_cards` (id, order, user, card, state, amount held, times), at most one row per order that is not released, and the SQL function `store.provider_due(order)`: the total less the amount held or spent, which is what an outside provider is asked for. A second function, `store.payment_amount(order, provider)`, is what the payment that paid the order was worth: the card's part when the provider is `giftcards`, else `provider_due`. Sending and the limits of methods read the first; the check of a payment, refunds, returned payments, refund problems (`refund_problems.rs:79`), the operator's texts (`admin_orders.rs:396,522`) and the payouts plan's comparison (SWG-1054) read the second, with the provider of the payment. `left to refund` (`admin_refunds.rs:41,67`, `refund_problems.rs:61`), the cap over all refunds (`partial_refunds.rs:144`) and `received` stay on the total. Without a card both functions answer the total.
- **D6 Putting a card on an order** happens on the pending order between the address and the payment, and can be undone until it is paid. Refused: an order that is not pending, runs out, is recurring, of a company, in another currency than the card, or somebody else's card.
  1. Under the order's lock a row `asking` is written; while it stands, paying answers "try again".
  2. An open session at the provider is closed first, as with a change of the method; if the provider cannot say it is closed, or it is being paid, the row is released and the call refused.
  3. `giftcards` is asked without a connection to the database held; its answer is written as `held` with the amount only when the row is still `asking` and the order still pending; otherwise the row becomes `releasing`.
  4. The least that must be left is the smallest payable amount (2 zł by default), or nothing when the card covers all.
  A lost answer: the same call goes on with the same row; a row still `asking` after some minutes becomes `releasing`. Taking off blocks paying in the same way, closes the session, then releases.
  The store decides a release first: under the order's lock the row becomes `releasing`, which counts nothing in `provider_due`; only then is `giftcards` told, by a worker until it lands.
- **D7 The amount of a session.** Each session is recorded with its amount. A session at another amount than `provider_due` is never given to the customer again: it is replaced as with a change of the method. `record_session` checks the amount under the order's lock, so a card put on beside a payment that is starting leaves no session at the old amount.
- **D8 Paid.** A payment is right when it equals `payment_amount(order, its provider)`: for an outside provider what is due, for `giftcards` the card's part. The part of the card is safe through its hold, so marking the order paid also marks the card's row to be spent, in one transaction; a worker tells `giftcards` until it lands. An order covered wholly by a card is paid by a call of its own: it locks the order's products and then the order, as `mark_paid_on` does, checks under both that the hold is recorded, the order pending and no session open, and marks it paid through the ordinary `mark_paid_on` with the internal provider `giftcards`, the row's id as reference and the card's part as the amount, without any call to another module. An ordinary payment is refused when nothing is due. The name `giftcards` is reserved among the providers.
- **D9 Not paid.** Besides the releases of D6, a hold is released only when the order is cancelled and every session of it is closed for good: earlier ones, ones being opened and take-overs included. A payment that still comes for a cancelled order that ever had a row in `order_cards`, and is not what is due, is kept as a mismatch and its refund is queued in the same transaction, as for recurring orders today. On a pending order a mismatch stays held for the customer's choice, as now.
- **D10 Given back.** A whole refund returns the provider's part to the provider and the card's part to the card; the order is refunded and told once, when the provider's part is made, and the card's return is queued in the same transaction. An order paid wholly by card has one return with one key: the refund's own job, and no second one. Partial refunds take the provider's part first and then the card's; the share of the card stands in a side table and the row keeps the whole amount. The card's share goes out only once the provider's part is made. When that fails later, `store.partial_refund_settled` says `failed` as today, and an additive optional field tells the share that stays on the card; `loyalty` and the returns in `shipping` read it. The cap and everything shown as left count that share, from one SQL function. When a dispute and a whole refund meet, the state is as today, and the card's part goes back with the refund once. A dispute at the bank concerns the provider's part only; the card's part goes back only by the operator. A payment returned at the provider's own page counts as whole when it covers the provider's part, and then the card's part goes back too.
- **D11 Lanes.** Refunds of `giftcards` run in a lane of their own, so a module that does not answer delays nobody else. A return to a card that is refused for good becomes a problem the operator sees among the refund problems.
- **D12 Selling.** `payments` learns a payment on the provider's page without a saved card: `Pages::open_page(caller, key, user, amount, currency, title, email, language, return address)`, its state, and closing it. It keeps an own table; when the customer has paid, the module writes an ordinary paid charge under the same caller and key, so refunds, disputes, events and payouts work as they are.
  - The page's id becomes the charge's id and is the mark (`CHARGE_MARK`) on the payment from the start; no order id and no `client_reference_id` is set, so the store leaves it alone. The charge's method and customer references are empty text, and the contract says so.
  - One `(caller, key)` is a page or an ordinary charge, never both.
  - Webhooks know open and closed pages as ours; a refund or a dispute that comes before the charge waits, and making the charge makes its returns due.
  - A job asks the provider about each page, not only webhooks, as an older process drops them.
  - A page paid after closing or after the account was deleted still becomes a paid charge, and the caller decides. `giftcards` sells an amount from the list or between two limits, set by the operator, to a signed-in customer with a confirmed email; the card exists from the paid charge on.
- **D13 Sending.** The buyer names the recipient's email, a name, a message of up to 200 characters and a day, today at the earliest; on that day at 9:00 in Warsaw a worker makes the code and puts the mail out in one transaction. The buyer sees the state of what they bought (waiting, sent, added), never the code or the balance. While nobody has added it, the buyer can have it sent again, also to a corrected address, three times.
- **D14 Taking a sale back.** The operator takes back a sold card nobody has used: the card is blocked and its value removed first, then the money is given back through `payments`; if that fails for good, it is a problem the operator sees and can repeat. A dispute over the sale blocks the card; what was already spent stays the shop's loss and is shown.
- **D15 The operator** switches cards on (off at the start; on only when no older `store` runs, as one would park refunds to cards and ask a provider for the full total), sets amounts and limits, issues a card for an account or a mail address with a reason, blocks and unblocks, corrects a balance with a reason, and sees a card with its ledger. A block stops new holds; a hold that stands is still spent, and returns still land. Each card keeps where it comes from: sold, issued by the operator, or given for points.
- **D16 Deleted accounts.** The mark stops late writes; the account's cards are closed with their balance removed in the ledger, and names, addresses and messages are deleted. The page warns before with the amount. A return to a closed card is a problem of D11. A card bought by the deleted account and added by somebody else keeps working.
- **D17 The pages.** Account page as in the mockup: cards with balance and history, adding a code, buying. At the checkout: choosing a card of the account or adding a code, "from the card X, left to pay Y"; when nothing is left no choice of payment and a button that says so. The order's page shows both parts, also for refunds. The mails about refunds say which part goes to the card; `shipping` reads it from an additive optional field of the refund events. Polish and English. Mockup corrected: a means of payment and not a discount, VAT before the card, states blocked and closed.

### Chosen without the owner

Payment and not discount. Provider's part first in a partial refund. No running out. No companies and guests. One card per order. The money of a disputed order's card part stays until the operator decides. Cards belong to an account after the first use of the code.

## Invariants

1. The ledger of a card adds up to its balance, and the balance is never below zero.
2. For an order that is paid: provider's payment plus card's part equals the total. What is given back never exceeds either part.
3. No key makes a hold, a return, a card or a sale twice, whatever answer is lost.
4. A hold stands as long as a payment for the order can still come.
5. Without `giftcards` the shop sells as today; an order without a card asks it nothing.
6. No code is stored or logged outside the mail.
7. New tables only: no change to merged tables, nothing dropped. PostgreSQL 14.

## Steps

### Step 1 (SWG-1062): The module, empty [core-implementer, opus, high]

The contract with the person's reading and an answer "off", the module, its service, every list a new module touches, the mark of deleted accounts, the optional peer of `store`. Tests: it boots alone and in the monolith; `store-svc` runs without it.

Done when the touched tests, `conformancecheck`, `archcheck` and `requirecheck` pass.

### Step 2 (SWG-1063): Cards, codes, ledger [core-implementer, opus, high]

D2, D3 and the ledger of D1 with making a card by key, adding a code, balance and history. Tests: the same key twice, two people with one code at once, the count of wrong codes, a blocked card, a guest, a deleted account (D16).

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 2a (SWG-1064): Holding [core-implementer, opus, high]

D4. Tests: two orders at once on one card, each call repeated, release after spend and the other way round, returns above what was spent, a block between hold and spend, a release before its hold arrives, a release and a return after the account was deleted.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 3 (SWG-1065): The amount of a session [core-implementer, opus, high]

D7 and `store.provider_due` with `store.order_cards`, still empty: every place that reads the total as the payment reads the function. No behaviour changes for an order without a card. Tests: a session at another amount is replaced, also beside a payment that is starting; the pretended provider and the double of Stripe. SWG-1054 (payouts) compares with `payment_amount`; whichever lands second adapts.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 3a (SWG-1066): A card on an order [core-implementer, opus, high]

D6 and the releasing of D9 with its worker. After steps 2a and 3. Tests: a lost answer at each call, put on and taken off twice, two tabs, an order that runs out meanwhile, a small remainder, the module away, each refusal.

Done when the touched tests, `conformancecheck`, `archcheck` and `requirecheck` pass.

### Step 3b (SWG-1067): Paying [core-implementer, opus, high]

D8 and the late payment of D9: a mixed order, an order wholly by card, spending. Starting stays closed by the setting of D15. Tests: paid once from two sides at once, a payment after the release given back by itself, a payment and a checkout of the same products beside a payment by card, a stop between marking and spending, stock and events the same as for any order.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 4 (SWG-1068): Whole refunds [core-implementer, opus, high]

D10 for whole refunds, returned payments and disputes, and D11. Tests: mixed, wholly by card, a refund the provider makes later or refuses, the module away beside a refund of another order, a dispute lost and the operator's return, a closed card.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 4a (SWG-1069): Partial refunds [core-implementer, opus, high]

D10 for partial refunds. After step 4. Tests: before, across and beyond the provider's part, made and later failed, several at once, a whole refund after a partial one, one event per change with the card's share told in a later `failed`. `loyalty` and the returns in `shipping` read the new field in this step.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 5 (SWG-1070): The admin [core-implementer, opus, medium]

D15 without sales: settings, list and page of a card, issuing with the mail, block, correction; the card's part on the store's order page and in the refund dialog. After steps 2a and 4a. Tests: two operators at once, a correction below zero, the code shown once.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 6 (SWG-1071): The checkout and the order's page [core-implementer, opus, high]

D17 for the live shop: checkout, order, history and the mails about refunds, with the mockup's corrections. After steps 3b, 4a and 5. Tests: a card for a part and for all, a card taken off, a refused payment afterwards, the module away, both languages.

Done when the touched tests and `npm test` pass.

### Step 6a (SWG-1072): The account's page [core-implementer, sonnet, medium]

D17: cards, history, adding a code, the warning before deleting the account. After step 6. Then a walk in the browser: issue, add, pay a part and all, refund in part and whole.

Done when `npm test` passes.

### Step 7 (SWG-1073): A payment on the provider's page [core-implementer, opus, high]

D12 in `payments` on the pretended provider: contract, table, page, the paid charge it becomes, closing, a page that runs out. Tests: twice, a lost answer, paid after closing, a wrong amount, refund and dispute of such a charge, also told before the charge exists, and a page beside an ordinary charge with the same key.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 7a (SWG-1074): The same at Stripe [core-implementer, opus, high]

Against the double, with the list of what needs a real key. Sessions of `store` in the same account stay apart. After step 7.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 8 (SWG-1075): Selling and sending [core-implementer, opus, high]

Buying, the card from the paid charge and the sending on its day (D12, D13) in `giftcards`. After steps 5 and 7. Tests: paid told twice, a lost answer, a day over the change of the clock, paid after the page was closed, a buyer deleted before the day.

Done when the touched tests, `conformancecheck`, `archcheck` and `requirecheck` pass.

### Step 8b (SWG-1076): Sent again and taken back [core-implementer, opus, high]

Sending again from D13, D14 and disputes. After step 8. Tests: a new code ends the old one, sent again or taken back beside an adding of the code, a refund that fails, a dispute before and after spending.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 8a (SWG-1077): The pages of selling [core-implementer, opus, medium]

Buying and the state of bought cards on the account's page, sales in the admin. After steps 6a and 8b. Then a walk in the browser: buy, get the mail, add, pay.

Done when the touched tests and `npm test` pass.

### Step 9 (SWG-1078): Split proof and goldens [test-author, opus, medium]

In the shared run with the other open ones. A card put on an order, paid and given back across processes; the topic and public goldens.

Done when the split proof passes.
