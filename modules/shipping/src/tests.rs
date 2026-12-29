use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use bus::TxHandler;
use lifecycle::{Context, Module};
use opsapi::{Error, Identity, Status};
use shippingapi::{Address, Delivery, OrderAddress, ShipmentStatus, Shipments, SOURCE_ADMIN};
use sqlx::PgPool;
use storeapi::{
    Fulfillment, OrderProblems, Orders, PartialRefund, PartialRefundAnswer, PartialRefundByKey, PartialRefundState,
    PartialRefunds, RefundPieces,
};
use testdb::test_pool;

use crate::problem_choice::tests::FakeProblems;
use crate::projection::{self, PurgeSweepHandler};
use crate::returns_tests::bought;
use crate::{Service, ShippingModule};

/// Serializes some tests over the shared database. A test that runs a worker or the sweep does not need it: it has
/// its own database.
pub(crate) static DB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// One permit per own database of this process: more than a few made and migrated at once stall the server past the
/// timeouts of the other tests.
static OWN_DATABASES: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(8);

pub(crate) struct OwnDatabase {
    name: String,
    _permit: tokio::sync::SemaphorePermit<'static>,
}

/// An empty database and a pool over it: a worker claims every due job of its database and the sweep takes every
/// tombstone, so a test that runs one needs its own. The caller ends with [`drop_database`].
pub(crate) async fn own_database(shared: &PgPool) -> (OwnDatabase, PgPool) {
    let permit = OWN_DATABASES.acquire().await.unwrap();
    let database: String = sqlx::query_scalar("SELECT 'shipping_test_' || replace(gen_random_uuid()::text, '-', '')")
        .fetch_one(shared)
        .await
        .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {database}")))
        .execute(shared)
        .await
        .unwrap();
    let options = testdb::dsn()
        .parse::<sqlx::postgres::PgConnectOptions>()
        .unwrap()
        .database(&database);
    let own = PgPool::connect_with(options).await.unwrap();
    asyncevents::Plane::new(own.clone(), testdb::dsn())
        .unwrap()
        .migrate()
        .await
        .unwrap();
    let database = OwnDatabase {
        name: database,
        _permit: permit,
    };
    (database, own)
}

/// No `FORCE`: the server then stops an autovacuum worker in the database itself, which `FORCE` may not
/// do without superuser.
pub(crate) async fn drop_database(shared: &PgPool, database: OwnDatabase, own: PgPool) {
    own.close().await;
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP DATABASE {}", database.name)))
        .execute(shared)
        .await
        .unwrap();
}

#[derive(Default)]
pub(crate) struct FakeOrders {
    /// The orders `find_order` was asked for.
    pub(crate) asked: Mutex<Vec<String>>,
    /// What `find_order` answers; an order not here is unknown to store.
    pub(crate) found: Mutex<HashMap<String, Result<storeapi::Order, Error>>>,
    /// Store takes the question and never answers.
    pub(crate) silent: std::sync::atomic::AtomicBool,
}

#[async_trait]
impl Orders for FakeOrders {
    async fn order_owner(&self, _order_id: String) -> Result<Option<String>, Error> {
        Err(Error::new(Status::Unavailable, "shipping does not ask this"))
    }

    async fn find_order(&self, order_id: String) -> Result<Option<storeapi::Order>, Error> {
        self.asked.lock().unwrap().push(order_id.clone());
        if self.silent.load(std::sync::atomic::Ordering::Relaxed) {
            std::future::pending::<()>().await;
        }
        self.found.lock().unwrap().get(&order_id).cloned().transpose()
    }

    async fn received_products(
        &self,
        _user_id: String,
        _product_ids: Vec<String>,
    ) -> Result<Vec<storeapi::ReceivedProduct>, Error> {
        Err(Error::new(Status::Unavailable, "shipping does not ask this"))
    }

    async fn family_product_ids(&self, _product_id: String) -> Result<Vec<String>, Error> {
        Err(Error::new(Status::Unavailable, "shipping does not ask this"))
    }
}

