# Payments module: saved cards, charges without the customer, recurring schedules
Version: 3

Priority: next
Area: store

## Context

Owner, 2026-12-29: "subskrypcje i stripe przydadza sie tez do innych rzeczy, wwiec sa istotne", and 2026-12-28: finish the roadmap items one after another; the shop is a showcase to sell the shop itself. This is the first of three plans: the general base here (SWG-614, first part), then the subscriptions of the shop (the rest of SWG-614), then the payouts (SWG-604). The owner did not see this plan before the work started; see **Chosen without the owner**.

Outcome: a new module `payments` that any product of this backend can use. A person saves a card on the provider's page and removes it. Another module charges it without the person present, once and only once per key, gives the money back, and lets a schedule tell it when the next period is due. All of it works on a pretended provider; Stripe fits behind the same border and needs only a key.

Excluded: the subscriptions of the shop, their pages, orders and mails (the next plan), payouts (the plan after), moving the checkout of `store` into this module, BLIK that repeats (Stripe has to allow it first), Stripe Billing, guests, companies, invoices, cards typed on our own page.

### What exists

- `store` has the only border to a payment provider. Its calls, sessions, jobs and webhook facts are all about one order; refunds, late payments and mismatches hang on it. Sealed secrets, the check of a webhook's signature, the leased worker with pauses and the pretended provider are good patterns.
- No card is saved anywhere, nothing charges without the customer, no schedule repeats a payment. The scheduler fires a name once after a stop, not once for each missed time.
- `wallet` is virtual money and never holds real money. A payment always happens on the provider's page.
- `companies` is the newest module and shows every list a new one must be entered in.

## Decisions

- **D0 A module of its own** with its schema, contracts, service, webhook route, secrets and admin page. It requires `accounts` only for what the purge and the login need, and knows no order, product or subscription: a caller is a word and a reference of its own. It is part of the shop profile. `store` keeps its checkout; its tables are not touched.
- **D1 The provider's border.** Start saving a method, answer how a saving stands, charge, look a charge up, cancel one, refund whole or in part, list the refunds of a charge, list its disputes, remove a method, remove a customer, read a webhook. There is one customer record at the provider per person, provider and provider account. Two providers: `fake` and `stripe`, armed by secrets in the admin as in `store`; the same Stripe key is typed here a second time, and the page says why. The account and the mode (test or live) are kept with each customer, method and charge, and nothing is sent or looked up under another one. Without an armed provider every call answers "not available". One provider is the current one for new savings, chosen in the admin; saved methods stay with theirs, and the caller is told which provider a charge used. The parts of `store`'s Stripe code that are pure (signature, form encoding, reading of errors) move to a shared crate that both use.
- **D2 Saving a method.** A signed-in account that is not a guest and has a verified email starts a saving and is sent to the provider's page; `accounts` answers with a new optional field whether somebody is a guest, and without that field the saving is refused. Before that the person agrees to a text that says what for, how often at most, how the amount is set and how to stop; the version of the text, the language and the time are kept. The return page asks how it stands; the webhook or a lookup is the truth. Kept: provider, its references, brand, last four digits, expiry, state, consent. Never a card number. At most 10 methods per person. The return address comes from a list in the settings.
- **D3 Who sees and removes.** The owner lists and removes. Another module gets by a call without a route the id, label, state and owner. The person can always remove a method, after a warning that names how many schedules use it; those lose their method and the caller is told. The method is out of use at once, waiting charges of it that were never sent are cancelled, and the provider is asked in a job with retries.
- **D4 A charge.** Only by calls without a route and without a person's identity: caller, its key, person, method, amount, currency and a short text for the statement (at most 22 characters). The caller's word is trusted between our own services; it separates keys and is not a permission. The key is unique per caller and names everything; the same key answers the same charge, with other contents it is refused. The caller reads a charge by its key, with state, amounts, provider, its reference, each refund with its key and state, the disputes with amount and state, and a success that came after the end, told apart from it; reading never makes one.
  States: `waiting`, `succeeded`, `declined` with a reason word of ours, `needs_customer`, `cancelled`, `not_made`. The time of the first sending is committed before the call to the provider. After a lost answer a lookup lists the payments of the person's customer and matches our charge id. If it finds none, the same provider key is sent again only within 23 hours of the first sending; after that never. Then the operator can look it up again and, once nothing can be on its way, end it as not made.
  `declined` is told only after the provider's payment is confirmed as cancelled, since Stripe would let it be paid later. The caller may cancel a charge that is waiting or needs the customer; the answer is final only when the provider confirmed. A payment that needs the customer is not finished here: the caller cancels it and lets the person pay in a normal checkout. A success that comes after an end is kept apart, shown to the operator and told to the caller; the end does not change. A charge is one try: retries over days are the caller's, with new keys.
