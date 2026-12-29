# Payments: saved methods and charges without the customer

`payments` (`modules/payments`) is for any product of this backend that charges real money: a product names itself, a
key and a method, and `payments` knows no order, product or subscription. The plan is
[2026-12-29-0110-payments-module-plan.md](../plans/2026-12-29-0110-payments-module-plan.md). The checkout of the shop is not
here: `store` keeps its own providers and secrets ([shop.md](shop.md)).

**What works now.** The module starts, in the monolith and as `cmd/payments-svc`, and answers whether a provider is
armed. The admin page takes the secrets of the providers, and their webhooks are received. A signed-in person can save a card
on the page of the provider, see it and remove it, and another module charges it without the person and is told when the next period of a schedule is due. Two providers are
known, the pretended one and Stripe. A charge can be cancelled and, once it is paid, given back whole or in part.

| Call | What it answers | Wire method |
|---|---|---|
| `GET /payments/provider`, without a sign-in | `armed`: whether a provider is chosen for new payment methods and can be used. An error, a 404 of an older process included, is no answer and never "not armed" | `payments.providerStatus` |
| `GET /payments/consents/{language}`, without a sign-in | `version`, `language` (`pl`, `en`) and the `text` a person agrees to before a card is saved | `payments.savingConsent` |
| `POST /payments/savings`, signed in, with `consent_version`, `language`, `return_url` | 201 with `saving_id` and the `url` to send the person to, relative or absolute | `payments.startSaving` |
| `GET /payments/savings/{id}`, signed in | the caller's saving: `state` (`open`, `saved`, `declined`, `ended`) and the `method` it brought. An open one is asked about at the provider | `payments.saving` |
| `GET /payments/methods`, signed in | `methods`: the caller's, the newest first, each with `id`, `brand`, `last_four`, expiry, `state` (`active`, `expired`) and `schedules`, how many schedules that have not ended use it. An older process leaves `schedules` out, which never means none | `payments.myMethods` |
| `DELETE /payments/methods/{id}`, signed in | 204: the method is out of use at once. Again is no error; one of somebody else is a 404 | `payments.removeMethod` |
| No route, for another module: `paymentsapi::SavedMethods` | the method of an id with owner, provider, `state` (`active`, `expired`, `removed`), brand and last four digits; `None` when there never was one | `payments.savedMethod` |
| No route, for another module: `paymentsapi::Pages` | a payment on the provider's page without a saved card, see **Payment pages** | `payments.openPage`, `payments.pageByKey`, `payments.closePage` |
| No route, for another module: `paymentsapi::Payouts` | a payout by its id, and its lines page by page, and how the last looks for payouts went, see **Payouts**; and a pretended payout made on request | `payments.payout`, `payments.payoutLines`, `payments.payoutLooks`, `payments.pretend` |

Another module asks the first through `paymentsapi::Providers`. The dev storefront role holds the six with a route. Charges and schedules have no route:
see **Charging** and **Schedules**. `store` makes charges for the orders of subscriptions ([shop.md](shop.md)).

## Providers

Every provider is reached through one border, `PaymentProvider` (`modules/payments/src/border.rs`), and has its place in
`modules/payments/src/registry.rs`. The page **Economy → Charging providers** (role admin to save) has:

- **New payment methods**: the provider they are saved at, or none. Only an armed one can be chosen; methods saved
  earlier stay with theirs.
- One panel per provider with its write-only secrets. A provider is armed when all its secrets are stored, they open
  under `PAYMENTS_SECRETS_KEK` and this version can use it. Secrets are read again for every question, so a change
  counts at once in every process.

The store keeps its own providers and secrets, so a Stripe key both use is entered in both places.

**Account and mode.** The provider tells whose key it is, and its account and mode (test or live) are sealed in one value
with the secrets. Nothing is sent or looked up under another account or mode than it was kept with. A key of another account or
mode needs all secrets entered again and replaces the old account, so it is refused while something is still open under
the old one: `OPEN_ELSEWHERE_SQL` in `modules/payments/src/secrets.rs` answers that. Open pages of savings and, until three days after their time, of payments, removals, charges without an end and deleted accounts that still have a customer there count. Secrets of the same account are always taken. Methods saved
under the old account cannot be used until a key of it is entered again; the page says so before the change.

**Secrets that do not open**, after the key was changed or when this version cannot read them, are all asked for again
and the page says why.

**The pretended provider** (`fake`) takes no money, and its panel, its name in the choice and the messages say so.
`modules/payments/src/pretended.rs` is the whole border on tables of its own (`payments.fake_*`), so an answer lost there is
lost for the module too and only a lookup finds it.

- **Its page**, `/payments/pretended/{saving}`, says in Polish or English that it pretends, asks for no card number and has a
  button per card, one for a refused saving and one to give up. Each sends the person to the return address the saving was
  started with and nowhere else. The page is open for a day.
- **Its page to pay on**, at the same place, has a button to pay, one to pay after half a minute without a decision, one to be declined, after
  which the page stays open, and one to give up, which leaves it open too (`modules/payments/src/fake_paying.rs`).
- **Its cards** behave in one way later:

| Last four | A charge |
|---|---|
| 0001 | is paid |
| 0002 | is declined for lack of funds; until it is cancelled it could still be paid |
| 0003 | needs the customer |
| 0004 | is paid and the answer is lost; a repeat under the same key is answered. A refund or a cancellation of the payment loses its answer too |
| 0005 | never arrives, however often it is sent |
| 0006 | is undecided for half a minute, cannot be cancelled then, and is paid; the next lookup, cancellation or reading of the webhooks settles it |

- **A key** (saving, charge, refund) gets the same answer for 24 hours, a refusal included, and is refused with other contents.
  After that it is forgotten and a repeat makes a second payment, as at Stripe.
- **Refunds** are made at once, never over what is left, and are refused while a dispute is open. A lost dispute takes its part.
- **A removed customer** takes the saved cards and open pages along. Payments stay and can be refunded.
- **Webhooks**: every change is written to `payments.fake_events` with it and is signed as `t=<secs>,v1=<hex>` in the header
  `pretended-signature`, HMAC-SHA256 over `<secs>.<body>` with the webhook secret. While it is armed, the job of the
  module hands them to the same reading place as the route, within 5 s, and again until they are taken
  (`modules/payments/src/fake_sender.rs`). No webhook tells that a page expired or that a removed customer ended it.
