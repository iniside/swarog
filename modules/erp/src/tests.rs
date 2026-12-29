use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use lifecycle::{Context, Module};
use opsapi::Error;
use shippingapi::{Address, OrderAddress, ShipmentStatus, Shipments};
use sqlx::PgPool;
use storeapi::{
    CatalogFeed, MediaDecl, MediaFile, MediaListOutcome, Orders, PriceListDecl, PriceLists, PriceRunAnswer,
    ProductDecl, StockLevel, MAX_TITLE_BYTES,
};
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
    addresses: Mutex<HashMap<String, OrderAddress>>,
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

    async fn address_for(&self, order_id: String) -> Result<Option<OrderAddress>, Error> {
        Ok(self.addresses.lock().unwrap().get(&order_id).cloned())
    }

    async fn set_address_from_book(
        &self,
        _order_id: String,
        _user_id: String,
        _address_id: String,
        _email: String,
        _language: String,
    ) -> Result<shippingapi::BookAddressAnswer, Error> {
        Err(Error::unavailable("erp does not ask this"))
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
    refuse_upserts: bool,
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
        if let Some(why) = families::store_refusal(&decls) {
            return Err(Error::invalid(why));
        }
        let mut s = self.0.lock().unwrap();
        if s.refuse_upserts {
            return Err(Error::unavailable("store is down"));
        }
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

    async fn upload_media(&self, _: String) -> Result<MediaFile, Error> {
        panic!("the sync uploads no media")
    }

    async fn replace_media(&self, _: String, _: String, _: Vec<MediaDecl>) -> Result<MediaListOutcome, Error> {
        panic!("the sync sends no media")
    }
}

struct NoPriceLists;

#[async_trait]
impl PriceLists for NoPriceLists {
    async fn put_price_lists(&self, _: String, _: i64, _: Vec<PriceListDecl>) -> Result<PriceRunAnswer, Error> {
        panic!("only the price pass sends price lists")
    }