- **D5 Refunds** by the caller, whole or in part, with a key, never more than was paid, in a job with lookups; after a lost answer it is sent again only when a lookup finds none and no request can still be on its way. A refund made can still fail later, and a dispute can be won or lost; both come by webhook or lookup.
- **D6 Events.** `payments.method_changed` (saved, removed, expired), `payments.charge_changed` for `needs_customer`, for every end and for a late success, `payments.charge_reversed` with the refund's key or none, the kind (refund, dispute), its state (made, failed, opened, won, lost), this amount and the total now returned, `payments.period_due`, `payments.schedule_changed` when a schedule lost its method. Ids, caller, reference, state, provider, amount and currency; no card data. Each event is added by the step that sends it.
- **D7 Recurring schedules.** A caller keeps a schedule: its reference, person, method, interval in weeks or months, the first day, the next date, a period number. When the date comes, one event `period_due` per period goes out, in the transaction that sets the next date from the first day, so the ends of months do not drift. The caller can change the interval and the method, and every answer gives the next date and the period number. Moving sets a new first day; pausing stops, resuming keeps the first day and skips past dates; the period number only grows. Dates are days in Europe/Warsaw, or another zone from the settings. After a stop only one period is told, the missed ones are skipped and counted. A schedule without a method tells no period. What a period costs and contains is the caller's matter; `payments` charges nothing by itself.
- **D8 Deleted accounts.** A mark stops late writes. Schedules end, charges never sent and charges that need the customer are cancelled, the latter at the provider, consents and labels are emptied, methods are removed at the provider; a saving that completes after the deletion is removed there too. The provider's references stay until open charges and removals have ended, then the provider's customer is deleted. Refunds of old charges still work; amounts and references stay for the books.
- **D9 The pretended provider** has its own pages for saving, with the ends saved, declined and given up, and cards that later behave in one way each: always good, declined, needs the customer, answer lost with the payment made, answer lost without. It says plainly that it is pretended, as the one of `store` does.
- **D10 Webhooks** come to a route of this module with its own secret and are checked. Kept are the event's id and the parsed fact, never the body, for 90 days. A webhook about a payment this module does not hold is looked up at the provider: with our mark in it, it is kept and applied; surely without, it is answered as received; in doubt the provider is asked to send again. Our mark with a charge we do not know (another installation on the same account) is answered as received and logged. `store` gets the same rule for payments that carry the mark of this module, before Stripe is added here. The mark is a name of its own, not `order_id` or `refund_id`.
- **D11 The admin.** Providers and their secrets, charges with state, tries and errors, what needs attention, schedules, methods by brand and last four digits. A refund by the operator goes through the caller's own page, so there is no button here.
- **D12 The shop's page** "Payment methods" in the account: the list, add with the consent, remove with its warning. Polish and English. The mockup gets it.
- **D13 Limits.** Savings started per person and hour; calls to a provider with a time limit and a cap. One charge at a time is sent per method; a second one waits its turn and is not refused. A charge that needs the customer or was handed to the operator does not hold the turn.
- **D14 Tables and contracts grow with the steps.** Existing tables and published events cannot be changed, so each step makes only its own. The sealing key is `PAYMENTS_SECRETS_KEK`; without it the module starts and no provider can be armed.

### Chosen without the owner

A new general module instead of a part of `store`. Our own schedule instead of Stripe Billing, which costs a share of the turnover and does not work without a key. The checkout stays where it is, so the Stripe key is typed twice. No guests and no companies at first. The consent text is a draft for a lawyer; for a showcase it is enough.

## Invariants

1. One key of a caller never takes money twice, whatever is lost, repeated or restarted.
2. No card number or security code reaches this backend, its logs or its events.
3. Only the person sees and removes their methods; no caller can charge a method of another person.
4. A charge that ended never changes its end; a late success and money that went back are told apart, never swallowed.
5. `payments` calls no module of a product, and no product reads its tables.
6. Without an armed provider everything else works as today.

## Steps

