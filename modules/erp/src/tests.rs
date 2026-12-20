use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use lifecycle::{Context, Module};
use opsapi::Error;
use shippingapi::{Address, ShipmentStatus, Shipments};
use sqlx::PgPool;
use storeapi::{CatalogFeed, ProductDecl, StockLevel, MAX_TITLE_BYTES};
use storeevents::{Line, OrderPaid, OrderRefunded, RefundReason};
use testdb::test_pool;

use crate::adapter::{DonePicking, ErpAdapter, ErpError, ErpProduct, NewSalesOrder, SalesOrder};
use crate::config::{provider_kind, ProviderKind};
use crate::fake::FakeErp;
use crate::projection;
use crate::sync::{picking_key, SyncRun};
use crate::worker::Outcome;
use crate::{ErpModule, Service};

type Report = (String, ShipmentStatus, String, String, String);

#[derive(Default)]
struct FakeShipments {
    addresses: Mutex<HashMap<String, Address>>,
    reports: Mutex<Vec<Report>>,
    unavailable_once_for: Mutex<Option<String>>,
}

#[async_trait]
impl Shipments for FakeShipments {
    async fn record_status(
        &self,
        order_id: String,
        status: ShipmentStatus,
        tracking: String,
        source: String,
        idempotency_key: String,
    ) -> Result<(), Error> {
        let down = {
            let mut once = self.unavailable_once_for.lock().unwrap();
            if once.as_deref() == Some(order_id.as_str()) {
                once.take().is_some()
            } else {
                false
            }
        };
        self.reports
            .lock()
            .unwrap()
            .push((order_id, status, tracking, source, idempotency_key));
        if down {
            return Err(Error::unavailable("shipping is down"));
        }
        Ok(())
    }

    async fn address_for(&self, order_id: String) -> Result<Option<Address>, Error> {
        Ok(self.addresses.lock().unwrap().get(&order_id).cloned())
    }
}

/// Store's feed rules (D3): a level applies only with a newer `source_rev`, and drops the
/// committed lines of the reflected orders for the products whose level it applies.
#[derive(Default)]
struct FakeStoreState {
    products: HashMap<String, ProductDecl>,
    levels: HashMap<String, (i64, i64)>,
    committed: Vec<(String, String, i64)>,
    retired: Vec<String>,
    stock_calls: Vec<(Vec<StockLevel>, Vec<String>)>,
}

#[derive(Default)]
struct FakeCatalog(Mutex<FakeStoreState>);

impl FakeCatalog {
    fn commit(&self, order_id: &str, external_ref: &str, quantity: i64) {
        self.0
            .lock()
            .unwrap()
            .committed
            .push((order_id.into(), external_ref.into(), quantity));
    }

    fn available(&self, external_ref: &str) -> i64 {
        let s = self.0.lock().unwrap();
        let level = s.levels.get(external_ref).map_or(0, |(level, _)| *level);
        let committed: i64 = s
            .committed
            .iter()
            .filter(|(_, r, _)| r == external_ref)
            .map(|(_, _, q)| q)
            .sum();
        level - committed
    }

    fn level(&self, external_ref: &str) -> Option<(i64, i64)> {
        self.0.lock().unwrap().levels.get(external_ref).copied()
    }
}

#[async_trait]
impl CatalogFeed for FakeCatalog {
    async fn upsert_products(&self, source: String, decls: Vec<ProductDecl>) -> Result<(), Error> {
        assert_eq!(source, projection::SOURCE);
        if decls
            .iter()
            .any(|d| d.title.is_empty() || d.title.len() > MAX_TITLE_BYTES)
        {
            return Err(Error::invalid(format!("title must be 1..={MAX_TITLE_BYTES} bytes")));
        }
        let mut s = self.0.lock().unwrap();
        for d in decls {
            s.retired.retain(|r| r != &d.external_ref);
            s.products.insert(d.external_ref.clone(), d);
        }
        Ok(())
    }

    async fn set_stock(
        &self,
        source: String,
        levels: Vec<StockLevel>,
        reflected_orders: Vec<String>,
    ) -> Result<(), Error> {
        assert_eq!(source, projection::SOURCE);
        let mut s = self.0.lock().unwrap();
        s.stock_calls.push((levels.clone(), reflected_orders.clone()));
        for l in levels {
            if !s.products.contains_key(&l.external_ref) {
                continue;
            }
            if s.levels
                .get(&l.external_ref)
                .is_some_and(|(_, rev)| *rev >= l.source_rev)
            {
                continue;
            }
            s.levels.insert(l.external_ref.clone(), (l.level, l.source_rev));
            s.committed
                .retain(|(o, r, _)| !(r == &l.external_ref && reflected_orders.contains(o)));
        }
        Ok(())
    }

    async fn retire(&self, source: String, external_ref: String) -> Result<(), Error> {
        assert_eq!(source, projection::SOURCE);
        self.0.lock().unwrap().retired.push(external_ref);
        Ok(())
    }
}

/// The fake ERP that creates the sales order and then loses the answer.
struct LoseCreateAnswer(FakeErp);

