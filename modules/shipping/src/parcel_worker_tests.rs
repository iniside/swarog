//! The worker that asks the carrier about parcels. It claims every due parcel, so each test has its own database.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use lifecycle::{Context, Module};
use shippingapi::ShipmentStatus;
use sqlx::PgPool;
use testdb::test_pool;
use tokio::sync::Semaphore;

use crate::carrier::ParcelState::{self, *};
use crate::carrier::{Answer, Carrier, CarrierProvider};
use crate::carrier_fake::{Click, Clicked};
use crate::parcel_worker::Due;
use crate::parcels::store_answer;
use crate::parcels_tests::{answer, event, parcels, ship};
use crate::projection::{plant_purged_user, PURGE_SCHEDULE_NAME};
use crate::tests::*;
use crate::{Service, ShippingModule};

pub(crate) const DESK: &str = "Desk";

/// Tells the state set for a number and is away for the others. While `doors` is closed a question waits.
pub(crate) struct Desk {
    states: Mutex<HashMap<String, ParcelState>>,
    asked: Mutex<Vec<String>>,
    doors: Semaphore,
}

impl Desk {
    pub(crate) fn new() -> Arc<Desk> {
        Arc::new(Desk {
            states: Mutex::default(),
            asked: Mutex::default(),
            doors: Semaphore::new(1000),
        })
    }

    fn closed() -> Arc<Desk> {
        let desk = Desk::new();
        desk.doors.forget_permits(1000);
        desk
    }

    pub(crate) fn tells(&self, tracking: &str, state: ParcelState) {
        self.states.lock().unwrap().insert(tracking.into(), state);
    }

    /// The numbers asked about since the last look, sorted.
    fn asked(&self) -> Vec<String> {
        let mut asked = std::mem::take(&mut *self.asked.lock().unwrap());
        asked.sort();
        asked
    }

    async fn wait_asked(&self, count: usize) {
        let all = async {
            while self.asked.lock().unwrap().len() < count {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(30), all)
            .await
            .expect("the carrier was not asked");
    }
}

#[async_trait]
impl CarrierProvider for Desk {
    fn name(&self) -> &str {
        DESK
    }

    fn takes_earlier_orders(&self) -> bool {
        true
    }

