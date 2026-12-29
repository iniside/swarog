//! What the owner of an order reads about its parcel. The service that answers has no carrier set: the parcel is told
//! as it was left.

use std::time::Duration;

use opsapi::{Identity, Status};
use shippingapi::{OrderParcel, OrderParcelEvent, ShipmentStatus};
use sqlx::PgPool;
use testdb::test_pool;

use crate::carrier::ParcelState::*;
use crate::carrier::{Answer, ParcelEvent, Tracked};
use crate::parcel_worker_tests::{asking, Desk, DESK};
use crate::parcels::{store_no_answer, Stored};
use crate::parcels_tests::{answer, event, lease, ship, store};
use crate::tests::*;

async fn parcel(k: &Kit, owner: &Identity, order_id: &str) -> Option<OrderParcel> {
    let read = k.delivery.get_my_shipment(owner.clone(), order_id.to_owned()).await;
    read.unwrap().parcel
}

/// `column` of the current parcel as an answer writes a time.
async fn time(pool: &PgPool, order_id: &str, column: &str) -> Option<String> {
    let sql = format!(
        "SELECT to_char({column} AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') \
           FROM shipping.parcels WHERE order_id = $1 AND replaced_at IS NULL"
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(order_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_order_without_a_parcel_is_answered_without_one() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let svc = asking(&k, &Desk::new());
    let owner = user();
    let id = shipment(&k, &owner).await;
    assert_eq!(parcel(&k, &owner, &id).await, None, "not shipped");
    ship(&svc, &id, "").await;
    assert_eq!(parcel(&k, &owner, &id).await, None, "no number");

    let plain = shipment(&k, &owner).await;
    record(&k, &plain, ShipmentStatus::Shipped, "T", "k").await.unwrap();
    let read = k.delivery.get_my_shipment(owner, plain).await.unwrap();
    assert_eq!((read.tracking.as_str(), &read.parcel), ("T", &None), "no carrier");
    assert!(serde_json::to_value(&read).unwrap().get("parcel").is_none());
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_owner_alone_reads_what_the_carrier_told_and_none_of_its_words() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let svc = asking(&k, &Desk::new());
    let owner = user();
    let id = shipment(&k, &owner).await;
    ship(&svc, &id, "T").await;
    let unanswered = OrderParcel {
        carrier: DESK.into(),
        number: "T".into(),
        state: None,
        estimated_at: None,
        answered_at: None,
        page_url: None,
        events: Vec::new(),
    };
    assert_eq!(parcel(&k, &owner, &id).await, Some(unanswered.clone()));

    let out = event("out", 20, OutForDelivery);
    let failed = ParcelEvent {
        key: "failed".into(),
        state: Some(AttemptFailed),
        place: String::new(),
        ..out.clone()
    };
    let told = Answer {
        parcel: Some(Tracked {
            estimate: Some(out.at + Duration::from_secs(3600)),
            page: Some("https://carrier.example/T".parse().unwrap()),
            events: vec![out, failed, event("odd", 30, None), event("accepted", 10, Accepted)],
        }),
        ask_again: Duration::from_secs(60),
    };
    store(&pool, &lease(&pool, &id).await, told).await;
    let read = parcel(&k, &owner, &id).await.unwrap();
    let times: Vec<String> = read.events.iter().map(|e| e.at.clone()).collect();
    let of = |state, place: &str, at: &String| OrderParcelEvent {
        state,
        place: place.into(),
        at: at.clone(),
    };
    let known = OrderParcel {
        state: Some(AttemptFailed),
        estimated_at: time(&pool, &id, "estimated_at").await,
        answered_at: time(&pool, &id, "answered_at").await,
        page_url: Some("https://carrier.example/T".into()),
        // Of one moment the one told later is the newer.
        events: vec![
            of(AttemptFailed, "", &times[0]),
            of(OutForDelivery, "Łódź", &times[1]),
            of(Accepted, "Łódź", &times[2]),
        ],
        ..unanswered
    };
    assert_eq!(read, known);
    assert!(known.estimated_at.is_some() && known.answered_at.is_some());
    assert!(
        times[0] == times[1] && times[1] > times[2] && times[2].ends_with('Z'),
        "{times:?}"
    );
    assert!(!serde_json::to_string(&read).unwrap().contains("word of"));

    // A carrier that went away and one given up: the last state with the time it was told, and no error.
    let mut conn = pool.acquire().await.unwrap();
    store_no_answer(&mut conn, &lease(&pool, &id).await, "the desk is away")
        .await
        .unwrap();
    drop(conn);
    sqlx::query("UPDATE shipping.parcels SET gave_up_at = now(), next_ask_at = NULL WHERE order_id = $1")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(parcel(&k, &owner, &id).await, Some(known));

    let e = k.delivery.get_my_shipment(user(), id).await.unwrap_err();
    assert_eq!(e.status, Status::NotFound);
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_foreign_parcel_and_that_of_an_old_number_are_not_told() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let svc = asking(&k, &Desk::new());
    let owner = user();
    let id = shipment(&k, &owner).await;
    ship(&svc, &id, "T-1").await;
    let old = answer(vec![event("old", 1, InTransit)]);
    store(&pool, &lease(&pool, &id).await, old).await;

    ship(&svc, &id, "T-2").await;
    let corrected = parcel(&k, &owner, &id).await.unwrap();
    assert_eq!((corrected.number.as_str(), corrected.state), ("T-2", None));
    assert_eq!(corrected.events, []);

    let way = answer(vec![event("early", -48 * 3600, Accepted), event("end", 1, Delivered)]);
    let foreign = Stored::Kept {
        state: Some(Delivered),
        believed: false,
    };
    assert_eq!(store(&pool, &lease(&pool, &id).await, way).await, foreign);
    assert_eq!(parcel(&k, &owner, &id).await, None);

    // A process without a carrier corrects the number and leaves the parcel of the old one unreplaced.
    ship(&svc, &id, "T-3").await;
    assert!(parcel(&k, &owner, &id).await.is_some());
    record(&k, &id, ShipmentStatus::Shipped, "T-4", "plain").await.unwrap();
    assert_eq!(parcel(&k, &owner, &id).await, None);
    drop_database(&shared, database, pool).await;
}
