use opsapi::{Identity, Status};
use sqlx::PgPool;
use storeapi::{CartLine, Order, Orders, ReceivedProduct, MAX_RECEIVED_PRODUCTS};
use storeevents::RefundReason;
use testdb::test_pool;

use crate::delivery::tests::forget;
use crate::families_tests::in_group;
use crate::order_delivery::tests::{request, shop, Shop, PRICE, UNIT};
use crate::order_tests::{fed_product, line, payment, user};
use crate::partial_refund_tests::{ask, asked, done_with};
use crate::partial_refunds::PartialRefundRequest;
use crate::tests::{decl, id_of, service, unique, DB_LOCK};
use crate::{PaidOutcome, ReversalOutcome, VerifiedPayment, VerifiedReversal};

const UNKNOWN: &str = "00000000-0000-4000-8000-000000000000";

async fn paid(s: &Shop, who: &Identity, lines: Vec<CartLine>) -> (Order, VerifiedPayment) {
    let mut r = request(&s.product, 1, Some(&s.courier), None);
    r.lines = lines;
    let o = s.svc().checkout(who.clone(), r).await.unwrap();
    let fact = payment(&o);
    assert_eq!(s.svc().mark_paid(fact.clone()).await.unwrap(), PaidOutcome::Paid);
    (o, fact)
}

async fn deliver(s: &Shop, o: &Order) {
    s.svc()
        .report_fulfilled(o.id.clone(), "shipping".into(), unique("job-"))
        .await
        .unwrap();
}

async fn delivered(s: &Shop, who: &Identity, quantities: &[i64]) -> (Order, VerifiedPayment) {
    let lines = quantities.iter().map(|&q| line(&s.product, q)).collect();
    let made = paid(s, who, lines).await;
    deliver(s, &made.0).await;
    made
}

async fn received(s: &Shop, who: &Identity) -> bool {
    let orders: &dyn Orders = s.svc().as_ref();
    let answer = orders
        .received_products(who.user_id().unwrap().into(), vec![s.product.clone()])
        .await
        .unwrap();
    assert_eq!(answer.len(), 1);
    assert_eq!(answer[0].product_id, s.product);
    answer[0].received
}

async fn set_state(pool: &PgPool, refund_id: &str, state: &str) {
    let set = sqlx::query("UPDATE store.partial_refunds SET state = $2 WHERE id = $1")
        .bind(refund_id)
        .bind(state)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(set.rows_affected(), 1);
}

async fn made(s: &Shop, pool: &PgPool, r: &PartialRefundRequest) -> String {
    let refund = asked(s, r).await;
    set_state(pool, &refund.id, "done").await;
    refund.id
}

