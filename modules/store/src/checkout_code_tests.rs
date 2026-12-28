//! A checkout with a promo code: its price, its refusals, its repeats, and what the order's payment and
//! refunds come to.

use std::sync::Arc;
use std::time::Duration;

use lifecycle::Context;
use opsapi::{Caller, Error, Identity, Status};
use sqlx::{PgConnection, PgPool};
use storeapi::{
    CartLine, CartQuote, Order, OrderCode, OrderState, Orders, Storefront, CHECKOUT_KEY_USED,
    CHECKOUT_SHOWN_TOTAL_MISSING, CHECKOUT_TOTAL_CHANGED, CODE_ALREADY_USED, CODE_HELD_BY_UNPAID_ORDER, CODE_NOT_VALID,
    CODE_NO_PRODUCT, CODE_OTHER_CURRENCY, CODE_SUM_TOO_SMALL, CODE_TAKES_NOTHING, CODE_TOTAL_TOO_SMALL,
};
use testdb::test_pool;

use crate::delivery::tests::{forget, settings as method_settings, CURRENCY};
use crate::delivery::MethodSettings;
use crate::order_delivery::tests::{paid_event, product_in, request, shop, Shop, PRICE, UNIT};
use crate::order_tests::{available, level, line, order, payment, user};
use crate::orders::{cancel_expired_on, CheckoutRequest};
use crate::partial_refund_tests::{ask, asked, done_with, status};
use crate::payment_tests::fake;
use crate::promo_codes::tests::{add, settings, BY};
use crate::promo_codes::CodeSettings;
use crate::promo_rule::SmallestSum;
use crate::tests::{decl, id_of, unique, DB_LOCK};
use crate::{PaidOutcome, Service};

pub(crate) async fn new_code(s: &Shop, settings: &CodeSettings) -> String {
    let code = unique("c-").to_ascii_uppercase();
    add(s.svc(), &code, settings).await;
    code
}

fn last_use() -> CodeSettings {
    CodeSettings {
        max_uses: Some(1),
        ..settings(10)
    }
}

/// Products of one source at these prices, ten of each in stock.
pub(crate) async fn products(s: &Shop, pool: &PgPool, prices: &[i64]) -> Vec<String> {
    let source = unique("f");
    let mut ids = Vec::new();
    for (price, rev) in prices.iter().zip(1..) {
        let r = unique("sku-");
        let mut d = decl(&r, *price);
        d.offer.currency = CURRENCY.into();
        s.svc().upsert_products(source.clone(), vec![d]).await.unwrap();
        s.svc()
            .set_stock(source.clone(), vec![level(&r, 10, rev)], Vec::new())
            .await
            .unwrap();
        ids.push(id_of(pool, &source, &r).await);
    }
    ids
}

pub(crate) fn cart(lines: &[CartLine], code: Option<&str>, method: Option<&str>, shown_total: i64) -> CheckoutRequest {
    CheckoutRequest {
        lines: lines.to_vec(),
        code: code.map(Into::into),
        ..request("", 1, method, Some(shown_total))
    }
}

/// One piece at `UNIT` by courier with a code of 10 %.
fn one(s: &Shop, product: &str, code: &str) -> CheckoutRequest {
    cart(&[line(product, 1)], Some(code), Some(&s.courier), ONE)
}

const ONE: i64 = UNIT - UNIT / 10 + PRICE;

pub(crate) async fn quote(
    s: &Shop,
    lines: &[CartLine],
    code: Option<&str>,
    method: Option<&str>,
) -> Result<CartQuote, Error> {
    s.svc()
        .quote_cart(lines.to_vec(), code.map(Into::into), method.map(Into::into))
        .await
}

/// The status and the word of a refused checkout.
pub(crate) fn refused(result: Result<Order, Error>) -> (Status, String) {
    let e = result.unwrap_err();
    let word = e.msg.split_once(": ").map_or("", |(word, _)| word);
    (e.status, word.to_owned())
}