#[async_trait]
impl ErpAdapter for LoseCreateAnswer {
    async fn find_sales_order(&self, reference: &str) -> Result<Option<SalesOrder>, ErpError> {
        self.0.find_sales_order(reference).await
    }
    async fn create_sales_order(&self, order: &NewSalesOrder) -> Result<String, ErpError> {
        self.0.create_sales_order(order).await?;
        Err(ErpError::Unavailable("connection reset".into()))
    }
    async fn confirm_sales_order(&self, id: &str) -> Result<(), ErpError> {
        self.0.confirm_sales_order(id).await
    }
    async fn cancel_sales_order(&self, id: &str) -> Result<(), ErpError> {
        self.0.cancel_sales_order(id).await
    }
    async fn list_products(&self) -> Result<Vec<ErpProduct>, ErpError> {
        self.0.list_products().await
    }
    async fn done_pickings(&self) -> Result<Vec<DonePicking>, ErpError> {
        self.0.done_pickings().await
    }
}

/// The fake ERP whose confirm is unreachable.
struct ConfirmDown(FakeErp);

#[async_trait]
impl ErpAdapter for ConfirmDown {
    async fn find_sales_order(&self, reference: &str) -> Result<Option<SalesOrder>, ErpError> {
        self.0.find_sales_order(reference).await
    }
    async fn create_sales_order(&self, order: &NewSalesOrder) -> Result<String, ErpError> {
        self.0.create_sales_order(order).await
    }
    async fn confirm_sales_order(&self, _id: &str) -> Result<(), ErpError> {
        Err(ErpError::Unavailable("confirm is down".into()))
    }
    async fn cancel_sales_order(&self, id: &str) -> Result<(), ErpError> {
        self.0.cancel_sales_order(id).await
    }
    async fn list_products(&self) -> Result<Vec<ErpProduct>, ErpError> {
        self.0.list_products().await
    }
    async fn done_pickings(&self) -> Result<Vec<DonePicking>, ErpError> {
        self.0.done_pickings().await
    }
}

/// The fake ERP that rejects the confirm.
struct ConfirmRejected(FakeErp);

#[async_trait]
impl ErpAdapter for ConfirmRejected {
    async fn find_sales_order(&self, reference: &str) -> Result<Option<SalesOrder>, ErpError> {
        self.0.find_sales_order(reference).await
    }
    async fn create_sales_order(&self, order: &NewSalesOrder) -> Result<String, ErpError> {
        self.0.create_sales_order(order).await
    }
    async fn confirm_sales_order(&self, _id: &str) -> Result<(), ErpError> {
        Err(ErpError::Rejected("credit limit".into()))
    }
    async fn cancel_sales_order(&self, id: &str) -> Result<(), ErpError> {
        self.0.cancel_sales_order(id).await
    }
    async fn list_products(&self) -> Result<Vec<ErpProduct>, ErpError> {
        self.0.list_products().await
    }
    async fn done_pickings(&self) -> Result<Vec<DonePicking>, ErpError> {
        self.0.done_pickings().await
    }
}

/// The fake ERP whose picking completes between the search and the cancel.
struct PickedBeforeCancel {
    fake: FakeErp,
    reference: String,
}

#[async_trait]
impl ErpAdapter for PickedBeforeCancel {
    async fn find_sales_order(&self, reference: &str) -> Result<Option<SalesOrder>, ErpError> {
        self.fake.find_sales_order(reference).await
    }
    async fn create_sales_order(&self, order: &NewSalesOrder) -> Result<String, ErpError> {
        self.fake.create_sales_order(order).await
    }
    async fn confirm_sales_order(&self, id: &str) -> Result<(), ErpError> {
        self.fake.confirm_sales_order(id).await
    }
    async fn cancel_sales_order(&self, id: &str) -> Result<(), ErpError> {
        self.fake.complete_picking(&self.reference, "").await?;
        self.fake.cancel_sales_order(id).await
    }
    async fn list_products(&self) -> Result<Vec<ErpProduct>, ErpError> {
        self.fake.list_products().await
    }
    async fn done_pickings(&self) -> Result<Vec<DonePicking>, ErpError> {
        self.fake.done_pickings().await
    }
}

struct Kit {
    pool: PgPool,
    svc: Arc<Service>,
    fake: FakeErp,
    shipments: Arc<FakeShipments>,
    store: Arc<FakeCatalog>,
    _transport: asyncevents::testing::TestTransport,
}

async fn kit(pool: &PgPool) -> Kit {
    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
    let shipments = Arc::new(FakeShipments::default());
    ctx.registry()
        .provide::<dyn Shipments>(shippingapi::shipments_rpc::REGISTRY_KEY, shipments.clone());
    let store = Arc::new(FakeCatalog::default());
    ctx.registry()
        .provide::<dyn CatalogFeed>(storeapi::catalog_feed_rpc::REGISTRY_KEY, store.clone());
    let m = ErpModule::with_provider("fake");
    m.register(&ctx).unwrap();
    m.migrate(&ctx).await.unwrap();
    m.init(&ctx).unwrap();
    Kit {
        pool: pool.clone(),
        svc: m.svc(),
        fake: FakeErp::new(pool.clone()),
        shipments,
        store,
        _transport: transport,
    }
}