#[tokio::test(flavor = "multi_thread")]
async fn a_product_is_received_once_delivered_and_only_by_its_buyer() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let who = user();
    let (o, _) = paid(&s, &who, vec![line(&s.product, 1)]).await;
    assert!(!received(&s, &who).await, "paid but not delivered");
    deliver(&s, &o).await;
    assert!(received(&s, &who).await);
    assert!(!received(&s, &user()).await, "a foreign user");

    let (other, _) = fed_product(s.svc(), &pool, &unique("f"), 1).await;
    let asked: Vec<String> = [&other, &s.product, UNKNOWN, "no\0id", &s.product]
        .map(str::to_owned)
        .into();
    let answer = s
        .svc()
        .received_products(who.user_id().unwrap().into(), asked.clone())
        .await
        .unwrap();
    let want: Vec<ReceivedProduct> = asked
        .into_iter()
        .zip([false, true, false, false, true])
        .map(|(product_id, received)| ReceivedProduct { product_id, received })
        .collect();
    assert_eq!(answer, want);
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_whole_refund_and_a_chargeback_take_the_product_and_another_order_keeps_it() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    for reason in [RefundReason::Refund, RefundReason::Chargeback] {
        let who = user();
        let (first, fact) = delivered(&s, &who, &[1]).await;
        let (second, _) = delivered(&s, &who, &[1]).await;
        let reversal = VerifiedReversal {
            order_id: fact.order_id.clone(),
            provider: fact.provider.clone(),
            payment_ref: fact.payment_ref.clone(),
            reversal_ref: unique("rev-"),
            reason,
        };
        let outcome = s.svc().apply_reversal(&reversal).await.unwrap();
        assert_eq!(outcome, ReversalOutcome::Reversed);
        assert!(received(&s, &who).await, "the second order still has its piece");

        let refund = made(&s, &pool, &ask(&second, &[(0, 1)], UNIT, 0)).await;
        assert!(!received(&s, &who).await, "both orders are refunded");
        set_state(&pool, &refund, "failed").await;
        assert!(received(&s, &who).await, "the refund failed after it was made");
        done_with(&pool, &first.id).await;
        done_with(&pool, &second.id).await;
    }
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn refunded_pieces_are_taken_line_by_line_once_their_refund_was_made() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let who = user();
    let (o, _) = delivered(&s, &who, &[2, 1]).await;

    made(&s, &pool, &ask(&o, &[(0, 1)], UNIT, 0)).await;
    assert!(received(&s, &who).await, "some pieces of a line");
    made(&s, &pool, &ask(&o, &[(0, 1)], UNIT, 0)).await;
    assert!(received(&s, &who).await, "one line is refunded, the other is not");
    let last = asked(&s, &ask(&o, &[(1, 1)], UNIT, 0)).await;
    for state in ["pending", "sent", "parked", "failed"] {
        set_state(&pool, &last.id, state).await;
        assert!(received(&s, &who).await, "a {state} refund takes nothing");
    }
    set_state(&pool, &last.id, "done").await;
    assert!(!received(&s, &who).await, "all pieces, the delivery still paid");
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_amount_without_lines_takes_the_product_only_with_the_whole_total() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let who = user();
    let (o, _) = delivered(&s, &who, &[1]).await;
    assert_eq!(o.total, UNIT + PRICE);
    made(&s, &pool, &ask(&o, &[], UNIT, PRICE - 1)).await;
    assert!(received(&s, &who).await, "one minor unit is left");
    let last = asked(&s, &ask(&o, &[], 1, 0)).await;
    assert!(received(&s, &who).await, "the last unit was not returned yet");
    set_state(&pool, &last.id, "done").await;
    assert!(!received(&s, &who).await);
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_free_order_is_received_too() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let who = user();
    let (o, _) = delivered(&s, &who, &[1]).await;
    sqlx::query("UPDATE store.orders SET total = 0 WHERE id = $1")
        .bind(&o.id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(received(&s, &who).await);
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_purchase_read_is_bounded() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let ask = |n: usize| svc.received_products("u".into(), vec![UNKNOWN.to_owned(); n]);
    assert_eq!(ask(0).await.unwrap(), []);
    assert_eq!(ask(MAX_RECEIVED_PRODUCTS).await.unwrap().len(), MAX_RECEIVED_PRODUCTS);
    assert_eq!(
        ask(MAX_RECEIVED_PRODUCTS + 1).await.unwrap_err().status,
        Status::Invalid
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_family_answers_its_products_off_sale_and_retired_included() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let orders: &dyn Orders = svc.as_ref();
    let source = unique("f");
    let mut off_sale = in_group("b", "g", "m");
    off_sale.offer.active = false;
    let decls = vec![
        in_group("a", "g", "s"),
        off_sale,
        in_group("c", "g", "l"),
        in_group("d", "other", "s"),
        decl("alone", 100),
    ];
    svc.upsert_products(source.clone(), decls).await.unwrap();
    svc.retire(source.clone(), "c".into()).await.unwrap();

    let mut family = Vec::new();
    for r in ["a", "b", "c"] {
        family.push(id_of(&pool, &source, r).await);
    }
    family.sort();
    for id in &family {
        assert_eq!(orders.family_product_ids(id.clone()).await.unwrap(), family);
    }
    for r in ["d", "alone"] {
        let id = id_of(&pool, &source, r).await;
        assert_eq!(orders.family_product_ids(id.clone()).await.unwrap(), [id]);
    }
    for unknown in [UNKNOWN, "no\0id", ""] {
        let none: Vec<String> = Vec::new();
        assert_eq!(orders.family_product_ids(unknown.into()).await.unwrap(), none);
    }
}
