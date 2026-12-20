use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use lifecycle::{Context, Module};
use opsapi::Error;
use shippingapi::{Address, ShipmentStatus, Shipments};
use sqlx::PgPool;
use storeevents::{Line, OrderPaid, OrderRefunded, RefundReason};
use testdb::test_pool;

use crate::adapter::{ErpAdapter, ErpError, NewSalesOrder, SalesOrder};
use crate::config::{provider_kind, ProviderKind};
use crate::fake::FakeErp;
use crate::projection;
use crate::worker::Outcome;
use crate::{ErpModule, Service};

#[derive(Default)]
struct FakeShipments(Mutex<HashMap<String, Address>>);

#[async_trait]
impl Shipments for FakeShipments {
    async fn record_status(
        &self,
        _order_id: String,
        _status: ShipmentStatus,
        _tracking: String,
        _source: String,
        _idempotency_key: String,
    ) -> Result<(), Error> {
        Ok(())
    }

    async fn address_for(&self, order_id: String) -> Result<Option<Address>, Error> {
        Ok(self.0.lock().unwrap().get(&order_id).cloned())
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
        self.fake.complete_picking(&self.reference).await?;
        self.fake.cancel_sales_order(id).await
    }
}

struct Kit {
    pool: PgPool,
    svc: Arc<Service>,
    fake: FakeErp,
    shipments: Arc<FakeShipments>,
    _transport: asyncevents::testing::TestTransport,
}

async fn kit(pool: &PgPool) -> Kit {
    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
    let shipments = Arc::new(FakeShipments::default());
    ctx.registry()
        .provide::<dyn Shipments>(shippingapi::shipments_rpc::REGISTRY_KEY, shipments.clone());
    let m = ErpModule::with_provider("fake");
    m.register(&ctx).unwrap();
    m.migrate(&ctx).await.unwrap();
    m.init(&ctx).unwrap();
    Kit {
        pool: pool.clone(),
        svc: m.svc(),
        fake: FakeErp::new(pool.clone()),
        shipments,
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
        self.shipments.0.lock().unwrap().insert(order_id.into(), address());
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
        self.run_with(self.svc.adapter.as_ref(), order_id).await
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
    assert!(k.fake.complete_picking(&order).await.unwrap());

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
    let outcome = k.svc.process_job(k.svc.adapter.as_ref(), &job).await;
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
