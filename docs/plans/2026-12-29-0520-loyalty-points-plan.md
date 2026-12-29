# Shop: loyalty points
Version: 1

Priority: later
Area: store

## Context

SWG-613 of the shop's roadmap; the owner, 2026-12-28: finish the roadmap items one after another, the shop is a showcase to sell the shop itself. Taken before the gift cards because earning depends on nothing that is still being built. The owner did not see this plan before the work started; see **Chosen without the owner**.

Outcome: a customer earns points for what they buy, sees points that wait and points that can be used, their level and the history. Money given back takes its points back. The operator sets the rates, sees a customer's points and corrects them. Spending points for a gift card is the last step and waits for the gift cards (SWG-612).

Excluded: points for reviews, friends, birthdays and photos, points for companies, points that run out, free services as a perk of a level, points as a discount in the cart.

### What exists

- `store.order_paid` carries the person, the currency, the lines and a company, and is sent once per order. `store.order_refunded` names no person, is sent once per order and reason, and nothing takes it back, a dispute won later included. `store.partial_refund_settled` names the person and an amount of the lines, which can hold the price of the delivery when no pieces were named, and can go made, failed and made again. Money given back outside the store is told to nobody. No event carries a time. `shipping.status_changed` tells the delivery. The window of a return is a setting of `shipping`, 30 days.
- A guest is a user; giving a guest a first login keeps the same user. Accounts are never merged.
- `wallet` holds game currency, cannot go below zero and has nothing that waits; it is not used here.
- The mockup's page `UILayout/shop/src/pages/account/Loyalty.tsx` has the meter, the levels (0, 1000 and 3000 points in 12 months at 1, 1.25 and 1.5 points per zł), ways to earn, vouchers and the history.

## Decisions

- **D0 A module of its own, `loyalty`**, that hears `store`, `shipping` and `accounts` through events only and requires none of them until step 5, which asks `accounts` and the gift cards. No other module needs it. The points are in one ledger of movements that is only added to. The movements have from the start the kinds earned, taken back, given back, correction, spent and spending returned, each with a unique key, and no closed list of kinds in the table.
- **D1 What earns.** A paid order of a person, companies left out: the lines as they were paid, delivery left out, in PLN, whole zł of the order times the rate of the level the person has at that moment, rounded down. Orders in another currency earn nothing.
- **D2 Waiting and usable.** Points of an order wait from the payment on. They become usable when the UTC day of the delivery plus a number of days has ended, 30 by default and set by the operator; zero means at once. The day is fixed at the delivery and kept with the order; whether points are usable is worked out when it is asked for, and no worker moves points. An order that is never told as delivered keeps its points waiting. Times are when the module heard of a thing. The subscriptions start at the beginning of the kept history and the module starts switched off, so orders from before it was switched on earn nothing; such an order is kept as one that earns nothing.
- **D3 Taken back.** Money the store tells as given back takes the points of that part back, rounded in the customer's favour. The module keeps its own row per order and computes from what is given back now, so the same news twice or in another order ends the same; partial refunds are kept one by one with their last outcome, also before the payment is known. Only a partial refund can come back, and then gives the points back. A whole refund or a chargeback is final here, also a dispute won later, and money given back outside the store is not seen; the operator corrects both. An order never goes below zero points, whatever the refunds add up to. Points already used make the balance negative, and nothing can be spent until it is above zero again.
- **D4 Levels** are the points earned in the last 12 months, counted back from now in UTC, waiting points included. A taking back counts at the date of its order's points; corrections and spending do not count. The rate of an order is chosen once, when its payment is first heard, and kept with the order; later news never changes it. The levels, their limits and rates are settings; a change counts for later orders. A level is worked out when it is asked for.
- **D5 Guests** earn like anybody; the points are there when the guest makes an account. Spending needs an account with a login.
- **D6 The operator** has settings (on or off, rate, days, levels), with a hint that the days should not be fewer than the return window of `shipping`, a page of a person with balance, level and movements, and a correction with a reason, up or down, that names what the operator saw. Switched off nothing is earned from then on and the pages say nothing; what was earned stays, and deliveries and refunds of earlier orders are still followed.
- **D7 Deleted accounts.** The mark stops late writes and the person's movements are deleted. The order's row stays without person and amounts, closed, so a late refund finds it; a payment heard after the deletion closes a row that an earlier refund had opened. The deletion of points is a subscription of its own, and also clears accounts marked before it existed.
- **D8 The pages.** The account's page as in the mockup, with waiting points, without the ways to earn that do not exist, without the free services, free delivery and early access of the levels, and without a promise that points run out; a line at the paid order: how many points it brings and when, for a guest that an account keeps them; while the module has not heard of the payment the line is left out. Polish and English. The mockup is corrected the same way.
- **D9 Spending** (last step): 500 points make a gift card of 25 zł, marked as given and not sold, both set by the operator; the points are taken with a key and the card is asked for with the same key, so neither is made twice, and a card that cannot be made gives the points back.