fn uuid() -> String {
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

fn lines(source: &str) -> Vec<Line> {
    vec![Line {
        index: 0,
        product_id: "product-1".into(),
        kind: "physical".into(),
        source: source.into(),
        external_ref: "DESK-1".into(),
        quantity: 2,
        unit_price: 4_999,
    }]
}

fn address() -> Address {
    Address {
        recipient: "Jan".into(),
        line1: "ul. Prosta 1".into(),
        line2: String::new(),
        postal_code: "00-001".into(),
        city: "Warszawa".into(),
        country: "PL".into(),
        phone: String::new(),
    }
}

impl Kit {
    async fn paid_with(&self, order_id: &str, source: &str) {
        let mut conn = self.pool.acquire().await.unwrap();
        let e = OrderPaid {
            order_id: order_id.into(),
            user_id: uuid(),
            currency: "PLN".into(),
            total: 9_998,
            lines: lines(source),
        };
        projection::on_order_paid(&mut conn, &e).await.unwrap();
    }

    async fn paid(&self, order_id: &str) {
        self.paid_with(order_id, projection::SOURCE).await;
    }

    async fn refunded(&self, order_id: &str, reason: RefundReason) {
        let mut conn = self.pool.acquire().await.unwrap();
        let e = OrderRefunded {
            order_id: order_id.into(),
            reason,
            lines: lines(projection::SOURCE),
        };
        projection::on_order_refunded(&mut conn, &e).await.unwrap();
    }

    fn set_address(&self, order_id: &str) {
        self.shipments
            .addresses
            .lock()
            .unwrap()
            .insert(order_id.into(), address());
    }

    async fn run_with(&self, adapter: &dyn ErpAdapter, order_id: &str) -> bool {
        match self.svc.claim_job(Some(order_id)).await.unwrap() {
            Some(job) => {
                self.svc.run_job(adapter, &job).await.unwrap();
                true
            }
            None => false,
        }
    }

    async fn run(&self, order_id: &str) -> bool {
        self.run_with(self.svc.adapter(), order_id).await
    }

    async fn make_due(&self, order_id: &str) {
        sqlx::query("UPDATE erp.order_jobs SET next_attempt_at = now() WHERE order_id = $1")
            .bind(order_id)
            .execute(&self.pool)
            .await
            .unwrap();
    }

    async fn job(&self, order_id: &str) -> (String, String, Option<String>) {
        sqlx::query_as("SELECT state, erp_ref, last_error FROM erp.order_jobs WHERE order_id = $1")
            .bind(order_id)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    async fn sales_orders(&self, order_id: &str) -> Vec<(String, String)> {
        sqlx::query_as("SELECT id, state FROM erp.fake_sales_orders WHERE reference = $1 ORDER BY created_at")
            .bind(order_id)
            .fetch_all(&self.pool)
            .await
            .unwrap()
    }

    async fn attention(&self, order_id: &str) -> Vec<String> {
        sqlx::query_scalar("SELECT reason FROM erp.attention WHERE order_id = $1")
            .bind(order_id)
            .fetch_all(&self.pool)
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn a_crash_after_the_erp_created_the_order_creates_no_second_one() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let order = uuid();
    k.paid(&order).await;
    k.set_address(&order);

    let first = k.svc.claim_job(Some(&order)).await.unwrap().unwrap();
    let lost = LoseCreateAnswer(FakeErp::new(pool.clone()));
    assert!(matches!(k.svc.process_job(&lost, &first).await, Outcome::Retry(_)));
    assert_eq!(k.sales_orders(&order).await.len(), 1);

    k.make_due(&order).await;
    assert!(k.run(&order).await);
    let so = k.sales_orders(&order).await;
    assert_eq!(
        so.len(),
        1,
        "the retry found the order by reference instead of creating another"
    );
    assert_eq!(so[0].1, "sale");
    assert_eq!(k.job(&order).await, ("confirmed".into(), so[0].0.clone(), None));

    k.svc
        .record_job(&first, Outcome::Retry("the crashed worker wakes up".into()))
        .await
        .unwrap();
    assert_eq!(
        k.job(&order).await.0,
        "confirmed",
        "a stale lease cannot overwrite the newer outcome"
    );
}

#[tokio::test]
async fn an_order_without_an_address_waits() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let order = uuid();
    k.paid(&order).await;

    assert!(k.run(&order).await);
    let (state, _, error) = k.job(&order).await;
    assert_eq!(state, "pending");
    assert_eq!(error.as_deref(), Some("waiting for the delivery address"));
    assert!(k.sales_orders(&order).await.is_empty());
    assert!(!k.run(&order).await, "the wait is a backoff, not a hot loop");

    k.set_address(&order);
    k.make_due(&order).await;
    assert!(k.run(&order).await);
    assert_eq!(k.job(&order).await.0, "confirmed");
    assert_eq!(k.sales_orders(&order).await.len(), 1);
}

#[tokio::test]
async fn a_refund_before_confirmation_cancels_the_sales_order() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let order = uuid();
    k.paid(&order).await;
    k.set_address(&order);

    let down = ConfirmDown(FakeErp::new(pool.clone()));
    assert!(k.run_with(&down, &order).await);
    assert_eq!(k.sales_orders(&order).await[0].1, "draft");
    assert_eq!(k.job(&order).await.0, "pending");

    k.refunded(&order, RefundReason::Refund).await;
    k.make_due(&order).await;
    assert!(k.run(&order).await);
    let so = k.sales_orders(&order).await;
    assert_eq!(so.len(), 1);
    assert_eq!(so[0].1, "cancel");
    assert_eq!(k.job(&order).await.0, "cancelled");
}

#[tokio::test]
async fn a_refund_before_any_sales_order_creates_none() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let order = uuid();
    k.paid(&order).await;
    assert!(k.run(&order).await);

    k.refunded(&order, RefundReason::Refund).await;
    k.set_address(&order);
    k.make_due(&order).await;
    assert!(k.run(&order).await);
    assert_eq!(k.job(&order).await.0, "cancelled");
    assert!(k.sales_orders(&order).await.is_empty());
}