- **What it forgets**, once an hour: keys older than a day, webhooks 90 days after they were taken, and savings older than a day
  that no webhook, no waiting fact and no saving without an end speaks of.

- **A payout** is made by the button "Make a pretended payout" on the page "Charging providers" (operator, and only while the
  provider is armed): the paid charges and made refunds that are in no payout yet, the oldest 200, in one payout per
  currency, with a pretended fee of 15 in 1000 on a payment. Each is paid out once, by its reference. A choice adds a line
  of a payment nobody made. With nothing left, no payout is made. It is told by the ordinary webhook. The function behind it
  (`fake_payouts::pretend`) also takes payments and refunds made outside the module, at most 200: `paymentsapi::Payouts::pretend` (`payments.pretend`),
  which `store` calls for its pretended checkout. It answers the ids of the payouts made, none when nothing was new, and `Unavailable` with
  `NO_PROVIDER` while the provider is not armed. It is never repeated by itself.

Disputes, refunds made at the provider and payments paid later are moves of the tests (`pretended_outside.rs`).

## Stripe

`modules/payments/src/stripe.rs` over `stripe_client.rs`, with what is shared with `store` in `shared/stripe-wire`. It saves and
removes cards, charges them (`stripe_charges.rs`), has a person pay on a page (`stripe_pages.rs`), gives money back and tells of refunds and disputes (`stripe_returns.rs`), and reads what was paid out (`stripe_payouts.rs`).

**Setting it up.** The panel **Stripe** takes a secret key of one account (`sk_test_`, `sk_live_`, or `rk_` with the rights to
write customers, payment methods, setup intents, payment intents, refunds and Checkout sessions and to read charges, disputes, payouts, the balance and its account; keys of an
organization are refused) and the signing secret (`whsec_`) of a webhook endpoint of its own at `https://<host>/payments/webhooks/stripe`, beside
the one of the shop. The endpoint sends `checkout.session.completed`, `checkout.session.expired`, `payment_method.detached`,
`payment_method.updated`, `payment_method.automatically_updated`, `customer.deleted`, `payment_intent.succeeded`,
`payment_intent.payment_failed`, `payment_intent.requires_action`, `payment_intent.canceled`, `refund.created`, `refund.updated`, `refund.failed`,
`charge.refund.updated`, `charge.dispute.` with `created`, `updated`, `closed`, `funds_withdrawn` and `funds_reinstated`, and
`payout.reconciliation_completed`, `payout.failed` and `payout.canceled`. **Without the rights
or the events for refunds and disputes** at Stripe, refunds wait with a 403 as their last error, or what happens there is seen only with "Look up at
the provider". For payouts the key reads payouts, the balance, charges (refunds are part of that right) and disputes: `payout_read`, `balance_read`, `charge_read` and
`dispute_read` in `keys/permissions-reference`. Without the first no payout is found by the sweep; without the others one stays in `reading` with
`no_answer` and the 403. The page Payouts of `store` says both, with what to do. Without the events a payout, and its failure, is seen within a day by the sweep. An endpoint and a key that are there already need these added by hand.
The account comes from `GET /v1/account`, the mode from the beginning of the key.
Every request names the version `2024-10-28.acacia`, but the one that opens a payment page `2024-11-20.acacia`, the first with `adaptive_pricing`; between
the two Stripe only added things. The list of what is in a payout names `2026-01-28.clover`, the first in which `balance_type` tells the balance of a reserve; no breaking change of the
changelog up to it is of what is read there. The newest version no longer takes `payment_method_types` for a page. Of a webhook
only ids, the mark, the label of a card and the state, amount and currency of a payment, refund, dispute or payout, with the last error of the first, the movements of
money of a dispute and the day of a payout, are read. The endpoint has an API version of its own.

| Call | Requests | Documentation at docs.stripe.com |
|---|---|---|
| `start_saving` | `POST /v1/customers` when the person has none, then `POST /v1/checkout/sessions` in `setup` mode for cards | `api/customers/create`, `api/checkout/sessions/create`, `payments/save-and-reuse` |
| `saving_state` | `GET /v1/checkout/sessions/{id}` with `setup_intent.payment_method` | `api/checkout/sessions/object`, `api/setup_intents/object`, `api/payment_methods/object` |
| `remove_method` | `POST /v1/payment_methods/{id}/detach`; after a refusal `GET` of the method | `api/payment_methods/detach` |
| `remove_customer`, `holds_customer` | `DELETE` and `GET /v1/customers/{id}` | `api/customers/delete`, `api/customers/retrieve` |
| `remove_lost_customer` | `GET /v1/customers/search` by our mark, then `DELETE` | `api/customers/search`, `search` |
| `charge` | `POST /v1/payment_intents` with `confirm` and `off_session`, for cards only | `api/payment_intents/create`, `payments/save-and-reuse`, `declines/codes` |
| `find_charge` | `GET /v1/payment_intents/{id}`, or the list of the customer's by our mark | `api/payment_intents/list`, `api/pagination`, `search` |
| `cancel_charge` | `POST /v1/payment_intents/{id}/cancel`; after a refusal `GET` of the payment | `api/payment_intents/cancel`, `payments/paymentintents/lifecycle` |
| `open_page` | `POST /v1/checkout/sessions` in `payment` mode, for a guest | `api/checkout/sessions/create`, `payments/payment-methods/dynamic-payment-methods`, `currencies` |
| `page_state` | `GET /v1/checkout/sessions/{id}` with `payment_intent` | `api/checkout/sessions/object`, `checkout/fulfillment`, `payments/paymentintents/lifecycle` |
| `close_page` | `POST /v1/checkout/sessions/{id}/expire`; after a refusal `GET` of the page | `api/checkout/sessions/expire`, `payments/checkout/managing-limited-inventory` |
| `refund` | `POST /v1/refunds` with `payment_intent` and `amount` | `api/refunds/create`, `refunds`, `error-codes` |
| `refunds_of` | `GET /v1/refunds` of the payment, all pages | `api/refunds/list`, `api/refunds/object` |
| `disputes_of` | `GET /v1/disputes` of the payment, all pages | `api/disputes/list`, `api/disputes/object`, `disputes/how-disputes-work` |
| `list_payouts` | `GET /v1/payouts` with `created[gte]`, 100 a page | `api/payouts/list`, `api/payouts/object`, `payouts` |
| `payout_page` | `GET /v1/balance_transactions` with `payout` and `expand[]=data.source`, 50 a page | `payouts/reconciliation`, `api/balance_transactions/list`, `reports/reporting-categories`, `reports/balance-transaction-types` |
| `read_webhook` | none | `webhooks`, `api/events/types`, `payments/cards/overview` |
| the account of a key | `GET /v1/account` | `api/accounts/retrieve`, `keys` |

