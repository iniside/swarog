use opsapi::Status;
use shippingapi::{ShipmentStatus, SOURCE_ERP};
use testdb::test_pool;

use crate::tests::{
    cleanup, drop_database, events, kit, mark_paid, mark_refunded, own_database, record, shipment, stored, user, uuid,
    Kit, DB_LOCK,
};
use crate::FULFILLER;

async fn records(k: &Kit, order_id: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM shipping.status_records WHERE order_id = $1")
        .bind(order_id)
        .fetch_one(&k.pool)
        .await
        .unwrap()
}

async fn job(k: &Kit, order_id: &str) -> Option<(String, String, i32)> {
    sqlx::query_as("SELECT id, state, attempts FROM shipping.fulfil_jobs WHERE order_id = $1")
        .bind(order_id)
        .fetch_optional(&k.pool)
        .await
        .unwrap()
}

async fn make_due(k: &Kit, order_id: &str) {
    sqlx::query("UPDATE shipping.fulfil_jobs SET next_attempt_at = now() WHERE order_id = $1")
        .bind(order_id)
        .execute(&k.pool)
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn status_moves_only_forward() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let k = kit(&pool).await;
    let id = shipment(&k, &user()).await;

    for (status, key) in [(ShipmentStatus::Delivered, "a"), (ShipmentStatus::Awaiting, "b")] {
        let e = record(&k, &id, status, "", key).await.unwrap_err();
        assert_eq!(e.status, Status::Conflict);
    }
    record(&k, &id, ShipmentStatus::Shipped, "T-1", "c").await.unwrap();
    for (status, key) in [(ShipmentStatus::Awaiting, "d"), (ShipmentStatus::Cancelled, "e")] {
        let e = record(&k, &id, status, "", key).await.unwrap_err();
        assert_eq!(e.status, Status::Conflict);
    }
    record(&k, &id, ShipmentStatus::Delivered, "", "f").await.unwrap();
    for (status, key) in [(ShipmentStatus::Shipped, "g"), (ShipmentStatus::Cancelled, "h")] {
        let e = record(&k, &id, status, "", key).await.unwrap_err();
        assert_eq!(e.status, Status::Conflict);
    }
    assert_eq!(stored(&pool, &id).await, Some(("delivered".into(), "T-1".into())));
    assert_eq!(events(&pool, &id).await, 3);
    assert_eq!(records(&k, &id).await, 2);

    let e = record(&k, &uuid(), ShipmentStatus::Shipped, "", "x").await.unwrap_err();
    assert_eq!(e.status, Status::NotFound);
    for (source, key, tracking) in [
        ("courier", "k", String::new()),
        (SOURCE_ERP, "", String::new()),
        (SOURCE_ERP, "k", "t".repeat(shippingapi::MAX_TRACKING_BYTES + 1)),
    ] {
        let e = k
            .shipments
            .record_status(id.clone(), ShipmentStatus::Shipped, tracking, source.into(), key.into())
            .await
            .unwrap_err();
        assert_eq!(e.status, Status::Invalid);
    }

    let cancelled = shipment(&k, &user()).await;
    record(&k, &cancelled, ShipmentStatus::Cancelled, "", "a")
        .await
        .unwrap();
    let e = record(&k, &cancelled, ShipmentStatus::Shipped, "", "b")
        .await
        .unwrap_err();
    assert_eq!(e.status, Status::Conflict);
    assert_eq!(job(&k, &cancelled).await, None);
    cleanup(&pool, &id).await;
    cleanup(&pool, &cancelled).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replayed_record_status_is_a_no_op() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let id = shipment(&k, &user()).await;

    record(&k, &id, ShipmentStatus::Shipped, "T-1", "k1").await.unwrap();
    record(&k, &id, ShipmentStatus::Shipped, "T-1", "k1").await.unwrap();
    assert_eq!(events(&pool, &id).await, 2);
    assert_eq!(records(&k, &id).await, 1);

    let e = record(&k, &id, ShipmentStatus::Shipped, "T-2", "k1").await.unwrap_err();
    assert_eq!(e.status, Status::Conflict);
    let e = record(&k, &id, ShipmentStatus::Delivered, "T-1", "k1")
        .await
        .unwrap_err();
    assert_eq!(e.status, Status::Conflict);
    for tracking in ["T-1", ""] {
        let e = record(&k, &id, ShipmentStatus::Shipped, tracking, "k2")
            .await
            .unwrap_err();
        assert_eq!(e.status, Status::Conflict);
    }

    record(&k, &id, ShipmentStatus::Shipped, "T-2", "k3").await.unwrap();
    assert_eq!(stored(&pool, &id).await, Some(("shipped".into(), "T-2".into())));
    assert_eq!(events(&pool, &id).await, 2);
    assert_eq!(records(&k, &id).await, 2);

    let other = shipment(&k, &user()).await;
    record(&k, &other, ShipmentStatus::Shipped, "", "k1").await.unwrap();
    assert_eq!(stored(&pool, &other).await, Some(("shipped".into(), String::new())));
    cleanup(&pool, &id).await;
    cleanup(&pool, &other).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refund_cancels_an_awaiting_shipment_and_leaves_a_shipped_one() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let awaiting = shipment(&k, &owner).await;
    let shipped = shipment(&k, &owner).await;
    for id in [&awaiting, &shipped] {
        mark_paid(&k, id, &owner).await;
    }
    record(&k, &shipped, ShipmentStatus::Shipped, "T-1", "k1")
        .await
        .unwrap();

    for _ in 0..2 {
        mark_refunded(&k, &awaiting).await;
        mark_refunded(&k, &shipped).await;
    }
    assert_eq!(
        stored(&pool, &awaiting).await,
        Some(("cancelled".into(), String::new()))
    );
    assert_eq!(events(&pool, &awaiting).await, 2);
    assert_eq!(stored(&pool, &shipped).await, Some(("shipped".into(), "T-1".into())));
    assert_eq!(events(&pool, &shipped).await, 2);

    let e = record(&k, &awaiting, ShipmentStatus::Shipped, "", "k2")
        .await
        .unwrap_err();
    assert_eq!(e.status, Status::Conflict);
    cleanup(&pool, &awaiting).await;
    cleanup(&pool, &shipped).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crash_between_delivered_and_the_store_call_still_reports_once() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    k.svc.drain_fulfil_jobs(usize::MAX).await.unwrap();
    let before_call = shipment(&k, &user()).await;
    record(&k, &before_call, ShipmentStatus::Shipped, "", "k1")
        .await
        .unwrap();
    record(&k, &before_call, ShipmentStatus::Delivered, "", "k2")
        .await
        .unwrap();
    assert!(k.fulfil.calls_for(&before_call).is_empty());
    let (job_id, state, _) = job(&k, &before_call).await.unwrap();
    assert_eq!(state, "pending");

    let claimed = k.svc.claim_fulfil_job().await.unwrap().unwrap();
    assert_eq!(claimed.order_id, before_call);
    drop(claimed);
    assert_eq!(k.svc.drain_fulfil_jobs(64).await.unwrap(), 0);
    make_due(&k, &before_call).await;

    let restarted = kit(&pool).await;
    restarted.svc.drain_fulfil_jobs(64).await.unwrap();
    assert_eq!(
        restarted.fulfil.calls_for(&before_call),
        vec![(before_call.clone(), FULFILLER.to_string(), job_id.clone())]
    );
    assert_eq!(job(&k, &before_call).await.unwrap().1, "done");

    let after_call = shipment(&k, &user()).await;
    record(&k, &after_call, ShipmentStatus::Shipped, "", "k1")
        .await
        .unwrap();
    record(&k, &after_call, ShipmentStatus::Delivered, "", "k2")
        .await
        .unwrap();
    let claimed = k.svc.claim_fulfil_job().await.unwrap().unwrap();
    assert_eq!(claimed.order_id, after_call);
    k.svc.report_job(&claimed).await.unwrap();
    make_due(&k, &after_call).await;
    k.svc.drain_fulfil_jobs(64).await.unwrap();
    k.svc.drain_fulfil_jobs(64).await.unwrap();

    let calls = k.fulfil.calls_for(&after_call);
    assert_eq!(calls.len(), 2);
    assert!(calls.iter().all(|c| c.2 == claimed.id));
    assert_eq!(k.fulfil.fulfilled.lock().unwrap().get(&after_call), Some(&claimed.id));
    assert_eq!(job(&k, &after_call).await.unwrap().1, "done");
    assert!(restarted.fulfil.calls_for(&before_call).len() == 1);
    cleanup(&pool, &before_call).await;
    cleanup(&pool, &after_call).await;
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_fulfil_worker_retries_an_unavailable_store_and_parks_a_refusal() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let mut ids = Vec::new();
    for answer in [Status::Unavailable, Status::Conflict] {
        let id = shipment(&k, &user()).await;
        k.fulfil.answer.lock().unwrap().insert(id.clone(), answer);
        record(&k, &id, ShipmentStatus::Shipped, "", "k1").await.unwrap();
        record(&k, &id, ShipmentStatus::Delivered, "", "k2").await.unwrap();
        ids.push(id);
    }
    k.svc.drain_fulfil_jobs(64).await.unwrap();
    let (_, state, attempts) = job(&k, &ids[0]).await.unwrap();
    assert_eq!((state.as_str(), attempts), ("pending", 1));
    assert_eq!(job(&k, &ids[1]).await.unwrap().1, "parked");

    k.fulfil.answer.lock().unwrap().clear();
    make_due(&k, &ids[0]).await;
    make_due(&k, &ids[1]).await;
    k.svc.drain_fulfil_jobs(64).await.unwrap();
    assert_eq!(job(&k, &ids[0]).await.unwrap().1, "done");
    assert_eq!(job(&k, &ids[1]).await.unwrap().1, "parked");
    assert_eq!(k.fulfil.calls_for(&ids[1]).len(), 1);
    for id in &ids {
        cleanup(&pool, id).await;
    }
    drop_database(&shared, database, pool).await;
}