#[tokio::test]
async fn a_refund_after_confirmation_cancels_the_sales_order() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let order = uuid();
    k.paid(&order).await;
    k.set_address(&order);
    assert!(k.run(&order).await);
    assert_eq!(k.job(&order).await.0, "confirmed");

    k.refunded(&order, RefundReason::Refund).await;
    assert!(k.run(&order).await, "a refund makes a confirmed job due at once");
    assert_eq!(k.job(&order).await.0, "cancelled");
    assert_eq!(k.sales_orders(&order).await[0].1, "cancel");
}

#[tokio::test]
async fn a_refund_after_the_picking_is_done_sets_attention() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let order = uuid();
    k.paid(&order).await;
    k.set_address(&order);
    assert!(k.run(&order).await);
    assert!(k.fake.complete_picking(&order, "").await.unwrap());

    k.refunded(&order, RefundReason::Refund).await;
    assert!(k.run(&order).await);
    assert_eq!(k.job(&order).await.0, "attention");
    assert_eq!(k.attention(&order).await, vec!["refund_after_shipped".to_owned()]);
    assert_eq!(
        k.sales_orders(&order).await[0].1,
        "sale",
        "a shipped sales order is not cancelled"
    );
}

#[tokio::test]
async fn a_refund_of_a_parked_job_cancels_the_sales_order() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let order = uuid();
    k.paid(&order).await;
    k.set_address(&order);

    let rejected = ConfirmRejected(FakeErp::new(pool.clone()));
    assert!(k.run_with(&rejected, &order).await);
    assert_eq!(k.job(&order).await.0, "parked");
    assert_eq!(k.sales_orders(&order).await[0].1, "draft");

    k.refunded(&order, RefundReason::Refund).await;
    assert!(k.run(&order).await, "a refund makes a parked job due at once");
    assert_eq!(k.job(&order).await.0, "cancelled");
    assert_eq!(k.sales_orders(&order).await[0].1, "cancel");
}

#[tokio::test]
async fn a_picking_done_between_search_and_cancel_sets_attention() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let order = uuid();
    k.paid(&order).await;
    k.set_address(&order);
    assert!(k.run(&order).await);
    assert_eq!(k.job(&order).await.0, "confirmed");

    k.refunded(&order, RefundReason::Refund).await;
    let racing = PickedBeforeCancel {
        fake: FakeErp::new(pool.clone()),
        reference: order.clone(),
    };
    assert!(k.run_with(&racing, &order).await);
    assert_eq!(k.job(&order).await.0, "attention");
    assert_eq!(k.attention(&order).await, vec!["refund_after_shipped".to_owned()]);
    assert_eq!(k.sales_orders(&order).await[0].1, "sale");
}

#[tokio::test]
async fn a_refund_during_a_confirm_in_flight_is_not_lost() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let order = uuid();
    k.paid(&order).await;
    k.set_address(&order);

    let job = k.svc.claim_job(Some(&order)).await.unwrap().unwrap();
    let outcome = k.svc.process_job(k.svc.adapter(), &job).await;
    assert!(matches!(outcome, Outcome::Confirmed(_)));
    k.refunded(&order, RefundReason::Refund).await;
    k.svc.record_job(&job, outcome).await.unwrap();
    assert_eq!(k.job(&order).await.0, "pending");

    assert!(k.run(&order).await);
    assert_eq!(k.job(&order).await.0, "cancelled");
    assert_eq!(k.sales_orders(&order).await[0].1, "cancel");
}

#[tokio::test]
async fn a_refund_during_a_run_that_parks_is_not_lost() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let order = uuid();
    k.paid(&order).await;
    k.set_address(&order);

    let rejected = ConfirmRejected(FakeErp::new(pool.clone()));
    let job = k.svc.claim_job(Some(&order)).await.unwrap().unwrap();
    let outcome = k.svc.process_job(&rejected, &job).await;
    assert!(matches!(outcome, Outcome::Park(_)));
    k.refunded(&order, RefundReason::Refund).await;
    k.svc.record_job(&job, outcome).await.unwrap();
    assert_eq!(k.job(&order).await.0, "pending");

    assert!(k.run(&order).await);
    assert_eq!(k.job(&order).await.0, "cancelled");
    assert_eq!(k.sales_orders(&order).await[0].1, "cancel");
}