### Step 1 (SWG-999): The module, empty [core-implementer, opus, high]

`api/payments` with one call that tells whether a provider is armed, `payments` with secrets, settings and the mark of deleted accounts, `payments-svc`, monolith, gateway, shop profile, fleet, processctl, loadgen, compose files, installers, checkmodules, opscatalog, topiccheck, docs. Tests: it boots alone and in the monolith, with and without the sealing key.

Done when the touched tests, `conformancecheck`, `archcheck` and `requirecheck` pass.

### Step 2 (SWG-1000): The border and the providers' page [core-implementer, opus, high]

D1 without Stripe: the border, the registry, secrets and the admin page; the pure Stripe parts of `store` in a shared crate. Tests: nothing armed, a changed account or mode, `store`'s own tests of those parts.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 2a (SWG-1001): The pretended provider [core-implementer, opus, high]

D9. Tests: each end of a saving, each card's behaviour, lookups, refunds.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 2b (SWG-1002): Webhooks [core-implementer, opus, high]

D10 for this module. Tests: a wrong signature, twice, unknown with and without our mark, in doubt, the emptying after 90 days.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 3 (SWG-1003): Saving a method [core-implementer, opus, high]

D2, D13 for savings, the field of `accounts`. Tests: the return before the webhook and after it, twice, a guest, an unverified email, a foreign return address, the cap.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 3b (SWG-1004): Removing methods and deleted accounts [core-implementer, opus, high]

D3 and D8 as far as methods and customers go. Tests: a provider that is away, a deleted account in both orders with a saving that completes, twice, a method of another person.

Done when the touched tests, `conformancecheck`, `archcheck` and `requirecheck` pass.

### Step 4 (SWG-1005): Charges [core-implementer, opus, high]

D4 for making, sending, looking up and ending as good, declined or not made, D13 for the turn. The table, the call and the event carry all states of D4 and the late success from the start; step 4a adds only the behaviour, and until then a charge that needs the customer goes to the operator. Tests: the same key at once and with other contents, both lost answers, a restart before and after the sending, 23 hours over, two workers, a method removed or expired or of another person, a webhook before the answer, a second charge of a method.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 4a (SWG-1006): The customer is needed, cancelling, late success [core-implementer, opus, high]

The rest of D4, D8 for charges and the admin for charges. Tests: cancelling at each state and against the worker, a success after an end, an unconfirmed cancellation, a deleted account with an open charge.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 4b (SWG-1007): Refunds and reversals [core-implementer, opus, high]

D5. Tests: parts up to the whole and over it, two at once, a lost answer, one that fails later, one made at the provider, a dispute opened, won and lost, a refund after the deletion of the account.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 5 (SWG-1008): Schedules [core-implementer, opus, high]

D7 with its events and its admin list. Tests: ends of months, leap years, the change of the clock, a pause over a date, a stop over three periods, two workers, ending while due, a method lost and another one given.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 6 (SWG-1009): `store` lets go of payments of this module [core-implementer, opus, medium]

The rule of D10 in `store`'s webhook. Tests: a refund and a dispute with the mark, without it as today, in doubt as today.

Done when the touched tests and `archcheck` pass.

### Step 6a (SWG-1010): Stripe, saving and removing [core-implementer, opus, high]

The border for Stripe against a double of its API, by its documentation. Tests: each answer and error the documentation names for these calls. What only a real key can show is listed in the docs.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 6b (SWG-1011): Stripe, charges [core-implementer, opus, high]

Charging, looking up, cancelling and the webhooks of charges. After step 6a. Tests as there, with every loss of D4.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 6c (SWG-1012): Stripe, refunds and disputes [core-implementer, opus, high]

Refunds, their lookups and the webhooks of refunds and disputes. After step 6b. Tests as there.

Done when the touched tests, `conformancecheck` and `archcheck` pass.

### Step 7 (SWG-1013): The shop's page [core-implementer, opus, medium]

D12. After step 3b. Tests: nothing armed, each state, an older service, the return in another tab, sign-out, both languages.

Done when typecheck, `npm test` and both builds pass, and a method is saved and removed in the browser on the local monolith.

### Step 8 (SWG-1014): Split proof and goldens [test-author, opus, medium]

A `splitproof` check through gateway-svc: saving with the pretended provider, a charge and a period told over the wire; the goldens for this plan. Part of the owner's next shared test run.

Done when splitproof and the full verify are green.