    async fn track(&self, _parcel_id: &str, tracking: &str) -> anyhow::Result<Answer> {
        let state = self.states.lock().unwrap().get(tracking).copied();
        self.asked.lock().unwrap().push(tracking.to_owned());
        self.doors.acquire().await?.forget();
        let state = state.ok_or_else(|| anyhow::anyhow!("the desk is away"))?;
        Ok(answer(vec![event(state.text(), 1, state)]))
    }
}

fn service(k: &Kit, carrier: Carrier) -> Arc<Service> {
    let mut svc = Service::new(k.pool.clone(), k.svc.bus.clone());
    svc.carrier = carrier;
    Arc::new(svc)
}

pub(crate) fn asking(k: &Kit, desk: &Arc<Desk>) -> Arc<Service> {
    service(k, Carrier::new(Some(desk.clone())))
}

pub(crate) fn pretending(k: &Kit) -> Arc<Service> {
    service(k, Carrier::named("fake", "0", &k.pool).unwrap())
}

pub(crate) async fn shipped(k: &Kit, svc: &Service, tracking: &str) -> String {
    let id = shipment(k, &user()).await;
    ship(svc, &id, tracking).await;
    id
}

pub(crate) async fn drain(svc: &Service) -> usize {
    svc.drain_parcels(64).await.unwrap()
}

pub(crate) async fn make_due(pool: &PgPool) {
    sqlx::query("UPDATE shipping.parcels SET next_ask_at = now() WHERE next_ask_at IS NOT NULL")
        .execute(pool)
        .await
        .unwrap();
}

#[derive(Debug, PartialEq, Eq, sqlx::FromRow)]
pub(crate) struct Row {
    pub(crate) state: Option<String>,
    pub(crate) last_error: Option<String>,
    pub(crate) attempts: i32,
    pub(crate) asked: bool,
    pub(crate) gave_up: bool,
}

/// The newest parcel of an order.
pub(crate) async fn row(pool: &PgPool, order_id: &str) -> Row {
    sqlx::query_as(
        "SELECT state, last_error, attempts, next_ask_at IS NOT NULL AS asked, gave_up_at IS NOT NULL AS gave_up \
           FROM shipping.parcels WHERE order_id = $1 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(order_id)
    .fetch_one(pool)
    .await
    .unwrap()
}

pub(crate) fn going(state: ParcelState) -> Row {
    Row {
        state: Some(state.text().into()),
        last_error: None,
        attempts: 0,
        asked: true,
        gave_up: false,
    }
}

/// A parcel that nobody asks about any more and the carrier told nothing of.
fn ended() -> Row {
    Row {
        state: None,
        last_error: None,
        attempts: 0,
        asked: false,
        gave_up: false,
    }
}

pub(crate) async fn delete_user(pool: &PgPool, user_id: &str) {
    let mut tx = pool.begin().await.unwrap();
    plant_purged_user(&mut tx, user_id).await.unwrap();
    tx.commit().await.unwrap();
}

/// The rows of parcels, of their events and of the pretended carrier.
async fn rows(pool: &PgPool) -> (i64, i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM shipping.parcels), (SELECT count(*) FROM shipping.parcel_events), \
                (SELECT count(*) FROM shipping.fake_carrier_parcels)",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn two_workers_ask_about_each_parcel_once() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let desk = Desk::new();
    let (one, two) = (asking(&k, &desk), asking(&k, &desk));
    let mut numbers = Vec::new();
    for n in 10..22 {
        let number = format!("N-{n}");
        desk.tells(&number, InTransit);
        shipped(&k, &one, &number).await;
        numbers.push(number);
    }
    let (a, b) = {
        let (one, two) = (one.clone(), two.clone());
        tokio::join!(
            tokio::spawn(async move { drain(&one).await }),
            tokio::spawn(async move { drain(&two).await })
        )
    };
    assert_eq!(a.unwrap() + b.unwrap(), 12);
    assert_eq!(desk.asked(), numbers);
    assert_eq!(drain(&one).await, 0, "the carrier said when to ask again");
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_worker_whose_lease_ended_stores_nothing() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let (slow, quick) = (Desk::closed(), Desk::new());
    slow.tells("T", Delivered);
    quick.tells("T", Accepted);
    let first = asking(&k, &slow);
    let second = asking(&k, &quick);
    let id = shipped(&k, &first, "T").await;
    let waiting = tokio::spawn(async move { drain(&first).await });
    slow.wait_asked(1).await;
    let open: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND state LIKE 'idle in transaction%'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(open, 0, "no transaction waits for the carrier");
    assert_eq!(second.claim_parcel(DESK).await.unwrap(), Due::Nothing);
    make_due(&pool).await;
    assert_eq!(drain(&second).await, 1);
    slow.doors.add_permits(1);
    waiting.await.unwrap();
    assert_eq!(row(&pool, &id).await, going(Accepted));
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_carrier_away_changes_nothing_until_it_is_back() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let desk = Desk::new();
    let svc = asking(&k, &desk);
    desk.tells("T", InTransit);
    let id = shipped(&k, &svc, "T").await;
    drain(&svc).await;
    assert_eq!(row(&pool, &id).await, going(InTransit));

    desk.states.lock().unwrap().clear();
    desk.tells("other", Accepted);
    let other = shipped(&k, &svc, "other").await;
    for attempts in 1..=4 {
        make_due(&pool).await;
        drain(&svc).await;
        let away = Row {
            last_error: Some("the desk is away".into()),
            attempts,
            ..going(InTransit)
        };
        assert_eq!(row(&pool, &id).await, away);
    }
    assert_eq!(row(&pool, &other).await, going(Accepted), "it holds up no other parcel");
    let pause: f64 = sqlx::query_scalar(
        "SELECT extract(epoch FROM next_ask_at - last_error_at)::float8 FROM shipping.parcels WHERE order_id = $1",
    )
    .bind(&id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(pause, 8.0);

    desk.tells("T", OutForDelivery);
    make_due(&pool).await;
    drain(&svc).await;
    assert_eq!(row(&pool, &id).await, going(OutForDelivery));
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_parcel_without_an_end_is_asked_about_once_more_after_30_days_and_given_up() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let desk = Desk::new();
    let svc = asking(&k, &desk);
    desk.tells("T", InTransit);
    desk.tells("T-2", Accepted);
    let id = shipped(&k, &svc, "T").await;
    for (age, state) in [
        ("29 days 23 hours", going(InTransit)),
        // The answer before came within the 30 days.
        ("30 days", going(InTransit)),
        (
            "31 days",
            Row {
                asked: false,
                gave_up: true,
                ..going(InTransit)
            },
        ),
    ] {
        sqlx::query("UPDATE shipping.parcels SET created_at = now() - $1::text::interval, next_ask_at = now()")
            .bind(age)
            .execute(&pool)
            .await
            .unwrap();
        drain(&svc).await;
        assert_eq!(row(&pool, &id).await, state, "{age}");
    }
    assert_eq!(desk.asked(), ["T", "T"]);
    ship(&svc, &id, "T-2").await;
    drain(&svc).await;
    assert_eq!(
        row(&pool, &id).await,
        going(Accepted),
        "a corrected number is followed anew"
    );
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_parcel_that_nobody_needs_is_closed_without_a_question() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let desk = Desk::new();
    let svc = asking(&k, &desk);
    let by_hand = shipped(&k, &svc, "A").await;
    record(&k, &by_hand, ShipmentStatus::Delivered, "", "hand")
        .await
        .unwrap();
    let refunded = shipped(&k, &svc, "B").await;
    mark_refunded(&k, &refunded).await;
    let doomed = user();
    let deleted = shipment(&k, &doomed).await;
    ship(&svc, &deleted, "C").await;
    delete_user(&pool, &uid(&doomed)).await;
    // A process without a carrier corrected the number.
    let corrected = shipped(&k, &svc, "D").await;
    record(&k, &corrected, ShipmentStatus::Shipped, "D-2", "plain")
        .await
        .unwrap();
    assert_eq!(drain(&svc).await, 4);
    assert_eq!(desk.asked(), [""; 0]);
    for id in [&by_hand, &refunded, &deleted, &corrected] {
        assert_eq!(row(&pool, id).await, ended());
    }
    assert_eq!(parcels(&pool, &corrected).await, [("D".into(), false)]);
    assert_eq!(parcels(&pool, &by_hand).await, [("A".into(), true)]);
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_account_keeps_no_parcel_whichever_came_first() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;

    // The account goes while the carrier thinks.
    let desk = Desk::closed();
    let svc = asking(&k, &desk);
    desk.tells("T", InTransit);
    let doomed = user();
    let id = shipment(&k, &doomed).await;
    ship(&svc, &id, "T").await;
    let asked = {
        let svc = svc.clone();
        tokio::spawn(async move { drain(&svc).await })
    };
    desk.wait_asked(1).await;
    delete_user(&pool, &uid(&doomed)).await;
    desk.doors.add_permits(1);
    asked.await.unwrap();
    assert_eq!(rows(&pool).await, (1, 0, 0));
    assert!(!row(&pool, &id).await.asked);

    // The answer is being stored when the account goes: the deletion waits and takes what was stored.
    let late = user();
    let id = shipment(&k, &late).await;
    ship(&svc, &id, "T").await;
    let Due::Ask(parcel) = svc.claim_parcel(DESK).await.unwrap() else {
        panic!("the parcel is due")
    };
    let mut storing = pool.begin().await.unwrap();
    store_answer(&mut storing, &parcel, answer(vec![event("way", 1, InTransit)]))
        .await
        .unwrap();
    let deletion = {
        let (pool, late) = (pool.clone(), uid(&late));
        tokio::spawn(async move { delete_user(&pool, &late).await })
    };
    wait_parked(&pool, &late, 1, || deletion.is_finished()).await;
    storing.commit().await.unwrap();
    deletion.await.unwrap();
    assert_eq!(rows(&pool).await, (2, 1, 0));

    // The pretended carrier has a way for a parcel of a deleted user and for one of a user who stays.
    let fake = pretending(&k);
    let pretended = user();
    for owner in [&pretended, &user()] {
        let id = shipment(&k, owner).await;
        ship(&fake, &id, "T").await;
    }
    assert_eq!(drain(&fake).await, 2);
    delete_user(&pool, &uid(&pretended)).await;
    assert_eq!(rows(&pool).await, (4, 3, 2));
    fire(&svc, &pool, PURGE_SCHEDULE_NAME).await;
    assert_eq!(rows(&pool).await, (1, 1, 1));
    // An answer that comes after the sweep finds no parcel.
    desk.doors.add_permits(1);
    svc.ask_carrier(&parcel).await.unwrap_or_else(|e| panic!("{}", e.msg));
    assert_eq!(rows(&pool).await, (1, 1, 1));
    drop_database(&shared, database, pool).await;
}

/// The orders were shipped by a process without a carrier, as before the setting.
#[tokio::test(flavor = "multi_thread")]
async fn a_real_carrier_takes_the_orders_of_30_days_and_the_pretended_one_none() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let doomed = user();
    let deleted = shipment(&k, &doomed).await;
    ship(&k.svc, &deleted, "deleted").await;
    delete_user(&pool, &uid(&doomed)).await;
    let recent = shipped(&k, &k.svc, "recent").await;
    let old = shipped(&k, &k.svc, "old").await;
    // The correction is recent, the shipment is not.
    let corrected = shipped(&k, &k.svc, "typo").await;
    for (id, days) in [(&recent, 29), (&old, 31), (&corrected, 31)] {
        sqlx::query(
            "UPDATE shipping.status_records SET created_at = now() - make_interval(days => $2) WHERE order_id = $1",
        )
        .bind(id)
        .bind(days)
        .execute(&pool)
        .await
        .unwrap();
    }
    ship(&k.svc, &corrected, "right").await;
    shipped(&k, &k.svc, "").await;
    shipped(&k, &k.svc, " ").await;
    let refunded = shipped(&k, &k.svc, "refunded").await;
    mark_refunded(&k, &refunded).await;
    let done = shipped(&k, &k.svc, "done").await;
    record(&k, &done, ShipmentStatus::Delivered, "", "hand").await.unwrap();

    let module = |svc: &Arc<Service>| ShippingModule {
        svc: OnceLock::from(svc.clone()),
        ..ShippingModule::default()
    };
    let ctx = Context::with_db(pool.clone());
    let desk = Desk::new();
    let svc = asking(&k, &desk);
    // A parcel of the real carrier is not the pretended one's to deliver.
    let real = shipped(&k, &svc, "real").await;
    let fake = pretending(&k);
    fake.follow_parcels(&Default::default()).await.unwrap();
    assert_eq!(rows(&pool).await, (1, 0, 0));
    assert_eq!(row(&pool, &real).await, Row { asked: true, ..ended() });

    let running = module(&svc);
    running.start(&ctx).await.unwrap();
    desk.wait_asked(2).await;
    running.stop(&ctx).await.unwrap();
    assert_eq!(desk.asked(), ["real", "recent"]);
    assert_eq!(rows(&pool).await.0, 2);
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_click_beside_a_question_is_never_lost() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let svc = pretending(&k);
    let id = shipped(&k, &svc, "T").await;
    let parcel_id: String = sqlx::query_scalar("SELECT id FROM shipping.parcels WHERE order_id = $1")
        .bind(&id)
        .fetch_one(&pool)
        .await
        .unwrap();
    for state in [Accepted, InTransit, InTransit, OutForDelivery, Delivered] {
        make_due(&pool).await;
        let worker = {
            let svc = svc.clone();
            tokio::spawn(async move { drain(&svc).await })
        };
        let fake = svc.carrier.fake().unwrap();
        let steps = fake.look(&parcel_id).await.unwrap().unwrap().steps;
        let clicked = fake.click(&parcel_id, Click::Move, steps).await.unwrap();
        assert_eq!(clicked, Clicked::Moved(state));
        worker.await.unwrap();
        drain(&svc).await;
        let told = Row {
            asked: state != Delivered,
            ..going(state)
        };
        assert_eq!(row(&pool, &id).await, told);
    }
    assert_eq!(stored(&pool, &id).await, Some(("delivered".into(), "T".into())));
    drop_database(&shared, database, pool).await;
}
