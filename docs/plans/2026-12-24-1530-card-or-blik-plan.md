# Card or BLIK in the shop
Version: 1

Priority: next
Area: store

## Context

Owner, 2026-12-24: "I możemy zrobić kolejne", the go for the next roadmap items. This takes SWG-589. The owner did not see this plan before the work started; see **Chosen without the owner**.

Outcome: a customer picks card or BLIK before paying, lands on a payment page with that method only, can change their mind on an unpaid order, and sees on the order how it was paid.

Excluded: other methods (transfer, wallets as choices of their own), saved cards, a BLIK code typed on our page, a second payment provider for BLIK.

### What exists

- `begin_payment` names an order, a provider and a return address. `payment_sessions` keeps one session per order; the same provider gets the held session back, another one is refused while it is open.
- After a mismatched payment a spent session is replaced by a new one; that path can also serve a change of method.
- When an order is paid, only sessions at other providers are expired.
- The Stripe adapter sends no `Stripe-Version` and names no method, so Stripe's page offers whatever the account has on. Its idempotency key is the order and the expiry.
- Stripe's documents (read 2026-12-24): BLIK in Checkout needs mode payment and PLN, 2.00 to 999,999.99; refunds may take up to two hours. From version `2026-09-30.endive` a create call names methods with `allowed_payment_method_types` and refuses `payment_method_types`.
- The mockup has both choices with a hint each.

## Decisions

- **D0 Only new tables, indexes and functions.**
- **D1 One provider, a method beside it.** The methods are the words `card` and `blik`. A provider tells which it can restrict a session to; Stripe and the fake one can do both.
- **D2 The choice is off until an operator turns it on**, per provider, on the payment providers page, with a revision. Off is the state of today: no method is offered, asked for or named at Stripe. The page says to turn it on after a test payment with each method, and that every `store` must run this version first.
  Reason: the calls to Stripe cannot be proven here without the owner's test key.
- **D3 What is offered** comes from the listing of providers, as an optional field: each method with the currency, the smallest and the largest amount it takes, where it has any. BLIK is for PLN, 2.00 to 999,999.99. The page hides what does not fit the total. `store` decides again when a payment begins and refuses a method that is not offered. A call without a method gives a session without a restriction, as today.
- **D4 Sessions with a method are remembered** in a new table: order, provider, session id, and the method when there is one. The row is written in the same transaction that records the session at the order; a session replaced by a change of method gets its row, with or without a method, in the transaction that replaces it. A session replaced because it was spent gets no new row: it is already paid. The answer to `begin_payment` names the session's method, optional.
- **D5 Changing the method on an unpaid order**, within one provider only; an open session at another provider stays a conflict, as today. The same method gives the held session. For another method, or for a held session without a known one:
  1. `store` writes a mark "closing" for the order and session in a new table, then asks the provider to expire the session, then asks for its state.
  2. The state comes from a provider answer of its own, with four values: expired, only when the provider's session itself says so; paid; open; unknown, for everything else, a refused call and an unknown session included. `session_status` stays as it is for its present callers.
  3. Expired replaces the session through the path of the spent session. Open, paid and unknown refuse, and the held session stays the order's. The mark goes only when the session is replaced: a late expiry can still arrive after an answer "open".
  - The check for a spent session comes before all of this: a session that brought one of the order's mismatched payments is replaced as today, with or without a mark.
  - Any later call that finds the mark, with or without a method, asks the provider for the state first. Expired, paid and unknown follow 3. Open gives the held session to a call with the same method or without one, and starts again at 1 for another method. That is the only way a call without a method replaces a session that is not spent. So a crash between the steps never leaves a dead page as the order's session.
  - Two calls with different methods at once: one session is recorded, a caller whose method is another gets a conflict and never that session's address, and a session made and not recorded is expired.
  - The refusals "paid", "still open" and "no answer" each start with a fixed word, a constant in `storeapi`, as the refusals of a code do.