#[derive(Default)]
pub(crate) struct FakeFulfillment {
    pub(crate) calls: Mutex<Vec<(String, String, String)>>,
    pub(crate) fulfilled: Mutex<HashMap<String, String>>,
    pub(crate) answer: Mutex<HashMap<String, Status>>,
}

#[async_trait]
impl Fulfillment for FakeFulfillment {
    async fn report_fulfilled(
        &self,
        order_id: String,
        fulfiller: String,
        idempotency_key: String,
    ) -> Result<(), Error> {
        self.calls
            .lock()
            .unwrap()
            .push((order_id.clone(), fulfiller, idempotency_key.clone()));
        if let Some(status) = self.answer.lock().unwrap().get(&order_id) {
            return Err(Error::new(*status, "scripted answer"));
        }
        let mut fulfilled = self.fulfilled.lock().unwrap();
        match fulfilled.get(&order_id) {
            Some(key) if *key == idempotency_key => Ok(()),
            Some(_) => Err(Error::conflict("fulfilled under another key")),
            None => {
                fulfilled.insert(order_id, idempotency_key);
                Ok(())
            }
        }
    }
}

impl FakeFulfillment {
    pub(crate) fn calls_for(&self, order_id: &str) -> Vec<(String, String, String)> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.0 == order_id)
            .cloned()
            .collect()
    }
}

/// One call of `ask_partial_refund`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Asked {
    pub(crate) order_id: String,
    pub(crate) key: String,
    pub(crate) lines: Vec<RefundPieces>,
    pub(crate) lines_amount: i64,
    pub(crate) delivery_amount: i64,
}

/// Keeps what it accepted under its key, as store does, unless the order has a scripted answer.
#[derive(Default)]
pub(crate) struct FakeRefunds {
    pub(crate) asked: Mutex<Vec<Asked>>,
    pub(crate) held: Mutex<HashMap<String, PartialRefund>>,
    pub(crate) answers: Mutex<HashMap<String, PartialRefundAnswer>>,
    /// Every call about the order fails with this status; with `true` the request is taken all the same.
    pub(crate) down: Mutex<HashMap<String, (Status, bool)>>,
}

impl FakeRefunds {
    pub(crate) fn asked_for(&self, order_id: &str) -> Vec<Asked> {
        let asked = self.asked.lock().unwrap();
        asked.iter().filter(|a| a.order_id == order_id).cloned().collect()
    }

    pub(crate) fn stands(&self, key: &str, state: PartialRefundState) {
        self.held.lock().unwrap().get_mut(key).unwrap().state = state;
    }

    fn is_down(&self, order_id: &str) -> Option<(Error, bool)> {
        let down = self.down.lock().unwrap();
        down.get(order_id)
            .map(|(status, taken)| (Error::new(*status, "scripted answer"), *taken))
    }
}

#[async_trait]
impl PartialRefunds for FakeRefunds {
    async fn ask_partial_refund(
        &self,
        order_id: String,
        key: String,
        lines: Vec<RefundPieces>,
        lines_amount: i64,
        delivery_amount: i64,
    ) -> Result<PartialRefundAnswer, Error> {
        self.asked.lock().unwrap().push(Asked {
            order_id: order_id.clone(),
            key: key.clone(),
            lines,
            lines_amount,
            delivery_amount,
        });
        let down = self.is_down(&order_id);
        if let Some((e, false)) = down {
            return Err(e);
        }
        if let Some(answer) = self.answers.lock().unwrap().get(&order_id) {
            return Ok(answer.clone());
        }
        let mut held = self.held.lock().unwrap();
        let refund = held.entry(key.clone()).or_insert_with(|| PartialRefund {
            id: uuid(),
            key,
            order_id,
            state: PartialRefundState::Asked,
            lines_amount,
            delivery_amount,
            currency: "PLN".into(),
        });
        match down {
            Some((e, _)) => Err(e),
            None => Ok(PartialRefundAnswer::Accepted {
                refund_id: refund.id.clone(),
                state: refund.state,
            }),
        }
    }

