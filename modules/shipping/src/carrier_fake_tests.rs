use std::time::SystemTime;

use testdb::test_pool;

use super::*;
use crate::carrier::ParcelState::*;
use crate::carrier::{Carrier, DEFAULT_FAKE_STEP, FAKE_STEP_ENV, MAX_FAKE_STEP, PROVIDER_ENV};
use crate::parcels::{ClaimedParcel, Stored};
use crate::parcels_tests::{asked, lease, ship, store};
use crate::tests::*;
use crate::Service;

const DOOR: [ParcelState; 6] = [Registered, Accepted, InTransit, InTransit, OutForDelivery, Delivered];
const LOCKER: [ParcelState; 7] = [
    Registered,
    Accepted,
    InTransit,
    InTransit,
    OutForDelivery,
    ReadyToCollect,
    Delivered,
];

/// The service of the kit as a process with the pretended carrier has it.
fn with_fake(k: &Kit, step: &str) -> Service {
    let mut svc = Service::new(k.pool.clone(), k.svc.bus.clone());
    svc.carrier = Carrier::named("fake", step, &k.pool).unwrap();
    svc
}

/// A shipped order to Gdańsk, to a door or a locker, and its parcel under a lease.
async fn shipped(k: &Kit, svc: &Service, to_locker: bool) -> (String, ClaimedParcel) {
    let id = shipment(k, &user()).await;
    sqlx::query("UPDATE shipping.addresses SET city = 'Gdańsk' WHERE order_id = $1")
        .bind(&id)
        .execute(&k.pool)
        .await
        .unwrap();
    if to_locker {
        sqlx::query(
            "INSERT INTO shipping.order_lockers (order_id, carrier, code, name) VALUES ($1, 'test', 'G1', 'n')",
        )
        .bind(&id)
        .execute(&k.pool)
        .await
        .unwrap();
    }
    ship(svc, &id, "any number").await;
    let parcel = lease(&k.pool, &id).await;
    (id, parcel)
}

/// Makes the way of the parcel `seconds` older.
async fn wait(pool: &PgPool, parcel: &ClaimedParcel, seconds: i64) {
    sqlx::query(
        "UPDATE shipping.fake_carrier_parcels \
            SET moments = ARRAY(SELECT m - $2 FROM unnest(moments) WITH ORDINALITY AS u(m, n) ORDER BY n) \
          WHERE parcel_id = $1",
    )
    .bind(&parcel.id)
    .bind(seconds * 1_000_000)
    .execute(pool)
    .await
    .unwrap();
}

async fn ask(svc: &Service, parcel: &ClaimedParcel) -> (Answer, Tracked) {
    let answer = svc.carrier.track(&parcel.id, &parcel.tracking).await.unwrap();
    let told = answer.parcel.clone().unwrap();
    (answer, told)
}

async fn click(svc: &Service, parcel: &ClaimedParcel, click: Click) -> Clicked {
    let fake = svc.carrier.fake().unwrap();
    let seen = fake.look(&parcel.id).await.unwrap().map_or(0, |l| l.steps);
    fake.click(&parcel.id, click, seen).await.unwrap()
}

fn kept(state: ParcelState) -> Stored {
    Stored::Kept {
        state: Some(state),
        believed: true,
    }
}

fn states(told: &Tracked) -> Vec<ParcelState> {
    told.events.iter().map(|e| e.state.unwrap()).collect()
}

