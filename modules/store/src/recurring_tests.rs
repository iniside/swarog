use opsapi::{Identity, Status};
use storeapi::{Order, OrderRecurring, OrderState, RecurringCart, RecurringGiveUp, RecurringOrderAnswer};
use storeapi::{RecurringPrice, RecurringPriceAnswer, RecurringRefusal, MAX_RECURRING_DISCOUNT};

use super::RecurringRefusal::*;
use crate::checkout_code_tests::cart;
use crate::company_approval_purge::purge_user;
use crate::delivery::tests::settings;
use crate::delivery::{Kind, MethodSaved, MethodSettings};
use crate::order_delivery::tests::{paid_event, PRICE};
use crate::order_tests::{available, level, line, order, payment};
use crate::orders::cancel_expired_on;
use crate::payment_tests::{fake, session_id};
use crate::tests::unique;
use crate::vat::tests::Kit;
use crate::{FakeAction, PaidOutcome};

const MUCH: i64 = 1_000_000;

pub(crate) fn wanted(k: &Kit, product: &str, quantity: i64, percent: i64) -> RecurringCart {
    RecurringCart {
        product_id: product.into(),
        quantity,
        discount_percent: percent,
        delivery_method: k.s.courier.clone(),
    }
}

async fn price(k: &Kit, cart: &RecurringCart) -> RecurringPrice {
    match k.s.svc().recurring_price(cart.clone()).await.unwrap() {
        RecurringPriceAnswer::Price(price) => price,
        other => panic!("{other:?}"),
    }
}

async fn open(k: &Kit, user: &str, key: &str, cart: &RecurringCart, most: i64) -> Result<Order, RecurringRefusal> {
    let answer = k.s.svc().open_recurring_order(user, key, cart.clone(), most).await;
    match answer.unwrap() {
        RecurringOrderAnswer::Order(order) => Ok(*order),
        RecurringOrderAnswer::Refused(refusal) => Err(refusal),
    }
}

pub(crate) async fn opened(k: &Kit, cart: &RecurringCart) -> Order {
    open(k, &unique("u-"), &unique("k-"), cart, MUCH).await.unwrap()
}

async fn give_up(k: &Kit, order_id: &str) -> RecurringGiveUp {
    k.s.svc().give_up_recurring_order(order_id).await.unwrap()
}

/// Minutes until the order and its stock end; the two never differ.
async fn minutes_left(k: &Kit, order_id: &str) -> i64 {
    let (left, of_stock): (i64, i64) = sqlx::query_as(
        "SELECT round(extract(epoch FROM o.expires_at - now()) / 60)::bigint, \
                round(extract(epoch FROM r.expires_at - now()) / 60)::bigint \
           FROM store.orders o JOIN store.reservations r ON r.hold_id = o.id WHERE o.id = $1",
    )
    .bind(order_id)
    .fetch_one(&k.pool)
    .await
    .unwrap();
    assert_eq!(left, of_stock);
    left
}

async fn sweep(k: &Kit) -> i64 {
    let mut conn = k.pool.acquire().await.unwrap();
    cancel_expired_on(&mut conn, 10).await.unwrap()
}