#[tokio::test]
async fn replayed_facts_queue_one_job_and_other_sources_none() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let order = uuid();
    k.paid(&order).await;
    k.set_address(&order);
    assert!(k.run(&order).await);
    k.paid(&order).await;
    assert_eq!(
        k.job(&order).await.0,
        "confirmed",
        "a replayed paid fact changes nothing"
    );

    k.refunded(&order, RefundReason::Refund).await;
    assert!(k.run(&order).await);
    k.refunded(&order, RefundReason::Chargeback).await;
    assert_eq!(k.job(&order).await.0, "cancelled");
    assert!(!k.run(&order).await, "a second reversal queues no work");

    let own = uuid();
    k.paid_with(&own, "own").await;
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM erp.order_jobs WHERE order_id = $1")
        .bind(&own)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows, 0);
}

#[tokio::test]
async fn user_deleted_plants_one_tombstone() {
    let Some(pool) = test_pool().await else { return };
    let _k = kit(&pool).await;
    let user = uuid();
    let mut conn = pool.acquire().await.unwrap();
    projection::plant_purged_user(&mut conn, &user).await.unwrap();
    projection::plant_purged_user(&mut conn, &user).await.unwrap();
    let rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM erp.purged_users WHERE user_id = $1 AND anonymized_at IS NULL")
            .bind(&user)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(rows, 1);
}

#[test]
fn erp_provider_is_required_and_known() {
    assert_eq!(provider_kind(Some("fake")).unwrap(), ProviderKind::Fake);
    assert_eq!(provider_kind(Some(" fake ")).unwrap(), ProviderKind::Fake);
    assert!(provider_kind(None).is_err());
    assert!(provider_kind(Some("")).is_err());
    assert!(provider_kind(Some("odoo")).is_err());
}

#[tokio::test]
async fn a_missing_provider_builds_and_fails_at_migrate() {
    let Some(pool) = test_pool().await else { return };
    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
    ctx.registry().provide::<dyn Shipments>(
        shippingapi::shipments_rpc::REGISTRY_KEY,
        Arc::new(FakeShipments::default()),
    );
    ctx.registry().provide::<dyn CatalogFeed>(
        storeapi::catalog_feed_rpc::REGISTRY_KEY,
        Arc::new(FakeCatalog::default()),
    );
    let m = ErpModule::with_provider("");
    m.register(&ctx).unwrap();
    m.init(&ctx).unwrap();
    let err = m.migrate(&ctx).await.unwrap_err().to_string();
    assert!(err.contains("ERP_PROVIDER is required"), "{err}");
    assert!(m.start(&ctx).await.is_err());

    let unknown = ErpModule::with_provider("odoo");
    let err = unknown.register(&ctx).unwrap_err().to_string();
    assert!(err.contains("is not a known ERP provider"), "{err}");
}

/// The sync passes of one source share `erp.sync_state` and the fake ERP's tables, so the sync
/// tests run one at a time and each asserts only on its own references and orders.
static SYNC_SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn product(external_ref: &str, level: i64) -> ErpProduct {
    ErpProduct {
        external_ref: external_ref.into(),
        title: format!("Desk {external_ref}"),
        description: String::new(),
        price: 4_999,
        currency: "PLN".into(),
        active: true,
        level,
    }
}

fn unique_ref() -> String {
    format!("SKU-{}", uuid())
}

impl Kit {
    async fn paid_for(&self, order_id: &str, user_id: &str, external_ref: &str, quantity: i64) {
        let mut conn = self.pool.acquire().await.unwrap();
        let e = OrderPaid {
            order_id: order_id.into(),
            user_id: user_id.into(),
            currency: "PLN".into(),
            total: 4_999 * quantity,
            lines: vec![Line {
                index: 0,
                product_id: format!("product-{external_ref}"),
                kind: "physical".into(),
                source: projection::SOURCE.into(),
                external_ref: external_ref.into(),
                quantity,
                unit_price: 4_999,
            }],
        };
        projection::on_order_paid(&mut conn, &e).await.unwrap();
        self.store.commit(order_id, external_ref, quantity);
    }

    async fn sync(&self) -> SyncRun {
        self.make_sync_due().await;
        self.svc.run_sync().await.unwrap()
    }

    async fn make_sync_due(&self) {
        let mut conn = self.pool.acquire().await.unwrap();
        crate::sync::mark_due_on(&mut conn).await.unwrap();
    }

    async fn reflected(&self, order_id: &str) -> bool {
        sqlx::query_scalar("SELECT reflected_at IS NOT NULL FROM erp.order_jobs WHERE order_id = $1")
            .bind(order_id)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    async fn sales_order_id(&self, order_id: &str) -> String {
        self.sales_orders(order_id).await.remove(0).0
    }

    fn reports_for(&self, order_id: &str) -> Vec<Report> {
        self.shipments
            .reports
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.0 == order_id)
            .cloned()
            .collect()
    }