- **The mark** `payments_saving` with the saving's id is in the metadata of the customer, the page and its setup intent, and
  `payments_charge` with the charge's id in the metadata of a payment, `payments_refund` with the refund's id in that of a refund. Never
  `order_id`, `refund_id` or `client_reference_id`: by those `store` knows its own.
- **Repeats.** The customer and the page have a key each (`payments-saving-{id}-customer`, `-page`) and the same body every time. A
  detach has none: it does no harm twice. **An answered failure is final for its key**: Stripe gives a 500 again under it for a day. So a
  request with a key is repeated only when nothing was answered, or a 409 says that the first is still at work; everything else that is no
  refusal is `Stuck`, and the saving ends at once. For a charge or a refund it is not "not made": it is looked up by its mark first.
- **Errors** (`api/errors`, `error-codes`, `error-low-level`, `api/idempotent_requests`, `rate-limits`). 400, 402 and 404 of the type
  `invalid_request_error` did nothing (`Refused`). 401, 403 and 429, a `lock_timeout` included, were turned away before anything was done, and
  without a connection nothing arrived (`NotSent`). 409, a key in use and no answer are `Unclear`. An
  `idempotency_error`, 424, 5xx and anything that cannot be read are `Stuck` for a request with a key, else `Unclear`. The text has Stripe's type, code, parameter and request id, never its message, which can repeat a key or an email.
- **A charge** is one PaymentIntent, made and confirmed by one request under the key `payments-charge-{id}`. The statement text is its
  `statement_descriptor_suffix`: Stripe puts the account's prefix before it and cuts the whole at 22 characters. The amount goes as it was given.
  ISK and UGX have no decimals and Stripe reads them with two, so a charge in them is refused before anything is sent and ends as `not_made`.
- **A declined payment was made all the same**: the 402 carries it (`error.payment_intent`), with the status `requires_payment_method`, and it can
  be paid until it is cancelled. So it is cancelled first and then told as `declined`. `authentication_required` leaves the same kind of payment and
  is `needs_customer`; it stands at Stripe until the caller cancels the charge.
- **A cancellation** has no key. One that is refused, as the payment is cancelled or paid already, is followed by a `GET`, whose state counts:
  a success of the same moment ends the charge as `succeeded`.
- **A lookup by the mark lists** the customer's payments, the newest first, at most 1000, and does not search: Stripe's search lags behind by up to a
  minute, longer in an outage. "None" is said only after the whole list. A payment that was never tried counts as undecided for an hour, as its
  request may be at work, and as declined after it.
- **Webhooks of payments** without our mark, as those of the shop's checkout, are answered with 200 and not kept. `store` acts on no event of a
  payment intent, and knows refunds and disputes of our payments by the mark. One of ours that cannot be read is answered with 503 and comes again.
- **A refund** has the key `payments-refund-{id}`. `pending` (also for lack of balance, up to 45 days) and `requires_action` wait, `succeeded` is made, `failed` and
  `canceled` are failed, also after `succeeded`: Stripe says so up to 30 days later. A refusal did nothing, whatever its code:
  `charge_already_refunded` can be the work of an earlier request whose answer was lost, so the lists are read before the refund ends;
  `charge_disputed` and `refund_disputed_payment` have it wait while a dispute is open; an amount over what is left has no documented code
  and fails.
- **The lists** of refunds and disputes are read whole, at most 1000 of a payment. An entry that cannot be read, or one of another payment, is no
  answer, and nothing is sent. A refund made on Stripe's page has no mark and is known by its id.
- **A dispute** counts from when the bank takes the money. `warning_*` is a question of the bank, which takes none and holds no refund.
  `needs_response`, `under_review` and `appeal_*` are `opened`; `won` and `lost` can still change into each other, and the word of the latest lookup counts.
  `prevented` is told by the movements of its money: none is no dispute, taken is `lost`, taken and given back is `won`. The amount is the disputed one: when
  Stripe gives a part of a lost dispute back, as after an earlier refund, `returned` stays too high by that part.
- **Webhooks of refunds and disputes** do not say whose payment it is, so for one that is not held here the payment is read once; that is every one of the shop's.
  One without a payment intent is not ours.
- **A payment page** (see **Payment pages**) is a Checkout page for a guest: no customer is made and no card is saved. The mark `payments_charge` with
  the page's id is on its payment and on the page itself, never an order, so `store` answers its webhooks with 200 and keeps nothing. The key is
  `payments-page-{id}`.
  - **Time.** Stripe takes an end from 30 minutes to 24 hours ahead; a page ends 12 hours after the first call. A repeat after a lost answer gets the
    first page, as a key is kept for a day. When no request arrived before the last half hour, Stripe refuses the page and it ends as `not_opened`.
  - **What it can be paid with** is set in the Dashboard (Settings → Payment methods), as for the checkout of the shop. Cards, BLIK (from 2.00 PLN) and
    Przelewy24 are decided at once or within the hour the bank gives. A declined try leaves the page open for another one. A method that pays
    days later, as a debit from an account, leaves the page `open`, and it cannot be closed, until the payment is decided; when it fails the page ends. Leave such
    methods off: three days after its time the page would ask for the operator. Refunds of BLIK take up to 2 hours and of Przelewy24 up to 3 business days, and are `waiting` until then.
  - **Too little.** Stripe refuses less than its smallest amount, 2.00 PLN or about 0.50 EUR, by the currency the account is paid out in. Such a page ends as
    `not_opened`, so the caller keeps its own smallest amount above that. The same for an email Stripe does not take, and for ISK and UGX.
  - **Another currency.** Adaptive Pricing is switched off for these pages, as the payment could else be in the currency of the person's country and would not be what was asked for.
  - **Webhooks.** None beyond those listed above: `payment_intent.succeeded` has the page asked about at once. The two `checkout.session` events of such a page
    tell nothing here, and one that ran out is found by the job within an hour.
  - **The email** is given to Stripe for its page and stays there with the payment, also after the account here is deleted.