    async fn find_partial_refund(&self, _refund_id: String) -> Result<Option<PartialRefund>, Error> {
        Err(Error::new(Status::Unavailable, "shipping does not ask this"))
    }

    async fn find_partial_refund_by_key(&self, key: String) -> Result<Option<PartialRefundByKey>, Error> {
        let held = self.held.lock().unwrap().get(&key).cloned();
        match held.as_ref().and_then(|h| self.is_down(&h.order_id)) {
            Some((e, _)) => Err(e),
            None => Ok(held.map(PartialRefundByKey::Accepted)),
        }
    }
}

pub(crate) struct Kit {
    pub(crate) pool: PgPool,
    pub(crate) svc: Arc<Service>,
    pub(crate) shipments: Arc<dyn Shipments>,
    pub(crate) delivery: Arc<dyn Delivery>,
    pub(crate) orders: Arc<FakeOrders>,
    pub(crate) fulfil: Arc<FakeFulfillment>,
    pub(crate) refunds: Arc<FakeRefunds>,
    pub(crate) problems: Arc<FakeProblems>,
    _transport: asyncevents::testing::TestTransport,
}

pub(crate) async fn kit(pool: &PgPool) -> Kit {
    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
    let orders = Arc::new(FakeOrders::default());
    let fulfil = Arc::new(FakeFulfillment::default());
    let refunds = Arc::new(FakeRefunds::default());
    let problems = Arc::new(FakeProblems::default());
    ctx.registry()
        .provide::<dyn Orders>(storeapi::orders_rpc::REGISTRY_KEY, orders.clone());
    ctx.registry()
        .provide::<dyn Fulfillment>(storeapi::fulfillment_rpc::REGISTRY_KEY, fulfil.clone());
    ctx.registry()
        .provide::<dyn PartialRefunds>(storeapi::partial_refunds_rpc::REGISTRY_KEY, refunds.clone());
    ctx.registry()
        .provide::<dyn OrderProblems>(storeapi::order_problems_rpc::REGISTRY_KEY, problems.clone());
    let m = ShippingModule::new();
    m.register(&ctx).unwrap();
    m.migrate(&ctx).await.unwrap();
    m.init(&ctx).unwrap();
    let reg = ctx.registry();
    Kit {
        pool: pool.clone(),
        svc: m.svc(),
        shipments: reg.require::<dyn Shipments>(shippingapi::shipments_rpc::REGISTRY_KEY),
        delivery: reg.require::<dyn Delivery>(shippingapi::delivery_rpc::REGISTRY_KEY),
        orders,
        fulfil,
        refunds,
        problems,
        _transport: transport,
    }
}

pub(crate) fn uuid() -> String {
    static N: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64;
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!(
        "{:08x}-{:04x}-4{:03x}-8{:03x}-{:012x}",
        (nanos >> 32) as u32,
        (nanos >> 16) as u16,
        (n >> 12) & 0xfff,
        n & 0xfff,
        nanos & 0xffff_ffff_ffff
    )
}

pub(crate) fn user() -> Identity {
    Identity::user(uuid())
}

pub(crate) fn uid(identity: &Identity) -> String {
    identity.user_id().unwrap().to_owned()
}

/// An unpaid order store has, made without a delivery method.
pub(crate) fn order(k: &Kit, owner: &Identity) -> String {
    let id = uuid();
    let unpaid = storeapi::Order {
        state: storeapi::OrderState::Pending,
        paid_at: None,
        paid_provider: None,
        ..bought(&id, owner)
    };
    k.orders.found.lock().unwrap().insert(id.clone(), Ok(unpaid));
    id
}

pub(crate) fn address(recipient: &str) -> Address {
    Address {
        recipient: recipient.into(),
        line1: "ul. Prosta 1".into(),
        line2: String::new(),
        postal_code: "00-001".into(),
        city: "Warszawa".into(),
        country: "PL".into(),
        phone: String::new(),
    }
}

