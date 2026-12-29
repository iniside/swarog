# Subscriptions: products delivered again and again

`subscriptions` (`modules/subscriptions`) keeps what a customer of the shop wants delivered again and when. Orders stay in
`store`, addresses in `shipping` and cards in `payments` ([payments.md](payments.md)); none of them calls it back. The plan
is [2026-12-29-0405-shop-subscriptions-plan.md](../plans/2026-12-29-0405-shop-subscriptions-plan.md).

**What works now.** The operator says which products can be subscribed to, on the page **Shop > Subscription offers** of
the admin. A subscription can be started and changed, its periods come to paid orders, and the person is told of them by mail.
A delivery that cannot be made waits, is passed over after a week and never charged. The operator sees all of them, with what
needs attention, on **Shop > Subscriptions**. A customer manages theirs on `/account/subscriptions` of the shop (**The customer's page**) and starts one
from a product's page (**The start page**).

| Call | What it answers | Wire method |
|---|---|---|
| `POST /subscriptions/offers/list`, without a sign-in, with `product_ids` (at most 100, more is 400) | A list of offers: `product_id`, `discount_percent` (0 to 50) and `rhythms`, the months between two deliveries, some of 1, 2, 3 and 6. A product without an offer is left out. An error, a 404 of an older process included, is no answer and never "no offer" | `subscriptions.listOffers` |
| `GET /subscriptions/consents/{language}`, without a sign-in | `version`, `language` (`pl`, `en`) and the `text` a person agrees to at the start | `subscriptions.startConsent` |
| `POST /subscriptions/price`, signed in, with `product_id`, `quantity` (1 to 10), `delivery_method` | What each delivery costs now: `list_price`, `unit_price` with the discount, `products_total`, `delivery`, `total` | `subscriptions.deliveryPrice` |
| `POST /subscriptions`, signed in, with `idempotency_key` and `subscription` | 201 with the subscription, see **Starting** | `subscriptions.startSubscription` |
| `GET /subscriptions/mine`, signed in | The person's subscriptions as they manage them, those that have not ended first, at most 100 | `subscriptions.mySubscriptions` |
| `POST /subscriptions/mine/{id}/change`, with `seen_version` and `change` | A new quantity, rhythm, delivery method, address, payment method or day of the next delivery | `subscriptions.changeSubscription` |
| `POST /subscriptions/mine/{id}/price`, with `quantity` and `delivery_method` | What a delivery would cost with them, at the discount of the start, whatever became of the offer. Nothing changes | `subscriptions.keptPrice` |
| `POST /subscriptions/mine/{id}/skip`, with `number` and `skip` | Skips the open or the next delivery, or takes that back until its day | `subscriptions.skipDelivery` |
| `POST /subscriptions/mine/{id}/pause`, `/resume`, `/end` | Stops it, has it go on, ends it. `resume` takes one the person ended up again within 30 days | `subscriptions.pauseSubscription`, `resumeSubscription`, `endSubscription` |

An offer is told while it is switched on, `store` says that the product is on sale and `payments`
that a provider is armed, and only in a deployment with `SUBSCRIPTIONS_SHOP_BASE_URL`; without it nothing can be started either. A sold-out product keeps its offer. When one of the two does not answer within 5 s, the call is
a 503; nothing is remembered of it.

## The offers

The page lists the offers and, below, the products on sale, searched by name; a row of either opens the form. An offer
belongs to one variant and has a discount of 0 to 50 % and at least one rhythm.

- Switching on needs a physical product on sale and an answer of `store`; so does the first save of a product.
- Switching off asks nobody, so it works while `store` is away. An offer is never deleted.
- An offer whose product went off sale stays on, is marked **on, not shown** and is told again when the sale opens. A change
  meanwhile is saved only switched off.
- Offers can be prepared without an armed provider and without `SUBSCRIPTIONS_SHOP_BASE_URL`. The page says when customers see none, and why.
- A save names the version it saw; of two operators the second learns that the offer changed.

## The operator's pages

**Shop > Subscriptions** (`admin_subscriptions.rs`, `admin_subscription.rs`, SQL in `admin_schema.rs`) lists the subscriptions by state,
those that need attention first, with the next day and the reasons; the number in the menu counts them. A search finds the id of a
subscription, a customer or an order. The page of one shows its deliveries, its orders with a link to the store's page, its mails
(sent, waiting, dropped, last error), its schedule and card as `payments` tells them, and what operators changed. The page of a user has the
tab **Subscriptions**. A viewer reads. `store` and `payments` are asked once per panel for half a second; without an answer the page says so
and stands.

What needs attention (`subscriptions.what_needs_attention`), each until it is over:

| Reason | When |
|---|---|
| `starting` | `payments` has not confirmed a start for 10 minutes |
| `clock` | `payments` has not taken the last change in 6 tries, which is about ten minutes |
| an obstacle | an active subscription or its open delivery has one (**What is in the way**, and those of a failed charge) |
| `overdue` | the day of the next delivery of an active subscription has passed and its period was not opened |
| `step_failed` | the steps of the open delivery have failed for more than an hour (`failing_steps` keeps since when) |
| `order_stands` | an order has waited for its charge for more than a day |
| `mail_waits` | a mail does not go for an hour, with an error or because nobody took it, as without `SUBSCRIPTIONS_SHOP_BASE_URL`; the list says then that it is not set |
| `paused_charge_failed`, `paused_not_delivered` | the shop paused it in the last 30 days |

- **Pause, resume, end** are for an operator, for a customer who asks by phone. Each is the change the customer would make
  (`set_state_and_tell` under the person's lock): the same mail, the same 30 days to take an ended one up, no more after them.
  No operator starts a subscription or changes its contents.
- The form names the version it saw; of two operators the second learns that the subscription changed. The state it has already is
  no change.
- A reason has to be given. It is kept in `operator_changes` with the operator and is emptied with the account. The portal keeps it in its
  audit log too.
- A deleted account is said in words; its subscriptions can be read and not changed.

## The customer's page

`/account/subscriptions` (`UILayout/shop/src/live/account/SubscriptionsPage.tsx`, state in `src/live/subscriptions.ts`, words in
`src/i18n/subscriptions.ts`). The mails link to it. The menu shows it to somebody who has a subscription, and to all while a card provider is armed.

- A new quantity or delivery method is confirmed under its new total (`keptPrice`); without that total it cannot be. `told_total` is shown
  only while `told_total_holds`: after such a change it is of the old contents.
- The next try is shown only while `open.told`: after a change `open.next_try` is the present moment. Its day is `next_try_day`, and
  that of `take_up_until` is `take_up_until_day`, both in the zone of the deliveries as in the mails. The page makes no day from a moment.
- `nearest_day` is the soonest day the next delivery can be moved to. A resume offers it beside the day of the rhythm, which can be
  half a year away. That is two calls, `resume` and `change`; when only the second is refused the page says so.
- While a card is charged only a pause and an end are offered. An order the customer has to pay (`open.order_to_pay`) is linked.
- Of two tabs the second learns that the subscription changed and sees it as it is. After a lost answer the same press again is no
  second change.
- A guest is told to create an account. With an older service or a key without the calls there is no entry and no page.

## The start page

A product's page offers "one time" or "subscribe" with the rhythm and the quantity (`UILayout/shop/src/features/subscribe/BuyChoice.tsx`), and leads to
`/subscribe/{product}` (`src/live/SubscribePage.tsx`, calls in `src/live/subscribing.ts`, words in `src/i18n/subscribing.ts`).

- An offer is shown only where `startConsent` answers too. An error, an older process or a key without the calls shows none, and
  whoever buys for a company sees none.
- What was chosen is in the address of the page, so it stays through signing in, creating an account and saving a card at the provider.
- Every price is `deliveryPrice`; while there is none for what is chosen nothing can be started. Lockers are left out.
- The key and the whole body are kept in the tab before they are sent. After no answer, or a 5xx without a word, the page sends only
  the same start again, also after a reload. A refusal that proves that nothing was started frees the choice.
  Left and opened again while the start is on its way, the page waits for that answer.
- The order page and the list of orders say that an order is a delivery of a subscription, from `recurring` of the order.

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
- Once the start is settled the job asks how the schedule stands, so a card that went away meanwhile is noticed at once.
- When `payments` refuses the schedule, as for a card removed meanwhile, the subscription ends and its key answers why.
- The discount is the one of the offer at the start; a later change of the offer does not change it. The zone of the first
  day is Europe/Warsaw, also when `payments` is set to another.
- A saved address `shipping` no longer accepts is noticed only when an order is to get it.

## Changing and ending

Every change answers the subscription as it stands then, and can be repeated. The words of the refusals are in
`api/subscriptions/api/src/keeping.rs`.

- The row of the subscription decides, and a change is complete once it is written there. `payments` is told afterwards
  by a job (`telling.rs`), which reads the schedule and asks for what differs, until it answers. The schedule is only a
  clock: a period is opened from the row, by the rules in `keeping_schema.rs`.
- A change names the version the person saw; of two at once the second is refused. Nothing but a pause or an end is taken
  while a charge is on its way, and those do not stop that charge. One that is still starting cannot be changed.
- A new quantity, address or delivery method holds for the open delivery too, which has to be told anew before it is
  charged. The price is asked at the discount of the start.
- Months are counted from the wished day of the month: after 28 February comes 31 March for a start on 31 January. A
  day the person moves a delivery to becomes the wished one. `rhythm_days` tells the next day of each rhythm; sent back
  as `next_day` with the rhythm, it is the day that holds.
- A pause and an end give the day of an open delivery back, so resuming in time does not lose it. Days that
  passed are left out, and the next one is at least three days away.
- A schedule that ended never starts again, so a subscription taken up again gets a new one.
- A card that cannot be charged is the obstacle `method_unusable` (**What is in the way**). Another card takes it away, and so
  does the same one, chosen again, once `payments` says that it is good.
- With the account its subscriptions end, and the address, the payment method, the start and the agreed text are emptied. A charge
  on its way goes on; its refund is the matter of `store`.

## A period and its order

`payments.period_due` opens the next period from the row of the subscription (`periods.rs`); a worker takes it on, every 5 s.
What decides at each step, and the words, are in `periods_schema.rs`.

1. **Opened** three days before its delivery, with the quantity, address and delivery method of the subscription. The next
   delivery is counted from the wished day and the clock in `payments` is moved to it. Of several days that passed the last
   one is opened and the others are counted as skipped; so is one that comes due while an earlier one is open, and the next one after a late delivery when it would come sooner than
   half a rhythm after it. Both are told by a row in `mails`.
2. **Told**: `store` is asked the price, and the total and a row in `mails` are written. Once that mail
   is handed over (**Mails**) the period is charged on its day, but not before 72 hours have passed.
   The first period counts as told by the start.
3. **Ordered**: when the email is verified and the card can be charged, the period becomes `charging` and cannot be changed
   any more. `store` opens the order under the key `subscription/{id}/{number}/{attempt}` for at most the total that was told,
   and `shipping` copies the address to it. When it costs more, no order is made and the new total is told first.
4. **Charged** with the card that holds when the charging begins. The order is kept in `orders`, and with it whether it is
   charged. A pause or an end before the charge was asked for has the order given up and gives the day back; so does one after a
   stop, until `store` has said that the charge stands. One that comes later does not stop the charge. `store` is asked until it knows how the
   charge ended.

A call whose answer was lost, a stop of the process or a second worker end in the same order and the same charge: the key is of
the attempt, and a new attempt begins only after `store` said that nothing can pay the order of the last one any more.

When the charge fails:

- **Declined** (`charge_declined`): the order is given up and another one is tried 3 days later, and 4 days after that. Taking
  another card tries at once. After the third failed try of a period, whichever cards were used, the subscription is paused with
  the reason `charge_failed`, and the person resumes it. `open.next_try` tells when the next try is.
- **The customer is needed** (`customer_needed`): the order stays open for three days to be paid as any other, and
  `open.order_to_pay` names it. Paid there the period is done, unpaid it is a failed try. Meanwhile the delivery is on its way
  and nothing but a pause or an end is taken; those give the order up, unless it is paid first.
- Each is told by a mail: `charge_failed`, `customer_needed`, `paused`.

## What is in the way

What is in the way of a delivery is the `obstacle` of its period. Nothing is charged meanwhile, the person is mailed, and the
worker looks again each day. The rules are in `obstacles_schema.rs`.

| Obstacle | Comes from | Goes when |
|---|---|---|
| `out_of_stock` | `store` has too few pieces | there is stock |
| `not_offered` | the product is retired, off sale, not on sale yet or gone from `store`. An offer that was only switched off here stops nobody who has a subscription | it is on sale |
| `no_delivery` | the delivery method is gone or switched off, or does not go to an address | another is chosen, or it is back |
| `total_too_small` | the delivery costs less than `store` charges | more pieces are chosen, or the price is higher |
| `no_address` | `shipping` no longer has the address or takes it | another is chosen |
| `email_not_verified` | the person has no verified email, so no mail either | they verify one |
| `method_unusable` | the card was removed or has expired | another is chosen, or the bank renews it |
| `not_chargeable` | `payments` can charge nothing with this provider now | it can |

- **After a week** the period is closed as `skipped` with the obstacle as its `state_reason`; the next
  delivery stays on its day. The week is of the period: when another obstacle takes the place of the first one, its days go on. They
  begin anew only after the way was free, or after a failed charge. **The second in a row** pauses the subscription with the reason `not_delivered`. A paid delivery and a
  resume begin the count anew; a delivery the person skipped does not count.
- **A card** that is removed, expires or is renewed is heard of at once, by `payments.method_changed`. The event only makes the job
  ask how the schedule stands (`telling.rs`). The obstacle is then that of the subscription, also without an open period and for a
  paused one. `payments` tells no period without a card, so the periods are opened here meanwhile, and end as the others do.

## Mails

A row in `mails` is one mail. A worker (`sending.rs`) takes those that are due every 5 s, asks `accounts` for the verified
address and `store` for the names, and in one transaction under the person's lock marks the row and requests the mail
(`mail.send_requested`, key `subscriptions-mail-<id>`). The texts (`mail_text.rs`) are in the language of the account, or that
of the start when the account names none, and lead to `<shop>/#/account/subscriptions`, or to the order that has to be paid.

| Kind | Tells | Is true while |
|---|---|---|
| `started` | The subscription is active, what the first delivery costs and the next day | it is active since that start |
| `coming` | The day of the charge, the total, the delivery and how to change, skip or end | the open period is as it was told and not chargeable yet |
| `skipped` | A day passed over because the delivery before was late | the subscription is active |
| `charge_failed` | Why, and the day of the next try | that try is still to come |
| `customer_needed` | The order to pay by hand | the order waits for it |
| `cannot_deliver` | The obstacle of the open period, each once per period unless its mail was dropped | the period is open with that obstacle |
| `card_unusable` | The card cannot be charged any more; not when `cannot_deliver` said so | the subscription is active and has that obstacle |
| `not_delivered` | A delivery passed over after a week, and why. For the second in a row there is `paused` instead | the subscription is active |
| `paused`, `ended` | The state, and until when an ended one can be taken up again | it has that state since then; one mail a day of each reason |

- **No longer true**, or a week old: the row is dropped (`dropped_at`) and nothing is sent. A `coming` mail does not grow old,
  as its period waits for it. A skip the person chose is not mailed.
- **The day told** is the one of the charge: a mail that goes late names the day 72 hours after it, not the planned one.
- **No verified address**: the mail is tried again after pauses that double from a minute to 6 hours. The period of a `coming` mail has
  the obstacle `email_not_verified` meanwhile and is not charged; it ends when the mail goes.
- **Something is away** (`accounts`, `store`, or no module that reads `mail.send_requested`): again after a minute to 15 minutes, and
  nothing is charged before. `mails.last_error` has the reason, never an address.
- **The hourly limit** `SUBSCRIPTIONS_MAILS_PER_HOUR` is that of all processes together (`mail_quota`). Over it the rest keep
  their place; it logs a warning and adds to `subscriptions_mail_limited_total`.
- **Without `SUBSCRIPTIONS_SHOP_BASE_URL`** no mail goes, no offer is told and every start is refused with `not_open`. The rows wait.

## Other modules

Another module asks the same through `subscriptionsapi`. No dev role but the full one holds the operations yet.

## The split

The fleets of `tools/processctl` run `subscriptions-svc` with HTTP on 8113 and its edge on 9030. gateway-svc reaches it at
`SUBSCRIPTIONS_EDGE_ADDR` (default `127.0.0.1:9030`). It dials
`store-svc` at `STORE_EDGE_ADDR` (default `127.0.0.1:9022`), `payments-svc` at `PAYMENTS_EDGE_ADDR` (default
`127.0.0.1:9029`), `shipping-svc` at `SHIPPING_EDGE_ADDR` (default `127.0.0.1:9023`) and `accounts-svc` at
`ACCOUNTS_EDGE_ADDR` (default `127.0.0.1:9003`), and is ready only while it reaches all four. admin-svc dials it for its pages.

## Data

Schema `subscriptions` (`modules/subscriptions/src/schema.rs`): `offers` (one row per product, changed by version, with who
changed it last), `subscriptions` and `periods` (`subscriptions_schema.rs` describes their columns), `wished_days` (`keeping_schema.rs`), `orders` and `mails` (`periods_schema.rs`), `mail_quota` (`mails_schema.rs`, with the rules of the mails), `operator_changes` (`admin_schema.rs`) and `purged_users`, the mark `user.deleted` leaves under the
account's lock. A writer that keeps something for an account takes that lock and checks the mark first.
