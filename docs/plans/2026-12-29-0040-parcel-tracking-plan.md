# Following a parcel: carrier events, estimate and delivery
Version: 1

Priority: next
Area: store

## Context

Owner, 2026-12-28: "mozesz spokojnie konczyc to co jest na roadmapie, i pozniej zrobimy kilka szybkich iteracji czy wszystko dziala"; the shop is a showcase to sell the shop itself, nothing is sold in it. This takes SWG-597. The owner did not see this plan before the work started; see **Chosen without the owner**.

Outcome: a customer opens an order and sees who carries the parcel, where it is, when it should come and what happened on the way. When the carrier says it was delivered, the order becomes delivered without an operator. A built-in pretended carrier shows the whole way in a few minutes; a real one fits behind the same border later.

Excluded: a real carrier (InPost needs an account, SWG-918), labels and booking a parcel, a webhook of a carrier, a map, a public tracking page without signing in, a mail "ready to collect", an automatic refund of a returned parcel, a push to the browser (SWG-602 stays later), several carriers at once, a parcel for orders of Odoo without a number (it sends an empty one until the operator adds it), shipping by itself: the pretended ERP waits for the operator to complete the picking as today.

### What exists

- `shipping` holds one shipment per order with awaiting, shipped, delivered and cancelled, forward only. `record_status` is the one path that changes it, for `erp` and the operator, and it queues the mail, the event and the report to `store`. Opinions and the days for a return count from there.
- A shipped order has a tracking number, a text the ERP or the operator gives; Odoo sends an empty one. No carrier is asked. The only border to a carrier is the search of parcel lockers with a pretended provider.
- The customer reads one order's shipment with address, locker, number and times (`shipping.getMyShipment`). A guest has the same in the browser they ordered in. The order page stops reading again once the order is paid.
- The delivery method has the estimated days from the payment; an order keeps no copy.

## Decisions

- **D0 Only new tables, indexes and functions, optional fields in answers and new settings.** `shipping` owns it. No new event, no value added to the shipment's states or to its event, no new dependency.
- **D1 The border.** A provider answers for a tracking number: its own name, the state, the estimate and the events so far, or that it does not know the number. It is chosen by `SHIPPING_CARRIER_PROVIDER`; unset means today's behaviour, with no parcel, no worker and no change on the page; `fake` is the one value now. Calls have a time limit and a cap, as those of the lockers.
- **D2 States of a parcel.** Our own words: registered, accepted, in transit, out for delivery, ready to collect, delivered, attempt failed, returning, returned. An event has the state if the carrier's word has one, the carrier's word, the place and the carrier's time. An unknown word is stored and changes nothing. Events are kept once each by the carrier's key. The state comes from the newest event with a state; delivered and returned are final.
- **D3 Asking the carrier.** A worker in `shipping` asks for parcels of shipped orders that have a number, with lease, generation and pauses as its other jobs. The provider says how long to wait for the next question. A carrier that does not answer changes nothing; the last known state stays with its time. After 30 days from the making of the parcel without an end the worker stops and the operator sees it. A corrected number starts a new parcel, the events of the old number are shown no more. An answer is stored, and a delivery recorded, only if in that same transaction the account is locked and alive, then the shipment is locked, still shipped, and has the number that was asked about. A parcel is made in the transaction that records shipped or a corrected number while the setting is on; a real carrier also takes those shipped in the 30 days before, the pretended one never.
- **D4 Delivered by the carrier.** The worker records delivered through the same part of `record_status` as the operator, with the new source `carrier` in the list of the contract. If somebody was faster, nothing happens twice. After the whole payment is given back the worker stops asking and records no delivery. A parcel with any event other than registered more than a day before the shipment is not believed (a mistyped number that belongs to somebody else): it delivers nothing, is shown to the operator and is left out of the customer's answer. The days for a return count from the moment we learned of the delivery, which is never to the customer's loss.
  A parcel that goes back to the sender changes no state of the order: the customer sees it, the operator gets it in a list of what needs attention and decides about the refund as today.
