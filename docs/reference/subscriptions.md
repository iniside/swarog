# Subscriptions: products delivered again and again

`subscriptions` (`modules/subscriptions`) keeps what a customer of the shop wants delivered again and when. Orders stay in
`store`, addresses in `shipping` and cards in `payments` ([payments.md](payments.md)); none of them calls it back. The plan
is [2026-12-29-0405-shop-subscriptions-plan.md](../plans/2026-12-29-0405-shop-subscriptions-plan.md).

**What works now.** The operator says which products can be subscribed to, on the page **Shop > Subscription offers** of
the admin. Nobody can start a subscription yet, so every visitor is answered that there is no offer: `START_OPEN` in
`modules/subscriptions/src/service.rs` is off.

| Call | What it answers | Wire method |
|---|---|---|
| `POST /subscriptions/offers/list`, without a sign-in, with `product_ids` (at most 100, more is 400) | A list of offers: `product_id`, `discount_percent` (0 to 50) and `rhythms`, the months between two deliveries, some of 1, 2, 3 and 6. A product without an offer is left out. An error, a 404 of an older process included, is no answer and never "no offer" | `subscriptions.listOffers` |

Once starting is open, an offer is told while it is switched on, `store` says that the product is on sale and `payments`
that a provider is armed. A sold-out product keeps its offer. When one of the two does not answer within 5 s, the call is
a 503; nothing is remembered of it.

## The offers

The page lists the offers and, below, the products on sale, searched by name; a row of either opens the form. An offer
belongs to one variant and has a discount of 0 to 50 % and at least one rhythm.

- Switching on needs a physical product on sale and an answer of `store`; so does the first save of a product.
- Switching off asks nobody, so it works while `store` is away. An offer is never deleted.
- An offer whose product went off sale stays on, is marked **on, not shown** and is told again when the sale opens. A change
  meanwhile is saved only switched off.
- Offers can be prepared without an armed provider. The page says when customers see none, and why.
- A save names the version it saw; of two operators the second learns that the offer changed.

## Other modules

Another module asks the same through `subscriptionsapi::Offers`. No dev role but the full one holds the operation yet.

## The split

The fleets of `tools/processctl` run `subscriptions-svc` with HTTP on 8113 and its edge on 9030. gateway-svc reaches it at
`SUBSCRIPTIONS_EDGE_ADDR` (default `127.0.0.1:9030`). It dials
`store-svc` at `STORE_EDGE_ADDR` (default `127.0.0.1:9022`) and `payments-svc` at `PAYMENTS_EDGE_ADDR` (default
`127.0.0.1:9029`), and is ready only while it reaches both. admin-svc dials it for its page.

## Data

Schema `subscriptions` (`modules/subscriptions/src/schema.rs`): `offers` (one row per product, changed by version, with who
changed it last) and `purged_users`, the mark `user.deleted` leaves under the
account's lock. A writer that keeps something for an account takes that lock and checks the mark first.
