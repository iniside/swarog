use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bus::{Delivery, Error as BusError, TxHandler};
use opsapi::{Error, Status};
use sha2::{Digest, Sha256};
use shippingapi::ShipmentStatus;
use sqlx::PgConnection;
use storeapi::{StockLevel, MAX_FEED_BATCH};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::adapter::{DonePicking, ErpDetails, ErpError, ErpProduct, OrderLine};
use crate::feed::{feed, Feed};
use crate::media::MEDIA_CLAIM;
use crate::prices::PRICES_CLAIM;
use crate::projection::SOURCE;
use crate::service::{internal, Service};
use crate::worker::CALL_TIMEOUT;

pub(crate) const SYNC_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "erp.sync-on-scheduler.v1",
    start: bus::StartPosition::Genesis,
};

pub(crate) const SYNC_SCHEDULE_NAME: &str = schedulerevents::schedule_names::ERP_SYNC;

/// How long one pass holds the source's sync claim. A pass starts no call that could end after
/// it, and a call that timed out holds the claim for another `SYNC_LEASE` from release, since its
/// handler may still run; that hold is long enough to cover any store handler that finishes.
pub(crate) const SYNC_LEASE: Duration = Duration::from_secs(600);
pub(crate) const SYNC_TICK: Duration = Duration::from_secs(5);

const _: () = assert!(CALL_TIMEOUT.as_secs() * 4 < SYNC_LEASE.as_secs());

const MARK_DUE_SQL: &str = "UPDATE erp.sync_state SET due = true WHERE source = ANY($1::text[])";

// The clock keeps the revision above every earlier one also when the row was made anew.
const CLAIM_SYNC_SQL: &str = "\
UPDATE erp.sync_state SET due = false, generation = generation + 1, \
       source_rev = GREATEST(source_rev + 1, (extract(epoch FROM clock_timestamp()) * 1000)::bigint), \
       lease_until = now() + make_interval(secs => $2) \
 WHERE source = $1 AND due AND lease_until <= now() \
RETURNING generation, source_rev";

const RELEASE_SYNC_SQL: &str = "\
UPDATE erp.sync_state SET lease_until = CASE WHEN $4 THEN GREATEST(lease_until, now() + make_interval(secs => $5)) \
       ELSE to_timestamp(0) END, last_finished_at = now(), last_error = $3 \
 WHERE source = $1 AND generation = $2";

const COUNTED_ORDERS_SQL: &str = "\
SELECT order_id, lines::text FROM erp.order_jobs WHERE state = 'confirmed' AND reflected_at IS NULL";

const UNSETTLED_ORDERS_SQL: &str = "\
SELECT order_id, state, lines::text FROM erp.order_jobs \
 WHERE reflected_at IS NULL \
   AND ((state = 'pending' AND sent_at IS NOT NULL AND refunded_at IS NULL) OR state = 'confirmed')";

const MARK_REFLECTED_SQL: &str = "\
UPDATE erp.order_jobs SET reflected_at = now() WHERE order_id = ANY($1::text[]) AND reflected_at IS NULL";

const MARK_SEEN_SQL: &str = "\
INSERT INTO erp.synced_products (external_ref) SELECT unnest($1::text[]) \
ON CONFLICT (external_ref) DO UPDATE SET retired_at = NULL, seen_at = now()";

const VANISHED_SQL: &str = "\
SELECT external_ref FROM erp.synced_products \
 WHERE retired_at IS NULL AND NOT (external_ref = ANY($1::text[])) ORDER BY external_ref";

const SKIPPED_SQL: &str = "\
INSERT INTO erp.skipped_products (source, external_ref, reason) SELECT $1, * FROM unnest($2::text[], $3::text[]) \
ON CONFLICT (source, external_ref) DO UPDATE SET reason = EXCLUDED.reason, seen_at = now()";