    fn stock_calls_with(&self, external_ref: &str) -> Vec<(Vec<StockLevel>, Vec<String>)> {
        self.store
            .0
            .lock()
            .unwrap()
            .stock_calls
            .iter()
            .filter(|(levels, _)| levels.iter().any(|l| l.external_ref == external_ref))
            .cloned()
            .collect()
    }
}

#[tokio::test]
async fn a_fake_level_change_reaches_store() {
    let Some(pool) = test_pool().await else { return };
    let _serial = SYNC_SERIAL.lock().await;
    let k = kit(&pool).await;
    let sku = unique_ref();
    k.fake.put_product(&product(&sku, 10)).await.unwrap();

    assert!(matches!(k.sync().await, SyncRun::Ran(_)));
    let (level, first_rev) = k.store.level(&sku).expect("the level reached store");
    assert_eq!(level, 10);
    assert_eq!(k.store.0.lock().unwrap().products[&sku].offer.price, 4_999);

    k.fake.put_product(&product(&sku, 7)).await.unwrap();
    assert!(matches!(k.sync().await, SyncRun::Ran(_)));
    let (level, rev) = k.store.level(&sku).unwrap();
    assert_eq!(level, 7);
    assert!(rev > first_rev, "each pass sends a newer source_rev");
}

#[tokio::test]
async fn an_unconfirmed_order_holds_its_level_until_confirmed_then_both_arrive_together() {
    let Some(pool) = test_pool().await else { return };
    let _serial = SYNC_SERIAL.lock().await;
    let k = kit(&pool).await;
    let sku = unique_ref();
    k.fake.put_product(&product(&sku, 10)).await.unwrap();
    k.sync().await;
    assert_eq!(k.store.available(&sku), 10);

    let order = uuid();
    k.paid_for(&order, &uuid(), &sku, 2).await;
    k.set_address(&order);
    assert_eq!(k.store.available(&sku), 8);

    // The ERP confirms but the answer is lost: the job stays sent and unconfirmed.
    let down = ConfirmDown(FakeErp::new(pool.clone()));
    assert!(k.run_with(&down, &order).await);
    assert_eq!(k.job(&order).await.0, "pending");
    let so = k.sales_order_id(&order).await;
    k.fake.confirm_sales_order(&so).await.unwrap();

    k.sync().await;
    assert_eq!(
        k.stock_calls_with(&sku).len(),
        1,
        "no level for a product with an order in flight"
    );
    assert_eq!(k.store.available(&sku), 8, "available does not dip twice");

    k.make_due(&order).await;
    assert!(k.run(&order).await);
    assert_eq!(k.job(&order).await.0, "confirmed");
    k.sync().await;
    let calls = k.stock_calls_with(&sku);
    let (levels, reflected) = calls.last().unwrap();
    assert_eq!(levels.iter().find(|l| l.external_ref == sku).unwrap().level, 8);
    assert!(
        reflected.contains(&order),
        "the level and its reflected order arrive in one call"
    );
    assert_eq!(k.store.available(&sku), 8);
    assert!(k.reflected(&order).await);

    k.sync().await;
    let calls = k.stock_calls_with(&sku);
    assert!(
        !calls.last().unwrap().1.contains(&order),
        "a reflected order is sent once"
    );
}

#[tokio::test]
async fn a_vanished_product_is_retired_once() {
    let Some(pool) = test_pool().await else { return };
    let _serial = SYNC_SERIAL.lock().await;
    let k = kit(&pool).await;
    let (kept, gone) = (unique_ref(), unique_ref());
    k.fake.put_product(&product(&kept, 3)).await.unwrap();
    k.fake.put_product(&product(&gone, 3)).await.unwrap();
    k.sync().await;

    k.fake.remove_product(&gone).await.unwrap();
    k.sync().await;
    k.sync().await;
    let retired = k.store.0.lock().unwrap().retired.clone();
    assert_eq!(retired.iter().filter(|r| **r == gone).count(), 1);
    assert!(!retired.contains(&kept));
}

#[tokio::test]
async fn a_done_picking_marks_the_shipment_shipped_once_under_a_stable_key() {
    let Some(pool) = test_pool().await else { return };
    let _serial = SYNC_SERIAL.lock().await;
    let k = kit(&pool).await;
    let order = uuid();
    k.paid_for(&order, &uuid(), &unique_ref(), 1).await;
    k.set_address(&order);
    assert!(k.run(&order).await);
    assert!(k.fake.complete_picking(&order, "TRK-1").await.unwrap());

    *k.shipments.unavailable_once_for.lock().unwrap() = Some(order.clone());
    k.make_sync_due().await;
    assert!(k.svc.run_sync().await.is_err(), "shipping down fails the pass");
    k.sync().await;
    k.sync().await;

    let reports = k.reports_for(&order);
    assert_eq!(reports.len(), 2, "one failed call, one accepted, none after");
    let so = k.sales_order_id(&order).await;
    let key = picking_key(&DonePicking {
        picking_id: so,
        reference: order.clone(),
        tracking: "TRK-1".into(),
    });
    for r in &reports {
        assert_eq!(r.1, ShipmentStatus::Shipped);
        assert_eq!(r.2, "TRK-1");
        assert_eq!(r.3, shippingapi::SOURCE_ERP);
        assert_eq!(r.4, key, "the retry reuses the key");
    }
}

