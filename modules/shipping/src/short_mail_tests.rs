use mailevents::SendRequested;
use opsapi::Identity;
use shippingapi::ShipmentStatus;
use sqlx::PgPool;
use storeapi::{Attention, AttentionReason, Order, OrderState, StockChoice, StockDecision};
use storeevents::OrderShortOfStock;
use testdb::test_pool;

use crate::mail_job::Outcome;
use crate::order_mail::ClaimedMail;
use crate::order_mail_tests::{limited, mailing, set, SHOP};
use crate::order_mail_text_tests::paid_order;
use crate::projection;
use crate::short_mail::{withheld, ClaimedShortMail};
use crate::tests::*;

const AT: &str = "2026-12-23T11:00:00.000000Z";

fn attention(reason: AttentionReason) -> Attention {
    Attention {
        reason,
        since: AT.into(),
    }
}

fn short(id: &str, owner: &Identity) -> Order {
    Order {
        attention: vec![attention(AttentionReason::OutOfStock)],
        ..paid_order(id, &uid(owner))
    }
}

/// What store answers for the order from now on.
fn answer(k: &Kit, order: Order) {
    k.orders.found.lock().unwrap().insert(order.id.clone(), Ok(order));
}

/// Delivers the event about the order.
async fn marked(k: &Kit, order_id: &str, owner: &Identity) {
    let mut tx = k.pool.begin().await.unwrap();
    let e = OrderShortOfStock {
        order_id: order_id.into(),
        user_id: uid(owner),
    };
    k.svc.on_order_short(&mut tx, &e).await.unwrap();
    tx.commit().await.unwrap();
}

/// An order short of stock with an address and an email, whose mail is queued.
async fn waiting(k: &Kit, owner: &Identity, language: Option<&str>) -> String {
    let id = order(k, owner);
    set(k, owner, &id, language).await.unwrap();
    answer(k, short(&id, owner));
    marked(k, &id, owner).await;
    id
}

async fn drain(k: &Kit) {
    k.svc.drain_mails::<ClaimedShortMail>(usize::MAX).await.unwrap();
}

async fn mails(pool: &PgPool, order_id: &str) -> Vec<SendRequested> {
    let rows: Vec<serde_json::Value> = sqlx::query_scalar(
        "SELECT payload FROM asyncevents.events WHERE topic = 'mail.send_requested' \
            AND payload->>'idempotency_key' = 'shipping-order-short-' || $1",
    )
    .bind(order_id)
    .fetch_all(pool)
    .await
    .unwrap();
    rows.into_iter().map(|p| serde_json::from_value(p).unwrap()).collect()
}

/// State and reason of the order's job.
async fn job(pool: &PgPool, order_id: &str) -> Option<(String, Option<String>)> {
    sqlx::query_as("SELECT state, last_error FROM shipping.short_mail_jobs WHERE order_id = $1")
        .bind(order_id)
        .fetch_optional(pool)
        .await
        .unwrap()
}

fn is(state: &str, reason: &str) -> Option<(String, Option<String>)> {
    Some((state.into(), Some(reason.into())))
}

async fn make_due(pool: &PgPool) {
    sqlx::query("UPDATE shipping.short_mail_jobs SET next_attempt_at = now()")
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_order_marked_twice_is_mailed_once_in_its_language() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = mailing(&pool).await;
    for (language, subject) in [
        (Some("pl"), "Zamówienie KV-1024: możliwe opóźnienie"),
        (None, "Order KV-1024: possible delay"),
    ] {
        let owner = user();
        let id = waiting(&k, &owner, language).await;
        marked(&k, &id, &owner).await;
        drain(&k).await;
        marked(&k, &id, &owner).await;
        make_due(&pool).await;
        drain(&k).await;

        let sent = mails(&pool, &id).await;
        assert_eq!(sent.len(), 1);
        assert_eq!(
            (sent[0].kind.as_str(), sent[0].subject.as_str()),
            ("order-short", subject)
        );
        assert_eq!(sent[0].to, "jan@shop.example");
        assert!(
            sent[0].body.contains(&format!("{SHOP}#/orders/{id}\n")),
            "{}",
            sent[0].body
        );
        assert_eq!(job(&pool, &id).await, Some(("sent".into(), None)));
    }
    drop_database(&shared, database, pool).await;
}

