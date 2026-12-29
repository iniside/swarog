//! The delivery the carrier tells of: recorded once, whoever was first, and only when it is the order's.

use std::sync::Arc;

use opsapi::{Error, Status};
use shippingapi::{ShipmentStatus, SOURCE_ADMIN, SOURCE_CARRIER, SOURCE_ERP};
use sqlx::PgPool;
use testdb::test_pool;

use crate::carrier::ParcelState::{self, *};
use crate::order_mail::OrderMail;
use crate::order_mail_tests::SHOP;
use crate::parcel_worker::Due;
use crate::parcel_worker_tests::{
    asking, delete_user, drain, going, make_due, pretending, row, shipped, Desk, Row, DESK,
};
use crate::parcels::{ClaimedParcel, Stored};
use crate::parcels_tests::{answer, event, lease, parcels, store};
use crate::service::lock_user;
use crate::tests::*;
use crate::Service;

/// [`asking`] with order mail turned on.
fn mailing(k: &Kit, desk: &Arc<Desk>) -> Arc<Service> {
    let svc = asking(k, desk);
    let shop = url::Url::parse(SHOP).unwrap();
    svc.order_mail.set(OrderMail { shop, per_hour: 100 }).unwrap();
    svc
}

async fn claimed(svc: &Service) -> ClaimedParcel {
    match svc.claim_parcel(DESK).await.unwrap() {
        Due::Ask(parcel) => parcel,
        other => panic!("no parcel is due: {other:?}"),
    }
}

/// What a delivery leaves behind.
#[derive(Debug, PartialEq, Eq, sqlx::FromRow)]
struct Left {
    status: String,
    /// Who recorded the delivery.
    sources: Vec<String>,
    mails: i64,
    reports: i64,
}