- **Payouts** (see **Payouts**). They are of the whole account, so one also has the payments of the shop's checkout, or of somebody else who uses it.
  - **Which.** Only those made by the schedule (`automatic`): Stripe tells of no other what is in it, so with a manual schedule, or for an instant payout, there are none here. One can be
    read when its `reconciliation_status` is `completed`, which the event tells. `failed` and `canceled` count whatever that says. A negative one takes money from the bank account.
  - **Lines** are its balance transactions of the `payments` balance. The transaction of the payout itself is none, nor is the other side of a reserve, which is of the balance
    `risk_reserved`; the side that takes the money from what is paid out is an `other`. So are a minimum balance that is held back and another payout, as one by hand.
  - **The kind** comes from `reporting_category`: `charge`, `refund`, `refund_failure`, `dispute`, `dispute_reversal`, and `fee` with `tax`, the tax on fees. For a word unknown here the
    `type` tells, with the object it is of and the direction. BLIK has the types `payment` and `payment_refund` and the same categories. The part of a payment that was not captured and a debit that failed later are
    `other` with their payment.
  - **Amounts.** `amount`, `fee` and `net` are in the currency of the payout, after an exchange. The amount and currency of the payment, refund or dispute itself come from that object and are never negative. The
    fee of a dispute is the `fee` of its line.
  - **Size.** A line comes with its whole payment, so a page has 50 and a payout at most 50 000 lines. A longer one is not cut: it stays in `reading` with `no_end`. A page over 1 MiB, or one with a
    payment left out for a missing right, is `no_answer`. That holds for an `other` too, when the bare id is one of a charge, refund or dispute. A `description` can name a person and is never kept.
  - **After a failed payout** its money goes back to the balance. As we understand the documentation, a later payout carries it as one sum (`payout_failure` or `payout_cancel`), an `other` without a
    payment, and does not list the payments again. So the orders of the failed payout stay among those in no payout ([shop.md](shop.md)), although their money came with the later one.
- **A page that is refused** after its customer was made is told as refused only when that customer is deleted again.
- **The page** is taken only at `https://checkout.stripe.com`. An account with a Checkout domain of its own cannot save cards here.
- **How it stands.** A declined card leaves the page open for another one, so a saving is `declined` only when its page expired after a
  failed try, else `ended`. A page is open for 24 hours. The last repeat of a start is sent within 23 hours, so none is open after 47, and it is
  asked about for 72.
- **A card** with an expiry month outside 1 to 12, a year without four digits or anything but four last digits is not taken over: the
  saving stays open and the log says why. The same for a method that is no card.
- **Gone already** is a yes: a 404 `resource_missing`, a method without a customer, a customer with `deleted`. The documentation names no code for
  detaching twice, so after a refusal the object itself is asked for.

**Only a real key can show**, so check these in test mode before the first live key:

1. What detaching twice and deleting a customer twice answer. Any refusal leads to the lookup.
2. Whether deleting a customer sends `payment_method.detached` for each card, and what a `GET` of such a card says. Nothing here waits for it:
   `customer.deleted` takes the cards out of use by itself. The documentation says only that all card details go.
3. Whether an open page of a deleted customer can still be finished. A customer is deleted here only when none is open.
4. Whether `last_setup_error` stays on the setup intent of an expired page. Without it a declined saving is told as ended.
5. Whether a restricted key may read `GET /v1/account`, and with which right. A refusal is told at the field.
6. Whether `card` alone keeps Link off the page, and what a wallet brings as the method.
7. That the search finds a customer by its metadata, and which right a restricted key needs for it; it does not exist for accounts in India.
8. That a 402 carries the payment with its metadata, and what `last_payment_error` holds after `authentication_required` (test cards
   `4000002760003184` and `4000000000000341`). Without the payment the charge is looked up by its mark.
9. Whether a payment is in the list at once, and whether the payments of a deleted customer are still listed.
10. What cancelling a paid or cancelled payment answers. Any refusal leads to the lookup.
11. How the statement text looks behind the prefix of the account, and whether an account without one takes it.
12. That a page in `setup` mode saves the card so that most later charges need no authentication.
13. What the rights of a restricted key for refunds and disputes are called, and that a missing one is a 403.
14. Which codes come for a refund of a refunded payment, of more than is left, and during a dispute (test card `4000000000000259`). Any refusal leads to the lists.
15. Whether a refund is in the list at once, and whether a dispute is when its refusal comes. One that is not has the refund fail.
16. A refund that is pending first (test card `4000000000007726`) or fails later (`4000000000005126`), with its webhooks.
17. That a question of the bank (`4000000000001976`) has no movements of money, and whether it stays the same dispute when it becomes one.
18. What `prevented` looks like in this version, and whether the money then goes back by a refund as well. Both would count twice.
19. That `adaptive_pricing[enabled]` is taken with `2024-11-20.acacia`, and that such a page can be read and closed with `2024-10-28.acacia`. A refusal would
    end every page as `not_opened`.
20. That the payment of a page carries `payments_charge`, and that `payment_intent.succeeded` has it.
21. A payment by card, BLIK and Przelewy24, each declined first: the page stays open, and its payment ends as `succeeded` in the amount asked for.
22. What closing answers while the person is at the bank (3-D Secure, Przelewy24), and whether that payment can still succeed. If it does, the webhook makes it a charge.
23. That a repeat under the same key less than half an hour before the end is given the first page, and what a first request then is refused with.
24. What an amount under the smallest one is refused with (`amount_too_small` is expected).
25. That the four rights above are enough for the payouts, that a missing one is a 403 and not a line with only the id of its payment, and which more a payout with a top-up, a transfer or an application
    fee needs.
26. That `payout.reconciliation_completed` comes for every payout of the schedule, a negative one included, and what `reconciliation_status` says of one that failed.
27. Whether the list of a payout has the payout itself, and with `source` as its object. A sum that does not add up would show it.
28. Whether the other side of a reserve (`reserve_hold`, `reserve_release`) is in the list, and that its `balance_type` is `risk_reserved`.
29. What a later payout lists after a failed one: one sum, as is assumed, or the payments again. Then their orders are not missing any more. Stripe's itemized report of failed payouts
    (`reports/report-types/payout-reconciliation`) has a `retried_payout_id`, "the subsequent payout that retries the transactions from the failed payout", which may mean the second. The code handles both.
