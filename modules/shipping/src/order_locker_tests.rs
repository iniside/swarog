//! The parcel locker of an order: what is refused, the address the ERP reads and until when it can change.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use lifecycle::Context;
use opsapi::{Caller, Error, Identity, Status};
use shippingapi::*;
use sqlx::PgPool;
use storeapi::{LocalText, Order, OrderDelivery, DELIVERY_KIND_LOCKER};
use testdb::test_pool;

use crate::order_locker::locker_address;
use crate::points::{Points, PointsProvider, Share};
use crate::points_fake::FakePoints;
use crate::projection;
use crate::tests::*;
use crate::Service;

pub(crate) const WAW: &str = "WAW01TEST";
pub(crate) const KRA: &str = "KRA02TEST";

/// The invented lockers with every street renamed by `street`, counting the lookups.
#[derive(Default)]
struct Lockers {
    asked: AtomicUsize,
    street: Option<&'static str>,
    silent: bool,
}

#[async_trait]
impl PointsProvider for Lockers {
    async fn search(&self, _text: &str, _limit: usize) -> anyhow::Result<Vec<Locker>> {
        anyhow::bail!("an order searches nothing")
    }

    async fn find(&self, code: &str) -> anyhow::Result<Option<Locker>> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        if self.silent {
            std::future::pending::<()>().await;
        }
        let found = FakePoints::new().find(code).await?;
        Ok(found.map(|l| Locker {
            line1: self.street.map_or(l.line1, str::to_owned),
            ..l
        }))
    }
}

/// The service of the kit, over the same store and database, with these lockers.
fn service(k: &Kit, provider: Option<Arc<dyn PointsProvider>>) -> Arc<Service> {
    let mut svc = Service::new(k.pool.clone(), k.svc.bus.clone());
    let share = || Share::new(4, Duration::from_millis(500));
    svc.points = Points::with_shares(provider, share(), share());
    let _ = svc.orders.set(k.orders.clone());
    Arc::new(svc)
}

pub(crate) fn with_lockers(k: &Kit) -> Arc<Service> {
    service(k, Some(Arc::new(Lockers::default())))
}

pub(crate) fn change(k: &Kit, id: &str, f: impl FnOnce(&mut Order)) {
    f(k.orders.found.lock().unwrap().get_mut(id).unwrap().as_mut().unwrap());
}

fn delivered_by(k: &Kit, id: &str, kind: Option<&str>) {
    change(k, id, |o| {
        o.delivery = Some(OrderDelivery {
            key: "method".into(),
            names: LocalText::default(),
            price: 0,
            kind: kind.map(str::to_owned),
            net_price: None,
            estimated_days: None,
        })
    });
}

pub(crate) fn paid_in_store(k: &Kit, id: &str) {
    change(k, id, |o| o.paid_at = Some("2026-12-24T10:00:00Z".into()));
}

pub(crate) fn locker_order(k: &Kit, owner: &Identity) -> String {
    let id = order(k, owner);
    delivered_by(k, &id, Some(DELIVERY_KIND_LOCKER));
    id
}

/// What a caller sends with a code: a person and no place.
pub(crate) fn person(name: &str) -> Address {
    Address {
        recipient: name.into(),
        phone: "+48100200300".into(),
        ..Address::default()
    }
}

async fn put(svc: &Service, who: &Identity, id: &str, a: Address, code: Option<&str>) -> Result<Shipment, Error> {
    svc.set_address(who.clone(), id.into(), a, None, None, code.map(str::to_owned), None)
        .await
}

pub(crate) fn refused<T: std::fmt::Debug>(said: Result<T, Error>, status: Status, word: &str) {
    let e = said.unwrap_err();
    assert_eq!(e.status, status, "{}", e.msg);
    assert!(e.msg.starts_with(&format!("{word}: ")), "{word}: {}", e.msg);
}

/// The address the ERP is given for the person at the invented locker.
fn at_locker(name: &str, code: &str) -> Address {
    let (line1, postal_code, city) = match code {
        WAW => ("ul. Testowa 1", "00-901", "Warszawa"),
        KRA => ("ul. Testowa 2", "30-902", "Kraków"),
        other => panic!("no address for {other}"),
    };
    Address {
        line1: line1.into(),
        line2: code.into(),
        postal_code: postal_code.into(),
        city: city.into(),
        country: "PL".into(),
        ..person(name)
    }
}

