# Subscriptions: products delivered again and again

`subscriptions` (`modules/subscriptions`) keeps what a customer of the shop wants delivered again and when. Orders stay in
`store`, addresses in `shipping` and cards in `payments` ([payments.md](payments.md)); none of them calls it back. The plan
is [2026-12-29-0405-shop-subscriptions-plan.md](../plans/2026-12-29-0405-shop-subscriptions-plan.md).

**What works now.** The module starts, in the monolith and as `cmd/subscriptions-svc`, and answers that nothing can be
subscribed to. No product can be offered yet, nobody can start a subscription, and it has no admin page.

| Call | What it answers | Wire method |
|---|---|---|
| `POST /subscriptions/offers/list`, without a sign-in, with `product_ids` (at most 100, more is 400) | A list of offers: `product_id`, `discount_percent` (0 to 50) and `rhythms`, the months between two deliveries, some of 1, 2, 3 and 6. A product without an offer is left out. An error, a 404 of an older process included, is no answer and never "no offer" | `subscriptions.listOffers` |

Another module asks the same through `subscriptionsapi::Offers`. No dev role but the full one holds the operation yet.

## The split

The fleets of `tools/processctl` run `subscriptions-svc` with HTTP on 8113 and its edge on 9030. gateway-svc reaches it at
`SUBSCRIPTIONS_EDGE_ADDR` (default `127.0.0.1:9030`). It dials no other process and reads no variable of its own.

## Data

Schema `subscriptions` (`modules/subscriptions/src/schema.rs`): `purged_users`, the mark `user.deleted` leaves under the
account's lock. A writer that keeps something for an account takes that lock and checks the mark first.
