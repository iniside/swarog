use opsapi::{Identity, Status};
use shippingapi::{OrderShipment, ShipmentStatus};
use sqlx::PgPool;
use testdb::test_pool;

use crate::tests::*;

async fn read(k: &Kit, owner: &Identity, order_id: &str) -> OrderShipment {
    k.delivery
        .get_my_shipment(owner.clone(), order_id.to_string())
        .await
        .unwrap()
}

async fn refunded_at(pool: &PgPool, order_id: &str) -> String {
    sqlx::query_scalar(
        "SELECT to_char(refunded_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') \
           FROM shipping.order_facts WHERE order_id = $1",
    )
    .bind(order_id)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unpaid_order_with_an_address_is_answered_without_its_email() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = order(&k, &owner);
    k.delivery
        .set_address(
            owner.clone(),
            id.clone(),
            address("Jan"),
            Some("jan@example.com".into()),
            None,
            None,
            None,
        )
        .await
        .unwrap();

    let got = read(&k, &owner, &id).await;
    let wire = serde_json::to_string(&got).unwrap();
    assert!(!wire.contains("email") && !wire.contains("jan@example.com"), "{wire}");
    assert_eq!(
        got,
        OrderShipment {
            order_id: id.clone(),
            status: ShipmentStatus::Awaiting,
            tracking: String::new(),
            shipped_at: None,
            delivered_at: None,
            cancelled_at: None,
            address: address("Jan"),
            locker: None,
            parcel: None,
            present: None,
        }
    );
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_corrected_tracking_number_moves_no_time() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = shipment(&k, &owner).await;

    record(&k, &id, ShipmentStatus::Shipped, "T-1", "k1").await.unwrap();
    let shipped = read(&k, &owner, &id).await;
    assert_eq!(
        (shipped.status, shipped.tracking.as_str()),
        (ShipmentStatus::Shipped, "T-1")
    );
    assert!(shipped.shipped_at.is_some());
    assert_eq!((&shipped.delivered_at, &shipped.cancelled_at), (&None, &None));

    record(&k, &id, ShipmentStatus::Shipped, "T-2", "k2").await.unwrap();
    let corrected = read(&k, &owner, &id).await;
    assert_eq!(corrected.tracking, "T-2");
    assert_eq!(corrected.shipped_at, shipped.shipped_at);

    record(&k, &id, ShipmentStatus::Delivered, "", "k3").await.unwrap();
    let delivered = read(&k, &owner, &id).await;
    assert_eq!(delivered.status, ShipmentStatus::Delivered);
    assert_eq!(delivered.shipped_at, shipped.shipped_at);
    assert!(delivered.delivered_at.is_some());

    record(&k, &id, ShipmentStatus::Delivered, "T-3", "k4").await.unwrap();
    let again = read(&k, &owner, &id).await;
    assert_eq!(again.delivered_at, delivered.delivered_at);
    assert_eq!(again.cancelled_at, None);
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn shipped_without_a_tracking_number_has_its_time() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = shipment(&k, &owner).await;
    record(&k, &id, ShipmentStatus::Shipped, "", "k1").await.unwrap();

    let got = read(&k, &owner, &id).await;
    assert_eq!((got.status, got.tracking.as_str()), (ShipmentStatus::Shipped, ""));
    assert!(got.shipped_at.is_some());
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_by_a_refund_takes_the_time_of_the_refund() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = shipment(&k, &owner).await;
    mark_paid(&k, &id, &owner).await;
    mark_refunded(&k, &id).await;
    let refunded = refunded_at(&pool, &id).await;

    let got = read(&k, &owner, &id).await;
    assert_eq!(got.status, ShipmentStatus::Cancelled);
    assert_eq!(got.cancelled_at.as_ref(), Some(&refunded));
    assert_eq!(got.shipped_at, None);

    // A tracking correction writes the first 'cancelled' record, later than the refund.
    record(&k, &id, ShipmentStatus::Cancelled, "T-9", "k1").await.unwrap();
    assert_eq!(read(&k, &owner, &id).await.cancelled_at, Some(refunded));
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_cancel_keeps_its_time_through_a_later_refund() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = shipment(&k, &owner).await;
    record(&k, &id, ShipmentStatus::Cancelled, "", "k1").await.unwrap();
    let cancelled = read(&k, &owner, &id).await.cancelled_at;
    assert!(cancelled.is_some());

    mark_refunded(&k, &id).await;
    assert_ne!(Some(refunded_at(&pool, &id).await), cancelled);
    assert_eq!(read(&k, &owner, &id).await.cancelled_at, cancelled);
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refund_after_shipping_reports_no_cancel() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = shipment(&k, &owner).await;
    record(&k, &id, ShipmentStatus::Shipped, "T-1", "k1").await.unwrap();
    mark_refunded(&k, &id).await;

    let got = read(&k, &owner, &id).await;
    assert_eq!((got.status, got.cancelled_at), (ShipmentStatus::Shipped, None));
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_foreign_an_unknown_and_an_addressless_order_are_the_same_not_found() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = shipment(&k, &owner).await;
    let addressless = order(&k, &owner);
    mark_paid(&k, &addressless, &owner).await;
    let purged = shipment(&k, &owner).await;
    sqlx::query("DELETE FROM shipping.addresses WHERE order_id = $1")
        .bind(&purged)
        .execute(&pool)
        .await
        .unwrap();

    let mut refusals = Vec::new();
    for (who, order_id) in [
        (user(), id.clone()),
        (owner.clone(), uuid()),
        (owner.clone(), "not-an-id".to_string()),
        (owner.clone(), addressless),
        (owner.clone(), purged.clone()),
    ] {
        let e = k.delivery.get_my_shipment(who, order_id).await.unwrap_err();
        refusals.push((e.status, e.msg));
    }
    assert_eq!(refusals[0].0, Status::NotFound);
    assert!(refusals.iter().all(|r| *r == refusals[0]), "{refusals:?}");

    let e = k
        .delivery
        .get_my_shipment(Identity::none(), id.clone())
        .await
        .unwrap_err();
    assert_eq!(e.status, Status::Invalid);
    cleanup(&pool, &id).await;
    cleanup(&pool, &purged).await;
}