### Chosen without the owner

A ledger of its own. Points only after the return window. No points for companies. No running out. Rates of the mockup.

## Invariants

1. The same event twice, late or in another order ends in the same points at the rate kept with the order.
2. An order never earns more than once, and never keeps points for money the store told as given back.
3. The ledger is only added to; a balance and a level can always be worked out from it and the orders' rows again, except for a deleted account.
4. The shop works the same without the module or when it is away: pages leave the points out.

## Steps

### Step 1 (SWG-1033): The module, empty [core-implementer, opus, high]

The contract of the person's reading with an answer "off", the module, its service, every list, the mark of deleted accounts. Tests: it boots alone and in the monolith.

Done when the touched tests, `conformancecheck`, `archcheck` and `requirecheck` pass.

### Step 2 (SWG-1034): The ledger and earning [core-implementer, opus, high]

D1, D2, D4 with the ledger, the orders' rows and the settings with their start values. Tests: twice, delivered before paid, a company, a guest, another currency, rounding, each level, the day before and the day after the points become usable, zero days, switched off and then on with older orders.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 2a (SWG-1035): Taking back, deleted accounts [core-implementer, opus, high]

D3 and D7. Tests: whole and in part, several parts, more than the goods, made, failed and made again, before the payment is known, after the points became usable, the next order's rate unchanged by late news, a deleted account in both orders and one marked before this step.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 2b (SWG-1036): The reading [core-implementer, opus, medium]

The person's calls with real answers: balance, waiting points with their days, level and way to the next, the history in pages, the points of one order. After step 2a. Tests: another person's order, no points yet, below zero, pages, off.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 3 (SWG-1037): The settings in the admin [core-implementer, opus, medium]

The settings of D6. Tests: two operators at once, settings that make no sense, a change that leaves earlier orders alone.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 3a (SWG-1038): A person's points in the admin [core-implementer, opus, medium]

The page of a person and the correction of D6. After steps 2b and 3. Tests: two operators at once, a correction below zero, twice, a deleted account.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 4 (SWG-1039): The account page [core-implementer, opus, high]

The account's page of D8 with the mockup corrected. After step 2b. Tests: off, away, an older service, no points yet, waiting and usable, below zero, both languages.

Done when typecheck, `npm test` and both builds pass.

### Step 4a (SWG-1040): The line at the order [core-implementer, opus, medium]

The line at the paid order of D8, with the mockup. After step 4. Tests: not heard yet, off, away, a guest, a company, a refunded order, both languages.

Done when typecheck, `npm test` and both builds pass, and in the browser on the local monolith an order brings points that wait, become usable and are taken back by a refund.

### Step 5 (SWG-1041): Points for a gift card [core-implementer, opus, high]

D9 with its page. After the gift cards of SWG-612 can be made and used. Tests: twice, two tabs, a lost answer, the gift cards away, below zero, a guest.

Done when the touched tests, `conformancecheck`, `archcheck`, `requirecheck` and `npm test` pass.

### Step 6 (SWG-1042): Split proof and goldens [test-author, opus, medium]

A `splitproof` check: an order paid and delivered brings points over the wire. Part of the owner's next shared test run.

Done when splitproof and the full verify are green.
