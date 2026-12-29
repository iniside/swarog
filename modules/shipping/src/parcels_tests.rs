//! The parcel of an order: when it is made, and what becomes of each answer of the carrier.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use opsapi::Identity;
use shippingapi::{ShipmentStatus, SOURCE_ADMIN};
use sqlx::PgPool;
use testdb::test_pool;

use crate::carrier::ParcelState::*;
use crate::carrier::{Answer, Carrier, CarrierProvider, ParcelEvent, ParcelState, Tracked};
use crate::parcels::{make_parcel, store_answer, store_no_answer, ClaimedParcel, Stored};
use crate::projection::plant_purged_user;
use crate::tests::*;
use crate::Service;

const HOUR: i64 = 3600;

struct Named;

#[async_trait]
impl CarrierProvider for Named {
    fn name(&self) -> &str {
        "Test carrier"
    }

    fn takes_earlier_orders(&self) -> bool {
        true
    }

    async fn track(&self, _parcel_id: &str, _tracking: &str) -> anyhow::Result<Answer> {
        anyhow::bail!("nothing here asks the carrier")
    }
}

/// The service of the kit with a carrier set.
fn with_carrier(k: &Kit) -> Service {
    let mut svc = Service::new(k.pool.clone(), k.svc.bus.clone());
    svc.carrier = Carrier::new(Some(Arc::new(Named)));
    svc
}

pub(crate) async fn ship(svc: &Service, id: &str, tracking: &str) {
    let (id, tracking) = (id.to_owned(), tracking.to_owned());
    svc.record_status(id, ShipmentStatus::Shipped, tracking, SOURCE_ADMIN.into(), uuid())
        .await
        .unwrap();
}

/// A shipped order of `owner` and its parcel under a lease.
async fn shipped(k: &Kit, svc: &Service, owner: &Identity) -> (String, ClaimedParcel) {
    let id = shipment(k, owner).await;
    ship(svc, &id, "T-1").await;
    let parcel = lease(&k.pool, &id).await;
    (id, parcel)
}

pub(crate) async fn lease(pool: &PgPool, order_id: &str) -> ClaimedParcel {
    let (id, order_id, tracking, attempts, generation) = sqlx::query_as(
        "UPDATE shipping.parcels SET attempts = attempts + 1, generation = generation + 1, \
                next_ask_at = now() + interval '1 minute' \
          WHERE order_id = $1 AND next_ask_at IS NOT NULL RETURNING id, order_id, tracking, attempts, generation",
    )
    .bind(order_id)
    .fetch_one(pool)
    .await
    .unwrap();
    ClaimedParcel {
        id,
        order_id,
        tracking,
        attempts,
        generation,
    }
}

/// An event `seconds` from now.
pub(crate) fn event(key: &str, seconds: i64, state: impl Into<Option<ParcelState>>) -> ParcelEvent {
    let away = Duration::from_secs(seconds.unsigned_abs());
    let now = SystemTime::now();
    ParcelEvent {
        key: key.into(),
        at: if seconds < 0 { now - away } else { now + away },
        state: state.into(),
        word: format!("word of {key}"),
        place: "Łódź".into(),
    }
}

pub(crate) fn answer(events: Vec<ParcelEvent>) -> Answer {
    Answer {
        parcel: Some(Tracked {
            events,
            ..Tracked::default()
        }),
        ask_again: Duration::from_secs(60),
    }
}

pub(crate) async fn store(pool: &PgPool, parcel: &ClaimedParcel, answer: Answer) -> Stored {
    let mut tx = pool.begin().await.unwrap();
    let stored = store_answer(&mut tx, parcel, answer).await.unwrap();
    tx.commit().await.unwrap();
    stored
}

fn kept(state: impl Into<Option<ParcelState>>) -> Stored {
    Stored::Kept {
        state: state.into(),
        believed: true,
    }
}

/// The keys of a parcel's events as they were learned.
async fn keys(pool: &PgPool, parcel: &ClaimedParcel) -> Vec<String> {
    sqlx::query_scalar("SELECT event_key FROM shipping.parcel_events WHERE parcel_id = $1 ORDER BY seq")
        .bind(&parcel.id)
        .fetch_all(pool)
        .await
        .unwrap()
}