- **D5 The estimate.** The carrier's date counts when there is one. Before that the page counts from the payment with the days of the delivery method, which `store` keeps with the order in a new table from now on; an older order shows none. The page says "about", never a promise.
- **D6 The answer.** `shipping.getMyShipment` gets an optional `parcel`: carrier, number, state, estimate, last answer, the events, an optional address of the carrier's own page. The carrier's words go only to the operator. The events hold places, so the deletion of an account takes parcels, events and the rows of the pretended carrier with it.
- **D7 The pretended carrier.** It takes any number and keeps the way of each parcel in a table of its own. It moves a parcel one step every `SHIPPING_FAKE_CARRIER_STEP_SECONDS` (default 30; 0 means only by a click), to a locker or to a door by the order. In the admin, only with this provider, the operator can move a parcel one step, let an attempt fail and send it back; a click makes the parcel due at once. The warning at the start and the text of the installers say that it marks real orders as delivered. The proof fleet and the tests keep it off or at 0, because a check there has an operator deliver an order by hand.
- **D8 The admin.** A new page of a shipment, opened from its row, shows the parcel with our state, the carrier's words and the last answer or error; a list shows what needs attention: returned, given up, a parcel not believed. A row leaves it when the order is delivered or refunded, the number is corrected, or the operator marks it as seen. A shipped order offers "Correct the number", the form of today for marking as shipped. Without a provider only that correction is new.
- **D9 The page.** The order page shows carrier, number, state, estimate and the events with place and time, newest first, in Polish and English; ready to collect, a failed attempt and a parcel on its way back are said plainly with what to do. While a parcel is on its way and the tab is visible the page reads again every 20 seconds, and stops at an end, when the order is delivered also by hand, when hidden and after errors in a row with a button to go on. Without a parcel it looks as today. The maker's page of a company order is the same page; managers see no parcel. The mockup gets the states it lacks and loses the map from the plan of the live page.
- **D10 Upgrade order.** An older page ignores the new field. The setting is turned on when every `shipping` and admin process runs this version.

### Chosen without the owner

The pretended carrier moves by itself. No map. No public page for a guest on another device. A returned parcel is not refunded by itself. The date for returns counts from our knowledge. Asking instead of waiting for a call of the carrier.

## Invariants

1. Without the setting every order, mail and page is as today.
2. A parcel is delivered once: one mail, one notice, one report to `store`, whoever was first.
3. Nothing the carrier says takes a shipment back or cancels it.
4. A parcel that an event shows to be somebody else's is not told to the customer and delivers nothing.
5. A carrier that is away never blocks shipping, delivery by hand, or the order page.

## Steps

### Step 1 (SWG-989): The border and the parcel [core-implementer, opus, high]

D1, D2 and the tables of parcels and events with their functions: making a parcel, storing an answer, the state from the events, not believing one. Tests: repeated, late and unknown events, a final state, a corrected number while an answer is on its way, an event before the shipment.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 1a (SWG-990): The pretended carrier and the settings [core-implementer, opus, medium]

D7 without the admin, and both settings in every place: `processctl` with `clear_shop_env`, both compose files, installers, loadgen, conformance, `docs/reference/shop.md`; `.env.example` goes through the main session. After step 1. Tests: both ways, by time and at 0, a setting that is nonsense, no setting.

Done when the touched tests, `conformancecheck`, `archcheck` and `requirecheck` pass.

### Step 1b (SWG-991): Asking the carrier [core-implementer, opus, high]

The worker of D3 and the deletion of D6. After step 1a. Tests: two workers, a carrier away and back, 30 days, a deleted account in both orders, which orders get a parcel with each provider.

Done when the touched tests, `conformancecheck`, `archcheck` and `requirecheck` pass.

### Step 1c (SWG-992): Delivered by the carrier [core-implementer, opus, high]

D4. After step 1b. Tests: an operator, the ERP and the carrier at once in each order, a number corrected meanwhile, a parcel sent back, a refunded order, a parcel not believed, one mail, one notice and one report.

Done when the touched tests, `conformancecheck`, `archcheck` and `requirecheck` pass.

### Step 2 (SWG-993): What the customer reads [core-implementer, opus, medium]

D6 in `shipping` and the days of D5 in `store`. After step 1c. Tests: an order without a parcel, an older order without days, another customer, an old answer without the field.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 3 (SWG-994): The page of a shipment and the list [core-implementer, opus, medium]

D8 without the actions. After step 1c. Tests: no provider, a list with each reason and each way out of it, a deleted account.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 3b (SWG-995): Correcting and moving a parcel [core-implementer, sonnet, medium]

The correction and "seen" of D8 and the clicks of D7. After step 3. Tests: each click at each state, no provider, a real provider, two operators at once.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 4 (SWG-996): The order page [core-implementer, opus, high]

D9. After step 2. Tests: each state, reading again and its ends, a hidden tab, errors in a row, an older service, sign-out in the middle, both languages.

Done when typecheck, `npm test` and both builds pass, and in the browser on the local monolith a parcel goes by itself from shipped, after the operator completed the picking with a number, to delivered.

### Step 5 (SWG-997): Split proof and goldens [test-author, opus, medium]

A `splitproof` check of a parcel delivered by a click of the pretended carrier, and the goldens for this plan. Part of the owner's next shared test run.

Done when splitproof and the full verify are green.
