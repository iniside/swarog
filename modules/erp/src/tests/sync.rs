use super::*;

/// The sync passes of one source share `erp.sync_state` and the fake ERP's tables, so the sync
/// tests run one at a time and each asserts only on its own references and orders.
pub(crate) static SYNC_SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(crate) fn product(external_ref: &str, level: i64) -> ErpProduct {
    ErpProduct {
        id: external_ref.into(),
        external_ref: external_ref.into(),
        title: format!("Desk {external_ref}"),
        description: String::new(),
        price: Some(4_999),
        currency: "PLN".into(),
        active: true,
        level,
        details: Default::default(),
    }
}

impl Kit {
    pub(super) async fn paid_for(&self, order_id: &str, user_id: &str, external_ref: &str, quantity: i64) {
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
                extras: Vec::new(),
            }],
            delivery: None,
            company_id: None,
        };
        projection::on_order_paid(&mut conn, &e).await.unwrap();
        self.store.commit(order_id, external_ref, quantity);
    }

    pub(crate) async fn sync(&self) -> SyncRun {
        self.make_sync_due().await;
        self.svc.run_sync().await.unwrap()
    }

    pub(crate) async fn make_sync_due(&self) {
        let mut conn = self.pool.acquire().await.unwrap();
        crate::sync::mark_due_on(&mut conn).await.unwrap();
    }

    pub(super) async fn reflected(&self, order_id: &str) -> bool {
        sqlx::query_scalar("SELECT reflected_at IS NOT NULL FROM erp.order_jobs WHERE order_id = $1")
            .bind(order_id)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    pub(super) async fn sales_order_id(&self, order_id: &str) -> String {
        self.sales_orders(order_id).await.remove(0).0
    }

    pub(super) fn reports_for(&self, order_id: &str) -> Vec<Report> {
        self.shipments
            .reports
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.0 == order_id)
            .cloned()
            .collect()
    }

    pub(super) fn stock_calls_with(&self, external_ref: &str) -> Vec<(Vec<StockLevel>, Vec<String>)> {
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

impl Kit {
    /// A service of this kit's source and store whose product list notifies `entered` and then
    /// waits for a permit on `release`, so a pass it runs holds the sync claim until the test
    /// lets it go.
    pub(crate) fn gated_service(&self) -> (Arc<Service>, Arc<tokio::sync::Notify>, Arc<tokio::sync::Semaphore>) {
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Semaphore::new(0));
        let gated = Service::new(self.pool.clone());
        let _ = gated.adapter.set(Arc::new(GatedList {
            fake: FakeErp::new(self.pool.clone()),
            entered: entered.clone(),
            release: release.clone(),
        }));
        let _ = gated.shipments.set(self.shipments.clone());
        let _ = gated.catalog.set(self.store.clone());
        (Arc::new(gated), entered, release)
    }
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
    async fn anonymize_customer(&self, customer: &str) -> Result<(), ErpError> {
        self.fake.anonymize_customer(customer).await
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_sync_of_the_same_source_skips_while_one_runs_and_runs_after() {
    let Some(pool) = test_pool().await else { return };
    let _serial = SYNC_SERIAL.lock().await;
    let k = kit(&pool).await;
    let (gated, entered, release) = k.gated_service();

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
    async fn upload_media(&self, _: String) -> Result<MediaFile, Error> {
        panic!("the sync uploads no media")
    }
    async fn replace_media(&self, _: String, _: String, _: Vec<MediaDecl>) -> Result<MediaListOutcome, Error> {
        panic!("the sync sends no media")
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

pub(super) async fn skipped_reason(pool: &PgPool, external_ref: &str) -> Option<String> {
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
    async fn upload_media(&self, _: String) -> Result<MediaFile, Error> {
        panic!("the sync uploads no media")
    }
    async fn replace_media(&self, _: String, _: String, _: Vec<MediaDecl>) -> Result<MediaListOutcome, Error> {
        panic!("the sync sends no media")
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
