# Loyalty: points for what a person bought

`loyalty` (`modules/loyalty`) keeps the points of the shop's customers. It hears of orders, deliveries, refunds and
deleted accounts through events only and asks no other module; the shop works the same without it. The plan is
[2026-12-29-0520-loyalty-points-plan.md](../plans/2026-12-29-0520-loyalty-points-plan.md).

**What works now.** The module starts, in the monolith and as `cmd/loyalty-svc`. Once points are switched on, paid orders
earn them and refunds take them back, and the calls below tell the person. They start switched off and the operator switches
them on in the admin. The live shop shows them on "Points and levels" (`/account/loyalty`,
`UILayout/shop/src/live/account/PointsPage.tsx`) and at a paid order (`UILayout/shop/src/live/useOrderPoints.ts`), only while
they are on. Points cannot be spent.

| Call, signed in, a guest too | What it answers | Wire method |
|---|---|---|
| `GET /loyalty/mine` | `standing`: how the caller stands, `null` while points are switched off | `loyalty.myPoints` |
| `POST /loyalty/mine/history`, with `cursor` and `limit` | A page of what came and went, newest first; empty while switched off | `loyalty.myHistory` |
| `GET /loyalty/orders/{id}` | `points`: what the order brings; `null` while switched off, until its payment is heard of, for an order that earns nothing, and for one that is not the caller's | `loyalty.orderPoints` |

The fields are described in `api/loyalty/api/src/lib.rs`. An error, a 404 of an older process included, is no answer and never
"switched off" or "no points"; a page then leaves the points out. The database being away is a 503. The dev role of the storefront
holds all three.

A guest's points stay with the guest's user, which lasts as long as its cookie. Registering in the live shop keeps that user, so the points
stay; signing in to an account the guest already has leaves them behind, and the page says so first.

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
| `store.partial_refund_settled` | `loyalty.partial-refund-settled.v1` | Keeps the refund with its last outcome and takes back the points of all parts that are made now; one that failed after all gives its points back, but for the share of its lines that stays on a gift card. The part for extras (`extras_amount`) counts in neither. |
| `user.deleted` | `loyalty.user-deleted.v1` | Leaves the mark of the account. |
| `user.deleted` | `loyalty.user-deleted-points.v1` | Leaves the mark too, deletes the person's movements and the parts given back, and closes the rows of their orders. |

- All of them start at the beginning of the kept log. Deliveries and refunds are followed also while points are switched off.
- What is taken back is counted from the sum given back now, whole zł times the order's rate, rounded down for the customer.
  An order never goes below zero points, though a person can when the points were already used.
- Refunds can come before the payment and are then counted with it.
- A taking back counts towards a level at the date of its order's payment and never changes the rate of another order.
- Money given back outside the store and a dispute won later are not heard of.

## The settings

The admin page Shop > Loyalty points (`modules/loyalty/src/admin.rs`) shows and changes whether points are on, the days they wait
after the delivery, and the levels with their names, limits and rates. One form changes all of them, under the version the
operator saw, and the page says who changed them last.

- `Settings::check` (`modules/loyalty/src/settings.rs`) decides what makes sense: 0 to 3650 days, 1 to 10 levels that rise from 0
  points, named in both languages, 0 to 10000 points for 100 zł.
- A change counts for later orders: the rate is kept with the order when it is paid and the day when it is delivered. The level
  a person has follows the new levels at once.
- Points can be switched on only once `loyalty.order-paid.v1` has read all payments in the log
  (`asyncevents.subscription_caught_up`), since those it reads later would earn.
- Stored settings that make no sense stop the subscriptions of payments and deliveries. The page says so, and its form shows what can
  be read of them, with the start values for the rest; saving repairs them. Settings that were on are repaired without
  waiting for the payments, which they hold up themselves; others are first saved switched off. A subscription paused by then is
  resumed on the page Event plane.
- The days should not be fewer than the return window of `shipping` (`SHIPPING_RETURN_DAYS`); the form says it and nothing compares them.

## A person's points in the admin

The tab Points of a user's page (`modules/loyalty/src/admin_person.rs`) shows the balance, the waiting points with their days, the
level, and every movement in pages, with its order, reason and author. A deleted account is told apart from a person who never had
points. Correct points adds or takes up to 1000000 points with a reason that must be given.

- `loyalty.correct_points` (`modules/loyalty/src/schema.rs`) makes the correction under the account's lock: nothing for a deleted
  account, once for one form, and only while the person has as many movements as the operator saw.
- A correction can be used at once, may take the balance below zero, which the form says before, and does not count towards a level.
  It is never changed; a wrong one is put right by another one.
- It works also while points are switched off, since what was earned stays.
- The person sees the correction in the history, without the reason and the author.

## The split

The fleets of `tools/processctl` run `loyalty-svc` with HTTP on 8114 and its edge on 9031. gateway-svc reaches it at
`LOYALTY_EDGE_ADDR` (default `127.0.0.1:9031`), and so does admin-svc for the page of the settings. It dials no other process and reads no variable of its own.

## Data

Schema `loyalty` (`modules/loyalty/src/schema.rs`): `settings` (a JSON value per name), `orders` (one row per order, opened by
the first news of it, kept closed and empty after its person is deleted), `partial_refunds`, `movements` (the ledger, only
added to) and `purged_users`, the mark `user.deleted` leaves under the account's lock. A writer that keeps something for an account takes that lock and checks the mark first.
