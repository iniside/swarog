# Subscriptions: products delivered again and again

`subscriptions` (`modules/subscriptions`) keeps what a customer of the shop wants delivered again and when. Orders stay in
`store`, addresses in `shipping` and cards in `payments` ([payments.md](payments.md)); none of them calls it back. The plan
is [2026-12-29-0405-shop-subscriptions-plan.md](../plans/2026-12-29-0405-shop-subscriptions-plan.md).

**What works now.** The operator says which products can be subscribed to, on the page **Shop > Subscription offers** of
the admin. A subscription can be started, but nothing of it is delivered or charged yet. So every start from outside is
refused, and every visitor is answered that there is no offer: `START_OPEN` in `modules/subscriptions/src/service.rs` is off.

| Call | What it answers | Wire method |
|---|---|---|
| `POST /subscriptions/offers/list`, without a sign-in, with `product_ids` (at most 100, more is 400) | A list of offers: `product_id`, `discount_percent` (0 to 50) and `rhythms`, the months between two deliveries, some of 1, 2, 3 and 6. A product without an offer is left out. An error, a 404 of an older process included, is no answer and never "no offer" | `subscriptions.listOffers` |
| `GET /subscriptions/consents/{language}`, without a sign-in | `version`, `language` (`pl`, `en`) and the `text` a person agrees to at the start | `subscriptions.startConsent` |
| `POST /subscriptions/price`, signed in, with `product_id`, `quantity` (1 to 10), `delivery_method` | What each delivery costs now: `list_price`, `unit_price` with the discount, `products_total`, `delivery`, `total` | `subscriptions.deliveryPrice` |
| `POST /subscriptions`, signed in, with `idempotency_key` and `subscription` | 201 with the subscription, see **Starting** | `subscriptions.startSubscription` |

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

## Starting

A start names the product, quantity, rhythm, delivery method, address and payment method, the total and currency the
person was shown, and the text they agreed to. The words a refusal begins with are in
`api/subscriptions/api/src/subscribing.rs`. A 503 without a word means that another module did not answer; the same key
can be sent again.

- `accounts` says whether the person is a guest and has a verified email, `shipping` whether the address is in their book,
  `payments` whether the method is theirs and can be charged, and `store` what a delivery costs. A higher price than shown
  is refused; a lower one is taken, and is the amount that counts as told.
- The row of the start decides. It is unique per person and key, and is written under the account's lock with the first
  period, which is due the same day. The same key answers that subscription, whatever became of what it needed.
- Only then `payments` is asked to start the schedule, under a reference the row holds. The schedule begins with period 2,
  three days before its delivery. Until `payments` answers the subscription is `starting`; a job asks again after 10 s and
  then ever later, up to an hour. A repeated start asks at once.
- When `payments` refuses the schedule, as for a card removed meanwhile, the subscription ends and its key answers why.
- The discount is the one of the offer at the start; a later change of the offer does not change it. The zone of the first
  day is Europe/Warsaw, also when `payments` is set to another.
- A saved address `shipping` no longer accepts is noticed only when an order is to get it.

## Other modules

Another module asks the same through `subscriptionsapi`. No dev role but the full one holds the operations yet.

## The split

The fleets of `tools/processctl` run `subscriptions-svc` with HTTP on 8113 and its edge on 9030. gateway-svc reaches it at
`SUBSCRIPTIONS_EDGE_ADDR` (default `127.0.0.1:9030`). It dials
`store-svc` at `STORE_EDGE_ADDR` (default `127.0.0.1:9022`), `payments-svc` at `PAYMENTS_EDGE_ADDR` (default
`127.0.0.1:9029`), `shipping-svc` at `SHIPPING_EDGE_ADDR` (default `127.0.0.1:9023`) and `accounts-svc` at
`ACCOUNTS_EDGE_ADDR` (default `127.0.0.1:9003`), and is ready only while it reaches all four. admin-svc dials it for its page.

## Data

Schema `subscriptions` (`modules/subscriptions/src/schema.rs`): `offers` (one row per product, changed by version, with who
changed it last), `subscriptions` and `periods` (`subscriptions_schema.rs` describes their columns) and `purged_users`, the mark `user.deleted` leaves under the
account's lock. A writer that keeps something for an account takes that lock and checks the mark first.
