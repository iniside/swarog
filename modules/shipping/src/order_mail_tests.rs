use opsapi::{Identity, Status};
use shippingapi::ShipmentStatus;
use sqlx::PgPool;
use storeevents::{OrderPaid, OrderRefunded, RefundReason};
use testdb::test_pool;

use crate::order_mail::{parse_mails_per_hour, parse_shop_base_url, ClaimedMail, OrderMail, SHOP_BASE_URL_ENV};
use crate::projection;
use crate::tests::*;

pub(crate) const SHOP: &str = "https://shop.example/kovan/";

/// A module whose order mail is turned on.
pub(crate) async fn mailing(pool: &PgPool) -> Kit {
    limited(pool, i32::MAX).await
}

/// As [`mailing`], for a deployment that sends at most `per_hour` order mails in an hour.
pub(crate) async fn limited(pool: &PgPool, per_hour: i32) -> Kit {
    let k = kit(pool).await;
    let shop = parse_shop_base_url(SHOP).unwrap().unwrap();
    k.svc.order_mail.set(OrderMail { shop, per_hour }).unwrap();
    k
}

/// The kinds queued for the order, in the order of the alphabet.
async fn queued(pool: &PgPool, order_id: &str) -> Vec<String> {
    sqlx::query_scalar("SELECT kind FROM shipping.order_mail_jobs WHERE order_id = $1 ORDER BY kind")
        .bind(order_id)
        .fetch_all(pool)
        .await
        .unwrap()
}

async fn users(pool: &PgPool, order_id: &str) -> Vec<String> {
    sqlx::query_scalar("SELECT DISTINCT user_id FROM shipping.order_mail_jobs WHERE order_id = $1")
        .bind(order_id)
        .fetch_all(pool)
        .await
        .unwrap()
}

async fn language(pool: &PgPool, order_id: &str) -> Option<String> {
    sqlx::query_scalar("SELECT language FROM shipping.order_languages WHERE order_id = $1")
        .bind(order_id)
        .fetch_optional(pool)
        .await
        .unwrap()
}

pub(crate) async fn reversed(k: &Kit, order_id: &str, reason: RefundReason) {
    let mut tx = k.pool.begin().await.unwrap();
    let e = OrderRefunded {
        order_id: order_id.into(),
        reason,
        lines: Vec::new(),
    };
    k.svc.on_order_refunded(&mut tx, &e).await.unwrap();
    tx.commit().await.unwrap();
}

pub(crate) async fn set(k: &Kit, who: &Identity, order_id: &str, language: Option<&str>) -> Result<(), opsapi::Error> {
    k.delivery
        .set_address(
            who.clone(),
            order_id.into(),
            address("Jan"),
            Some("jan@shop.example".into()),
            language.map(str::to_owned),
        )
        .await
        .map(|_| ())
}