30. In which payout the release of a minimum balance is listed. In the one with its hold the sum would not add up.
31. The categories and `source` of a BLIK payment, its refund, a refund that failed, a dispute lost and won, and in which line the fee for answering a dispute is.
32. How big and how slow a page of 50 lines is.

## Saving a payment method

`modules/payments/src/savings.rs`. The caller shows the consent, starts the saving with its version, sends the person to
`url` and, when they are back at `return_url`, reads the saving whose id is in the parameter `payment_saving`.

- **Refused** before anything is sent, with the word at the start of the message: 403 `guest_account` and
  `email_not_verified` (asked of `accounts`; without a clear answer, also from an `accounts` that does not tell guests, 503), 409
  `consent_changed`, `too_many_methods` (10 a person, open pages included), `too_many_savings` (10 an hour), 503
  `no_payment_provider`. A deleted account is a 403.
- **The return address** must be at an origin listed on **Economy → Charging providers → Return addresses**, empty at first
  (then nothing can be saved), and at most 1900 bytes long.
- **One customer** per person, provider, account and mode. While its reference is not known only the saving that founds
  it is sent, always the same request under the same key, so a lost answer leaves no second one behind. It is repeated for
  23 hours; providers forget a key after 24. A failure that a repeat only brings again (`ProviderError::Stuck`) ends it at once, and the next
  saving makes a customer of its own.
- **The end** comes from the provider only, through `Savings::settle`, whoever asks: the person who is back, or the job
  every 5 s for what is due. A page is asked about after a minute, then in growing steps up to an hour, for 3 days, and
  then up to five times more within some hours, also when nobody could ask before. Without an answer it is `not_known` and
  keeps the account from nothing. A webhook makes its saving due and gives it five questions again. A webhook of a saving or method that is surely not ours
  (another installation uses the account) ends; while a saving of ours waits for its reference it waits, and a removed method also while a page
  is open or `not_known`.
- **A customer somebody deleted at the provider** is found when a page is refused: the methods that went with it are out of
  use, and the same call starts again with a new customer.
- **Old savings** are deleted 90 days after their end, at most 500 at a time, once an hour. The consent and the method stay.
- **A customer nobody answered about.** A start that ended without a clear answer, after 23 hours or with a final failure, may have made one,
  with the person's email. An hour later the job of the removals has the provider look for it by the saving's id and delete it; when none is
  found, once more six hours after that, as a search can lag behind. A provider that refuses the search is asked on, and the log says once what
  the operator can do. Until that is done, or the saving is deleted after 90 days, the account of the provider cannot be changed and a deleted person's customer is not finished.
- **The event** `payments.method_changed` (`paymentsevents`) tells of a saved method once. How to read the further changes is written at the event.
- An open saving keeps the provider's account from being changed.

**In the live shop** the page is `/account/payment-methods` (`UILayout/shop/src/live/account/PaymentMethodsPage.tsx`). Its entry in the account
menu shows only while a provider is armed or there is a card to remove. The person comes back to it in any tab; it asks about the saving at once
and then seven times more within about 80 s, and again on a button, a reload or when the tab is looked at again. A brand it has no name for is a
"card". The origin of the shop has to be among the return addresses.

## Methods out of use

`modules/payments/src/methods.rs`, with the functions of `methods_schema.rs`. Each real change tells `payments.method_changed` once:

- **Removed** by its owner, with the account, or at the provider (its webhook or the one of its customer says so, or the customer is
  found gone).
- **Expired** when the month of the card has passed, in UTC, looked for once an hour. It is still shown and can be removed;
  it does not count for the 10 a person may have. When the provider tells that the bank renewed the card, it is the same method with its
  new label. One that had run out is in use again and is told as `renewed`, and later as `expired` again; one that was still good tells nothing.
  An earlier expiry than the kept one is an older event. The label of a card nobody knows here waits for a minute, for a lookup under way.

A method the person or the account takes out of use is `removing` until the provider has removed it too, then `removed`; the row
stays. The job of `modules/payments/src/removals.rs` asks every 5 s for what is due. Only the provider's yes ends a removal,
also for what is gone there already; after any other answer the same is asked for again, first after a minute, then in
doubling steps up to 6 hours, without an end. `payments.removal_tries` has the tries and the last error, and **Economy → Charges → Open removals** shows them. While
one is open, the provider's key cannot be replaced by one of another account. One that starts under an account replaced before
waits until a key of it is entered again.

**Giving up** (`modules/payments/src/given_up.rs`). When the provider can never answer, as its account is closed, an admin gives the removal up there with a reason, also with
no provider armed. It counts as `removed` everywhere and the provider is not asked any more, so **the card or the customer may remain
there**. `payments.given_up_removals` keeps the provider's reference, who gave up, when and why. A customer comes after its methods,
charges and open pages. A start of a saving that never had an answer is listed as a lost customer, by the id of the saving: it may have left one.

**A deleted account** (`user.deleted`, in a subscription of its own beside the one of the mark) starts no saving. Its consents
name nobody any more, its methods have no label and are removed, and a card whose saving completes later is removed too,
without an event. Its customer at the provider is deleted last, when no saving is `starting` or `open`, every method is
`removed` and every charge has ended; what else has to end first belongs into `CLAIM_SQL` of `removals.rs`. A saving that was given up holds nothing up: the
customer takes a card saved there along. With the customer go its savings. The email of a start without an answer stays for the
at most 23 hours it is repeated.

## Charging

`modules/payments/src/charges.rs`. Another module calls `paymentsapi::Charges`, over the edge in the split; no person has a route
to it.