/// The fake ERP whose product list waits until the test lets it go.
struct GatedList {
    fake: FakeErp,
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Semaphore>,
}

#[async_trait]
impl ErpAdapter for GatedList {
    async fn find_sales_order(&self, reference: &str) -> Result<Option<SalesOrder>, ErpError> {
        self.fake.find_sales_order(reference).await
    }
    async fn create_sales_order(&self, order: &NewSalesOrder) -> Result<String, ErpError> {
        self.fake.create_sales_order(order).await
    }
    async fn confirm_sales_order(&self, id: &str) -> Result<(), ErpError> {
        self.fake.confirm_sales_order(id).await
    }
    async fn cancel_sales_order(&self, id: &str) -> Result<(), ErpError> {
        self.fake.cancel_sales_order(id).await
    }
    async fn list_products(&self) -> Result<Vec<ErpProduct>, ErpError> {
        self.entered.notify_one();
        let _permit = self.release.acquire().await.unwrap();
        self.fake.list_products().await
    }
    async fn done_pickings(&self) -> Result<Vec<DonePicking>, ErpError> {
        self.fake.done_pickings().await
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_sync_of_the_same_source_skips_while_one_runs_and_runs_after() {
    let Some(pool) = test_pool().await else { return };
    let _serial = SYNC_SERIAL.lock().await;
    let k = kit(&pool).await;
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Semaphore::new(0));
    let gated = Service::new(pool.clone());
    let _ = gated.adapter.set(Arc::new(GatedList {
        fake: FakeErp::new(pool.clone()),
        entered: entered.clone(),
        release: release.clone(),
    }));
    let _ = gated.shipments.set(k.shipments.clone());
    let _ = gated.catalog.set(k.store.clone());
    let gated = Arc::new(gated);

    k.make_sync_due().await;
    let first = tokio::spawn({
        let gated = gated.clone();
        async move { gated.run_sync().await.unwrap() }
    });
    tokio::time::timeout(std::time::Duration::from_secs(30), entered.notified())
        .await
        .expect("the first sync reaches the ERP");

    k.make_sync_due().await;
    let second = tokio::time::timeout(std::time::Duration::from_secs(10), k.svc.run_sync())
        .await
        .expect("the second sync does not wait on the first one's calls")
        .unwrap();
    assert_eq!(second, SyncRun::Skipped);

    release.add_permits(1);
    let first = tokio::time::timeout(std::time::Duration::from_secs(30), first)
        .await
        .expect("the first sync ends once released")
        .unwrap();
    assert!(matches!(first, SyncRun::Ran(_)));
    assert!(
        matches!(k.svc.run_sync().await.unwrap(), SyncRun::Ran(_)),
        "the skipped pass stays due and runs once the claim is free"
    );
}

/// A store whose product upserts never answer, as a handler still running after the caller's
/// stream was reset.
struct HungUpsert;

#[async_trait]
impl CatalogFeed for HungUpsert {
    async fn upsert_products(&self, _source: String, _decls: Vec<ProductDecl>) -> Result<(), Error> {
        std::future::pending().await
    }
    async fn set_stock(&self, _: String, _: Vec<StockLevel>, _: Vec<String>) -> Result<(), Error> {
        Ok(())
    }
    async fn retire(&self, _: String, _: String) -> Result<(), Error> {
        Ok(())
    }
}

#[tokio::test]
async fn a_store_call_that_times_out_keeps_the_claim_so_the_next_pass_skips() {
    let Some(pool) = test_pool().await else { return };
    let _serial = SYNC_SERIAL.lock().await;
    let k = kit(&pool).await;
    k.fake.put_product(&product(&unique_ref(), 3)).await.unwrap();
    let hung = Service::new(pool.clone());
    let _ = hung.adapter.set(Arc::new(FakeErp::new(pool.clone())));
    let _ = hung.shipments.set(k.shipments.clone());
    let _ = hung.catalog.set(Arc::new(HungUpsert));

    k.make_sync_due().await;
    let first = hung.run_sync().await;
    k.make_sync_due().await;
    let second = k.svc.run_sync().await;
    let held: bool =
        sqlx::query_scalar("SELECT lease_until > now() + interval '500 seconds' FROM erp.sync_state WHERE source = $1")
            .bind(projection::SOURCE)
            .fetch_one(&pool)
            .await
            .unwrap();
    sqlx::query("UPDATE erp.sync_state SET lease_until = to_timestamp(0), due = false WHERE source = $1")
        .bind(projection::SOURCE)
        .execute(&pool)
        .await
        .unwrap();

    let err = first.expect_err("the pass ends on the timed-out upsert");
    assert!(err.msg.contains("timed out"), "{}", err.msg);
    assert_eq!(
        second.unwrap(),
        SyncRun::Skipped,
        "the claim outlives the timed-out call"
    );
    assert!(held, "the claim is held for another lease");
}

#[tokio::test]
async fn a_purged_buyer_parks_the_job_with_address_purged() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let (order, user) = (uuid(), uuid());
    k.paid_for(&order, &user, &unique_ref(), 1).await;
    k.set_address(&order);
    let mut conn = pool.acquire().await.unwrap();
    projection::plant_purged_user(&mut conn, &user).await.unwrap();
    drop(conn);