/// The address and the locker the owner reads. Unlike `address_for` it fixes nothing.
async fn shown(svc: &Service, who: &Identity, id: &str) -> (Address, Option<String>) {
    let s = svc.get_my_shipment(who.clone(), id.into()).await.unwrap();
    (s.address, s.locker.map(|l| l.code))
}

async fn rows(pool: &PgPool, id: &str) -> (i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM shipping.order_lockers WHERE order_id = $1), \
                (SELECT count(*) FROM shipping.handed_lockers WHERE order_id = $1)",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Waits until a session waits for a lock that `holder` has, and answers its pid.
pub(crate) async fn blocked_by(pool: &PgPool, holder: i32) -> i32 {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let waiting: Option<i32> = sqlx::query_scalar(
            "SELECT pid FROM pg_stat_activity WHERE datname = current_database() \
                AND wait_event_type = 'Lock' AND $1 = ANY(pg_blocking_pids(pid)) LIMIT 1",
        )
        .bind(holder)
        .fetch_optional(pool)
        .await
        .unwrap();
        if let Some(pid) = waiting {
            return pid;
        }
        assert!(Instant::now() < deadline, "nobody waits for {holder}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

pub(crate) async fn pid(conn: &mut sqlx::PgConnection) -> i32 {
    sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(conn)
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn each_refusal_has_its_word_and_writes_nothing() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let svc = with_lockers(&k);
    let id = locker_order(&k, &owner);

    for a in [
        address("Jan"),
        person("Jan"),
        Address {
            phone: String::new(),
            ..person("Jan")
        },
    ] {
        for none in [None, Some(""), Some("  ")] {
            refused(
                put(&svc, &owner, &id, a.clone(), none).await,
                Status::Invalid,
                LOCKER_CODE_NEEDED,
            );
        }
    }
    for blank in ["", "  "] {
        let a = Address {
            phone: blank.into(),
            ..person("Jan")
        };
        refused(
            put(&svc, &owner, &id, a, Some(WAW)).await,
            Status::Invalid,
            LOCKER_PHONE_NEEDED,
        );
    }
    for code in ["WAW99TEST", "WAW", &"A".repeat(65)] {
        refused(
            put(&svc, &owner, &id, person("Jan"), Some(code)).await,
            Status::Invalid,
            LOCKER_UNKNOWN,
        );
    }
    let nameless = put(&svc, &owner, &id, person(""), Some(WAW)).await.unwrap_err();
    assert_eq!(
        (nameless.status, nameless.msg.contains("recipient")),
        (Status::Invalid, true)
    );
    let foreign = put(&svc, &user(), &id, person("Eve"), Some(WAW)).await.unwrap_err();
    assert_eq!(foreign.status, Status::NotFound);
    refused(
        put(&service(&k, None), &owner, &id, person("Jan"), Some(WAW)).await,
        Status::Unavailable,
        LOCKER_NO_PROVIDER,
    );

    // By courier, made by an older store without a kind, or without a method at all.
    let courier = order(&k, &owner);
    for old in [false, true] {
        if old {
            delivered_by(&k, &courier, None);
        }
        for a in [address("Jan"), person("Jan")] {
            refused(
                put(&svc, &owner, &courier, a, Some(WAW)).await,
                Status::Invalid,
                LOCKER_CODE_NOT_ALLOWED,
            );
        }
    }
    assert_eq!((stored(&pool, &id).await, stored(&pool, &courier).await), (None, None));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_kind_this_version_does_not_know_is_no_courier() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let svc = with_lockers(&k);
    let id = order(&k, &owner);
    delivered_by(&k, &id, Some("drone"));
    let e = put(&svc, &owner, &id, address("Jan"), None).await.unwrap_err();
    assert_eq!(e.status, Status::Unavailable);
    refused(
        put(&svc, &owner, &id, person("Jan"), Some(WAW)).await,
        Status::Invalid,
        LOCKER_CODE_NOT_ALLOWED,
    );
    assert_eq!(stored(&pool, &id).await, None);
}

/// The source of lockers is asked before the database: this one cannot be reached.
#[tokio::test(flavor = "multi_thread")]
async fn a_silent_source_is_no_answer_now_and_holds_no_transaction() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = locker_order(&k, &owner);
    let dead = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://nobody@127.0.0.1:1/nothing")
        .unwrap();
    let mut svc = Service::new(dead, k.svc.bus.clone());
    let silent = Lockers {
        silent: true,
        ..Lockers::default()
    };
    let share = || Share::new(1, Duration::from_millis(50));
    svc.points = Points::with_shares(Some(Arc::new(silent)), share(), share());
    let _ = svc.orders.set(k.orders.clone());
    refused(
        put(&svc, &owner, &id, person("Jan"), Some(WAW)).await,
        Status::Unavailable,
        LOCKER_NO_ANSWER,
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_erp_is_given_the_lockers_own_lines_and_not_the_callers() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let svc = with_lockers(&k);
    let id = locker_order(&k, &owner);
    let street = Address {
        phone: person("").phone,
        country: "nowhere".into(),
        ..address("Jan")
    };
    let s = put(&svc, &owner, &id, street, Some(" waw 01 test ")).await.unwrap();
    assert_eq!(s.status, ShipmentStatus::Awaiting);
    let read = svc.get_my_shipment(owner.clone(), id.clone()).await.unwrap();
    assert_eq!(read.address, at_locker("Jan", WAW));
    let locker = OrderLocker {
        carrier: "test".into(),
        code: WAW.into(),
        name: "Test locker 1, Warszawa".into(),
    };
    assert_eq!(read.locker, Some(locker));
    assert_eq!(rows(&pool, &id).await, (1, 0), "the owner's read fixes nothing");
    assert_eq!(
        svc.address_for(id.clone()).await.unwrap(),
        Some(to(at_locker("Jan", WAW)))
    );
    assert_eq!(
        svc.address_for(id.clone()).await.unwrap(),
        Some(to(at_locker("Jan", WAW)))
    );
    assert_eq!(rows(&pool, &id).await, (1, 1));
    cleanup(&pool, &id).await;
}

/// One question to store and none to the source of lockers. The ERP's read waits for a change of the order.
#[tokio::test(flavor = "multi_thread")]
async fn an_order_by_courier_is_as_before() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let lockers = Arc::new(Lockers::default());
    let svc = service(&k, Some(lockers.clone()));
    let id = order(&k, &owner);
    delivered_by(&k, &id, None);
    put(&svc, &owner, &id, address("Jan"), None).await.unwrap();
    assert_eq!(*k.orders.asked.lock().unwrap(), std::slice::from_ref(&id));
    paid_in_store(&k, &id);
    mark_paid(&k, &id, &owner).await;
    put(&svc, &owner, &id, address("Anna"), Some(" ")).await.unwrap();
    assert_eq!(lockers.asked.load(Ordering::SeqCst), 0);
    assert_eq!(shown(&svc, &owner, &id).await, (address("Anna"), None));

    let mut held = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM shipping.shipments WHERE order_id = $1 FOR UPDATE")
        .bind(&id)
        .execute(&mut *held)
        .await
        .unwrap();
    let holder = pid(&mut held).await;
    let (reading, order_id) = (svc.clone(), id.clone());
    let reading = tokio::spawn(async move { reading.address_for(order_id).await });
    blocked_by(&pool, holder).await;
    held.rollback().await.unwrap();
    assert_eq!(reading.await.unwrap().unwrap(), Some(to(address("Anna"))));
    assert_eq!(rows(&pool, &id).await, (0, 0));

    let bad = put(&svc, &owner, &id, person("Jan"), None).await.unwrap_err();
    assert_eq!((bad.status, bad.msg.contains("line1")), (Status::Invalid, true));
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_locker_changes_until_the_payment_that_store_or_the_event_tells_of() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let svc = with_lockers(&k);
    for by_event in [false, true] {
        let id = locker_order(&k, &owner);
        put(&svc, &owner, &id, person("Jan"), Some(WAW)).await.unwrap();
        put(&svc, &owner, &id, person("Jan"), Some(KRA)).await.unwrap();
        assert_eq!(
            shown(&svc, &owner, &id).await,
            (at_locker("Jan", KRA), Some(KRA.into()))
        );
        if by_event {
            mark_paid(&k, &id, &owner).await;
        } else {
            paid_in_store(&k, &id);
        }
        refused(
            put(&svc, &owner, &id, person("Eve"), Some(WAW)).await,
            Status::Conflict,
            LOCKER_FIXED,
        );
        assert_eq!(
            shown(&svc, &owner, &id).await,
            (at_locker("Jan", KRA), Some(KRA.into()))
        );
        put(&svc, &owner, &id, person("Anna"), Some("kra 02 test"))
            .await
            .unwrap();
        assert_eq!(
            shown(&svc, &owner, &id).await,
            (at_locker("Anna", KRA), Some(KRA.into()))
        );
        cleanup(&pool, &id).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paid_order_without_a_locker_takes_its_first() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let svc = with_lockers(&k);
    let id = locker_order(&k, &owner);
    paid_in_store(&k, &id);
    mark_paid(&k, &id, &owner).await;
    assert_eq!(svc.address_for(id.clone()).await.unwrap(), None);
    put(&svc, &owner, &id, person("Jan"), Some(WAW)).await.unwrap();
    assert_eq!(shown(&svc, &owner, &id).await.1.as_deref(), Some(WAW));
    cleanup(&pool, &id).await;
}

/// The payment is not known here yet, and the mark alone keeps the locker with the lines the ERP was given.
#[tokio::test(flavor = "multi_thread")]
async fn a_locker_given_to_the_erp_stays_as_it_was_given() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let svc = with_lockers(&k);
    let id = locker_order(&k, &owner);
    put(&svc, &owner, &id, person("Jan"), Some(WAW)).await.unwrap();
    let given = svc.address_for(id.clone()).await.unwrap().unwrap().address;
    refused(
        put(&svc, &owner, &id, person("Jan"), Some(KRA)).await,
        Status::Conflict,
        LOCKER_FIXED,
    );

    let moved = Lockers {
        street: Some("ul. Inna 9"),
        ..Lockers::default()
    };
    put(
        &service(&k, Some(Arc::new(moved))),
        &owner,
        &id,
        person("Anna"),
        Some(WAW),
    )
    .await
    .unwrap();
    let kept = Address {
        recipient: "Anna".into(),
        ..given
    };
    assert_eq!(shown(&svc, &owner, &id).await, (kept, Some(WAW.into())));
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_that_waits_for_the_erps_read_is_refused() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let svc = with_lockers(&k);
    let id = locker_order(&k, &owner);
    put(&svc, &owner, &id, person("Jan"), Some(WAW)).await.unwrap();

    let mut reading = pool.begin().await.unwrap();
    let reader = pid(&mut reading).await;
    sqlx::query("SELECT * FROM shipping.hand_out_order($1)")
        .bind(&id)
        .execute(&mut *reading)
        .await
        .unwrap();
    let (late, who, order_id) = (svc.clone(), owner.clone(), id.clone());
    let late = tokio::spawn(async move { put(&late, &who, &order_id, person("Jan"), Some(KRA)).await });
    blocked_by(&pool, reader).await;
    reading.commit().await.unwrap();
    refused(late.await.unwrap(), Status::Conflict, LOCKER_FIXED);
    assert_eq!(
        shown(&svc, &owner, &id).await,
        (at_locker("Jan", WAW), Some(WAW.into()))
    );
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_erps_read_that_waits_for_a_change_is_given_the_new_locker() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let svc = with_lockers(&k);
    let id = locker_order(&k, &owner);
    put(&svc, &owner, &id, person("Jan"), Some(WAW)).await.unwrap();

    // Stops the change at its last statement, when it holds the lock on the shipment.
    let mut stop = pool.begin().await.unwrap();
    let stopper = pid(&mut stop).await;
    sqlx::query("SELECT 1 FROM shipping.addresses WHERE order_id = $1 FOR UPDATE")
        .bind(&id)
        .execute(&mut *stop)
        .await
        .unwrap();
    let (changing, who, order_id) = (svc.clone(), owner.clone(), id.clone());
    let changing = tokio::spawn(async move { put(&changing, &who, &order_id, person("Jan"), Some(KRA)).await });
    let changer = blocked_by(&pool, stopper).await;
    let (reading, order_id) = (svc.clone(), id.clone());
    let reading = tokio::spawn(async move { reading.address_for(order_id).await });
    blocked_by(&pool, changer).await;
    stop.rollback().await.unwrap();
    changing.await.unwrap().unwrap();
    assert_eq!(reading.await.unwrap().unwrap(), Some(to(at_locker("Jan", KRA))));
    refused(
        put(&svc, &owner, &id, person("Jan"), Some(WAW)).await,
        Status::Conflict,
        LOCKER_FIXED,
    );
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_purge_takes_the_locker_and_a_read_that_waits_for_it_leaves_no_mark() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let gone = user();
    let svc = with_lockers(&k);
    let (handed, fresh) = (locker_order(&k, &gone), locker_order(&k, &gone));
    for id in [&handed, &fresh] {
        put(&svc, &gone, id, person("Jan"), Some(WAW)).await.unwrap();
    }
    svc.address_for(handed.clone()).await.unwrap();
    assert_eq!(rows(&pool, &handed).await, (1, 1));

    let mut purge = pool.begin().await.unwrap();
    let purger = pid(&mut purge).await;
    projection::plant_purged_user(&mut purge, &uid(&gone)).await.unwrap();
    k.svc.sweep_purged_users(&mut purge).await.unwrap();
    let (reading, order_id) = (svc.clone(), fresh.clone());
    let reading = tokio::spawn(async move { reading.address_for(order_id).await });
    blocked_by(&pool, purger).await;
    purge.commit().await.unwrap();
    assert_eq!(reading.await.unwrap().unwrap(), None);
    for id in [&handed, &fresh] {
        assert_eq!(rows(&pool, id).await, (0, 0));
        let e = put(&svc, &gone, id, person("Jan"), Some(WAW)).await.unwrap_err();
        assert_eq!(e.status, Status::NotFound);
    }
    drop_database(&shared, database, pool).await;
}

#[test]
fn the_code_is_never_cut_from_the_second_line() {
    let of = |line2: String| Locker {
        carrier: "test".into(),
        code: WAW.into(),
        name: "Test locker".into(),
        line1: "ul. Testowa 1".into(),
        line2,
        postal_code: "00-901".into(),
        city: "Warszawa".into(),
        country: "PL".into(),
        note: None,
    };
    let line2 = |own: String| locker_address(person("Jan"), &of(own)).unwrap().line2;
    let room = MAX_ADDRESS_LINE_BYTES - WAW.len() - 2;
    assert_eq!(line2(String::new()), WAW);
    assert_eq!(line2("hall B".into()), "WAW01TEST, hall B");
    assert_eq!(line2("b".repeat(room)).len(), MAX_ADDRESS_LINE_BYTES);
    assert_eq!(line2("b".repeat(room + 1)), WAW);

    let nowhere = Locker {
        city: String::new(),
        ..of(String::new())
    };
    refused(locker_address(person("Jan"), &nowhere), Status::Invalid, LOCKER_UNKNOWN);
}

/// Through the clients of other processes, as in the split: the page's call with its refusals and the ERP's read.
#[tokio::test(flavor = "multi_thread")]
async fn an_order_takes_its_locker_over_the_edge() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let svc = with_lockers(&k);
    let id = locker_order(&k, &owner);
    let ca = edge::DevCA::generate().unwrap();
    let mut server = edge::Server::new();
    shippingrpc::delivery_rpc::register_server(&mut server, svc.clone());
    shippingrpc::shipments_rpc::register_server(&mut server, svc.clone());
    let running = server.listen("127.0.0.1:0".parse().unwrap(), &ca).unwrap();
    let caller: Arc<dyn Caller> = Arc::new(edge::Client::dial(running.local_addr(), &ca).await.unwrap());
    let ctx = Context::new();
    shippingrpc::delivery_rpc::provide_remote(ctx.registry(), caller.clone());
    shippingrpc::shipments_rpc::provide_remote(ctx.registry(), caller);
    let page = ctx.registry().require::<dyn Delivery>(delivery_rpc::REGISTRY_KEY);
    let erp = ctx.registry().require::<dyn Shipments>(shipments_rpc::REGISTRY_KEY);
    let choose = |code: Option<&str>| {
        page.set_address(
            owner.clone(),
            id.clone(),
            person("Jan"),
            None,
            None,
            code.map(str::to_owned),
            None,
        )
    };

    refused(choose(None).await, Status::Invalid, LOCKER_CODE_NEEDED);
    refused(choose(Some("nope")).await, Status::Invalid, LOCKER_UNKNOWN);
    choose(Some(WAW)).await.unwrap();
    assert_eq!(
        erp.address_for(id.clone()).await.unwrap(),
        Some(to(at_locker("Jan", WAW)))
    );
    refused(choose(Some(KRA)).await, Status::Conflict, LOCKER_FIXED);
    choose(Some(WAW)).await.unwrap();
    let read = page.get_my_shipment(owner.clone(), id.clone()).await.unwrap();
    assert_eq!(read.locker.map(|l| l.code).as_deref(), Some(WAW));
    running.close();
    cleanup(&pool, &id).await;
}