- **D6 One payment.** A verified payment carries the id of its session where the provider tells it, from the webhook, the payment check and the expiry job. When an order is paid, the other sessions known from D4 at the same provider are queued to be expired, besides those at other providers as today. Without the id the present rule alone applies. An order without a row in D4's table causes no extra call. A second payment that gets through all the same is a mismatch, as today.
- **D7 Stripe.** Only a create call with a method carries a fixed `Stripe-Version` and `allowed_payment_method_types`; every other call stays as it is. The method is part of the idempotency key and of the metadata of the session and the payment. A refusal by Stripe because the method is not enabled is told apart from a failed connection and logged with its reason, never with a secret.
- **D8 How it was paid** is kept per provider and payment reference in a new table, written with the payment, from the verified webhook or the provider's answer, never from the browser. The order names it as an optional field; without a row it names only the provider, as today.
- **D9 The fake provider** offers both, names the method on its page and in its signed webhook, keeps the choice in a new table, and reuses an open session only for the same method; the words "idempotent per order id" on the provider trait change to match.
- **D10 The page** shows one choice for each method with the mockup's name and hint, none chosen in advance when there are several, and remembers the choice with the attempt. On an unpaid order the choice can be changed. When a change is refused the page keeps the earlier method, says why, and reads the order again when the reason is "paid". Without methods in the listing it works as today.

### Chosen without the owner

Changing the method on an open order without cancelling it; nothing chosen in advance; the switch in the admin, off at first. For the owner before BLIK is on: a Stripe test key, BLIK enabled in that Stripe account, one test payment and one refund with each method, and a look at whether Stripe calls a BLIK charge refunded while its refund is still pending: a whole refund that fails later is not noticed today.

## Invariants

1. An order has at most one session a new customer action can open, and a change of method never leaves two payable ones that `store` knows of without having asked the provider to expire the first.
2. With the switch off, every call to a provider and every answer is that of today.
3. The method shown on a paid order comes from the provider's verified data.
4. No answer of the provider is read as "expired" unless it says so.

## Steps

### Step 1 (SWG-902): Methods in `store` with the fake provider [core-implementer, opus, high]

D0 to D4, D8 and D9 with the contract and the switch's table and save function. Until step 1b another method on an open session is a conflict. Tests: the switch off, a method not offered, another currency, an amount out of range, a new session with each method, the same method again, two calls with different methods at once, a call without a method on a session with one, the method on the order after a webhook and after the payment check, the mismatch and take-over paths unchanged.

Done when the `store`, `storeapi`, `shipping`, `wishes` and `opinions` tests, `conformancecheck` and `archcheck` pass.

### Step 1b (SWG-903): Changing the method [core-implementer, opus, high]

D5 and D6, with the fake provider and Stripe's own answer about a session. After step 1. Tests: each of the four states, a crash after the mark, after the expiry and before the replacement, a session paid while it is changed, a changed secret key, two changes at once, the sweep and the payment check during a change, a second payment after a change, the sessions expired when an order is paid with and without the session id, no extra provider call with the switch off.

Done when the `store` and `storeapi` tests, `conformancecheck` and `archcheck` pass.

### Step 2 (SWG-904): Methods at Stripe [core-implementer, opus, high]

D7 and D8 for Stripe, against the adapter's own test server. After step 1b. Tests: the request with and without a method, the version header only with one, the idempotency key, the method read from a webhook and from a status read, a refusal for a method that is not enabled. `docs/reference/store-stripe.md` says what to turn on and how to try it.

Done when the `store` tests, `conformancecheck` and `archcheck` pass.

### Step 3 (SWG-905): The switch in the admin and the method on an order [core-implementer, sonnet, medium]

D2 on the payment providers page, and D8 on the orders page. After step 1.

Done when the `store` tests, `conformancecheck` and `archcheck` pass.

### Step 4 (SWG-906): The choice in the live shop [core-implementer, sonnet, medium]

D10 in the review step, on an unpaid order and on the paid order, in both languages. After steps 1b and 3. Tests: each refused change, a listing without methods, an amount BLIK does not take.

Done when typecheck, `npm test` and both builds pass, and a purchase with each method and a change of method are followed in the browser on the local monolith.

### Step 5 (SWG-907): Split proof and goldens [test-author, opus, medium]

A `splitproof` check through gateway-svc: a payment with a method, a change of method, the method on the order. Goldens for this plan. Part of the owner's next shared test run.

Done when splitproof and the full verify are green.
