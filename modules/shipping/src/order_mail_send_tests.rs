use mailevents::SendRequested;
use opsapi::{Error, Identity, Status};
use shippingapi::ShipmentStatus;
use sqlx::PgPool;
use storeapi::Order;
use storeevents::RefundReason;
use testdb::test_pool;

use crate::mail_job::Outcome;
use crate::order_mail::{ClaimedMail, MailKind};
use crate::order_mail_send::withheld;
use crate::order_mail_tests::{forget, limited, mailing, reversed, set, SHOP};
use crate::order_mail_text_tests::paid_order;
use crate::projection;
use crate::tests::*;

const AT: &str = "2026-12-22T11:00:00.000000Z";
const KINDS: [&str; 4] = ["paid", "shipped", "delivered", "refunded"];

/// The mails requested for the order, oldest first.
async fn mails(pool: &PgPool, order_id: &str) -> Vec<SendRequested> {
    let rows: Vec<serde_json::Value> = sqlx::query_scalar(
        "SELECT payload FROM asyncevents.events WHERE topic = 'mail.send_requested' \
            AND payload->>'idempotency_key' LIKE 'shipping-order-%-' || $1 ORDER BY producer_xid, tie_breaker",
    )
    .bind(order_id)
    .fetch_all(pool)
    .await
    .unwrap();
    rows.into_iter().map(|p| serde_json::from_value(p).unwrap()).collect()
}

async fn kinds(pool: &PgPool, order_id: &str) -> Vec<String> {
    mails(pool, order_id).await.into_iter().map(|m| m.kind).collect()
}

/// State, reason and whether the next try is in the future.
async fn job(pool: &PgPool, order_id: &str, kind: &str) -> (String, Option<String>, bool) {
    sqlx::query_as(
        "SELECT state, last_error, next_attempt_at > now() FROM shipping.order_mail_jobs \
          WHERE order_id = $1 AND kind = $2",
    )
    .bind(order_id)
    .bind(kind)
    .fetch_one(pool)
    .await
    .unwrap()
}

fn is(state: &str, reason: &str) -> (String, Option<String>, bool) {
    (state.into(), Some(reason.into()), true)
}

async fn make_due(pool: &PgPool, order_id: &str) {
    sqlx::query("UPDATE shipping.order_mail_jobs SET next_attempt_at = now() WHERE order_id = $1")
        .bind(order_id)
        .execute(pool)
        .await
        .unwrap();
}

/// Moves the trigger of the order's jobs `hours` into the past.
async fn age(pool: &PgPool, order_id: &str, hours: i32) {
    sqlx::query(
        "UPDATE shipping.order_mail_jobs SET created_at = now() - make_interval(hours => $2) WHERE order_id = $1",
    )
    .bind(order_id)
    .bind(hours)
    .execute(pool)
    .await
    .unwrap();
}

async fn new_hour(pool: &PgPool) {
    sqlx::query("UPDATE shipping.order_mail_quota SET window_started_at = now() - interval '61 minutes'")
        .execute(pool)
        .await
        .unwrap();
}

async fn clear(pool: &PgPool, order_id: &str) {
    for kind in KINDS {
        let key = format!("shipping-order-{kind}-{order_id}");
        asyncevents::testing::cleanup_events(pool, "idempotency_key", &key)
            .await
            .unwrap();
    }
    forget(pool, order_id).await;
}

/// What store answers for the order from now on.
fn answer(k: &Kit, id: &str, found: Result<Order, Error>) {
    k.orders.found.lock().unwrap().insert(id.into(), found);
}

/// An order store knows as paid, with an address, an email and a language.
async fn ordered(k: &Kit, owner: &Identity, language: Option<&str>) -> String {
    let id = order(k, owner);
    set(k, owner, &id, language).await.unwrap();
    answer(k, &id, Ok(paid_order(&id, &uid(owner))));
    id
}

fn refunded(id: &str, owner: &Identity) -> Order {
    Order {
        refund_requested_at: Some(AT.into()),
        refunded_at: Some(AT.into()),
        ..paid_order(id, &uid(owner))
    }
}

async fn drain(k: &Kit) {
    k.svc.drain_mails::<ClaimedMail>(usize::MAX).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn each_change_is_mailed_once_in_the_language_of_the_order() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = mailing(&pool).await;
    for (language, paid, tracking) in [
        (Some("pl"), "Razem: 273,50 PLN", "Numer przesyłki: T-9"),
        (None, "Total: 273.50 PLN", "Tracking number: T-9"),
    ] {
        let owner = user();
        let id = ordered(&k, &owner, language).await;
        mark_paid(&k, &id, &owner).await;
        drain(&k).await;
        record(&k, &id, ShipmentStatus::Shipped, "T-9", "k1").await.unwrap();
        drain(&k).await;
        record(&k, &id, ShipmentStatus::Delivered, "", "k2").await.unwrap();
        drain(&k).await;
        reversed(&k, &id, RefundReason::Refund).await;
        answer(&k, &id, Ok(refunded(&id, &owner)));
        drain(&k).await;
        make_due(&pool, &id).await;
        drain(&k).await;

        let sent = mails(&pool, &id).await;
        let of: Vec<&str> = sent.iter().map(|m| m.kind.as_str()).collect();
        assert_eq!(of, ["order-paid", "order-shipped", "order-delivered", "order-refunded"]);
        assert_eq!(sent[0].idempotency_key, format!("shipping-order-paid-{id}"));
        assert!(sent
            .iter()
            .all(|m| m.to == "jan@shop.example" && m.body.contains(&format!("{SHOP}#/orders/{id}\n"))));
        assert!(sent[0].body.contains(paid), "{}", sent[0].body);
        assert!(sent[1].body.contains(tracking), "{}", sent[1].body);
        for kind in KINDS {
            assert_eq!(job(&pool, &id, kind).await.0, "sent");
        }
        clear(&pool, &id).await;
    }
    drop_database(&shared, database, pool).await;
}