async fn left(pool: &PgPool, order_id: &str) -> Left {
    sqlx::query_as(
        "SELECT s.status, \
                ARRAY(SELECT r.source FROM shipping.status_records r \
                       WHERE r.order_id = s.order_id AND r.status = 'delivered') AS sources, \
                (SELECT count(*) FROM shipping.order_mail_jobs j \
                  WHERE j.order_id = s.order_id AND j.kind = 'delivered') AS mails, \
                (SELECT count(*) FROM shipping.fulfil_jobs j WHERE j.order_id = s.order_id) AS reports \
           FROM shipping.shipments s WHERE s.order_id = $1",
    )
    .bind(order_id)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// One delivery of a shipped order with one mail and one report, and one event for each of its three states.
async fn assert_delivered_once(pool: &PgPool, order_id: &str, source: &str) {
    let once = Left {
        status: "delivered".into(),
        sources: vec![source.into()],
        mails: 1,
        reports: 1,
    };
    assert_eq!(left(pool, order_id).await, once);
    assert_eq!(events(pool, order_id).await, 3);
}

async fn assert_not_delivered(pool: &PgPool, order_id: &str) {
    let none = Left {
        status: "shipped".into(),
        sources: Vec::new(),
        mails: 0,
        reports: 0,
    };
    assert_eq!(left(pool, order_id).await, none);
    assert_eq!(events(pool, order_id).await, 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_delivery_the_carrier_tells_of_is_recorded_and_reported_once() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let desk = Desk::new();
    let svc = mailing(&k, &desk);
    desk.tells("T", InTransit);
    let id = shipped(&k, &svc, "T").await;
    drain(&svc).await;
    assert_not_delivered(&pool, &id).await;

    desk.tells("T", Delivered);
    for _ in 0..2 {
        make_due(&pool).await;
        drain(&svc).await;
        k.svc.drain_fulfil_jobs(64).await.unwrap();
        assert_delivered_once(&pool, &id, SOURCE_CARRIER).await;
        assert_eq!(k.fulfil.calls_for(&id).len(), 1);
    }
    assert_eq!(stored(&pool, &id).await, Some(("delivered".into(), "T".into())));
    drop_database(&shared, database, pool).await;
}

/// Sends the carrier's answer and `(status, tracking, source)` of somebody else to wait for the user's lock, in the
/// order asked for, and answers what the somebody heard.
async fn at_once(
    k: &Kit,
    svc: &Arc<Service>,
    carrier_first: bool,
    other: (ShipmentStatus, &str, &str),
) -> (String, Result<(), Error>) {
    let owner = user();
    let id = shipment(k, &owner).await;
    crate::parcels_tests::ship(svc, &id, "T").await;
    let parcel = claimed(svc).await;
    let mut gate = k.pool.begin().await.unwrap();
    lock_user(&mut gate, &uid(&owner)).await.unwrap();
    let carrier = || {
        let (svc, parcel) = (svc.clone(), parcel.clone());
        tokio::spawn(async move { svc.ask_carrier(&parcel).await })
    };
    let somebody = || {
        let (svc, id) = (svc.clone(), id.clone());
        let (status, tracking, source) = (other.0, other.1.to_owned(), other.2.to_owned());
        tokio::spawn(async move { svc.record_status(id, status, tracking, source, uuid()).await })
    };
    let (told, said) = if carrier_first {
        let told = carrier();
        wait_parked(&k.pool, &owner, 1, || told.is_finished()).await;
        (told, somebody())
    } else {
        let said = somebody();
        wait_parked(&k.pool, &owner, 1, || said.is_finished()).await;
        (carrier(), said)
    };
    wait_parked(&k.pool, &owner, 2, || told.is_finished() || said.is_finished()).await;
    gate.commit().await.unwrap();
    told.await.unwrap().unwrap();
    (id, said.await.unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn whoever_is_first_delivers_once() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let desk = Desk::new();
    desk.tells("T", Delivered);
    let svc = mailing(&k, &desk);
    for source in [SOURCE_ADMIN, SOURCE_ERP] {
        let delivery = (ShipmentStatus::Delivered, "", source);
        let (id, said) = at_once(&k, &svc, false, delivery).await;
        said.unwrap();
        assert_delivered_once(&pool, &id, source).await;

        let (id, said) = at_once(&k, &svc, true, delivery).await;
        assert_eq!(said.unwrap_err().status, Status::Conflict);
        assert_delivered_once(&pool, &id, SOURCE_CARRIER).await;
    }
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_number_corrected_beside_the_delivery_of_the_old_one() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let desk = Desk::new();
    desk.tells("T", Delivered);
    let svc = mailing(&k, &desk);
    for source in [SOURCE_ADMIN, SOURCE_ERP] {
        let correction = (ShipmentStatus::Shipped, "T-2", source);
        let (id, said) = at_once(&k, &svc, false, correction).await;
        said.unwrap();
        assert_not_delivered(&pool, &id).await;
        assert_eq!(parcels(&pool, &id).await, [("T".into(), false), ("T-2".into(), true)]);
        // The new parcel is not of the next round.
        lease(&pool, &id).await;

        let (id, said) = at_once(&k, &svc, true, correction).await;
        assert_eq!(said.unwrap_err().status, Status::Conflict);
        assert_delivered_once(&pool, &id, SOURCE_CARRIER).await;
        assert_eq!(parcels(&pool, &id).await, [("T".into(), true)]);
    }
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_parcel_sent_back_a_refunded_order_and_a_foreign_parcel_deliver_nothing() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let svc = mailing(&k, &Desk::new());
    let kept = |state: ParcelState, believed| Stored::Kept {
        state: Some(state),
        believed,
    };

    let back = shipped(&k, &svc, "T").await;
    let way = answer(vec![event("back", 1, Returned), event("end", 2, Delivered)]);
    let parcel = claimed(&svc).await;
    assert_eq!(svc.keep_answer(&parcel, way).await.unwrap(), kept(Returned, true));

    let refunded = shipped(&k, &svc, "T").await;
    let parcel = claimed(&svc).await;
    mark_refunded(&k, &refunded).await;
    let end = answer(vec![event("end", 1, Delivered)]);
    assert_eq!(svc.keep_answer(&parcel, end).await.unwrap(), Stored::Closed);

    let foreign = shipped(&k, &svc, "T").await;
    let way = answer(vec![event("way", -25 * 3600, InTransit), event("end", 1, Delivered)]);
    let parcel = claimed(&svc).await;
    assert_eq!(svc.keep_answer(&parcel, way).await.unwrap(), kept(Delivered, false));

    svc.follow_parcels(&Default::default()).await.unwrap();
    for id in [&back, &refunded, &foreign] {
        assert_not_delivered(&pool, id).await;
        assert!(!row(&pool, id).await.asked);
    }
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_delivery_that_cannot_be_recorded_is_not_stored_and_is_asked_about_again() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let desk = Desk::new();
    desk.tells("T", Delivered);
    let svc = mailing(&k, &desk);
    let id = shipped(&k, &svc, "T").await;
    sqlx::query("ALTER TABLE shipping.fulfil_jobs RENAME TO away")
        .execute(&pool)
        .await
        .unwrap();
    drain(&svc).await;
    sqlx::query("ALTER TABLE shipping.away RENAME TO fulfil_jobs")
        .execute(&pool)
        .await
        .unwrap();
    assert_not_delivered(&pool, &id).await;
    let failed = Row {
        state: None,
        last_error: Some("shipping: database error".into()),
        attempts: 1,
        asked: true,
        gave_up: false,
    };
    assert_eq!(row(&pool, &id).await, failed);
    make_due(&pool).await;
    drain(&svc).await;
    assert_delivered_once(&pool, &id, SOURCE_CARRIER).await;
    let ended = Row {
        asked: false,
        ..going(Delivered)
    };
    assert_eq!(row(&pool, &id).await, ended);
    drop_database(&shared, database, pool).await;
}

/// `store` alone is what a process of an older version does with an answer.
#[tokio::test(flavor = "multi_thread")]
async fn deliveries_stored_and_not_recorded_are_recorded_once_by_two_processes() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let desk = Desk::new();
    let (one, two) = (mailing(&k, &desk), mailing(&k, &desk));
    let fake = pretending(&k);
    let end = || vec![event("end", 1, Delivered)];
    let older = |svc: Arc<Service>, events| {
        let (k, pool) = (&k, &pool);
        async move {
            let id = shipped(k, &svc, "T").await;
            let parcel = lease(pool, &id).await;
            store(pool, &parcel, answer(events)).await;
            id
        }
    };
    let mut missed = Vec::new();
    for _ in 0..6 {
        missed.push(older(one.clone(), end()).await);
    }
    let foreign = older(one.clone(), vec![event("way", -25 * 3600, InTransit), end().remove(0)]).await;
    let back = older(one.clone(), vec![event("back", 1, Returned)]).await;
    let of_another_carrier = older(fake.clone(), end()).await;
    let refunded = older(one.clone(), end()).await;
    mark_refunded(&k, &refunded).await;
    let corrected = older(one.clone(), end()).await;
    // By a process without a carrier.
    record(&k, &corrected, ShipmentStatus::Shipped, "T-2", "plain")
        .await
        .unwrap();
    let doomed = user();
    let deleted = shipment(&k, &doomed).await;
    crate::parcels_tests::ship(&one, &deleted, "T").await;
    store(&pool, &lease(&pool, &deleted).await, answer(end())).await;
    delete_user(&pool, &uid(&doomed)).await;

    let pass = |svc: &Arc<Service>| {
        let svc = svc.clone();
        tokio::spawn(async move { svc.follow_parcels(&Default::default()).await })
    };
    let (a, b) = tokio::join!(pass(&one), pass(&two));
    a.unwrap().unwrap();
    b.unwrap().unwrap();
    for id in &missed {
        assert_delivered_once(&pool, id, SOURCE_CARRIER).await;
    }
    for id in [&foreign, &back, &of_another_carrier, &refunded, &corrected, &deleted] {
        assert_not_delivered(&pool, id).await;
    }
    drop_database(&shared, database, pool).await;
}