    assert!(k.run(&order).await);
    assert_eq!(k.job(&order).await.0, "parked");
    assert_eq!(k.attention(&order).await, vec!["address_purged".to_owned()]);
    assert!(k.sales_orders(&order).await.is_empty(), "nothing reaches the ERP");
    assert!(!k.run(&order).await, "a parked job is not claimed again");
}

async fn skipped_reason(pool: &PgPool, external_ref: &str) -> Option<String> {
    sqlx::query_scalar("SELECT reason FROM erp.skipped_products WHERE source = $1 AND external_ref = $2")
        .bind(projection::SOURCE)
        .bind(external_ref)
        .fetch_optional(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn an_invalid_product_does_not_block_the_valid_ones_and_is_recorded() {
    let Some(pool) = test_pool().await else { return };
    let _serial = SYNC_SERIAL.lock().await;
    let k = kit(&pool).await;
    let (good, bad) = (unique_ref(), unique_ref());
    k.fake.put_product(&product(&good, 5)).await.unwrap();
    k.fake
        .put_product(&ErpProduct {
            title: String::new(),
            ..product(&bad, 4)
        })
        .await
        .unwrap();

    assert!(matches!(k.sync().await, SyncRun::Ran(_)));
    assert_eq!(k.store.level(&good).map(|(level, _)| level), Some(5));
    assert!(!k.store.0.lock().unwrap().products.contains_key(&bad));
    assert!(k.stock_calls_with(&bad).is_empty(), "an invalid product sends no level");
    let reason = skipped_reason(&pool, &bad)
        .await
        .expect("the invalid product is recorded");
    assert!(reason.contains("title"), "{reason}");
    assert_eq!(skipped_reason(&pool, &good).await, None);

    k.sync().await;
    assert!(
        !k.store.0.lock().unwrap().retired.contains(&bad),
        "an invalid product is not retired"
    );

    k.fake.remove_product(&bad).await.unwrap();
    k.sync().await;
    assert_eq!(skipped_reason(&pool, &bad).await, None);
}

#[tokio::test]
async fn a_product_fixed_in_the_erp_clears_its_skipped_row() {
    let Some(pool) = test_pool().await else { return };
    let _serial = SYNC_SERIAL.lock().await;
    let k = kit(&pool).await;
    let sku = unique_ref();
    k.fake
        .put_product(&ErpProduct {
            title: "x".repeat(MAX_TITLE_BYTES + 1),
            ..product(&sku, 6)
        })
        .await
        .unwrap();
    k.sync().await;
    assert!(skipped_reason(&pool, &sku).await.is_some());
    assert_eq!(k.store.level(&sku), None);

    k.fake.put_product(&product(&sku, 6)).await.unwrap();
    k.sync().await;
    assert_eq!(
        skipped_reason(&pool, &sku).await,
        None,
        "a fixed product clears its row"
    );
    assert_eq!(k.store.level(&sku).map(|(level, _)| level), Some(6));
}

/// A store that refuses every product upload.
struct RejectedUpsert;

#[async_trait]
impl CatalogFeed for RejectedUpsert {
    async fn upsert_products(&self, _source: String, _decls: Vec<ProductDecl>) -> Result<(), Error> {
        Err(Error::unavailable("store is down"))
    }
    async fn set_stock(&self, _: String, _: Vec<StockLevel>, _: Vec<String>) -> Result<(), Error> {
        Ok(())
    }
    async fn retire(&self, _: String, _: String) -> Result<(), Error> {
        Ok(())
    }
}

#[tokio::test]
async fn done_pickings_are_reported_when_the_product_upload_fails() {
    let Some(pool) = test_pool().await else { return };
    let _serial = SYNC_SERIAL.lock().await;
    let k = kit(&pool).await;
    k.fake.put_product(&product(&unique_ref(), 3)).await.unwrap();
    let order = uuid();
    k.paid_for(&order, &uuid(), &unique_ref(), 1).await;
    k.set_address(&order);
    assert!(k.run(&order).await);
    assert!(k.fake.complete_picking(&order, "TRK-9").await.unwrap());
    let down = Service::new(pool.clone());
    let _ = down.adapter.set(Arc::new(FakeErp::new(pool.clone())));
    let _ = down.shipments.set(k.shipments.clone());
    let _ = down.catalog.set(Arc::new(RejectedUpsert));

    k.make_sync_due().await;
    let err = down.run_sync().await.expect_err("the failed upload fails the pass");
    assert!(err.msg.contains("store is down"), "{}", err.msg);
    let reports = k.reports_for(&order);
    assert_eq!(reports.len(), 1, "the done picking is reported anyway");
    assert_eq!(reports[0].1, ShipmentStatus::Shipped);
}