pub(crate) fn conflict(word: &str) -> (Status, String) {
    (Status::Conflict, word.to_owned())
}

pub(crate) async fn pid(conn: &mut PgConnection) -> i32 {
    sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(conn)
        .await
        .unwrap()
}

pub(crate) async fn wait_blocked_by(pool: &PgPool, holder: i32) {
    for _ in 0..500 {
        let queued: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE $1 = ANY (pg_blocking_pids(pid)))")
                .bind(holder)
                .fetch_one(pool)
                .await
                .unwrap();
        if queued {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("nobody waits for the first transaction");
}

/// `second` sent while the transaction that made the order of `first` is still open, and what each got.
pub(crate) async fn while_open(
    s: &Shop,
    pool: &PgPool,
    first: (&Identity, &CheckoutRequest),
    second: (&Identity, &CheckoutRequest),
) -> (String, Result<Order, Error>) {
    let mut tx = pool.begin().await.unwrap();
    let holder = pid(&mut tx).await;
    let made = s
        .svc()
        .create_pending_on(&mut tx, first.0.user_id().unwrap(), first.1, None)
        .await
        .unwrap()
        .unwrap();
    let waiting = tokio::spawn({
        let (svc, who, r) = (s.svc().clone(), second.0.clone(), second.1.clone());
        async move { svc.checkout(who, r).await }
    });
    wait_blocked_by(pool, holder).await;
    tx.commit().await.unwrap();
    let answer = tokio::time::timeout(Duration::from_secs(10), waiting).await;
    (made, answer.expect("the second checkout finishes").unwrap())
}

/// The order's own rows add up: the lines and the delivery to the total, the discounts to `taken_off`.
async fn adds_up(pool: &PgPool, o: &Order) {
    let (paid, listed, lines, list_prices, delivery): (i64, Option<i64>, i64, i64, i64) = sqlx::query_as(
        "SELECT sum(l.quantity * l.unit_price)::bigint, sum(l.quantity * p.list_price)::bigint, count(*), \
                count(p.list_price), COALESCE((SELECT d.price FROM store.order_deliveries d WHERE d.order_id = $1), 0) \
           FROM store.order_lines l LEFT JOIN store.order_line_list_prices p ON p.order_id = l.order_id AND p.idx = l.idx \
          WHERE l.order_id = $1",
    )
    .bind(&o.id)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(paid + delivery, o.total);
    assert_eq!(o.lines_total, Some(paid));
    let taken_off: Option<i64> =
        sqlx::query_scalar("SELECT taken_off FROM store.order_promo_codes WHERE order_id = $1")
            .bind(&o.id)
            .fetch_optional(pool)
            .await
            .unwrap();
    assert_eq!(taken_off, o.code.as_ref().map(|c| c.taken_off));
    assert_eq!(listed.map(|listed| listed - paid), taken_off);
    assert_eq!(list_prices, if taken_off.is_some() { lines } else { 0 });
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cart_is_checked_out_for_the_total_it_was_quoted() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let ids = products(&s, &pool, &[4_999, 5_003]).await;
    let (chair, lamp) = (&ids[0], &ids[1]);
    let chairs = CodeSettings {
        products: Some(vec![chair.clone()]),
        ..settings(15)
    };
    let code = new_code(&s, &chairs).await;
    let foreign = MethodSettings {
        currency: "XXX".into(),
        ..method_settings(PRICE)
    };
    let abroad = unique("t-");
    s.save(&abroad, None, &foreign).await;
    // The courier is free from 20000 at list prices: the first cart is below it, the others are not.
    let below = vec![line(chair, 4)];
    let at = vec![line(chair, 2), line(lamp, 1), line(chair, 1)];
    let both = [None, Some(code.as_str())];
    for (lines, delivery) in [(&below, PRICE), (&at, 0)] {
        for code in both {
            let quoted = quote(&s, lines, code, Some(&s.courier)).await.unwrap();
            assert_eq!(quoted.delivery, Some(delivery), "{code:?}");
            assert_eq!(quoted.code.is_some(), code.is_some());
            let who = user();
            for shown in [quoted.total - 1, quoted.total + 1] {
                let r = cart(lines, code, Some(&s.courier), shown);
                let answer = s.svc().checkout(who.clone(), r).await;
                assert_eq!(refused(answer), conflict(CHECKOUT_TOTAL_CHANGED));
            }
            let r = cart(lines, code, Some(&s.courier), quoted.total);
            let o = s.svc().checkout(who.clone(), r).await.unwrap();
            assert_eq!(o.total, quoted.total);
            let made: Vec<_> = o.lines.iter().map(|l| (l.unit_price, l.list_price)).collect();
            let listed = |l: &storeapi::QuoteLine| (l.unit_price, code.map(|_| l.list_price));
            assert_eq!(made, quoted.lines.iter().map(listed).collect::<Vec<_>>());
            let kept = quoted.code.map(|c| OrderCode {
                code: c.code,
                percent: c.percent,
                taken_off: quoted.taken_off,
            });
            assert_eq!(o.code, kept);
            adds_up(&pool, &o).await;
            s.svc().cancel_order(who, o.id).await.unwrap();
        }
    }

    let refusal = |code, method| {
        let (s, below) = (&s, &below);
        async move {
            let quoted = quote(s, below, code, Some(method)).await.unwrap_err().status;
            let r = cart(below, code, Some(method), 1);
            (quoted, s.svc().checkout(user(), r).await.unwrap_err().status)
        }
    };
    let off = MethodSettings {
        active: false,
        ..method_settings(PRICE)
    };
    s.save(&s.courier, Some(1), &off).await;
    for code in both {
        assert_eq!(refusal(code, &s.courier).await, (Status::Conflict, Status::Conflict));
        assert_eq!(refusal(code, &abroad).await, (Status::Conflict, Status::Invalid));
        let quoted = quote(&s, &below, code, None).await.unwrap();
        assert_eq!(quoted.delivery, Some(0), "no method is on in the currency");
        let who = user();
        let o = s
            .svc()
            .checkout(who.clone(), cart(&below, code, None, quoted.total))
            .await;
        let o = o.unwrap();
        assert_eq!((o.total, o.delivery.as_ref()), (quoted.total, None));
        adds_up(&pool, &o).await;
        s.svc().cancel_order(who, o.id).await.unwrap();
    }
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_code_that_does_not_apply_refuses_the_checkout_with_its_word() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    // Without a method in the currency the products are the whole total.
    forget(&pool).await;
    let ids = products(&s, &pool, &[UNIT, 1, 300]).await;
    let (chair, screw, pin) = (&ids[0], &ids[1], &ids[2]);
    let least = |amount, currency: &str| CodeSettings {
        smallest_sum: Some(SmallestSum {
            amount,
            currency: currency.into(),
        }),
        ..settings(10)
    };
    let off = CodeSettings {
        active: false,
        ..settings(10)
    };
    let screws = CodeSettings {
        products: Some(vec![screw.clone()]),
        ..settings(10)
    };
    let once = CodeSettings {
        once_per_account: true,
        ..settings(10)
    };
    let off = new_code(&s, &off).await;
    let abroad = new_code(&s, &least(1, "EUR")).await;
    let screws = new_code(&s, &screws).await;
    let large = new_code(&s, &least(UNIT + 1, CURRENCY)).await;
    let tenth = new_code(&s, &settings(10)).await;
    let half = new_code(&s, &settings(50)).await;
    let who = user();
    for (code, product, word) in [
        ("UNKNOWN-CODE", chair, CODE_NOT_VALID),
        ("no code\0", chair, CODE_NOT_VALID),
        ("", chair, CODE_NOT_VALID),
        (&off, chair, CODE_NOT_VALID),
        (&abroad, chair, CODE_OTHER_CURRENCY),
        (&screws, chair, CODE_NO_PRODUCT),
        (&large, chair, CODE_SUM_TOO_SMALL),
        (&tenth, screw, CODE_TAKES_NOTHING),
        (&half, pin, CODE_TOTAL_TOO_SMALL),
    ] {
        // The full price is what an older store would take.
        let full = quote(&s, &[line(product, 1)], None, None).await.unwrap().total;
        let r = cart(&[line(product, 1)], Some(code), None, full);
        assert_eq!(
            refused(s.svc().checkout(who.clone(), r).await),
            conflict(word),
            "{code:?}"
        );
    }

    let once = new_code(&s, &once).await;
    let first = cart(&[line(chair, 1)], Some(&once), None, UNIT - UNIT / 10);
    let another = || CheckoutRequest {
        key: unique("k-"),
        ..first.clone()
    };
    let o = s.svc().checkout(who.clone(), first.clone()).await.unwrap();
    let held = refused(s.svc().checkout(who.clone(), another()).await);
    assert_eq!(held, conflict(CODE_HELD_BY_UNPAID_ORDER));
    s.svc().mark_paid(payment(&o)).await.unwrap();
    let used = refused(s.svc().checkout(who.clone(), another()).await);
    assert_eq!(used, conflict(CODE_ALREADY_USED));

    let mine = s.svc().my_orders(who, String::new(), 0).await.unwrap().items;
    assert_eq!(mine.len(), 1, "a refused checkout makes no order");
    assert_eq!(available(s.svc(), chair).await, 9, "and holds nothing");
    done_with(&pool, &o.id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_code_changed_after_the_quote_never_costs_more_than_was_shown() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let code = new_code(&s, &settings(10)).await;
    let who = user();
    let r = one(&s, &s.product, &code);
    let press = |r: &CheckoutRequest| s.svc().checkout(who.clone(), r.clone());
    let save = |revision, percent, active| {
        let changed = CodeSettings {
            active,
            ..settings(percent)
        };
        let (s, code) = (&s, &code);
        async move {
            s.svc()
                .save_promo_code(code, Some(revision), &changed, BY)
                .await
                .unwrap()
        }
    };
    save(1, 5, true).await;
    assert_eq!(refused(press(&r).await), conflict(CHECKOUT_TOTAL_CHANGED));
    save(2, 10, false).await;
    assert_eq!(refused(press(&r).await), conflict(CODE_NOT_VALID));
    save(3, 10, true).await;
    let o = press(&r).await.unwrap();
    assert_eq!(o.total, ONE);

    save(4, 50, false).await;
    assert_eq!(press(&r).await.unwrap(), o, "a repeat answers the order as it was made");
    assert_eq!(s.svc().mark_paid(payment(&o)).await.unwrap(), PaidOutcome::Paid);
    assert_eq!(order(s.svc(), &o.id).await.code, o.code);
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_repeat_answers_the_order_only_with_the_same_code() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let code = new_code(&s, &last_use()).await;
    let other = new_code(&s, &settings(10)).await;
    let who = user();
    let press = |r: &CheckoutRequest, code: Option<&str>| {
        let r = CheckoutRequest {
            code: code.map(Into::into),
            ..r.clone()
        };
        s.svc().checkout(who.clone(), r)
    };
    let with = one(&s, &s.product, &code);
    let o = press(&with, Some(&code)).await.unwrap();
    // The order itself has the last use now.
    for same in [code.clone(), code.to_ascii_lowercase()] {
        assert_eq!(press(&with, Some(&same)).await.unwrap(), o);
    }
    for another in [None, Some(other.as_str()), Some("no code"), Some("")] {
        let answer = press(&with, another).await;
        assert_eq!(refused(answer), conflict(CHECKOUT_KEY_USED), "{another:?}");
    }
    let without = cart(&[line(&s.product, 1)], None, Some(&s.courier), UNIT + PRICE);
    let plain = press(&without, None).await.unwrap();
    assert_eq!((plain.total, &plain.code), (UNIT + PRICE, &None));
    assert_eq!(press(&without, None).await.unwrap(), plain);
    for another in ["no code", "", other.as_str()] {
        let answer = press(&without, Some(another)).await;
        assert_eq!(refused(answer), conflict(CHECKOUT_KEY_USED), "{another:?}");
    }

    let unseen = CheckoutRequest {
        shown_total: None,
        ..with.clone()
    };
    let missing = (Status::Invalid, CHECKOUT_SHOWN_TOTAL_MISSING.to_owned());
    assert_eq!(refused(press(&unseen, Some(&code)).await), missing);
    let fresh = CheckoutRequest {
        key: unique("k-"),
        ..unseen
    };
    assert_eq!(refused(press(&fresh, Some(&other)).await), missing);
    assert!(press(&fresh, None).await.is_ok(), "without a code it may be left out");
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn checkouts_at_one_moment_share_the_uses_of_a_code() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    // Of another product, so that only the code makes the second checkout wait.
    let elsewhere = product_in(s.svc(), &pool, CURRENCY).await;
    let (anna, ola) = (user(), user());

    let last = new_code(&s, &last_use()).await;
    let (first, second) = (one(&s, &s.product, &last), one(&s, &elsewhere, &last));
    let (_, answer) = while_open(&s, &pool, (&anna, &first), (&ola, &second)).await;
    assert_eq!(refused(answer), conflict(CODE_NOT_VALID));

    let last = new_code(&s, &last_use()).await;
    let same = one(&s, &s.product, &last);
    let (made, answer) = while_open(&s, &pool, (&anna, &same), (&anna, &same)).await;
    assert_eq!(
        answer.unwrap().id,
        made,
        "the order that has the last use answers its repeat"
    );

    let once = CodeSettings {
        once_per_account: true,
        ..settings(10)
    };
    let once = new_code(&s, &once).await;
    let (first, second) = (one(&s, &s.product, &once), one(&s, &elsewhere, &once));
    let (_, answer) = while_open(&s, &pool, (&anna, &first), (&anna, &second)).await;
    assert_eq!(refused(answer), conflict(CODE_HELD_BY_UNPAID_ORDER));
    assert!(s.svc().checkout(ola, second).await.is_ok());
    assert_eq!(available(s.svc(), &elsewhere).await, 9);
    forget(&pool).await;
}

async fn expires_in(pool: &PgPool, order_id: &str, seconds: f64) {
    sqlx::query("UPDATE store.orders SET expires_at = now() + make_interval(secs => $2) WHERE id = $1")
        .bind(order_id)
        .bind(seconds)
        .execute(pool)
        .await
        .unwrap();
}

async fn sweep(conn: &mut PgConnection) {
    while cancel_expired_on(conn, 256).await.unwrap() > 0 {}
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_expired_order_keeps_the_last_use_until_it_is_cancelled() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    fake(s.svc(), &pool);
    let code = new_code(&s, &last_use()).await;
    let (anna, ola) = (user(), user());
    let first = one(&s, &s.product, &code);
    let o = s.svc().checkout(anna.clone(), first.clone()).await.unwrap();
    let asks = || {
        let r = one(&s, &s.product, &code);
        s.svc().checkout(ola.clone(), r)
    };
    let begins = |id: &str| {
        let (svc, who, id) = (s.svc().clone(), anna.clone(), id.to_owned());
        tokio::spawn(async move { svc.begin_payment(who, id, "fake".into(), None, None).await })
    };

    // The payment starts in time and gets the order's row only after the expiry.
    expires_in(&pool, &o.id, 2.0).await;
    let mut holding = pool.begin().await.unwrap();
    let holder = pid(&mut holding).await;
    sqlx::query("SELECT 1 FROM store.orders WHERE id = $1 FOR UPDATE")
        .bind(&o.id)
        .execute(&mut *holding)
        .await
        .unwrap();
    let paying = begins(&o.id);
    wait_blocked_by(&pool, holder).await;
    tokio::time::sleep(Duration::from_millis(2_100)).await;
    let mut conn = pool.acquire().await.unwrap();
    sweep(&mut conn).await;
    assert_eq!(
        refused(asks().await),
        conflict(CODE_NOT_VALID),
        "past its time, not cancelled"
    );
    holding.rollback().await.unwrap();
    paying.await.unwrap().unwrap();
    sweep(&mut conn).await;
    assert_eq!(order(s.svc(), &o.id).await.state, OrderState::Pending, "renewed");
    assert_eq!(refused(asks().await), conflict(CODE_NOT_VALID));

    // The store cancels it first: the use is free once that is committed, and the payment cannot start.
    expires_in(&pool, &o.id, -1.0).await;
    let mut cancelling = pool.begin().await.unwrap();
    let holder = pid(&mut cancelling).await;
    sweep(&mut cancelling).await;
    let paying = begins(&o.id);
    wait_blocked_by(&pool, holder).await;
    assert_eq!(refused(asks().await), conflict(CODE_NOT_VALID));
    cancelling.commit().await.unwrap();
    assert_eq!(paying.await.unwrap().unwrap_err().status, Status::Conflict);
    let next = asks().await.unwrap();

    expires_in(&pool, &next.id, -1.0).await;
    sweep(&mut conn).await;
    let r = one(&s, &s.product, &code);
    assert!(
        s.svc().checkout(user(), r).await.is_ok(),
        "the sweep gives the use back"
    );
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_late_payment_takes_its_use_again_past_the_limit() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let code = new_code(&s, &last_use()).await;
    let (anna, ola) = (user(), user());
    let press = |who: &Identity| s.svc().checkout(who.clone(), one(&s, &s.product, &code));
    let late = press(&anna).await.unwrap();
    s.svc().cancel_order(anna, late.id.clone()).await.unwrap();
    let next = press(&ola).await.unwrap();
    let outcome = s.svc().mark_paid(payment(&late)).await.unwrap();
    assert_eq!(outcome, PaidOutcome::PaidAfterCancel);
    assert_eq!(paid_event(&pool, &late.id).await.total, ONE);
    assert_eq!(order(s.svc(), &late.id).await.code, late.code);
    assert_eq!(refused(press(&user()).await), conflict(CODE_NOT_VALID));
    s.svc().cancel_order(ola, next.id).await.unwrap();
    assert_eq!(refused(press(&user()).await), conflict(CODE_NOT_VALID));
    done_with(&pool, &late.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_was_paid_with_a_code_is_charged_told_and_refunded() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    fake(s.svc(), &pool);
    let code = new_code(&s, &settings(15)).await;
    let ids = products(&s, &pool, &[4_999, 333]).await;
    // 4999 less 749.85 and 333 less 49.95.
    let (chair, screw) = (4_999 - 750, 333 - 50);
    let total = 2 * chair + 3 * screw + PRICE;
    let lines = [line(&ids[0], 2), line(&ids[1], 3)];
    let paid = || async {
        let who = user();
        let r = cart(&lines, Some(&code), Some(&s.courier), total);
        let o = s.svc().checkout(who.clone(), r).await.unwrap();
        s.svc()
            .begin_payment(who, o.id.clone(), "fake".into(), None, None)
            .await
            .unwrap();
        let charged: i64 = sqlx::query_scalar("SELECT amount FROM store.fake_sessions WHERE order_id = $1")
            .bind(&o.id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(charged, total);
        let fact = payment(&o);
        assert_eq!(s.svc().mark_paid(fact.clone()).await.unwrap(), PaidOutcome::Paid);
        (o, fact)
    };

    let (o, _) = paid().await;
    let told = paid_event(&pool, &o.id).await;
    let units: Vec<i64> = told.lines.iter().map(|l| l.unit_price).collect();
    assert_eq!(
        (told.total, units),
        (total, vec![chair, screw]),
        "the event says what was paid"
    );
    for (pieces, amount) in [(&[(0, 1)][..], chair + 1), (&[(0, 2), (1, 3)][..], total - PRICE + 1)] {
        let above = s.svc().request_partial_refund(&ask(&o, pieces, amount, 0)).await;
        assert_eq!(status(above), Status::Conflict);
    }
    asked(&s, &ask(&o, &[(0, 1)], chair, 0)).await;
    asked(&s, &ask(&o, &[(0, 1), (1, 3)], chair + 3 * screw, PRICE)).await;
    let more = s.svc().request_partial_refund(&ask(&o, &[], 1, 0)).await;
    assert_eq!(status(more), Status::Conflict, "nothing is left");
    done_with(&pool, &o.id).await;

    let (o, fact) = paid().await;
    s.svc().request_refund_payment("fake", &fact.payment_ref).await.unwrap();
    let refunded: i64 = sqlx::query_scalar("SELECT amount FROM store.payment_jobs WHERE kind = 'refund' AND ref = $1")
        .bind(&fact.payment_ref)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(refunded, total);
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

/// The clients of a peer process that serves this store.
pub(crate) async fn over_edge(svc: &Arc<Service>) -> (Arc<dyn Storefront>, Arc<dyn Orders>, edge::RunningServer) {
    let ca = edge::DevCA::generate().unwrap();
    let mut server = edge::Server::new();
    storerpc::storefront_rpc::register_server(&mut server, svc.clone());
    storerpc::orders_rpc::register_server(&mut server, svc.clone());
    let running = server.listen("127.0.0.1:0".parse().unwrap(), &ca).unwrap();
    let caller: Arc<dyn Caller> = Arc::new(edge::Client::dial(running.local_addr(), &ca).await.unwrap());
    let ctx = Context::new();
    for factory in storerpc::remote_factories() {
        factory(&ctx, caller.clone());
    }
    let reg = ctx.registry();
    let front = reg.require::<dyn Storefront>(storeapi::storefront_rpc::REGISTRY_KEY);
    let orders = reg.require::<dyn Orders>(storeapi::orders_rpc::REGISTRY_KEY);
    (front, orders, running)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_peer_process_reads_the_code_of_an_order_and_the_word_of_a_refusal() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let code = new_code(&s, &settings(10)).await;
    let (front, orders, running) = over_edge(s.svc()).await;
    let who = user();
    let press = |code: Option<&str>, shown: i64| {
        front.start_checkout(
            who.clone(),
            vec![line(&s.product, 1)],
            unique("k-"),
            Some(s.courier.clone()),
            Some(shown),
            code.map(Into::into),
            None,
            None,
        )
    };
    assert_eq!(
        refused(press(Some("UNKNOWN-CODE"), ONE).await),
        conflict(CODE_NOT_VALID)
    );
    assert_eq!(
        refused(press(Some(&code), UNIT + PRICE).await),
        conflict(CHECKOUT_TOTAL_CHANGED)
    );
    let plain = press(None, UNIT + PRICE).await.unwrap();
    let o = press(Some(&code), ONE).await.unwrap();
    let kept = OrderCode {
        code: code.clone(),
        percent: 10,
        taken_off: UNIT / 10,
    };
    assert_eq!((o.total, &o.code), (ONE, &Some(kept)));
    let line = &o.lines[0];
    assert_eq!((line.unit_price, line.list_price), (UNIT - UNIT / 10, Some(UNIT)));
    assert_eq!((&plain.code, plain.lines[0].list_price), (&None, None));

    assert_eq!(front.get_my_order(who.clone(), o.id.clone()).await.unwrap(), o);
    let mine = front.my_orders(who.clone(), String::new(), 0).await.unwrap().items;
    assert_eq!(mine, [o.clone(), plain.clone()]);
    for want in [o, plain] {
        assert_eq!(orders.find_order(want.id.clone()).await.unwrap(), Some(want));
    }
    running.close();
    forget(&pool).await;
}