| Call | What it answers |
|---|---|
| `payments.charge` with `caller`, `key`, `user_id`, `method_id`, `amount` (minor units), `currency`, `statement` (at most 22 characters of ASCII) | `charge`: the charge under the key, made now or before; or `other_contents`, `no_such_method` (also a removed one or another person's), `method_expired`, `account_deleted`, and then nothing is kept. 503 while the provider of the method is not armed |
| `payments.chargeByKey` with `caller`, `key` | the charge, or none. It never makes one. Only here come `returned`, `refunds` and `disputes`; an older process leaves them out, which never means none |
| `payments.refundCharge` with `caller`, `key` (of the charge), `refund_key`, `amount` | `refund`: the refund under its key, asked for now or before; or `other_contents`, `too_much` with what is `left`, `not_paid`, `no_such_charge`, and then nothing is kept. 503 while the provider of the charge is not armed |
| `payments.cancelCharge` with `caller`, `key` | `ended`: it is certain, and the charge's `state` tells how it ended, `succeeded` included; `asked`: the provider has to confirm it, and the charge can still end in any way; or `no_such_charge`. An older process gives a 404, which is no answer |

- **Once per key.** `(caller, key)` names everything; every call can be repeated. An error is never an answer.
- **It does not wait for the provider.** A new charge is `waiting`; the job takes it on at once and the event
  `payments.charge_changed` tells each end once. Ends: `succeeded`, `declined` with a reason (`no_funds`, `expired`, `refused`),
  `cancelled`, `not_made`. They never change.
- **Sending.** The request is written down before it goes out. After an answer that is lost, or a failure that is final for its key, the payment is looked up by our mark and
  the customer; only when there is none is the same request sent again, for 23 hours after the first one and never later. A
  provider's refusal ends the charge as `not_made` only when no earlier request can have worked. A charge nobody could send for
  three days is `not_made` too.
- **Declined** is told when the provider has confirmed that the payment is cancelled, as it could be paid until then.
- **The turn.** One charge per method is on its way at a time; a second one waits.
- **The customer is needed.** The state is `needs_customer`, told once, and no turn is held. The caller gets no address to send the person to: it
  cancels the charge, waits until that is certain and lets the person pay in a checkout. If the person goes on at the bank all the same,
  the charge ends as `succeeded`. The card 0003 of the pretended provider does this.
- **Cancelling.** What was never sent, or surely made no payment, ends as `cancelled` within the call. For the rest nothing is sent any
  more and the job asks the provider, again in growing steps until it confirms. When a request had no answer and no payment
  is found, nothing is certain: it becomes the operator's (`unanswered`).
- **Late.** A payment that comes after another end leaves the end, sets `paid_late` and `payment_ref`, and is told once as
  `succeeded_late`: the caller gives the money back. A second payment beside it, or one of another amount, stays on the page of the charges
  until a webhook tells that it was refunded whole, in one refund, on the provider's own page: no caller can give it back.
- **The operator's.** Such a charge stays open with a word in `attention`, holds no turn and is looked up every six hours:
  `unanswered` (no answer in 23 hours, or the method was removed or the charge cancelled meanwhile), `other_payment` (another amount under our mark), `too_long` (open for three
  days). The log has one warning when the word is set.
- **A removed method**: a charge that was never sent ends as `cancelled`; one without an answer is not sent again. **A deleted
  account**: what was never sent and what needs the person is cancelled, the latter at the provider (a subscription of its own); what is
  on its way ends by the provider's answer.
- **A webhook** has its charge looked up at once. One that tells of a paid payment is not done before the charge has ended, so it is the trace of the
  money while no lookup is answered. When it is the payment that was asked for, the charge is looked up by it and **no end but
  `succeeded` is possible**, whoever asks for one (`payments.told_paid`, under the lock of the charge's row). One that is received after the end is late.

**The page Economy → Charges** (`modules/payments/src/admin_charges.rs`) lists the charges with attention first, then those paid
late, then the newest, 100 at most, each with what is known. An admin can have one looked up again, cancel it, or end it by hand as
`not_made` with a reason. Ending is offered when the charge has attention and no request can be on its way: a day after the first one or
an hour after the cancellation was asked for. The provider is asked once more: a payment it holds for the charge ends it instead, and only after a day it
may be ended while the provider does not answer. It is refused when a webhook told that the charge was paid. A payment of another amount under its
mark is shown with the charge, before and after the end. Cancelling and ending do nothing when the charge changed since the page was
drawn.
An open charge that a signed webhook told to be paid, with its mark, amount and currency, can be **taken as paid** by an admin with a reason
while no lookup is answered, as when the provider's account is closed: it would stay open and keep the account from being replaced.

## Payment pages

`modules/payments/src/pages.rs`. Another module has a person pay once on the provider's page, without a saved card, by
`paymentsapi::Pages`. The pretended provider and Stripe have such pages; what is special at Stripe is under **Stripe**. An older process answers `not_offered` with
Stripe, and then nothing is kept.

| Call | What it answers |
|---|---|
| `payments.openPage` with `caller`, `key`, `user_id`, `amount` (minor units), `currency`, `title`, `email`, `language` (`pl`, `en`), `return_url` (at an origin the operator listed) | `page`: the page under the key, opened now or before, with its `id`, `state` and, while it can be paid, `url`; or `other_contents`, `account_deleted`, `not_offered`, and then nothing is kept. 503 while no provider is armed or it did not answer |
| `payments.pageByKey` with `caller`, `key` | the page after a question to the provider while it is open, or none |
| `payments.closePage` with `caller`, `key` | `ended`: it is certain, and `state` tells how, `paid` included; `asked`: the provider has not confirmed it, or a payment on it is being decided; or `no_such_page` |

- **A paid page is a charge.** In one transaction the page becomes `paid`, an ordinary `succeeded` charge is written under the same caller and key
  with the page's id, and `payments.charge_changed` tells it. Refunds, disputes and payouts know no difference. The charge has an empty
  `method_id`. The page's id is the mark on the payment from the start.
- **One key is a page or a charge**, whichever comes first; the other one is `other_contents`.
- **States**: `open`, `paid`, `closed`, `expired` (12 hours after the first call), `not_opened` (the provider refused, or never answered in that time).
  Only `paid` is told by an event and never changes: money that comes after another end, or after the deletion of the account, still becomes a
  charge, and the caller decides whether it goes back.
- **A lost answer** is a 503. The same call opens the same page, as the provider is asked under the same key with the same contents.
- **The job** asks about each page that has not ended after a minute, then in growing steps up to an hour. A webhook only makes a page due,
  and one of a paid payment waits until the charge is there. So does one of a refund or a dispute that comes first.
- **A deleted account** has its pages closed (a subscription of its own).
- **Personal data.** The email goes to the provider and is kept only until the page is open or has ended. The `title` stays, so it has none.
- **The operator** sees the open pages and those with attention on **Economy → Charges**: `too_long` (three days
  after its time), `other_payment` (paid with another amount) and `key_taken` (an older process made a charge under the key). For the last two
  no charge is made and the money goes back at the provider by hand. Then "Settled" (role operator) ends the page: it counts as `closed`, nobody asks about it any more, and
  the webhook of its payment is done with. An older process shows its state as one it does not know.

## Money that goes back

`modules/payments/src/refunds.rs`, with the sums in `refunds_schema.rs`. The caller asks for a refund with `payments.refundCharge`, of a charge that
`succeeded` or was paid late, also after the deletion of the account.

- **Never more than was paid.** A refund is written down only when it fits beside the refunds that have not failed and the disputes that
  are not won, and before it is sent the provider is asked for both, so a refund on the provider's own page or a dispute in between
  counts. One that does not fit any more fails.
- **States** of a refund: `waiting`, `made`, `failed` (never made, or made and failed later; its money is free again, and another try has another
  key). Of a dispute: `opened`, `won`, `lost`. `returned` is what is gone now: refunds made and disputes not won. A dispute after a refund can bring
  it over what was paid.
- **Sending.** One key at the provider for all tries of a refund. A refusal ends it when a lookup after it does not find it; what surely never arrived is sent again. After a
  lost answer, or a failure that is final for its key, it is looked up, and sent again only an hour later when it is still not found.
- **An open dispute** holds the refunds that wait: the provider refuses them. When it is won they are sent, when it is lost they fail if
  too little is left. One that was refused because the dispute was opened just before waits too; if the bank decides within the day the provider
  remembers a key, that refusal is given again and the refund fails.
- **`payments.charge_reversed`** tells each change: `kind` (`refund`, `dispute`), `state`, `refund_key` (none for a refund made at the provider), the
  provider's `reference`, `amount`, and `returned` of the whole charge. It comes from a lookup; a webhook only makes the charge due for one. A state
  between two lookups is not told, so a consumer reads the charge.
- **The operator** sees open refunds in a table of their own on **Economy → Charges**, with a line in the log after three days. An admin can end one as failed, with a
  reason, an hour after it was last sent and when the provider does not hold it, not even as pending; one that cannot be looked up only after a day. If a later lookup finds it all the
  same, it counts as made. "Look up at the provider" on a paid charge asks for its refunds and disputes now.
- A refund that waits keeps the provider's account from being replaced; an open dispute does not, as the bank can take months. After a replacement charges
  of the old account cannot be refunded here, nobody is asked about their refunds and disputes any more, and the page of the charges says so. When the old
  account is entered again, "Look up at the provider" asks again.

## Schedules

`modules/payments/src/schedules.rs`, with the counting of the dates in `schedules_schema.rs`. Another module keeps a schedule through
`paymentsapi::Schedules` and is told when a period is due; **the schedule charges nothing**. What a period costs is the caller's matter.

| Call, each with `caller` and `reference` | What it does |
|---|---|
| `payments.startSchedule` with `user_id`, `method_id`, `every` (`unit` `week` or `month`, `count` 1 to 60), `first_day`, `first_period` | Starts one, once per reference. The same start again answers it as it stands now; with other contents `other_contents` |
| `payments.schedule` | The schedule, or none |
| `payments.setScheduleState` with `state` | `paused`; `active` again: it keeps its first day and passes over the dates before today; `ended`, for good |
| `payments.setScheduleMethod` with `method_id` | Gives it another method |
| `payments.setScheduleInterval` with `every` | The next date is counted from the one before it and is never before today. The first date of all and one that is due stay |
| `payments.moveSchedule` with `first_day` | The next date, from which the later ones are counted. The number of the period stays |

The answer is `schedule` with `next_day`, `period` (the number the next period told will have), `method_state` and `zone`, or why nothing was changed:
`no_such_schedule`, `no_such_method`, `method_expired`, `account_deleted`, `day_passed` (before today, or a period of that day was told), `ended`.
Every call can be repeated. An older process gives a 404, which is no answer.

- **`payments.period_due`** is told once per period, in the transaction that sets the next date, with `period`, `day`, `skipped` and `next_day`. The numbers
  begin with `first_period` and grow by one with each period told.
- **Dates** are counted from the first day: after 31 January come 28 February and 31 March. They are days in Europe/Warsaw, or in the zone set on
  **Economy → Schedules**, for all schedules; a day begins there at its own midnight, whatever the clock does.
- **After a stop** over several dates the latest is told and the ones before it are counted, in `skipped` of the event and in all at the schedule. The
  dates a pause or a change passes over are not counted.
- **Without a method that can be charged** no period is told. `payments.schedule_changed` tells `method_removed`, `method_expired` and
  `method_renewed` for each schedule that has not ended, in the transaction that changes the method. With another method, or the renewed card, the
  latest date that is due is told within seconds, with its own `day`, however long ago that was: a caller that does not want it any more leaves it.
- **To skip a period** the caller lets it come and does nothing, or moves the schedule.
- **A deleted account** ends its schedules, without an event of their own.

**The page Economy → Schedules** (`modules/payments/src/admin_schedules.rs`) lists them, active ones that lost their method first, 100 at most. It changes
only the time zone: a schedule is changed where it was made.

## Webhooks

A provider posts to `/payments/webhooks/{provider}`, a route without a key or a user, at most 256 KiB long
(`modules/payments/src/webhooks.rs`). In the split it goes through gateway-svc. The signature is checked with the secrets
stored now, then the webhook is read; its body is never kept.

| Answer | When |
|---|---|
| 200 | The event was kept, now or before; or it tells nothing of what this module holds |
| 400 | A wrong signature, or a body that cannot be read |
| 404 | A provider this version does not know |
| 413 | The body is too long |
| 503 | The provider is not armed, or it is not clear whose payment it is: the provider sends it again |

**Whose payment.** A charge held here, by its id in the mark or by the provider's reference, is ours (`HELD_CHARGE_SQL`). Otherwise the mark decides. A charge brings its own; for a refund or a dispute the provider is asked
about the payment once, for at most 5 s. Without the mark the event is received and not kept. The same with the mark of a charge that is not held here,
which is also logged: another installation may use the account. No clear answer gives 503. Events about a saving, a
method, a customer or a payout are always kept; the label of a card goes from the fact once it is taken.

**Facts.** What an event told is kept in `payments.webhook_facts` once per event, with its account and mode, for 90 days
(`modules/payments/src/facts.rs`). A job gives each fact to `Taking::take_on`, the one place where a part of the module
takes it; its effect and the end of the fact are committed together. A fact nobody takes is given again after a pause that
doubles from 1 s to an hour, also one whose charge is open, `waits_for` says why, and after 90 days it is deleted with a line in the log, but never one of a paid payment that nothing has taken. Savings and charges take theirs; those of a removed method take it out of use; those of a refund or a dispute have the paid charge looked up. A fact
tells the state at the time of its event; where it disagrees with what is kept, a lookup at the provider decides, made by
the job of the thing it speaks of.

## Payouts

What a provider paid out to the bank account, read line by line (`modules/payments/src/payouts.rs`) so that another module can find
the payments behind a transfer. Those of the pretended provider are made on request (see **Providers** above); what is special at Stripe is under **Stripe**. The checkout of the shop and the charges of this
module are assumed to be on one account of the provider: only payouts of the account whose key is entered here are seen, so with a key of another account in `store` those of the checkout are not. `paymentsapi::Payouts` gives them out, and the page Payouts of `store` shows them ([shop.md](shop.md)).

- **A payout** gets its row from a webhook that says its contents are final, or from a sweep of the last 30 days, which also finds one that failed. The
  sweep runs at the start of the process, once a day, and within a minute after a key of another account is entered; a long list goes on where it was. One made by hand is left out, as the provider never tells what is in it.
- **Its lines** are read page by page by a job, each page in one transaction with the place to go on. A line is known by the
  provider's id of it; one that comes again with other contents takes them on.
  Every start from the beginning is a new reading with a number, and a line has the number of the reading that saw it last. A line names the charge of this module its payment is of, with caller and key.
- **`closed`** only when the last page is in and the nets of the lines of that reading add up to the net of the payout. Lines only earlier
  readings saw are deleted with it, so **the lines of a closed payout are exactly what the provider listed**. Only those may be given out: of a payout
  that is closed, or failed after it had closed (`closed_at` is set). Until then it is `reading`, and
  `reason` says why it does not close: `not_adding_up` and `no_end` (the pages go round in a circle, or are more than 1000), both read
  again from the beginning, `no_answer`, or `no_key`. The pauses double from a minute to 6 hours, without an end; a page that is read ends those after `no_answer`.
- **`failed`** when the bank did not take it or it was cancelled, also after `closed`, and for good. The lines of a closed one stay.
- **Another account.** A payout does not keep the provider's account from being changed, as nothing of ours is under way with it. It waits
  with `no_key` and is read on when a key of its account is entered again.

- **A look that fails.** `payout_looks` keeps per account when the list was last read to its end, and when and why the last look, or the last page of
  lines, failed: `key_refused` (401), `no_right` (403, or a line without its payment), `no_answer` or `other`; never a text of the provider. A look that works clears its failure; one of
  the lines counts while a payout waits for them. A look without an answer is tried again after ten minutes, one whose list has no end after a day. `Payouts::payout_looks` tells it for the providers
  that are armed now, and the page Payouts of `store` shows it in plain words. An older process answers `NotFound`, and the page then says nothing.
- **For another module** (`paymentsapi::Payouts`, `modules/payments/src/payout_lookup.rs`): `payout` tells how one stands, with `reason` and
  `detail`; `payout_lines` gives at most 200 lines a call, in a lasting order, and `next` to go on with. Without a `closed_at` it answers
  `not_closed`, also for a payout that failed before it had closed. An error, a `NotFound` of an older process included, is no answer.
- **The event** `payments.payout_changed` tells the id, the provider and the state in the transaction of the change: when a payout is new, and when its
  state or its `reason` changes, back to none included. A try that ends as the one before is not told, nor is a change of `detail` alone. It carries no
  sums and no lines: a consumer asks how the payout stands. `store` listens and copies the lines beside its orders ([shop.md](shop.md), **Payouts beside the orders**).

## Settings

| Variable | Default | Meaning |
|---|---|---|
| `PAYMENTS_SECRETS_KEK` | none | Base64 key (`openssl rand -base64 32`) the provider secrets are sealed under in `payments.secrets`. Unset, the module starts, logs a warning and no provider can be armed. A blank or malformed value fails startup. A changed value strands the stored secrets. |
| `PAYMENTS_EDGE_ADDR` | `127.0.0.1:9029` | Split only: where gateway-svc and admin-svc reach `payments-svc`. |
| `ACCOUNTS_EDGE_ADDR` | `127.0.0.1:9003` | Split only: where `payments-svc` asks `accounts` who saves a method. |
| `PAYMENTS_HTTP_ADDR` | none | Split only: the HTTP origin of `payments-svc`, where gateway-svc sends `/payments/webhooks` and `/payments/pretended`. Blank, both are a 404. |

The fleets of `tools/processctl` run `payments-svc` with HTTP on 8112 and its edge on 9029. It dials `accounts-svc`; gateway-svc and
admin-svc dial it. `/readyz` turns red when a job of the module ends by itself.

## Data

Schema `payments` (`modules/payments/src/schema.rs`): `secrets` (all secrets of one provider in one
sealed value, with their account and mode), `settings` (a JSON value per name), both changed by version and with who changed them last,
`customers`, `savings`, `methods`, `consents` (`modules/payments/src/savings_schema.rs`; a consent keeps the whole text), `removal_tries`, `given_up_removals`, `charges` (`modules/payments/src/charges_schema.rs`), `refunds`, `disputes`, `charge_returns` (`modules/payments/src/refunds_schema.rs`), `pages` (`modules/payments/src/pages_schema.rs`), `schedules` (`modules/payments/src/schedules_schema.rs`), `payouts`, `payout_lines`, `payout_looks` (`modules/payments/src/payouts_schema.rs`), `webhook_facts` (see **Webhooks**), `fake_*` (what the pretended provider knows, `modules/payments/src/fake_schema.rs`), and
`purged_users`, the mark `user.deleted` leaves under the account's lock. A writer that keeps something for an account takes
that lock and checks the mark first.