fn seconds_from_now(at: SystemTime) -> u64 {
    at.duration_since(SystemTime::now()).unwrap_or_default().as_secs()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_parcel_goes_by_time_to_the_door_or_the_locker() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let svc = with_fake(&k, "600");
    assert_eq!(svc.carrier.name(), Some("Test Express"));
    for (to_locker, way) in [(false, &DOOR[..]), (true, &LOCKER[..])] {
        let (_, parcel) = shipped(&k, &svc, to_locker).await;
        let (answer, told) = ask(&svc, &parcel).await;
        assert_eq!(states(&told), way[..1]);
        assert!((500..=600).contains(&answer.ask_again.as_secs()));
        let steps_left = way.len() as u64 - 1;
        let estimate = seconds_from_now(told.estimate.unwrap());
        assert!(
            (steps_left * 600 - 100..=steps_left * 600).contains(&estimate),
            "{estimate}"
        );

        // Nobody asked for two and a half steps.
        wait(&pool, &parcel, 1500).await;
        let (answer, told) = ask(&svc, &parcel).await;
        assert_eq!(states(&told), way[..3]);
        assert!((200..=300).contains(&answer.ask_again.as_secs()));
        // Another process tells the same.
        assert_eq!(ask(&with_fake(&k, "600"), &parcel).await.1, told);

        wait(&pool, &parcel, 6000).await;
        let (answer, told) = ask(&svc, &parcel).await;
        assert_eq!(states(&told), way);
        assert_eq!((answer.ask_again, told.estimate), (LATEST_AGAIN, None));
        let places: Vec<&str> = told.events.iter().map(|e| e.place.as_str()).collect();
        assert_eq!(places[..4], ["Poznań", "Poznań", "Stryków", "Gdańsk"]);
        assert_eq!(places.last(), Some(&"Gdańsk"));
        for pair in told.events.windows(2) {
            assert_eq!(pair[1].at.duration_since(pair[0].at).unwrap().as_secs(), 600);
        }
        assert_eq!(store(&pool, &parcel, answer).await, kept(Delivered));
    }
    let nobody = svc.carrier.track("no such parcel", "1").await.unwrap_err();
    assert!(nobody.contains("no such parcel"), "{nobody}");
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn at_zero_only_a_click_moves_a_parcel() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let svc = with_fake(&k, "0");
    for (to_locker, way) in [(false, &DOOR[..]), (true, &LOCKER[..])] {
        let (_, parcel) = shipped(&k, &svc, to_locker).await;
        ask(&svc, &parcel).await;
        wait(&pool, &parcel, 80_000).await;
        let (answer, told) = ask(&svc, &parcel).await;
        assert_eq!(states(&told), [Registered]);
        assert_eq!((answer.ask_again, told.estimate), (LATEST_AGAIN, None));
        for early in [Click::SendBack, Click::FailAttempt] {
            assert_eq!(click(&svc, &parcel, early).await, Clicked::NotNow(Registered));
        }
        for state in &way[1..] {
            assert_eq!(click(&svc, &parcel, Click::Move).await, Clicked::Moved(*state));
        }
        for late in [Click::Move, Click::SendBack, Click::FailAttempt] {
            assert_eq!(click(&svc, &parcel, late).await, Clicked::NotNow(Delivered));
        }
        assert_eq!(states(&ask(&svc, &parcel).await.1), way);
    }
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_click_drops_the_answer_on_its_way_and_makes_the_parcel_due() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let svc = with_fake(&k, "0");
    let (id, parcel) = shipped(&k, &svc, false).await;
    let (old, _) = ask(&svc, &parcel).await;
    // A click that does not fit leaves the lease as it is.
    click(&svc, &parcel, Click::SendBack).await;
    assert_eq!(store(&pool, &parcel, old.clone()).await, kept(Registered));

    let parcel = lease(&pool, &id).await;
    assert_eq!(click(&svc, &parcel, Click::Move).await, Clicked::Moved(Accepted));
    assert_eq!(store(&pool, &parcel, old).await, Stored::Lost);
    let due: bool = sqlx::query_scalar("SELECT next_ask_at <= now() FROM shipping.parcels WHERE id = $1")
        .bind(&parcel.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(due);
    let parcel = lease(&pool, &id).await;
    let (answer, _) = ask(&svc, &parcel).await;
    assert_eq!(store(&pool, &parcel, answer).await, kept(Accepted));

    record(&k, &id, shippingapi::ShipmentStatus::Delivered, "", "hand")
        .await
        .unwrap();
    assert!(asked(&pool, &parcel).await);
    assert_eq!(click(&svc, &parcel, Click::Move).await, Clicked::Closed);
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_parcel_that_nobody_takes_goes_back() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let svc = with_fake(&k, "600");
    let (id, parcel) = shipped(&k, &svc, true).await;
    ask(&svc, &parcel).await;
    // The steps that came due before the click count first: it is out for delivery by now.
    wait(&pool, &parcel, 2500).await;
    for _ in 0..MAX_FAILED_ATTEMPTS {
        assert_eq!(
            click(&svc, &parcel, Click::FailAttempt).await,
            Clicked::Moved(AttemptFailed)
        );
        assert!(ask(&svc, &parcel).await.1.estimate.is_some());
        assert_eq!(click(&svc, &parcel, Click::Move).await, Clicked::Moved(OutForDelivery));
    }
    assert_eq!(
        click(&svc, &parcel, Click::FailAttempt).await,
        Clicked::NotNow(OutForDelivery)
    );
    assert_eq!(click(&svc, &parcel, Click::SendBack).await, Clicked::Moved(Returning));
    for no in [Click::SendBack, Click::FailAttempt] {
        assert_eq!(click(&svc, &parcel, no).await, Clicked::NotNow(Returning));
    }
    assert_eq!(ask(&svc, &parcel).await.1.estimate, None);
    wait(&pool, &parcel, 600).await;
    let parcel = lease(&pool, &id).await;
    let (answer, told) = ask(&svc, &parcel).await;
    let last = told.events.last().unwrap();
    assert_eq!((last.state, last.place.as_str()), (Some(Returned), "Poznań"));
    assert_eq!(store(&pool, &parcel, answer).await, kept(Returned));
    assert_eq!(click(&svc, &parcel, Click::Move).await, Clicked::Closed);
    drop_database(&shared, database, pool).await;
}

#[tokio::test]
async fn the_settings_name_the_carrier_and_its_pace() {
    let pool = PgPool::connect_lazy("postgres://nobody@127.0.0.1:1/nothing").unwrap();
    let pace = |step: &str| Carrier::named(" fake ", step, &pool).unwrap().fake().unwrap().pace / 1_000_000;
    assert_eq!(pace(" "), i64::from(DEFAULT_FAKE_STEP));
    assert_eq!((pace("0"), pace(" 5 ")), (0, 5));
    assert_eq!(pace(&MAX_FAKE_STEP.to_string()), i64::from(MAX_FAKE_STEP));
    for unset in ["", "  "] {
        let none = Carrier::named(unset, "5", &pool).unwrap();
        assert!(none.name().is_none() && none.fake().is_none());
    }
    let refused = |provider: &str, step: &str| {
        Carrier::named(provider, step, &pool)
            .err()
            .expect("refused")
            .to_string()
    };
    for bad in ["inpost", "FAKE", "1"] {
        assert!(refused(bad, "").contains(PROVIDER_ENV), "{bad}");
    }
    let too_many = (MAX_FAKE_STEP + 1).to_string();
    for bad in ["-1", "1.5", "soon", &too_many] {
        for provider in ["fake", ""] {
            assert!(refused(provider, bad).contains(FAKE_STEP_ENV), "{bad}");
        }
    }
}