/// What the ERP reads for an order set to `address` without an email.
pub(crate) fn to(address: Address) -> OrderAddress {
    OrderAddress {
        address,
        email: None,
        present: None,
    }
}

pub(crate) async fn shipment(k: &Kit, owner: &Identity) -> String {
    let id = order(k, owner);
    k.delivery
        .set_address(owner.clone(), id.clone(), address("Jan"), None, None, None, None)
        .await
        .unwrap();
    id
}

pub(crate) async fn record(
    k: &Kit,
    order_id: &str,
    status: ShipmentStatus,
    tracking: &str,
    key: &str,
) -> Result<(), Error> {
    k.shipments
        .record_status(
            order_id.into(),
            status,
            tracking.into(),
            SOURCE_ADMIN.into(),
            key.into(),
        )
        .await
}

pub(crate) async fn mark_paid(k: &Kit, order_id: &str, owner: &Identity) {
    let mut tx = k.pool.begin().await.unwrap();
    let e = storeevents::OrderPaid {
        order_id: order_id.into(),
        user_id: uid(owner),
        currency: "PLN".into(),
        total: 100,
        lines: Vec::new(),
        delivery: None,
        company_id: None,
    };
    k.svc.on_order_paid(&mut tx, &e).await.unwrap();
    tx.commit().await.unwrap();
}

pub(crate) async fn mark_refunded(k: &Kit, order_id: &str) {
    let mut tx = k.pool.begin().await.unwrap();
    let e = storeevents::OrderRefunded {
        order_id: order_id.into(),
        reason: storeevents::RefundReason::Refund,
        lines: Vec::new(),
    };
    k.svc.on_order_refunded(&mut tx, &e).await.unwrap();
    tx.commit().await.unwrap();
}

pub(crate) async fn stored(pool: &PgPool, order_id: &str) -> Option<(String, String)> {
    sqlx::query_as("SELECT status, tracking FROM shipping.shipments WHERE order_id = $1")
        .bind(order_id)
        .fetch_optional(pool)
        .await
        .unwrap()
}

pub(crate) async fn events(pool: &PgPool, order_id: &str) -> i64 {
    asyncevents::testing::events_count(pool, "shipping.status_changed", "order_id", order_id)
        .await
        .unwrap()
}

/// Deletes the status_changed events a test appended for these orders from the shared log.
pub(crate) async fn cleanup(pool: &PgPool, order_id: &str) {
    asyncevents::testing::cleanup_events(pool, "order_id", order_id)
        .await
        .unwrap();
}