    async fn finish_price_run(&self, _: String, _: i64) -> Result<PriceRunAnswer, Error> {
        panic!("only the price pass sends price lists")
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
    async fn anonymize_customer(&self, customer: &str) -> Result<(), ErpError> {
        self.0.anonymize_customer(customer).await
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
    async fn anonymize_customer(&self, customer: &str) -> Result<(), ErpError> {
        self.0.anonymize_customer(customer).await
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
    async fn anonymize_customer(&self, customer: &str) -> Result<(), ErpError> {
        self.0.anonymize_customer(customer).await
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
    async fn anonymize_customer(&self, customer: &str) -> Result<(), ErpError> {
        self.fake.anonymize_customer(customer).await
    }
}

/// The worker tests that set attention and the nav counter test, which counts every open
/// `erp.attention` row, run one at a time.
pub(crate) static ATTENTION_SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The tests that drain the anonymize job, which takes every deleted user, or read a tombstone's
/// `anonymized_at` run one at a time.
static ANONYMIZE_SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(crate) struct Kit {
    pub(crate) pool: PgPool,
    pub(crate) svc: Arc<Service>,
    fake: FakeErp,
    shipments: Arc<FakeShipments>,
    store: Arc<FakeCatalog>,
    orders: Arc<company::FakeOrders>,
    _transport: asyncevents::testing::TestTransport,
}

pub(crate) async fn kit(pool: &PgPool) -> Kit {
    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
    let shipments = Arc::new(FakeShipments::default());
    ctx.registry()
        .provide::<dyn Shipments>(shippingapi::shipments_rpc::REGISTRY_KEY, shipments.clone());
    let store = Arc::new(FakeCatalog::default());
    ctx.registry()
        .provide::<dyn CatalogFeed>(storeapi::catalog_feed_rpc::REGISTRY_KEY, store.clone());
    ctx.registry()
        .provide::<dyn PriceLists>(storeapi::price_lists_rpc::REGISTRY_KEY, Arc::new(NoPriceLists));
    let orders = Arc::new(company::FakeOrders::default());
    ctx.registry()
        .provide::<dyn Orders>(storeapi::orders_rpc::REGISTRY_KEY, orders.clone());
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
        orders,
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

fn lines(source: &str) -> Vec<Line> {
    vec![Line {
        index: 0,
        product_id: "product-1".into(),
        kind: "physical".into(),
        source: source.into(),
        external_ref: "DESK-1".into(),
        quantity: 2,
        unit_price: 4_999,
        extras: Vec::new(),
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
            delivery: None,
            company_id: None,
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
        self.set_contact(order_id, None);
    }

    fn set_contact(&self, order_id: &str, email: Option<&str>) {
        let to = OrderAddress {
            address: address(),
            email: email.map(str::to_owned),
            present: None,
        };
        self.shipments.addresses.lock().unwrap().insert(order_id.into(), to);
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
async fn an_order_with_one_product_at_two_prices_is_sold_line_by_line() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let order = uuid();
    let (first, second) = (lines(projection::SOURCE).remove(0), lines(projection::SOURCE).remove(0));
    let e = OrderPaid {
        order_id: order.clone(),
        user_id: uuid(),
        currency: "PLN".into(),
        total: 4_499 + 2 * 4_999,
        lines: vec![
            Line {
                quantity: 1,
                unit_price: 4_499,
                ..first
            },
            Line { index: 1, ..second },
        ],
        delivery: None,
        company_id: None,
    };
    let mut conn = pool.acquire().await.unwrap();
    projection::on_order_paid(&mut conn, &e).await.unwrap();
    drop(conn);
    k.set_address(&order);
    assert!(k.run(&order).await);
    assert_eq!(k.job(&order).await.0, "confirmed");
    let sold: serde_json::Value = sqlx::query_scalar("SELECT lines FROM erp.fake_sales_orders WHERE reference = $1")
        .bind(&order)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        sold,
        serde_json::json!([
            {"external_ref": "DESK-1", "quantity": 1, "unit_price": 4_499},
            {"external_ref": "DESK-1", "quantity": 2, "unit_price": 4_999},
        ])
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
    let _serial = ATTENTION_SERIAL.lock().await;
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
    let _serial = ATTENTION_SERIAL.lock().await;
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
    let _serial = ANONYMIZE_SERIAL.lock().await;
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
    assert_eq!(provider_kind(Some("odoo")).unwrap(), ProviderKind::Odoo);
    assert!(provider_kind(Some("sap")).is_err());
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
    ctx.registry()
        .provide::<dyn PriceLists>(storeapi::price_lists_rpc::REGISTRY_KEY, Arc::new(NoPriceLists));
    ctx.registry().provide::<dyn Orders>(
        storeapi::orders_rpc::REGISTRY_KEY,
        Arc::new(company::FakeOrders::default()),
    );
    let m = ErpModule::with_provider("");
    m.register(&ctx).unwrap();
    m.init(&ctx).unwrap();
    let err = m.migrate(&ctx).await.unwrap_err().to_string();
    assert!(err.contains("ERP_PROVIDER is required"), "{err}");
    assert!(m.start(&ctx).await.is_err());

    let unknown = ErpModule::with_provider("sap");
    let err = unknown.register(&ctx).unwrap_err().to_string();
    assert!(err.contains("is not a known ERP provider"), "{err}");
}

fn unique_ref() -> String {
    format!("SKU-{}", uuid())
}

#[tokio::test]
async fn a_purged_buyer_parks_the_job_with_address_purged() {
    let Some(pool) = test_pool().await else { return };
    let _serial = ATTENTION_SERIAL.lock().await;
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

mod anonymize;
pub(crate) mod catalogue;
mod company;
mod delivery;
pub(crate) mod details;
mod extras;
pub(crate) mod families;
mod media;
pub(crate) mod odoo;
mod pictures;
mod present;
pub(crate) mod shop;
pub(crate) mod sync;