const UNSKIPPED_SQL: &str = "\
DELETE FROM erp.skipped_products WHERE source = $1 AND NOT (external_ref = ANY($2::text[]))";

const NOTED_SQL: &str = "\
INSERT INTO erp.product_notes (source, external_ref, note) SELECT $1, * FROM unnest($2::text[], $3::text[]) \
ON CONFLICT (source, external_ref) DO UPDATE SET note = EXCLUDED.note, seen_at = now()";

const UNNOTED_SQL: &str = "\
DELETE FROM erp.product_notes WHERE source = $1 AND NOT (external_ref = ANY($2::text[]))";

// The column is json, not jsonb, which refuses the escaped NUL an ERP's text may hold.
const KEEP_DETAILS_SQL: &str = "\
INSERT INTO erp.product_details AS kept (source, erp_id, details) \
SELECT $1, i.id, i.details::json FROM unnest($2::text[], $3::text[]) AS i(id, details) \
ON CONFLICT (source, erp_id) DO UPDATE SET details = EXCLUDED.details, read_at = now() \
 WHERE kept.details::text <> EXCLUDED.details::text";

const FORGET_DETAILS_SQL: &str = "\
DELETE FROM erp.product_details WHERE source = $1 AND NOT (erp_id = ANY($2::text[]))";

const KEPT_DETAILS_SQL: &str = "SELECT erp_id, details::text FROM erp.product_details WHERE source = $1";

const PICKING_KNOWN_SQL: &str = "\
SELECT EXISTS (SELECT 1 FROM erp.picking_reports WHERE picking_id = $1 AND tracking = $2), \
       EXISTS (SELECT 1 FROM erp.order_jobs WHERE order_id = $3)";

const PICKING_REPORTED_SQL: &str = "\
INSERT INTO erp.picking_reports (picking_id, tracking, order_id, outcome) VALUES ($1, $2, $3, $4) \
ON CONFLICT (picking_id, tracking) DO NOTHING";

/// Marks the sync due in the delivery transaction; the sync worker runs the pass.
pub(crate) struct SyncDue;

impl TxHandler for SyncDue {
    fn call<'a>(
        &'a self,
        mut delivery: Delivery<'a>,
        payload: Vec<u8>,
    ) -> Pin<Box<dyn Future<Output = Result<(), BusError>> + Send + 'a>> {
        Box::pin(async move {
            let fired: schedulerevents::Fired = serde_json::from_slice(&payload).map_err(BusError::from)?;
            if fired.name != SYNC_SCHEDULE_NAME {
                return Ok(());
            }
            let conn = delivery.tx.downcast::<PgConnection>()?;
            mark_due_on(conn).await.map_err(BusError::transport)
        })
    }
}

