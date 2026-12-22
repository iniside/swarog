# Store: the Stripe test-mode provider

`modules/store/src/providers/stripe.rs` registers the payment provider `stripe`. It
creates hosted Checkout Sessions, verifies Stripe webhooks, refunds payments and answers
`status()` from the Stripe API. Every call goes to `https://api.stripe.com` through
`core/outbound`: the guard validates the host, and the client connects to the
validated address.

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
- one line item for the order total, in the order's currency (lowercase for Stripe);
- `expires_at` set to the order's expiry. That is `CHECKOUT_TTL` (35 min), above Stripe's
  30 min minimum.

The create call sends the `Idempotency-Key` `checkout-<order id>-<expires_at>`.

Payment methods come from the Dashboard's payment method settings. BLIK shows only for
`PLN` orders, so enable it there for the demo's PLN catalog.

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
| `charge.refunded`, full refund only | refund (reversal ref: the charge id) |
| `charge.dispute.created` | chargeback (reversal ref: the dispute id) |

Partial refunds are not supported yet: the adapter refuses one before it calls Stripe, and the refund becomes
`failed` ([shop](shop.md), Refunds and chargebacks).

A charge or a dispute without `metadata.order_id` is matched to its order by the payment
intent id, which the paid order holds as its payment ref.

### Local development with `stripe listen`

A local store is not reachable from Stripe. Forward the test-mode events with the Stripe
CLI:

```sh
stripe login
stripe listen \
  --events checkout.session.completed,checkout.session.async_payment_succeeded,checkout.session.async_payment_failed,checkout.session.expired,charge.refunded,charge.dispute.created \
  --forward-to http://localhost:<store http port>/store/webhooks/stripe
```

`stripe listen` prints a `whsec_…` signing secret. Save it as the webhook signing secret
on the admin page. The secret stays the same across restarts of `stripe listen` for the
same device and account. `stripe trigger checkout.session.completed` sends a test event.
The store ignores that event, because its session has no store order id.

## status()

- **Without a payment ref:** the provider lists the Checkout Sessions created in the last
  25 h, with `expand[]=data.payment_intent.latest_charge`. Stripe has no metadata filter,
  so the provider keeps only the order's sessions. The answer combines them: `Paid` if any
  payment succeeded and was not reversed, else `Reversed`, else `Open` (an open, unexpired
  session or a processing payment), else `Expired`.
- **With a payment ref:** the provider reads that PaymentIntent and its latest charge. A
  disputed charge also lists the payment's disputes to get the dispute id.