pub(crate) async fn forget(pool: &PgPool, order_id: &str) {
    sqlx::query("DELETE FROM shipping.order_mail_jobs WHERE order_id = $1")
        .bind(order_id)
        .execute(pool)
        .await
        .unwrap();
    cleanup(pool, order_id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn each_change_queues_its_mail_once() {
    let Some(pool) = test_pool().await else { return };
    let k = mailing(&pool).await;
    let owner = user();
    let id = shipment(&k, &owner).await;
    assert!(queued(&pool, &id).await.is_empty(), "an address alone tells nothing");

    for _ in 0..2 {
        mark_paid(&k, &id, &owner).await;
        assert_eq!(queued(&pool, &id).await, ["paid"]);
    }
    record(&k, &id, ShipmentStatus::Shipped, "T-1", "k1").await.unwrap();
    assert_eq!(queued(&pool, &id).await, ["paid", "shipped"]);

    sqlx::query("DELETE FROM shipping.order_mail_jobs WHERE order_id = $1 AND kind = 'shipped'")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    record(&k, &id, ShipmentStatus::Shipped, "T-1", "k1").await.unwrap();
    record(&k, &id, ShipmentStatus::Shipped, "T-2", "k2").await.unwrap();
    assert_eq!(
        queued(&pool, &id).await,
        ["paid"],
        "neither a replay nor a corrected number is a shipping"
    );

    record(&k, &id, ShipmentStatus::Delivered, "", "k3").await.unwrap();
    for _ in 0..2 {
        reversed(&k, &id, RefundReason::Refund).await;
        assert_eq!(queued(&pool, &id).await, ["delivered", "paid", "refunded"]);
    }
    assert_eq!(users(&pool, &id).await, [uid(&owner)]);
    forget(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn paid_and_refunded_queue_both_mails_in_either_order_and_a_chargeback_none() {
    let Some(pool) = test_pool().await else { return };
    let k = mailing(&pool).await;
    let owner = user();

    let id = shipment(&k, &owner).await;
    reversed(&k, &id, RefundReason::Refund).await;
    assert_eq!(queued(&pool, &id).await, ["refunded"]);
    mark_paid(&k, &id, &owner).await;
    assert_eq!(queued(&pool, &id).await, ["paid", "refunded"]);
    assert_eq!(users(&pool, &id).await, [uid(&owner)]);

    let charged_back = shipment(&k, &owner).await;
    mark_paid(&k, &charged_back, &owner).await;
    reversed(&k, &charged_back, RefundReason::Chargeback).await;
    assert_eq!(queued(&pool, &charged_back).await, ["paid"]);

    let without_shipment = order(&k, &owner);
    mark_paid(&k, &without_shipment, &owner).await;
    reversed(&k, &without_shipment, RefundReason::Refund).await;
    assert_eq!(
        queued(&pool, &without_shipment).await,
        ["paid"],
        "no address can follow, so the refund has nobody to write to"
    );
    for id in [id, charged_back, without_shipment] {
        forget(&pool, &id).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_that_rolls_back_or_is_refused_queues_nothing() {
    let Some(pool) = test_pool().await else { return };
    let k = mailing(&pool).await;
    let owner = user();
    let id = shipment(&k, &owner).await;
    let mut tx = pool.begin().await.unwrap();
    let e = OrderPaid {
        order_id: id.clone(),
        user_id: uid(&owner),
        currency: "PLN".into(),
        total: 100,
        lines: Vec::new(),
        delivery: None,
    };
    k.svc.on_order_paid(&mut tx, &e).await.unwrap();
    tx.rollback().await.unwrap();
    let refused = record(&k, &id, ShipmentStatus::Delivered, "", "k1").await.unwrap_err();
    assert_eq!(refused.status, Status::Conflict);
    record(&k, &id, ShipmentStatus::Cancelled, "", "k2").await.unwrap();
    assert!(queued(&pool, &id).await.is_empty());
    forget(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn without_the_shops_address_no_mail_is_queued() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = shipment(&k, &owner).await;
    mark_paid(&k, &id, &owner).await;
    record(&k, &id, ShipmentStatus::Shipped, "T-1", "k1").await.unwrap();
    record(&k, &id, ShipmentStatus::Delivered, "", "k2").await.unwrap();
    reversed(&k, &id, RefundReason::Refund).await;
    assert!(queued(&pool, &id).await.is_empty());
    forget(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_order_keeps_the_language_of_the_last_call() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = order(&k, &owner);
    for (given, kept) in [(Some("pl"), Some("pl")), (Some("en"), Some("en")), (None, None)] {
        set(&k, &owner, &id, given).await.unwrap();
        assert_eq!(language(&pool, &id).await.as_deref(), kept);
    }
    set(&k, &owner, &id, Some("pl")).await.unwrap();
    for bad in ["", " ", "PL", "pl-PL", "de"] {
        let e = set(&k, &owner, &id, Some(bad)).await.unwrap_err();
        assert_eq!(e.status, Status::Invalid, "{bad:?}");
    }
    assert_eq!(language(&pool, &id).await.as_deref(), Some("pl"));
    forget(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_purge_deletes_the_language_and_the_jobs_of_that_user_only() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let k = mailing(&pool).await;
    let (gone, kept) = (user(), user());
    let (id, other) = (order(&k, &gone), order(&k, &kept));
    let without_address = order(&k, &gone);
    for (who, order_id) in [(&gone, &id), (&kept, &other)] {
        set(&k, who, order_id, Some("pl")).await.unwrap();
        mark_paid(&k, order_id, who).await;
    }
    mark_paid(&k, &without_address, &gone).await;

    let mut tx = pool.begin().await.unwrap();
    projection::plant_purged_user(&mut tx, &uid(&gone)).await.unwrap();
    tx.commit().await.unwrap();
    fire(&k.svc, &pool, projection::PURGE_SCHEDULE_NAME).await;

    assert_eq!(language(&pool, &id).await, None);
    assert!(queued(&pool, &id).await.is_empty());
    assert!(queued(&pool, &without_address).await.is_empty());
    assert_eq!(language(&pool, &other).await.as_deref(), Some("pl"));
    assert_eq!(queued(&pool, &other).await, ["paid"]);
    for id in [id, other, without_address] {
        forget(&pool, &id).await;
    }
}

/// Every job due now, each leased once.
async fn claim_all(k: &Kit) -> Vec<ClaimedMail> {
    let mut claimed = Vec::new();
    while let Some(job) = k.svc.claim_mail::<ClaimedMail>(i32::MAX).await.unwrap() {
        claimed.push(job);
    }
    claimed
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_is_leased_to_one_worker_until_the_lease_ends() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let k = mailing(&pool).await;
    let owner = user();
    let id = order(&k, &owner);
    mark_paid(&k, &id, &owner).await;

    let (a, b) = tokio::join!(claim_all(&k), claim_all(&k));
    let mine: Vec<ClaimedMail> = a.into_iter().chain(b).filter(|j| j.order_id == id).collect();
    let first = ClaimedMail {
        order_id: id.clone(),
        kind: "paid".into(),
        user_id: uid(&owner),
        attempts: 1,
        generation: 1,
    };
    assert_eq!(mine, std::slice::from_ref(&first));

    sqlx::query("UPDATE shipping.order_mail_jobs SET next_attempt_at = now() WHERE order_id = $1")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    let again: Vec<ClaimedMail> = claim_all(&k).await.into_iter().filter(|j| j.order_id == id).collect();
    let second = ClaimedMail {
        attempts: 2,
        generation: 2,
        ..first
    };
    assert_eq!(again, [second]);

    sqlx::query("UPDATE shipping.order_mail_jobs SET state = 'closed', next_attempt_at = now() WHERE order_id = $1")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(claim_all(&k).await.iter().all(|j| j.order_id != id));
    forget(&pool, &id).await;
}

#[test]
fn the_hourly_limit_is_a_whole_number_from_one_or_the_default() {
    assert_eq!(parse_mails_per_hour(" ").unwrap(), 100);
    assert_eq!(parse_mails_per_hour(" 7 ").unwrap(), 7);
    for bad in ["0", "-1", "1.5", "many", "2147483648"] {
        let e = parse_mails_per_hour(bad).unwrap_err().to_string();
        assert!(e.contains("SHIPPING_SHOP_MAILS_PER_HOUR"), "{bad}: {e}");
    }
}

#[test]
fn the_shops_address_is_an_absolute_web_address_or_nothing() {
    for off in ["", "   "] {
        assert_eq!(parse_shop_base_url(off).unwrap(), None);
    }
    for good in [SHOP, "http://localhost:8080/kovan/", "https://shop.example"] {
        assert!(parse_shop_base_url(good).unwrap().is_some(), "{good}");
    }
    let too_long = format!("{SHOP}{}", "a".repeat(1024));
    for bad in [
        "shop.example",
        "/kovan/",
        "ftp://shop.example/",
        "mailto:jan@shop.example",
        "https://",
        "https://jan:secret@shop.example/",
        "https://shop.example/?a=1",
        "https://shop.example/#/orders",
        &too_long,
    ] {
        let e = parse_shop_base_url(bad).unwrap_err().to_string();
        assert!(e.contains(SHOP_BASE_URL_ENV) && !e.contains("secret"), "{bad}: {e}");
    }
}