async fn leave_to_hand(k: &Kit, order_id: &str) -> bool {
    let mut conn = k.pool.acquire().await.unwrap();
    k.s.svc().leave_to_hand_on(&mut conn, order_id).await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_order_costs_what_its_price_said() {
    let Some(k) = Kit::new().await else { return };
    k.courier_rate(1, Some(2_300)).await;
    // The price, the discount, the quantity; what a piece costs then. A half of a unit goes to the customer.
    for (list_price, percent, quantity, unit_price) in [
        (1_230, 10, 3, 1_107),
        (105, 10, 20, 94),
        (50, 1, 50, 49),
        (333, 0, 10, 333),
        (1, 50, 100, 1),
    ] {
        let product = k.product(&format!("p-{list_price}"), list_price, Some(2_300)).await;
        let cart = wanted(&k, &product, quantity, percent);
        let told = price(&k, &cart).await;
        assert_eq!(
            (told.list_price, told.unit_price, told.delivery),
            (list_price, unit_price, PRICE)
        );
        assert_eq!(told.total, unit_price * quantity + PRICE);
        let made = opened(&k, &cart).await;
        assert_eq!(
            (made.total, &made.currency, &made.vat),
            (told.total, &told.currency, &told.vat)
        );
        assert_eq!((made.lines.len(), made.lines[0].unit_price), (1, unit_price));
        assert_eq!(made.lines_total, Some(told.products_total));
        assert_eq!((made.state, made.lines[0].list_price), (OrderState::Pending, None));
        assert_eq!(
            made.recurring,
            Some(OrderRecurring {
                percent,
                list_price,
                charging: Some(false)
            })
        );
        assert_eq!(minutes_left(&k, &made.id).await, 35);
    }

    // 3321 for the goods and the courier's 1900 are one sum at 23 %.
    let product = k.product("p-1230", 1_230, Some(2_300)).await;
    let vat = price(&k, &wanted(&k, &product, 3, 10)).await.vat.unwrap();
    assert_eq!((vat.net, vat.vat, vat.gross), (4_245, 976, 5_221));

    // Free from 20000, judged after the discount.
    let dear = k.product("dear", 5_000, None).await;
    for (quantity, percent, delivery) in [(4, 0, 0), (4, 10, PRICE), (5, 10, 0)] {
        let told = price(&k, &wanted(&k, &dear, quantity, percent)).await;
        assert_eq!((told.delivery, told.vat), (delivery, None), "{quantity} at -{percent}%");
    }
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_cannot_be_ordered_is_refused_and_leaves_nothing() {
    let Some(k) = Kit::new().await else { return };
    let svc = k.s.svc();
    let product = k.product("lamp", 1_000, None).await;
    let retired = k.product("gone", 1_000, None).await;
    svc.retire("feed".into(), "gone".into()).await.unwrap();
    let cheap = k.s.add(&settings(50)).await;
    let off = MethodSettings {
        active: false,
        ..settings(PRICE)
    };
    let off = k.s.add(&off).await;
    let foreign = MethodSettings {
        currency: "PLN".into(),
        ..settings(PRICE)
    };
    let foreign = k.s.add(&foreign).await;
    let locker = unique("t-");
    let saved = svc
        .add_delivery_method(&locker, Kind::Locker, &settings(PRICE), "tester")
        .await;
    assert_eq!(saved.unwrap(), MethodSaved::Saved);
    let penny = k.product("penny", 150, None).await;

    let good = wanted(&k, &product, 1, 10);
    let by = |method: &str| RecurringCart {
        delivery_method: method.into(),
        ..good.clone()
    };
    let small = RecurringCart {
        product_id: penny.clone(),
        ..by(&cheap)
    };
    let least = TotalTooSmall { least: 200 };
    for (cart, refusal) in [
        (wanted(&k, &retired, 1, 10), NotOnSale),
        (wanted(&k, "no-such-product", 1, 10), NotOnSale),
        (by("t-unknown"), NoDelivery),
        (by(&off), NoDelivery),
        (by(&foreign), NoDelivery),
        (by(&locker), NoDelivery),
        (small.clone(), least),
    ] {
        let priced = svc.recurring_price(cart.clone()).await.unwrap();
        assert_eq!(priced, RecurringPriceAnswer::Refused(refusal), "{cart:?}");
        assert_eq!(open(&k, "u", "k", &cart, MUCH).await.unwrap_err(), refusal, "{cart:?}");
    }
    // 150 and 50 are just enough.
    let enough = RecurringCart {
        discount_percent: 0,
        ..small
    };
    assert_eq!(price(&k, &enough).await.total, 200);

    let total = price(&k, &good).await.total;
    assert_eq!(
        open(&k, "u", "k", &good, total - 1).await.unwrap_err(),
        TotalHigher { total }
    );
    let too_many = wanted(&k, &product, 101, 10);
    assert_eq!(open(&k, "u", "k", &too_many, MUCH).await.unwrap_err(), OutOfStock);
    assert_eq!(available(svc, &product).await, 100, "a refusal holds nothing");
    let made = open(&k, "u", "k", &good, total).await;
    assert_eq!(made.unwrap().total, total, "nor does it use up the key");

    let of = |quantity, percent| wanted(&k, &product, quantity, percent);
    for cart in [
        of(0, 10),
        of(1_001, 10),
        of(1, -1),
        of(1, MAX_RECURRING_DISCOUNT + 1),
        by("Not a key"),
    ] {
        let e = svc
            .open_recurring_order("u", "k2", cart.clone(), MUCH)
            .await
            .unwrap_err();
        assert_eq!(e.status, Status::Invalid, "{cart:?}");
        assert_eq!(svc.recurring_price(cart).await.unwrap_err().status, Status::Invalid);
    }
    k.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_key_makes_one_order() {
    let Some(k) = Kit::new().await else { return };
    let svc = k.s.svc();
    let product = k.product("lamp", 1_000, None).await;
    let good = wanted(&k, &product, 2, 10);
    let (a, b) = tokio::join!(open(&k, "u", "k", &good, MUCH), open(&k, "u", "k", &good, MUCH));
    let first = a.unwrap();
    assert_eq!(b.unwrap(), first);
    assert_eq!(available(svc, &product).await, 98, "one hold");

    // Another price now makes no other order.
    k.product("lamp", 9_000, None).await;
    assert_eq!(open(&k, "u", "k", &good, 1).await.unwrap(), first);
    let held = available(svc, &product).await;
    for other in [wanted(&k, &product, 1, 10), wanted(&k, &product, 2, 11)] {
        assert_eq!(open(&k, "u", "k", &other, MUCH).await.unwrap_err(), KeyUsed);
    }
    assert_ne!(open(&k, "other", "k", &good, MUCH).await.unwrap().id, first.id);

    // A key is shared with the checkouts of the person, and neither answers the other's order.
    let who = Identity::user("u");
    let mut bought = cart(&[line(&product, 2)], None, Some(&k.s.courier), first.total);
    bought.key = "k".into();
    assert_eq!(
        svc.checkout(who.clone(), bought.clone()).await.unwrap_err().status,
        Status::Conflict
    );
    (bought.key, bought.shown_total) = ("mine".into(), None);
    svc.checkout(who, bought).await.unwrap();
    assert_eq!(open(&k, "u", "mine", &good, MUCH).await.unwrap_err(), KeyUsed);
    assert_eq!(available(svc, &product).await, held - 4);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn of_two_orders_at_once_one_gets_the_last_piece() {
    let Some(k) = Kit::new().await else { return };
    let product = k.product("lamp", 1_000, None).await;
    let last = vec![level("lamp", 1, 2)];
    k.s.svc().set_stock("feed".into(), last, Vec::new()).await.unwrap();
    let good = wanted(&k, &product, 1, 10);
    let (a, b) = tokio::join!(open(&k, "a", "k", &good, MUCH), open(&k, "b", "k", &good, MUCH));
    let refused: Vec<RecurringRefusal> = [&a, &b].into_iter().filter_map(|r| r.as_ref().err().copied()).collect();
    assert_eq!(refused, [OutOfStock]);
    let orders: i64 = sqlx::query_scalar("SELECT count(*) FROM store.orders")
        .fetch_one(&k.pool)
        .await
        .unwrap();
    assert_eq!(orders, 1);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_order_left_to_hand_lives_three_days_and_the_sweep_ends_it_then() {
    let Some(k) = Kit::new().await else { return };
    let product = k.product("lamp", 1_000, None).await;
    let good = wanted(&k, &product, 1, 10);
    let (left, plain) = (opened(&k, &good).await, opened(&k, &good).await);
    assert!(leave_to_hand(&k, &left.id).await);
    assert_eq!(minutes_left(&k, &left.id).await, 3 * 24 * 60);
    let pass = |interval: &'static str| {
        let age = format!(
            "WITH o AS (UPDATE store.orders SET expires_at = expires_at - interval '{interval}') \
             UPDATE store.reservations SET expires_at = expires_at - interval '{interval}'"
        );
        sqlx::query(sqlx::AssertSqlSafe(age)).execute(&k.pool)
    };

    pass("1 hour").await.unwrap();
    assert!(!leave_to_hand(&k, &plain.id).await, "an ended order gets no more time");
    assert_eq!(sweep(&k).await, 1);
    let svc = k.s.svc();
    assert_eq!(order(svc, &plain.id).await.state, OrderState::Cancelled);
    assert_eq!(order(svc, &left.id).await.state, OrderState::Pending);
    assert_eq!(available(svc, &product).await, 99, "its piece is held");
    assert!(leave_to_hand(&k, &left.id).await);
    assert_eq!(minutes_left(&k, &left.id).await, 71 * 60, "a repeat gives no more time");

    pass("71 hours").await.unwrap();
    assert_eq!(sweep(&k).await, 1);
    assert_eq!(order(svc, &left.id).await.state, OrderState::Cancelled);
    assert_eq!(available(svc, &product).await, 100);
    assert!(!leave_to_hand(&k, &left.id).await);

    let bought = cart(&[line(&product, 1)], None, Some(&k.s.courier), 1_000 + PRICE);
    let ordinary = svc.checkout(Identity::user("u"), bought).await.unwrap();
    assert!(!leave_to_hand(&k, &ordinary.id).await, "only a recurring order");
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_opened_for_a_deleted_person() {
    let Some(k) = Kit::new().await else { return };
    let product = k.product("lamp", 1_000, None).await;
    let good = wanted(&k, &product, 1, 10);
    let before = open(&k, "gone", "before", &good, MUCH).await.unwrap();
    let mut conn = k.pool.acquire().await.unwrap();
    purge_user(&mut conn, "gone").await.unwrap();
    drop(conn);
    assert_eq!(
        open(&k, "gone", "after", &good, MUCH).await.unwrap_err(),
        AccountDeleted
    );
    assert_eq!(open(&k, "gone", "before", &good, MUCH).await.unwrap(), before);
    assert_eq!(give_up(&k, &before.id).await, RecurringGiveUp::GivenUp);
    assert_eq!(available(k.s.svc(), &product).await, 100);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn giving_up_tells_whether_the_order_can_still_be_paid() {
    let Some(k) = Kit::new().await else { return };
    let plane = asyncevents::Plane::new(k.pool.clone(), testdb::dsn().to_string()).unwrap();
    plane.migrate().await.unwrap();
    let svc = k.s.svc();
    let fake = fake(svc, &k.pool);
    let product = k.product("lamp", 1_000, None).await;
    let good = wanted(&k, &product, 1, 10);
    let press = |o: &Order| svc.begin_payment(Identity::user(&o.user_id), o.id.clone(), "fake".into(), None, None);

    let unpaid = opened(&k, &good).await;
    for _ in 0..2 {
        assert_eq!(give_up(&k, &unpaid.id).await, RecurringGiveUp::GivenUp);
    }
    assert_eq!(order(svc, &unpaid.id).await.state, OrderState::Cancelled);
    assert_eq!(available(svc, &product).await, 100);

    let pressed = opened(&k, &good).await;
    let session = press(&pressed).await.unwrap();
    for _ in 0..2 {
        assert_eq!(give_up(&k, &pressed.id).await, RecurringGiveUp::Closing);
    }
    svc.drain_payment_jobs(10).await.unwrap();
    assert_eq!(give_up(&k, &pressed.id).await, RecurringGiveUp::GivenUp);
    let page = fake
        .hosted_page(&session_id(&session.redirect_url), FakeAction::Pay)
        .await;
    assert!(page.is_err(), "the closed checkout takes no payment");

    let paid = opened(&k, &good).await;
    assert_eq!(svc.mark_paid(payment(&paid)).await.unwrap(), PaidOutcome::Paid);
    assert_eq!(give_up(&k, &paid.id).await, RecurringGiveUp::Paid);
    let event = paid_event(&k.pool, &paid.id).await;
    assert_eq!((event.lines[0].unit_price, event.total), (900, 900 + PRICE));

    let bought = cart(&[line(&product, 1)], None, Some(&k.s.courier), 1_000 + PRICE);
    let ordinary = svc.checkout(Identity::user("u"), bought).await.unwrap();
    for id in [ordinary.id.as_str(), "no-such-order"] {
        assert_eq!(give_up(&k, id).await, RecurringGiveUp::UnknownOrder);
    }
    assert_eq!(order(svc, &ordinary.id).await.state, OrderState::Pending);
    k.close().await;
}