pub(crate) async fn mark_due_on(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query(MARK_DUE_SQL).bind(vec![SOURCE]).execute(conn).await?;
    Ok(())
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SyncReport {
    pub(crate) upserted: usize,
    pub(crate) levels: usize,
    pub(crate) reflected: usize,
    pub(crate) retired: usize,
    pub(crate) shipped: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SyncRun {
    Skipped,
    Ran(SyncReport),
}

pub(crate) struct Lease {
    generation: i32,
    source_rev: i64,
    started: Instant,
    timed_out: AtomicBool,
}

impl Lease {
    pub(crate) fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    pub(crate) fn timed_out(&self) -> bool {
        self.timed_out.load(Ordering::Relaxed)
    }

    /// Above the one of every earlier claim of the same row.
    pub(crate) fn source_rev(&self) -> i64 {
        self.source_rev
    }

    fn guard(&self) -> Result<(), Error> {
        if self.started.elapsed() + CALL_TIMEOUT >= SYNC_LEASE {
            return Err(Error::unavailable("erp: the sync pass ran out of its claim"));
        }
        Ok(())
    }

    pub(crate) async fn call<T>(&self, what: &str, fut: impl Future<Output = Result<T, Error>>) -> Result<T, Error> {
        self.guard()?;
        match tokio::time::timeout(CALL_TIMEOUT, fut).await {
            Err(_) => {
                self.timed_out.store(true, Ordering::Relaxed);
                Err(Error::unavailable(format!("erp: the {what} call timed out")))
            }
            Ok(r) => r,
        }
    }
}

pub(crate) fn erp_error(e: ErpError) -> Error {
    match e {
        ErpError::Unavailable(m) | ErpError::Rejected(m) => Error::unavailable(format!("erp: {m}")),
    }
}

fn order_refs(lines: Option<&str>) -> BTreeSet<String> {
    lines
        .and_then(|l| serde_json::from_str::<Vec<OrderLine>>(l).ok())
        .unwrap_or_default()
        .into_iter()
        .map(|l| l.external_ref)
        .collect()
}

/// Stable per (picking, status, tracking), so a replay of the same report reuses its key.
pub(crate) fn picking_key(p: &DonePicking) -> String {
    let mut h = Sha256::new();
    h.update(p.picking_id.as_bytes());
    h.update([0]);
    h.update(b"shipped");
    h.update([0]);
    h.update(p.tracking.as_bytes());
    let hex: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    format!("erp-picking-shipped-{hex}")
}

struct StockCall {
    levels: Vec<StockLevel>,
    orders: BTreeSet<String>,
}

/// Packs levels and the counted orders of their products into calls of at most
/// `MAX_FEED_BATCH` each. An order left out of the call that carries one of its products' level
/// only keeps its committed line there, which lowers available until a later pass, never raises it.
fn stock_calls(levels: Vec<StockLevel>, counted: &BTreeMap<String, BTreeSet<String>>) -> Vec<StockCall> {
    let mut calls: Vec<StockCall> = Vec::new();
    for level in levels {
        let orders: Vec<&String> = counted
            .iter()
            .filter(|(_, refs)| refs.contains(&level.external_ref))
            .map(|(order, _)| order)
            .collect();
        let start_new = match calls.last() {
            None => true,
            Some(c) => {
                let added = orders.iter().filter(|o| !c.orders.contains(o.as_str())).count();
                c.levels.len() >= MAX_FEED_BATCH || c.orders.len() + added > MAX_FEED_BATCH
            }
        };
        if start_new {
            calls.push(StockCall {
                levels: Vec::new(),
                orders: BTreeSet::new(),
            });
        }
        let call = calls.last_mut().expect("a call was just pushed");
        for order in orders {
            if call.orders.len() < MAX_FEED_BATCH {
                call.orders.insert(order.clone());
            }
        }
        call.levels.push(level);
    }
    calls
}

impl Service {
    /// One sync pass of this source when it is due and no other pass holds its claim;
    /// `SyncRun::Skipped` otherwise, leaving the due mark for the next tick.
    pub(crate) async fn run_sync(&self) -> Result<SyncRun, Error> {
        let started = Instant::now();
        let Some(lease) = self.claim(SOURCE, started).await? else {
            return Ok(SyncRun::Skipped);
        };
        let result = self.sync_pass(&lease).await;
        let error = result.as_ref().err().map(|e| e.msg.clone());
        self.release(SOURCE, &lease, error).await?;
        result.map(SyncRun::Ran)
    }

    pub(crate) async fn release(&self, claim: &str, lease: &Lease, error: Option<String>) -> Result<(), Error> {
        sqlx::query(RELEASE_SYNC_SQL)
            .bind(claim)
            .bind(lease.generation)
            .bind(error)
            .bind(lease.timed_out())
            .bind(SYNC_LEASE.as_secs_f64())
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        Ok(())
    }

    pub(crate) async fn mark_due(&self, claims: &[&str]) -> Result<(), Error> {
        sqlx::query(MARK_DUE_SQL)
            .bind(claims)
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        Ok(())
    }

    pub(crate) async fn claim(&self, claim: &str, started: Instant) -> Result<Option<Lease>, Error> {
        let row: Option<(i32, i64)> = sqlx::query_as(CLAIM_SYNC_SQL)
            .bind(claim)
            .bind(SYNC_LEASE.as_secs_f64())
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        Ok(row.map(|(generation, source_rev)| Lease {
            generation,
            source_rev,
            started,
            timed_out: AtomicBool::new(false),
        }))
    }

    async fn sync_pass(&self, lease: &Lease) -> Result<SyncReport, Error> {
        let mut report = SyncReport::default();
        let catalog = self.sync_catalog(lease, &mut report).await;
        let shipped = self.report_pickings(lease).await;
        // Media and price lists follow in passes of their own, which nothing here waits for.
        if let Err(e) = self.mark_due(&[MEDIA_CLAIM, PRICES_CLAIM]).await {
            tracing::warn!(error = %e.msg, "erp: the media and price passes were not marked due");
        }
        match (catalog, shipped) {
            (Ok(()), Ok(n)) => {
                report.shipped = n;
                Ok(report)
            }
            (Err(e), Ok(_)) | (Ok(()), Err(e)) => Err(e),
            (Err(e), Err(p)) => {
                tracing::warn!(error = %p.msg, "erp: reporting done pickings failed");
                Err(e)
            }
        }
    }

    async fn sync_catalog(&self, lease: &Lease, report: &mut SyncReport) -> Result<(), Error> {
        let catalog = self.catalog()?.clone();
        let counted = self.counted_orders().await?;
        let mut products = lease
            .call("list products", async {
                self.adapter().list_products().await.map_err(erp_error)
            })
            .await?;
        let held = self.held_refs(&counted).await?;
        let unread = self.fill_details(lease, &mut products).await?;

        let Feed {
            listed,
            products,
            decls,
            skipped,
            notes,
        } = feed(&products);
        self.record(SKIPPED_SQL, UNSKIPPED_SQL, skipped).await?;
        self.record(NOTED_SQL, UNNOTED_SQL, notes).await?;

        for chunk in decls.chunks(MAX_FEED_BATCH) {
            lease
                .call(
                    "upsert products",
                    catalog.upsert_products(SOURCE.into(), chunk.to_vec()),
                )
                .await?;
        }
        report.upserted = decls.len();
        let synced: Vec<String> = products.iter().map(|p| p.external_ref.clone()).collect();
        sqlx::query(MARK_SEEN_SQL)
            .bind(&synced)
            .execute(&self.pool)
            .await
            .map_err(internal)?;

        let levels: Vec<StockLevel> = products
            .iter()
            .filter(|p| !held.contains(&p.external_ref))
            .map(|p| StockLevel {
                external_ref: p.external_ref.clone(),
                level: p.level.max(0),
                source_rev: lease.source_rev,
            })
            .collect();
        let mut covered: BTreeSet<(String, String)> = BTreeSet::new();
        let mut failed = None;
        for call in stock_calls(levels, &counted) {
            let n = call.levels.len();
            let pairs: Vec<(String, String)> = call
                .orders
                .iter()
                .flat_map(|o| call.levels.iter().map(move |l| (o.clone(), l.external_ref.clone())))
                .collect();
            match lease
                .call(
                    "set stock",
                    catalog.set_stock(SOURCE.into(), call.levels, call.orders.into_iter().collect()),
                )
                .await
            {
                Ok(()) => {
                    report.levels += n;
                    covered.extend(pairs);
                }
                Err(e) => {
                    failed = Some(e);
                    break;
                }
            }
        }
        let listed_set: BTreeSet<&str> = listed.iter().map(String::as_str).collect();
        let reflected: Vec<String> = counted
            .iter()
            .filter(|(order, refs)| {
                refs.iter()
                    .all(|r| !listed_set.contains(r.as_str()) || covered.contains(&((*order).clone(), r.clone())))
            })
            .map(|(order, _)| order.clone())
            .collect();
        sqlx::query(MARK_REFLECTED_SQL)
            .bind(&reflected)
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        report.reflected = reflected.len();
        if let Some(e) = failed {
            return Err(e);
        }

        let vanished: Vec<String> = sqlx::query_scalar(VANISHED_SQL)
            .bind(&listed)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        for external_ref in vanished {
            lease
                .call("retire", catalog.retire(SOURCE.into(), external_ref.clone()))
                .await?;
            sqlx::query("UPDATE erp.synced_products SET retired_at = now() WHERE external_ref = $1")
                .bind(&external_ref)
                .execute(&self.pool)
                .await
                .map_err(internal)?;
            report.retired += 1;
        }
        unread.map_or(Ok(()), Err)
    }

    /// Gives each product its details: the ones just read, or, when any of them could not be read,
    /// the last good ones of every product. Answers why the read failed; the pass goes on and ends
    /// with that error.
    async fn fill_details(&self, lease: &Lease, products: &mut [ErpProduct]) -> Result<Option<Error>, Error> {
        let ids: Vec<&str> = products.iter().map(|p| p.id.as_str()).collect();
        sqlx::query(FORGET_DETAILS_SQL)
            .bind(SOURCE)
            .bind(&ids)
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        let (details, unread) = match self.read_details(lease, products).await {
            Ok(details) => (details, None),
            Err(e) => {
                tracing::warn!(error = %e.msg, "erp: the detail read failed, the kept details are sent");
                (self.kept_details().await?, Some(e))
            }
        };
        for p in products {
            p.details = details.get(&p.id).cloned().unwrap_or_default();
        }
        Ok(unread)
    }

    /// Reads the details of every product and keeps them for a pass that cannot.
    async fn read_details(
        &self,
        lease: &Lease,
        products: &[ErpProduct],
    ) -> Result<BTreeMap<String, ErpDetails>, Error> {
        let details = lease
            .call("product details", async {
                self.adapter().product_details(products).await.map_err(erp_error)
            })
            .await?;
        if let Some(p) = products.iter().find(|p| !details.contains_key(&p.id)) {
            return Err(Error::unavailable(format!(
                "erp: the detail read left out product {}",
                p.external_ref
            )));
        }
        let mut rows = (Vec::new(), Vec::new());
        for (id, d) in &details {
            rows.0.push(id.as_str());
            rows.1.push(serde_json::to_string(d).map_err(internal)?);
        }
        sqlx::query(KEEP_DETAILS_SQL)
            .bind(SOURCE)
            .bind(&rows.0)
            .bind(&rows.1)
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        Ok(details)
    }

    async fn kept_details(&self) -> Result<BTreeMap<String, ErpDetails>, Error> {
        let rows: Vec<(String, String)> = sqlx::query_as(KEPT_DETAILS_SQL)
            .bind(SOURCE)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        Ok(rows
            .into_iter()
            .filter_map(|(id, details)| match serde_json::from_str(&details) {
                Ok(details) => Some((id, details)),
                Err(e) => {
                    tracing::warn!(erp_id = %id, error = %e, "erp: unreadable kept details are left out");
                    None
                }
            })
            .collect())
    }

    /// Makes a per-product table of this source hold exactly `rows` (reference, text).
    async fn record(
        &self,
        upsert: &'static str,
        forget: &'static str,
        rows: BTreeMap<String, String>,
    ) -> Result<(), Error> {
        let (refs, texts): (Vec<String>, Vec<String>) = rows.into_iter().unzip();
        sqlx::query(upsert)
            .bind(SOURCE)
            .bind(&refs)
            .bind(&texts)
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        sqlx::query(forget)
            .bind(SOURCE)
            .bind(&refs)
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        Ok(())
    }

    async fn counted_orders(&self) -> Result<BTreeMap<String, BTreeSet<String>>, Error> {
        let rows: Vec<(String, Option<String>)> = sqlx::query_as(COUNTED_ORDERS_SQL)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        Ok(rows
            .into_iter()
            .map(|(order, lines)| (order, order_refs(lines.as_deref())))
            .collect())
    }

    /// The products whose ERP level, read just before, may count an order the store still holds
    /// committed and this pass does not report as reflected: an order sent but not confirmed, or
    /// confirmed after `counted` was read.
    async fn held_refs(&self, counted: &BTreeMap<String, BTreeSet<String>>) -> Result<BTreeSet<String>, Error> {
        let rows: Vec<(String, String, Option<String>)> = sqlx::query_as(UNSETTLED_ORDERS_SQL)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        Ok(rows
            .into_iter()
            .filter(|(order, state, _)| state == "pending" || !counted.contains_key(order))
            .flat_map(|(_, _, lines)| order_refs(lines.as_deref()))
            .collect())
    }

    async fn report_pickings(&self, lease: &Lease) -> Result<usize, Error> {
        let pickings = lease
            .call("done pickings", async {
                self.adapter().done_pickings().await.map_err(erp_error)
            })
            .await?;
        let mut shipped = 0;
        for p in pickings {
            let (reported, ours): (bool, bool) = sqlx::query_as(PICKING_KNOWN_SQL)
                .bind(&p.picking_id)
                .bind(&p.tracking)
                .bind(&p.reference)
                .fetch_one(&self.pool)
                .await
                .map_err(internal)?;
            if reported || !ours {
                continue;
            }
            let shipments = self.shipments()?.clone();
            let outcome = match lease
                .call(
                    "record status",
                    shipments.record_status(
                        p.reference.clone(),
                        ShipmentStatus::Shipped,
                        p.tracking.clone(),
                        shippingapi::SOURCE_ERP.into(),
                        picking_key(&p),
                    ),
                )
                .await
            {
                Ok(()) => "shipped",
                Err(e) if e.status == Status::Conflict => {
                    tracing::warn!(order_id = %p.reference, error = %e.msg, "erp: shipping refused the shipped report");
                    "conflict"
                }
                Err(e) if e.status == Status::Invalid => {
                    tracing::warn!(order_id = %p.reference, error = %e.msg, "erp: shipping rejected the shipped report");
                    "rejected"
                }
                Err(e) if e.status == Status::NotFound => {
                    tracing::warn!(order_id = %p.reference, "erp: a done picking for an order with no shipment");
                    continue;
                }
                Err(e) => return Err(e),
            };
            sqlx::query(PICKING_REPORTED_SQL)
                .bind(&p.picking_id)
                .bind(&p.tracking)
                .bind(&p.reference)
                .bind(outcome)
                .execute(&self.pool)
                .await
                .map_err(internal)?;
            if outcome == "shipped" {
                shipped += 1;
            }
        }
        Ok(shipped)
    }
}

/// Runs `pass` at every `SYNC_TICK` until `stop`.
pub(crate) fn spawn_ticking<F: Future<Output = ()> + Send>(
    mut stop: watch::Receiver<bool>,
    pass: impl Fn() -> F + Send + 'static,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(SYNC_TICK);
        loop {
            tokio::select! {
                _ = ticker.tick() => {}
                changed = stop.changed() => {
                    if changed.is_err() || *stop.borrow() {
                        return;
                    }
                }
            }
            pass().await;
        }
    })
}

pub(crate) fn spawn_sync_worker(svc: Arc<Service>, stop: watch::Receiver<bool>) -> JoinHandle<()> {
    spawn_ticking(stop, move || {
        let svc = svc.clone();
        async move {
            match svc.run_sync().await {
                Ok(SyncRun::Ran(report)) => tracing::debug!(?report, "erp: sync pass done"),
                Ok(SyncRun::Skipped) => {}
                Err(e) => tracing::warn!(error = %e.msg, "erp: a sync pass failed"),
            }
        }
    })
}