/// Whether the carrier is still asked about the parcel.
pub(crate) async fn asked(pool: &PgPool, parcel: &ClaimedParcel) -> bool {
    sqlx::query_scalar("SELECT next_ask_at IS NOT NULL FROM shipping.parcels WHERE id = $1")
        .bind(&parcel.id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The numbers of an order's parcels, the oldest first, each with whether it is the current one.
pub(crate) async fn parcels(pool: &PgPool, order_id: &str) -> Vec<(String, bool)> {
    sqlx::query_as("SELECT tracking, replaced_at IS NULL FROM shipping.parcels WHERE order_id = $1 ORDER BY created_at")
        .bind(order_id)
        .fetch_all(pool)
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shipped_order_with_a_number_has_one_current_parcel() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let svc = with_carrier(&k);
    let id = shipment(&k, &user()).await;
    ship(&svc, &id, "").await;
    assert_eq!(parcels(&pool, &id).await, []);
    // Every character that `trim` takes off, so that a number of them alone is none.
    let white: String = (0..=u32::from(char::MAX))
        .filter_map(char::from_u32)
        .filter(|c| c.is_whitespace())
        .collect();
    ship(&svc, &id, &white).await;
    assert_eq!(parcels(&pool, &id).await, []);
    ship(&svc, &id, "A").await;
    assert_eq!(parcels(&pool, &id).await, [("A".into(), true)]);
    let mut tx = pool.begin().await.unwrap();
    let again = make_parcel(&mut tx, &id, "Test carrier").await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(again, Some(lease(&pool, &id).await.id));

    // The first number again is a new parcel: what was learned before the correction does not come back.
    ship(&svc, &id, "B").await;
    ship(&svc, &id, "A").await;
    let all = [("A".into(), false), ("B".into(), false), ("A".into(), true)];
    assert_eq!(parcels(&pool, &id).await, all);

    // A number corrected with the delivery ends the parcel and starts none.
    let delivered = ShipmentStatus::Delivered;
    svc.record_status(id.clone(), delivered, "C".into(), SOURCE_ADMIN.into(), uuid())
        .await
        .unwrap();
    assert_eq!(parcels(&pool, &id).await.last(), Some(&("A".into(), false)));

    let plain = shipment(&k, &user()).await;
    record(&k, &plain, ShipmentStatus::Shipped, "A", "k").await.unwrap();
    assert_eq!(parcels(&pool, &plain).await, [], "no carrier is set");
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn repeated_late_and_unknown_events() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let svc = with_carrier(&k);
    let (_, parcel) = shipped(&k, &svc, &user()).await;

    assert_eq!(
        store(&pool, &parcel, answer(vec![event("odd", 5, None)])).await,
        kept(None)
    );
    let transit = event("transit", 20, InTransit);
    let twice = vec![transit.clone(), transit.clone()];
    assert_eq!(store(&pool, &parcel, answer(twice)).await, kept(InTransit));
    // The same key with another content is the event we have.
    let changed = ParcelEvent {
        state: Some(Returned),
        ..transit.clone()
    };
    assert_eq!(store(&pool, &parcel, answer(vec![changed])).await, kept(InTransit));
    let late = vec![event("accepted", 10, Accepted), event("newer odd", 30, None)];
    assert_eq!(store(&pool, &parcel, answer(late)).await, kept(InTransit));
    // Of one moment the one told later counts.
    let at = event("out", 40, OutForDelivery);
    let failed = ParcelEvent {
        key: "failed".into(),
        state: Some(AttemptFailed),
        ..at.clone()
    };
    assert_eq!(
        store(&pool, &parcel, answer(vec![at, failed])).await,
        kept(AttemptFailed)
    );
    assert_eq!(
        keys(&pool, &parcel).await,
        ["odd", "transit", "accepted", "newer odd", "out", "failed"]
    );
    assert!(asked(&pool, &parcel).await);
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_final_state_stays_and_ends_the_questions() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let svc = with_carrier(&k);
    for (end, other) in [(Delivered, Returned), (Returned, Delivered)] {
        let (_, parcel) = shipped(&k, &svc, &user()).await;
        let way = vec![
            event("end", 10, end),
            event("scan", 20, InTransit),
            event("other", 30, other),
        ];
        assert_eq!(store(&pool, &parcel, answer(way)).await, kept(end));
        assert!(!asked(&pool, &parcel).await);
        let more = answer(vec![event("more", 40, InTransit)]);
        assert_eq!(store(&pool, &parcel, more).await, Stored::Lost);
        store_no_answer(&mut pool.acquire().await.unwrap(), &parcel, "late")
            .await
            .unwrap();
        assert!(!asked(&pool, &parcel).await);
        assert_eq!(keys(&pool, &parcel).await.len(), 3);
    }
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_about_a_corrected_number_is_dropped() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let svc = Arc::new(with_carrier(&k));
    let owner = user();
    let delivered = || answer(vec![event("end", 1, Delivered)]);

    let (id, old) = shipped(&k, &svc, &owner).await;
    ship(&svc, &id, "T-2").await;
    assert_eq!(store(&pool, &old, delivered()).await, Stored::Lost);
    assert_eq!(keys(&pool, &old).await, [""; 0]);
    let new = lease(&pool, &id).await;
    assert_eq!(new.tracking, "T-2");

    // The correction comes while the answer is being stored: it waits, then replaces the parcel.
    let mut storing = pool.begin().await.unwrap();
    let moving = answer(vec![event("way", 1, InTransit)]);
    assert_eq!(store_answer(&mut storing, &new, moving).await.unwrap(), kept(InTransit));
    let correction = {
        let (svc, id) = (svc.clone(), id.clone());
        tokio::spawn(async move { ship(&svc, &id, "T-3").await })
    };
    wait_parked(&pool, &owner, 1, || correction.is_finished()).await;
    storing.commit().await.unwrap();
    correction.await.unwrap();
    assert_eq!(parcels(&pool, &id).await.last(), Some(&("T-3".into(), true)));

    // A process without a carrier corrects the number and leaves the parcel to the next answer.
    let left = lease(&pool, &id).await;
    record(&k, &id, ShipmentStatus::Shipped, "T-4", "plain").await.unwrap();
    assert_eq!(store(&pool, &left, delivered()).await, Stored::Closed);
    assert_eq!(parcels(&pool, &id).await.last(), Some(&("T-3".into(), false)));
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_event_long_before_the_shipment_is_of_another_parcel() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let svc = with_carrier(&k);
    let doubted = |state: Option<ParcelState>| Stored::Kept { state, believed: false };
    for (events, stored) in [
        (
            vec![event("a", -48 * HOUR, Registered), event("b", -23 * HOUR, Accepted)],
            kept(Accepted),
        ),
        (
            vec![event("a", -25 * HOUR, Accepted), event("b", 1, Delivered)],
            doubted(Some(Delivered)),
        ),
        (vec![event("a", -25 * HOUR, None)], doubted(None)),
    ] {
        let (_, parcel) = shipped(&k, &svc, &user()).await;
        assert_eq!(store(&pool, &parcel, answer(events)).await, stored);
        assert_eq!(asked(&pool, &parcel).await, stored == kept(Accepted));
        let marked: bool = sqlx::query_scalar("SELECT doubted_at IS NOT NULL FROM shipping.parcels WHERE id = $1")
            .bind(&parcel.id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(marked, stored != kept(Accepted));
    }
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_order_that_needs_no_answer_stores_none() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let svc = with_carrier(&k);
    let delivered = || answer(vec![event("end", 1, Delivered)]);

    let (by_hand, parcel) = shipped(&k, &svc, &user()).await;
    record(&k, &by_hand, ShipmentStatus::Delivered, "", "hand")
        .await
        .unwrap();
    let (refunded, given_back) = shipped(&k, &svc, &user()).await;
    mark_refunded(&k, &refunded).await;
    for parcel in [parcel, given_back] {
        assert_eq!(store(&pool, &parcel, delivered()).await, Stored::Closed);
        assert_eq!(keys(&pool, &parcel).await, [""; 0]);
        assert!(!asked(&pool, &parcel).await);
    }
    ship(&svc, &refunded, "T-2").await;
    assert_eq!(parcels(&pool, &refunded).await, [("T-1".into(), false)]);

    let doomed = user();
    let (_, parcel) = shipped(&k, &svc, &doomed).await;
    let later = shipment(&k, &doomed).await;
    let mut tx = pool.begin().await.unwrap();
    plant_purged_user(&mut tx, &uid(&doomed)).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(store(&pool, &parcel, delivered()).await, Stored::UserGone);
    assert!(!asked(&pool, &parcel).await);
    ship(&svc, &later, "T-1").await;
    assert_eq!(parcels(&pool, &later).await, []);
    drop_database(&shared, database, pool).await;
}

/// The order is shipped while its user is being deleted: it waits for the tombstone and makes no parcel.
#[tokio::test(flavor = "multi_thread")]
async fn a_shipment_behind_an_uncommitted_tombstone_gets_no_parcel() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let svc = with_carrier(&k);
    let doomed = user();
    let id = shipment(&k, &doomed).await;
    let mut purge = pool.begin().await.unwrap();
    plant_purged_user(&mut purge, &uid(&doomed)).await.unwrap();
    let shipping = {
        let id = id.clone();
        tokio::spawn(async move { ship(&svc, &id, "T-1").await })
    };
    wait_parked(&pool, &doomed, 1, || shipping.is_finished()).await;
    purge.commit().await.unwrap();
    shipping.await.unwrap();
    assert_eq!(stored(&pool, &id).await, Some(("shipped".into(), "T-1".into())));
    assert_eq!(parcels(&pool, &id).await, []);
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_question_without_a_useful_answer_keeps_what_is_known() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let svc = with_carrier(&k);
    let (id, first) = shipped(&k, &svc, &user()).await;
    let estimate = SystemTime::now() + Duration::from_secs(86_400);
    let told = Answer {
        parcel: Some(Tracked {
            estimate: Some(estimate),
            page: Some("https://carrier.example/T-1".parse().unwrap()),
            events: vec![event("way", 1, InTransit)],
        }),
        ask_again: Duration::from_secs(600),
    };
    assert_eq!(store(&pool, &first, told).await, kept(InTransit));
    let parcel = lease(&pool, &id).await;
    assert_eq!(parcel.attempts, 1, "an answer starts the count again");

    let row = || async {
        sqlx::query_as::<_, (Option<String>, bool, bool, Option<bool>, Option<String>, bool)>(
            "SELECT state, page_url IS NOT NULL, estimated_at > now() + interval '23 hours', number_known, last_error, \
                    next_ask_at BETWEEN now() + interval '1 second' AND now() + interval '601 seconds' \
               FROM shipping.parcels WHERE id = $1",
        )
        .bind(&parcel.id)
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let mut conn = pool.acquire().await.unwrap();
    // The lease of the first question is over.
    store_no_answer(&mut conn, &first, "stale").await.unwrap();
    assert_eq!(
        store(&pool, &first, answer(vec![event("stale", 2, Delivered)])).await,
        Stored::Lost
    );
    let retried = ClaimedParcel {
        attempts: 3,
        ..parcel.clone()
    };
    store_no_answer(&mut conn, &retried, "away").await.unwrap();
    let in_transit = Some("in_transit".to_owned());
    let away = Some("away".to_owned());
    assert_eq!(row().await, (in_transit.clone(), true, true, Some(true), away, true));

    let unknown = Answer {
        parcel: None,
        ask_again: Duration::from_secs(600),
    };
    assert_eq!(store(&pool, &parcel, unknown).await, kept(InTransit));
    assert_eq!(row().await, (in_transit, true, true, Some(false), None, true));
    drop(conn);
    drop_database(&shared, database, pool).await;
}