/// The order as an older store has it, and why it is not told of its choices.
fn not_told(id: &str, owner: &Identity) -> Vec<(Order, &'static str)> {
    let order = || short(id, owner);
    let state = |state| Order { state, ..order() };
    let chose = |decision| Order {
        stock_choice: Some(StockChoice {
            decision,
            chosen_at: AT.into(),
            revision: 1,
        }),
        ..order()
    };
    let (returned, not_open) = ("the payment was returned", "the order is not waiting to be sent");
    let asked = "a refund was asked for";
    vec![
        (state(OrderState::Refunded), returned),
        (state(OrderState::Chargeback), returned),
        (state(OrderState::Fulfilled), not_open),
        (state(OrderState::Cancelled), not_open),
        (chose(StockDecision::Wait), "the customer has chosen"),
        (chose(StockDecision::Refund), "the customer has chosen"),
        (
            Order {
                refund_requested_at: Some(AT.into()),
                ..order()
            },
            asked,
        ),
        (
            Order {
                refunded_in_parts: Some(100),
                ..order()
            },
            asked,
        ),
        (
            // A parked refund: `refund_requested_at` is silent about it.
            Order {
                attention: vec![
                    attention(AttentionReason::OutOfStock),
                    attention(AttentionReason::RefundFailed),
                ],
                ..order()
            },
            asked,
        ),
        (
            Order {
                attention: Vec::new(),
                ..order()
            },
            "the order is not short of stock",
        ),
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn what_happened_since_the_mark_is_checked_when_the_mail_goes_out() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = mailing(&pool).await;
    let owner = user();
    assert_eq!(withheld(&short("o", &owner)), None);
    for i in 0..not_told("o", &owner).len() {
        let id = waiting(&k, &owner, None).await;
        let (now, reason) = not_told(&id, &owner).swap_remove(i);
        assert_eq!(withheld(&now), Some(Outcome::Closed(reason)), "{now:?}");
        answer(&k, now);
        drain(&k).await;
        assert_eq!(job(&pool, &id).await, is("closed", reason));
        assert!(mails(&pool, &id).await.is_empty());
    }
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_open_choices_of_store_decide_and_not_the_marks() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = mailing(&pool).await;
    let owner = user();
    let failed = |id: &str, open| Order {
        attention: vec![
            attention(AttentionReason::OutOfStock),
            attention(AttentionReason::RefundFailed),
        ],
        open_stock_choices: open,
        ..short(id, &owner)
    };

    let open_again = waiting(&k, &owner, None).await;
    let both = vec![StockDecision::Wait, StockDecision::Refund];
    answer(&k, failed(&open_again, Some(both)));
    drain(&k).await;
    assert_eq!(mails(&pool, &open_again).await.len(), 1);
    assert_eq!(job(&pool, &open_again).await, Some(("sent".into(), None)));

    // A partial refund on its way shows in no other field of the order.
    let closed = waiting(&k, &owner, None).await;
    let begun = Order {
        open_stock_choices: Some(Vec::new()),
        ..short(&closed, &owner)
    };
    answer(&k, begun);
    drain(&k).await;
    assert_eq!(job(&pool, &closed).await, is("closed", "no choice is open"));
    assert!(mails(&pool, &closed).await.is_empty());

    let older_store = waiting(&k, &owner, None).await;
    answer(&k, failed(&older_store, None));
    drain(&k).await;
    assert_eq!(job(&pool, &older_store).await, is("closed", "a refund was asked for"));
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_parcel_sent_delivered_or_cancelled_before_the_mail_holds_it() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = mailing(&pool).await;
    let owner = user();
    for (moves, reason) in [
        (&[ShipmentStatus::Shipped][..], "the order was sent"),
        (
            &[ShipmentStatus::Shipped, ShipmentStatus::Delivered][..],
            "the order was sent",
        ),
        (&[ShipmentStatus::Cancelled][..], "the shipment was cancelled"),
    ] {
        let id = waiting(&k, &owner, None).await;
        for (i, status) in moves.iter().enumerate() {
            record(&k, &id, *status, "", &format!("k{i}")).await.unwrap();
        }
        drain(&k).await;
        assert_eq!(job(&pool, &id).await, is("closed", reason));
        assert!(mails(&pool, &id).await.is_empty());
    }
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn it_waits_for_the_address() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = mailing(&pool).await;
    let owner = user();
    let id = order(&k, &owner);
    answer(&k, short(&id, &owner));
    marked(&k, &id, &owner).await;
    drain(&k).await;
    assert_eq!(job(&pool, &id).await, is("pending", "the order has no email"));
    set(&k, &owner, &id, None).await.unwrap();
    make_due(&pool).await;
    drain(&k).await;
    assert_eq!(mails(&pool, &id).await.len(), 1);
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_user_gets_no_mail_and_no_job_stays() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = mailing(&pool).await;
    let (gone, stays) = (user(), user());
    let queued = waiting(&k, &gone, None).await;
    let other = waiting(&k, &stays, None).await;

    let mut deletion = pool.begin().await.unwrap();
    projection::plant_purged_user(&mut deletion, &uid(&gone)).await.unwrap();
    let late = order(&k, &gone);
    let svc = k.svc.clone();
    let (e, own) = (
        OrderShortOfStock {
            order_id: late.clone(),
            user_id: uid(&gone),
        },
        pool.clone(),
    );
    let event = tokio::spawn(async move {
        let mut tx = own.begin().await.unwrap();
        svc.on_order_short(&mut tx, &e).await.unwrap();
        tx.commit().await.unwrap();
    });
    wait_parked(&pool, &gone, 1, || event.is_finished()).await;
    deletion.commit().await.unwrap();
    event.await.unwrap();
    assert_eq!(job(&pool, &late).await, None);

    drain(&k).await;
    assert_eq!(job(&pool, &queued).await, is("closed", "the user is deleted"));
    assert!(mails(&pool, &queued).await.is_empty());
    assert_eq!(mails(&pool, &other).await.len(), 1);

    fire(&k.svc, &pool, projection::PURGE_SCHEDULE_NAME).await;
    assert_eq!(job(&pool, &queued).await, None);
    assert!(job(&pool, &other).await.is_some());
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn it_counts_in_the_hourly_limit_of_the_other_mails() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = limited(&pool, 1).await;
    let owner = user();
    let id = waiting(&k, &owner, None).await;
    mark_paid(&k, &id, &owner).await;
    k.svc.drain_mails::<ClaimedMail>(usize::MAX).await.unwrap();
    drain(&k).await;
    assert_eq!(job(&pool, &id).await, Some(("pending".into(), None)));

    // What happens while the mail waits for the next hour counts too.
    let chosen = waiting(&k, &owner, None).await;
    let (now, reason) = not_told(&chosen, &owner).swap_remove(4);
    answer(&k, now);
    sqlx::query("UPDATE shipping.order_mail_quota SET window_started_at = now() - interval '61 minutes'")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE shipping.short_mail_jobs SET next_attempt_at = now() - interval '1 minute' WHERE order_id = $1",
    )
    .bind(&chosen)
    .execute(&pool)
    .await
    .unwrap();
    drain(&k).await;
    assert_eq!(job(&pool, &chosen).await, is("closed", reason));
    assert_eq!(mails(&pool, &id).await.len(), 1);
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn without_the_shops_address_none_is_queued() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let id = waiting(&k, &user(), None).await;
    assert_eq!(job(&pool, &id).await, None);
    drop_database(&shared, database, pool).await;
}