/// Waits until `calls` transactions are parked on the user's lock; `ended` tells that one ran past it.
pub(crate) async fn wait_parked(pool: &PgPool, who: &Identity, calls: i64, ended: impl Fn() -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let parked: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND NOT granted \
              AND ((classid::bigint << 32) | objid::bigint) = hashtextextended('shipping.user/' || $1, 0)",
        )
        .bind(uid(who))
        .fetch_one(pool)
        .await
        .unwrap();
        if parked >= calls {
            return;
        }
        assert!(!ended(), "a call ran past the held user lock");
        assert!(
            std::time::Instant::now() < deadline,
            "the calls never parked on the user lock"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

pub(crate) async fn fire(svc: &Arc<Service>, pool: &PgPool, name: &str) {
    let mut tx = pool.begin().await.unwrap();
    let handler = PurgeSweepHandler { svc: svc.clone() };
    let delivery = bus::Delivery {
        event_id: "test",
        tx: bus::AnyTx::new(&mut *tx),
    };
    let payload = serde_json::to_vec(&serde_json::json!({ "name": name })).unwrap();
    handler.call(delivery, payload).await.unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn another_users_order_is_refused() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = order(&k, &owner);

    for (who, order_id) in [
        (user(), id.clone()),
        (owner.clone(), uuid()),
        (owner.clone(), "not-an-id".to_string()),
    ] {
        let e = k
            .delivery
            .set_address(who, order_id, address("Eve"), None, None, None, None)
            .await
            .unwrap_err();
        assert_eq!(e.status, Status::NotFound);
    }
    assert_eq!(stored(&pool, &id).await, None);

    let s = k
        .delivery
        .set_address(owner, id.clone(), address("Jan"), None, None, None, None)
        .await
        .unwrap();
    assert_eq!(s.status, ShipmentStatus::Awaiting);
    assert_eq!(stored(&pool, &id).await, Some(("awaiting".into(), String::new())));
    assert_eq!(events(&pool, &id).await, 1);
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn set_address_checks_the_address_and_the_caller() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = order(&k, &owner);
    let bad = [
        Address {
            recipient: String::new(),
            ..address("x")
        },
        Address {
            country: "pl".into(),
            ..address("x")
        },
        Address {
            country: "POL".into(),
            ..address("x")
        },
        Address {
            line1: "a".repeat(shippingapi::MAX_ADDRESS_LINE_BYTES + 1),
            ..address("x")
        },
        Address {
            phone: "1".repeat(shippingapi::MAX_PHONE_BYTES + 1),
            ..address("x")
        },
        address("Jan\u{202e}"),
        address("  "),
        Address {
            city: "\u{a0} ".into(),
            ..address("x")
        },
    ];
    for a in bad {
        let e = k
            .delivery
            .set_address(owner.clone(), id.clone(), a, None, None, None, None)
            .await
            .unwrap_err();
        assert_eq!(e.status, Status::Invalid);
    }
    let e = k
        .delivery
        .set_address(Identity::none(), id.clone(), address("x"), None, None, None, None)
        .await
        .unwrap_err();
    assert_eq!(e.status, Status::Invalid);
    assert_eq!(stored(&pool, &id).await, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn set_address_replaces_the_address_until_the_shipment_moves() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = shipment(&k, &owner).await;
    k.delivery
        .set_address(owner.clone(), id.clone(), address("Anna"), None, None, None, None)
        .await
        .unwrap();
    assert_eq!(
        k.shipments.address_for(id.clone()).await.unwrap(),
        Some(to(address("Anna")))
    );
    assert_eq!(events(&pool, &id).await, 1);

    record(&k, &id, ShipmentStatus::Shipped, "T-1", "k1").await.unwrap();
    let e = k
        .delivery
        .set_address(owner, id.clone(), address("Late"), None, None, None, None)
        .await
        .unwrap_err();
    assert_eq!(e.status, Status::Conflict);
    assert_eq!(
        k.shipments.address_for(id.clone()).await.unwrap(),
        Some(to(address("Anna")))
    );
    assert_eq!(k.shipments.address_for(uuid()).await.unwrap(), None);
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refunded_order_gets_no_shipment() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let id = order(&k, &owner);
    mark_paid(&k, &id, &owner).await;
    mark_refunded(&k, &id).await;
    let e = k
        .delivery
        .set_address(owner, id.clone(), address("Jan"), None, None, None, None)
        .await
        .unwrap_err();
    assert_eq!(e.status, Status::Conflict);
    assert_eq!(stored(&pool, &id).await, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn my_shipments_lists_only_paid_orders() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let owner = user();
    let unpaid = shipment(&k, &owner).await;
    let mut paid = Vec::new();
    for _ in 0..3 {
        let id = shipment(&k, &owner).await;
        mark_paid(&k, &id, &owner).await;
        paid.push(id);
    }
    let late = order(&k, &owner);
    mark_paid(&k, &late, &owner).await;
    k.delivery
        .set_address(owner.clone(), late.clone(), address("Jan"), None, None, None, None)
        .await
        .unwrap();
    paid.push(late);
    paid.reverse();

    let first = k.delivery.my_shipments(owner.clone(), String::new(), 3).await.unwrap();
    let ids: Vec<String> = first.items.iter().map(|s| s.order_id.clone()).collect();
    assert_eq!(ids, paid[..3]);
    assert_eq!(first.next_cursor, paid[2]);
    let second = k
        .delivery
        .my_shipments(owner.clone(), first.next_cursor, 3)
        .await
        .unwrap();
    let ids: Vec<String> = second.items.iter().map(|s| s.order_id.clone()).collect();
    assert_eq!(ids, paid[3..]);
    assert_eq!(second.next_cursor, "");
    assert!(k.shipments.address_for(unpaid.clone()).await.unwrap().is_some());

    let all = k.delivery.my_shipments(owner.clone(), String::new(), 0).await.unwrap();
    assert_eq!(all.items.len(), 4);
    assert!(k
        .delivery
        .my_shipments(user(), String::new(), 0)
        .await
        .unwrap()
        .items
        .is_empty());
    let e = k
        .delivery
        .my_shipments(owner.clone(), "garbage".into(), 1)
        .await
        .unwrap_err();
    assert_eq!(e.status, Status::Invalid);
    let e = k.delivery.my_shipments(owner, String::new(), -1).await.unwrap_err();
    assert_eq!(e.status, Status::Invalid);
    for id in paid.iter().chain([&unpaid]) {
        cleanup(&pool, id).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn purge_removes_the_address_and_keeps_the_status_rows() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let gone = user();
    let kept = user();
    let id = shipment(&k, &gone).await;
    let other = shipment(&k, &kept).await;
    record(&k, &id, ShipmentStatus::Shipped, "T-9", "k1").await.unwrap();

    let mut tx = pool.begin().await.unwrap();
    projection::plant_purged_user(&mut tx, &uid(&gone)).await.unwrap();
    projection::plant_purged_user(&mut tx, &uid(&gone)).await.unwrap();
    tx.commit().await.unwrap();

    fire(&k.svc, &pool, "some-other-schedule").await;
    assert!(k.shipments.address_for(id.clone()).await.unwrap().is_some());

    fire(&k.svc, &pool, projection::PURGE_SCHEDULE_NAME).await;
    assert_eq!(k.shipments.address_for(id.clone()).await.unwrap(), None);
    assert!(k.shipments.address_for(other.clone()).await.unwrap().is_some());
    assert_eq!(stored(&pool, &id).await, Some(("shipped".into(), "T-9".into())));
    let records: i64 = sqlx::query_scalar("SELECT count(*) FROM shipping.status_records WHERE order_id = $1")
        .bind(&id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(records, 1);
    let swept: bool = sqlx::query_scalar("SELECT swept_at IS NOT NULL FROM shipping.purged_users WHERE user_id = $1")
        .bind(uid(&gone))
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(swept);

    let again = order(&k, &gone);
    let e = k
        .delivery
        .set_address(gone, again, address("Jan"), None, None, None, None)
        .await
        .unwrap_err();
    assert_eq!(e.status, Status::NotFound);
    cleanup(&pool, &id).await;
    cleanup(&pool, &other).await;
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn set_address_parked_behind_an_uncommitted_tombstone_sees_it() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let doomed = user();
    let id = order(&k, &doomed);

    let mut purge = pool.begin().await.unwrap();
    projection::plant_purged_user(&mut purge, &uid(&doomed)).await.unwrap();

    let delivery = k.delivery.clone();
    let (who, order_id) = (doomed.clone(), id.clone());
    let racer = tokio::spawn(async move {
        delivery
            .set_address(who, order_id, address("Jan"), None, None, None, None)
            .await
    });
    wait_parked(&pool, &doomed, 1, || racer.is_finished()).await;
    purge.commit().await.unwrap();

    let e = racer.await.unwrap().unwrap_err();
    assert_eq!(e.status, Status::NotFound);
    assert_eq!(stored(&pool, &id).await, None);
    assert_eq!(k.shipments.address_for(id).await.unwrap(), None);
}
