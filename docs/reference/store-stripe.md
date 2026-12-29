# Store: the Stripe test-mode provider

`modules/store/src/providers/stripe.rs` registers the payment provider `stripe`. It
creates hosted Checkout Sessions, verifies Stripe webhooks, refunds payments and answers
`status()` from the Stripe API. Every call goes to `https://api.stripe.com` through
`core/outbound`: the guard validates the host, and the client connects to the
validated address. The parts that send nothing (the check of a signature, the form encoding, the reading of errors)
are in `shared/stripe-wire`.

## Keys

The provider needs two secrets. Enter them on the store admin page, under
**Payment providers → Stripe (test mode)**:

- **Secret key**: the `sk_test_…` key from the Stripe Dashboard (Developers → API keys).
- **Webhook signing secret**: the `whsec_…` secret of the webhook endpoint, or the one
  `stripe listen` prints (see below).

Both are sealed under `STORE_SECRETS_KEK` in `store.secrets` (D13). The page never
shows them back. Without the KEK, no secret can be stored. The provider is registered
only once both secrets open: on store start, or as soon as the second one is saved.

## Checkout

`begin_payment` with provider `stripe` needs a `return_url`, allowlisted by
`STORE_RETURN_ORIGINS`. The return URL is both the Checkout success URL and its cancel
URL.

The session carries the following:

- the order id in `metadata[order_id]`, `payment_intent_data[metadata][order_id]` and
  `client_reference_id`;
- one line item for what is due, the order total less what a gift card pays, in the order's currency
  (lowercase for Stripe);
- `expires_at` set to the order's expiry. That is `CHECKOUT_TTL` (35 min), above Stripe's
  30 min minimum.

The create call sends the `Idempotency-Key` `checkout-<order id>-<expires_at>-<amount>`: Stripe refuses a key that
comes again with another amount.

Payment methods come from the Dashboard's payment method settings. BLIK shows only for
`PLN` orders, so enable it there for the demo's PLN catalog.

## Card or BLIK

With the switch on (Shop → Payment providers → Card or BLIK, see [shop](shop.md)) `begin_payment` can name `card` or
`blik`. The code is `modules/store/src/providers/stripe_methods.rs`.

- **Request.** Only a create call with a method sends `Stripe-Version: 2026-09-30.endive`, the first version with
  `allowed_payment_method_types`, and `allowed_payment_method_types[0]`. The method is also in `metadata[method]`, in
  `payment_intent_data[metadata][method]` and at the end of the idempotency key. A call without a method is unchanged, and no
  other call names a version: reading, expiring and refunding such a session use the account's default.
- **A method Stripe does not take.** A 4xx `invalid_request_error` whose `param` is `allowed_payment_method_types` or whose
  code is `payment_method_unactivated` is a refusal that names the method. Stripe also leaves out, without an error, a method
  it cannot offer. So when the new session's `payment_method_types` lacks the method, the store expires the session and
  refuses. The customer gets a 400, an outage stays a 503, and the log has the order, the method and Stripe's reason.
- **What was used.** `payment_method_types` on a session is what it offers, not what was used. The store reads
  `payment_method_details.type` of the payment's latest charge. A status read already has it. The webhook has not, so for a
  session with `metadata.method` the store reads the payment once, for at most 5 s, before it writes the payment. Without an
  answer, or with a type other than `card` and `blik`, the order is paid and names no method, and nothing asks again. A
  session without a method causes no such read, and its order names only the provider.
- **Link and wallets.** A page for cards can still show Link. By the documentation such a payment has the type `card` with
  `card.wallet.type` `link`, also when Link takes the money from a bank account, so the order says card. Apple Pay and
  Google Pay are wallets of a card too. The type `link` comes only when a session names `link`, which the store never does.
- **BLIK** takes PLN, 2.00 to 999,999.99. A refund can take up to 120 minutes and cannot be cancelled.

### Turn it on

1. Enable cards and BLIK in the Stripe Dashboard's payment method settings, in test mode first.
2. Upgrade every `store` process: an older one ignores the method.
3. With the switch off, make a test payment with each method on Stripe's own page.
4. On a store with a test key, turn the switch on and go through the list below. Then turn it on for customers.

### To try with a test key

No call to Stripe was made for this; the tests use shapes written from Stripe's documentation (read 2026-12-24), which does
not settle the following:

- what the create call answers for a method that is not enabled when no other is named: an error (which status, `type`,
  `code` and `param`) or a session that leaves it out. Disable BLIK in the test account and begin a payment with it;
- that a session made with `2026-09-30.endive` can be read, expired and refunded under the account's older default version;
- that `metadata[method]` reaches the webhook's session, and the paid order says card or BLIK, for a payment with each;
- a card payment through Link and through a wallet: the type is `card`;
- whether `charge.refunded` for a BLIK payment comes while its refund is still pending: a whole refund that fails later is
  not noticed today.

## Webhooks

Stripe posts to `/store/webhooks/stripe`. The provider checks `Stripe-Signature`
(`t=…,v1=…`, HMAC-SHA256 over `<t>.<raw body>`). One `v1` must match, and `t` must be
within 300 s. The checks run before the body is parsed. These events are acted on:

| Event | Store fact |
| --- | --- |
| `checkout.session.completed` with `payment_status` `paid` | paid |
| `checkout.session.completed`, unpaid | none (an async payment is still running) |
| `checkout.session.async_payment_succeeded` | paid |
| `checkout.session.async_payment_failed`, `checkout.session.expired` | none (the expiry job and reconciliation ask `status()`) |
| `charge.refunded` with `refunded` true | refund of the whole payment (reversal ref: the charge id); for an order with partial refunds Stripe had accepted, also failed ones, only a lookup of them |
| `charge.refunded` for a part | none |
| `refund.created`, `refund.updated`, `refund.failed`, `charge.refund.updated` with `metadata.refund_id` | how that partial refund stands |
| the same four without `metadata.refund_id`, with one the store did not give, or without a `payment_intent` | none: a refund of a whole payment, or one made outside the store |
| `charge.dispute.created` | chargeback (reversal ref: the dispute id) |

**Subscribe a live endpoint to the four refund events before anything can ask for a partial refund** (step 5b of the
returns plan, SWG-807). A failure that comes after a refund was made is learned only from an event: the store looks up
only refunds that are not finished. Only the create call with a method names a `Stripe-Version`, so events have the shape of the endpoint's API
version, or of the account's default. Before `2024-10-28.acacia` Stripe sent the three `refund.*` events only for refunds
without a charge, so use that version or a newer one for the endpoint. `charge.refund.updated` is deprecated and sent only
for some payment methods; it is taken too, and the same news twice changes nothing.

A charge or a dispute without `metadata.order_id` is matched to its order by the payment
intent id, which the paid order holds as its payment ref.

When no order holds the payment, it may be one of the module `payments`, which can use the same Stripe account. Every
payment of that module carries `metadata[payments_charge]`, and every refund it makes `metadata[payments_refund]` (the
names are in `shared/stripe-wire`); neither carries `order_id` or `refund_id`. A payment with `payments_charge` and no
`order_id` is answered as received and nothing is kept:

- `charge.refunded` brings the mark itself: Stripe copies the metadata of a PaymentIntent to its Charge once, when the
  charge is made ([documentation](https://docs.stripe.com/metadata), read 2026-12-29);
- the documentation promises no copy to a dispute, so for a dispute, and for a charge without the mark, the store reads
  the PaymentIntent once, for at most 5 s.

Without the mark, or without a clear answer, the webhook answers 503 and Stripe sends the event again. A payment an order
holds is always the store's.

### Local development with `stripe listen`

A local store is not reachable from Stripe. Forward the test-mode events with the Stripe
CLI:

```sh
stripe login
stripe listen \
  --events checkout.session.completed,checkout.session.async_payment_succeeded,checkout.session.async_payment_failed,checkout.session.expired,charge.refunded,refund.created,refund.updated,refund.failed,charge.refund.updated,charge.dispute.created \
  --forward-to http://localhost:<store http port>/store/webhooks/stripe
```

`stripe listen` prints a `whsec_…` signing secret. Save it as the webhook signing secret
on the admin page. The secret stays the same across restarts of `stripe listen` for the
same device and account. `stripe trigger checkout.session.completed` sends a test event.
The store ignores that event, because its session has no store order id.

## Partial refunds

What the store does with the answers is in [shop](shop.md), Refunds and chargebacks. The adapter's part:

- **Request.** `POST /v1/refunds` with the store's refund id as the `Idempotency-Key` and in `metadata[refund_id]`, after
  the payment's currency was read and compared.
- **Status.** `succeeded` is made, `pending` and `requires_action` are pending, `failed` and `canceled` are failed with
  Stripe's `failure_reason`. Any other status is unclear.
- **Refused** is only an `invalid_request_error` with HTTP 400, 402 or 404, such as an already refunded charge or an amount
  above what is left, or a payment that is unknown or in another currency, for which no refund is sent. An
  `idempotency_error`, a lock, HTTP 401, 403, 409, 429 and 5xx, a timeout and an unreadable answer are unclear.
- **Lookup.** The payment's refunds are listed to the last page (at most 1000) and matched by `metadata.refund_id`. An empty
  list counts only when the payment itself can be read. A page that fails or does not say whether more follow, a
  refund without metadata, and two standing refunds under one id of the store are unclear. Refunds made outside the store
  may share a `refund_id`.
- **Repeat.** Stripe may forget an idempotency key after 24 hours, and then a repeat is a new refund. The store sends again
  only after a lookup found none. Within that time Stripe answers a repeat with the stored first answer, a 500 too, so such
  a refund ends `parked` and an operator has it looked up.

### Checked against documentation only

No call to Stripe was made for partial refunds; the tests use shapes written from Stripe's API reference and guides (read
2026-12-22). Check these in test mode before real sales:

- the four events and their payload at the endpoint's API version, with the test cards `4000000000005126` (succeeds, then
  fails) and `4000000000007726` (pending, then succeeds);
- the HTTP status and type of the errors for a refunded charge, an amount above what is left, a reused key with other
  parameters and a request in progress;
- what listing the refunds of an unknown payment answers;
- how `charge.refunded` and `amount_refunded` read after a refund failed, which the documentation does not say.

## status()

- **Without a payment ref:** the provider lists the Checkout Sessions created in the last
  25 h, with `expand[]=data.payment_intent.latest_charge`. Stripe has no metadata filter,
  so the provider keeps only the order's sessions. The answer combines them: `Paid` if any
  payment succeeded and was not reversed, else `Reversed`, else `Open` (an open, unexpired
  session or a processing payment), else `Expired`.
- **With a payment ref:** the provider reads that PaymentIntent and its latest charge. A
  disputed charge also lists the payment's disputes to get the dispute id.