#[test]
fn a_mail_that_is_not_true_is_withheld() {
    let paid = || paid_order("o", "u");
    let unpaid = Order {
        paid_at: None,
        ..paid()
    };
    let asked = Order {
        refund_requested_at: Some(AT.into()),
        ..paid()
    };
    let refunded = Order {
        refunded_at: Some(AT.into()),
        ..asked.clone()
    };
    let charged_back = Order {
        charged_back_at: Some(AT.into()),
        ..paid()
    };
    let returned = Some(Outcome::Closed("the payment was returned"));
    let not_paid = Some(Outcome::Waits("the order is not paid"));
    let not_refunded = Some(Outcome::Waits("the order is not refunded"));
    for (order, first, parcel, refund) in [
        (paid(), None, None, not_refunded.clone()),
        (unpaid, not_paid.clone(), not_paid.clone(), not_paid),
        (
            asked,
            Some(Outcome::Waits("a refund is in progress")),
            None,
            not_refunded.clone(),
        ),
        (refunded, returned.clone(), returned.clone(), None),
        (charged_back, returned.clone(), returned, not_refunded),
    ] {
        assert_eq!(withheld(MailKind::Paid, &order), first, "{order:?}");
        assert_eq!(withheld(MailKind::Shipped, &order), parcel, "{order:?}");
        assert_eq!(withheld(MailKind::Delivered, &order), parcel, "{order:?}");
        assert_eq!(withheld(MailKind::Refunded, &order), refund, "{order:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refund_before_the_mails_leaves_only_the_refund_mail() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = mailing(&pool).await;
    let owner = user();
    let id = ordered(&k, &owner, None).await;
    mark_paid(&k, &id, &owner).await;
    record(&k, &id, ShipmentStatus::Shipped, "", "k1").await.unwrap();
    reversed(&k, &id, RefundReason::Refund).await;
    answer(&k, &id, Ok(refunded(&id, &owner)));
    drain(&k).await;
    assert_eq!(kinds(&pool, &id).await, ["order-refunded"]);
    for kind in ["paid", "shipped"] {
        let (state, reason, _) = job(&pool, &id, kind).await;
        assert_eq!(
            (state.as_str(), reason.as_deref()),
            ("closed", Some("the payment was returned"))
        );
    }
    clear(&pool, &id).await;
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_parcel_of_an_unpaid_order_is_mailed_only_once_it_is_paid() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = mailing(&pool).await;
    let owner = user();
    let id = ordered(&k, &owner, None).await;
    answer(
        &k,
        &id,
        Ok(Order {
            paid_at: None,
            ..paid_order(&id, &uid(&owner))
        }),
    );
    record(&k, &id, ShipmentStatus::Shipped, "", "k1").await.unwrap();
    record(&k, &id, ShipmentStatus::Delivered, "", "k2").await.unwrap();
    drain(&k).await;
    assert_eq!(job(&pool, &id, "shipped").await, is("pending", "the order is not paid"));
    age(&pool, &id, 25).await;
    make_due(&pool, &id).await;
    drain(&k).await;
    assert_eq!(job(&pool, &id, "delivered").await.0, "closed");
    assert!(kinds(&pool, &id).await.is_empty());
    clear(&pool, &id).await;
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_waits_for_store_however_long_and_holds_up_no_other() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = mailing(&pool).await;
    let owner = user();
    let id = ordered(&k, &owner, None).await;
    let fine = ordered(&k, &owner, None).await;
    mark_paid(&k, &id, &owner).await;
    mark_paid(&k, &fine, &owner).await;
    answer(&k, &id, Err(Error::unavailable("store is away")));
    drain(&k).await;
    assert_eq!(job(&pool, &id, "paid").await, is("pending", "store is away"));
    assert_eq!(kinds(&pool, &fine).await, ["order-paid"]);

    age(&pool, &id, 24 * 30).await;
    for (found, reason) in [
        (Some(Error::not_found("unknown method")), "unknown method"),
        (Some(Error::new(Status::Invalid, "refused")), "refused"),
        (None, "store knows no such order"),
    ] {
        match found {
            Some(e) => answer(&k, &id, Err(e)),
            None => drop(k.orders.found.lock().unwrap().remove(&id)),
        }
        make_due(&pool, &id).await;
        drain(&k).await;
        assert_eq!(job(&pool, &id, "paid").await, is("pending", reason));
    }
    let pause: f64 = sqlx::query_scalar(
        "SELECT extract(epoch FROM next_attempt_at - now())::float8 FROM shipping.order_mail_jobs WHERE order_id = $1",
    )
    .bind(&id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(
        (800.0..=900.0).contains(&pause),
        "an old job is tried every 15 minutes, not in {pause} s"
    );

    answer(&k, &id, Ok(paid_order(&id, &uid(&owner))));
    make_due(&pool, &id).await;
    drain(&k).await;
    assert_eq!(kinds(&pool, &id).await, ["order-paid"]);
    clear(&pool, &id).await;
    clear(&pool, &fine).await;
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_waits_a_day_for_the_email() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = mailing(&pool).await;
    let owner = user();
    let (late, never) = (order(&k, &owner), order(&k, &owner));
    for id in [&late, &never] {
        answer(&k, id, Ok(paid_order(id, &uid(&owner))));
        mark_paid(&k, id, &owner).await;
        age(&pool, id, 23).await;
    }
    drain(&k).await;
    for id in [&late, &never] {
        assert_eq!(job(&pool, id, "paid").await, is("pending", "the order has no email"));
        age(&pool, id, 25).await;
        make_due(&pool, id).await;
    }
    set(&k, &owner, &late, Some("pl")).await.unwrap();
    drain(&k).await;
    assert_eq!(kinds(&pool, &late).await, ["order-paid"]);
    assert_eq!(job(&pool, &never, "paid").await.0, "closed");
    assert!(kinds(&pool, &never).await.is_empty());
    clear(&pool, &late).await;
    clear(&pool, &never).await;
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_workers_send_one_mail_and_a_lost_lease_sends_none() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = mailing(&pool).await;
    let settings = k.svc.order_mail.get().unwrap();
    let owner = user();
    let id = ordered(&k, &owner, None).await;
    mark_paid(&k, &id, &owner).await;

    let mut leases: Vec<ClaimedMail> = Vec::new();
    for _ in 0..2 {
        make_due(&pool, &id).await;
        while let Some(job) = k.svc.claim_mail::<ClaimedMail>(i32::MAX).await.unwrap() {
            leases.extend((job.order_id == id).then_some(job));
        }
    }
    let [old, new] = leases.as_slice() else {
        panic!("two leases of one job: {leases:?}")
    };
    let (a, b) = tokio::join!(k.svc.run_mail(settings, old), k.svc.run_mail(settings, new));
    assert_eq!((a.unwrap(), b.unwrap()), (Outcome::Lost, Outcome::Sent));
    assert_eq!(k.svc.run_mail(settings, new).await.unwrap(), Outcome::Lost);
    assert_eq!(kinds(&pool, &id).await, ["order-paid"]);
    clear(&pool, &id).await;
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_user_deleted_while_the_mail_is_written_gets_none() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = mailing(&pool).await;
    let owner = user();
    let id = ordered(&k, &owner, None).await;
    mark_paid(&k, &id, &owner).await;

    let mut deletion = pool.begin().await.unwrap();
    projection::plant_purged_user(&mut deletion, &uid(&owner))
        .await
        .unwrap();
    let svc = k.svc.clone();
    let worker = tokio::spawn(async move { svc.drain_mails::<ClaimedMail>(usize::MAX).await });
    wait_parked(&pool, &owner, 1, || worker.is_finished()).await;
    deletion.commit().await.unwrap();
    worker.await.unwrap().unwrap();

    let (state, reason, _) = job(&pool, &id, "paid").await;
    assert_eq!(
        (state.as_str(), reason.as_deref()),
        ("closed", Some("the user is deleted"))
    );
    assert!(kinds(&pool, &id).await.is_empty());
    clear(&pool, &id).await;
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_hourly_limit_holds_for_every_replica_and_drops_nothing() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let (a, b) = (limited(&pool, 2).await, limited(&pool, 2).await);
    new_hour(&pool).await;
    let owner = user();
    let mut ids = Vec::new();
    for _ in 0..5 {
        let id = ordered(&a, &owner, None).await;
        answer(&b, &id, Ok(paid_order(&id, &uid(&owner))));
        mark_paid(&a, &id, &owner).await;
        ids.push(id);
    }
    let sent = async || {
        let mut n = 0;
        for id in &ids {
            n += mails(&pool, id).await.len();
        }
        n
    };
    for total in [2, 4, 5] {
        let (x, y) = tokio::join!(
            a.svc.drain_mails::<ClaimedMail>(usize::MAX),
            b.svc.drain_mails::<ClaimedMail>(usize::MAX)
        );
        x.unwrap();
        y.unwrap();
        assert_eq!(sent().await, total);
        for id in &ids {
            assert_ne!(job(&pool, id, "paid").await.0, "closed");
            make_due(&pool, id).await;
        }
        if total < 5 {
            drain(&a).await;
            assert_eq!(sent().await, total, "a full hour sends no more");
        }
        new_hour(&pool).await;
    }
    for id in ids {
        clear(&pool, &id).await;
    }
    drop_database(&shared, database, pool).await;
}
