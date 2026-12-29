# Loyalty: points for what a person bought

`loyalty` (`modules/loyalty`) keeps the points of the shop's customers. It hears of orders, deliveries, refunds and
deleted accounts through events only and asks no other module; the shop works the same without it. The plan is
[2026-12-29-0520-loyalty-points-plan.md](../plans/2026-12-29-0520-loyalty-points-plan.md).

**What works now.** The module starts, in the monolith and as `cmd/loyalty-svc`. Once points are switched on, paid orders
earn them and refunds take them back, and the calls below tell the person. They start switched off, only a row in
`loyalty.settings` changes that, and there is no admin page. The live shop shows them on "Points and levels" (`/account/loyalty`,
`UILayout/shop/src/live/account/PointsPage.tsx`), only while they are on; no page asks for the points of one order yet, and
points cannot be spent.

| Call, signed in, a guest too | What it answers | Wire method |
|---|---|---|
| `GET /loyalty/mine` | `standing`: how the caller stands, `null` while points are switched off | `loyalty.myPoints` |
| `POST /loyalty/mine/history`, with `cursor` and `limit` | A page of what came and went, newest first; empty while switched off | `loyalty.myHistory` |
| `GET /loyalty/orders/{id}` | `points`: what the order brings; `null` while switched off, until its payment is heard of, for an order that earns nothing, and for one that is not the caller's | `loyalty.orderPoints` |

The fields are described in `api/loyalty/api/src/lib.rs`. An error, a 404 of an older process included, is no answer and never
"switched off" or "no points"; a page then leaves the points out. The database being away is a 503. The dev role of the storefront
holds the first two operations.

- Each call is one statement (`modules/loyalty/src/reading.rs`), so the balance and the waiting points together are the whole
  ledger of the person. The balance counts corrections and spending and can be below zero.
- `GET /loyalty/mine` reads all movements of the person and the row of the order of each, so it grows in line with
  the number of their orders; nothing of it is kept ready. The history reads only its page.
- The cursor of the history is the movement a page ended with, and is refused when it is anything else than a page wrote.

## What the points follow

| Event | Subscription | What it does |
|---|---|---|
| `store.order_paid` | `loyalty.order-paid.v1` | Earns points for the lines, without the delivery, at the rate of the person's level at that moment; the rate is kept with the order. A company, another currency than PLN and an order heard while switched off earn nothing, later either. |
| `shipping.status_changed` | `loyalty.shipping-status-changed.v1` | A delivery fixes the day from which the points can be used. |
| `store.order_refunded` | `loyalty.order-refunded.v1` | Takes everything back, for good. |
| `store.partial_refund_settled` | `loyalty.partial-refund-settled.v1` | Keeps the refund with its last outcome and takes back the points of all parts that are made now; one that failed after all gives its points back. |
| `user.deleted` | `loyalty.user-deleted.v1` | Leaves the mark of the account. |
| `user.deleted` | `loyalty.user-deleted-points.v1` | Leaves the mark too, deletes the person's movements and the parts given back, and closes the rows of their orders. |

- All of them start at the beginning of the kept log. Deliveries and refunds are followed also while points are switched off.
- What is taken back is counted from the sum given back now, whole zł times the order's rate, rounded down for the customer.
  An order never goes below zero points, though a person can when the points were already used.
- Refunds can come before the payment and are then counted with it.
- A taking back counts towards a level at the date of its order's payment and never changes the rate of another order.
- Money given back outside the store and a dispute won later are not heard of.

## The split

The fleets of `tools/processctl` run `loyalty-svc` with HTTP on 8114 and its edge on 9031. gateway-svc reaches it at
`LOYALTY_EDGE_ADDR` (default `127.0.0.1:9031`). It dials no other process and reads no variable of its own.

## Data

Schema `loyalty` (`modules/loyalty/src/schema.rs`): `settings` (a JSON value per name), `orders` (one row per order, opened by
the first news of it, kept closed and empty after its person is deleted), `partial_refunds`, `movements` (the ledger, only
added to) and `purged_users`, the mark `user.deleted` leaves under the account's lock. A writer that keeps something for an account takes that lock and checks the mark first.
