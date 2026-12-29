use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use opsapi::{Error, Status};
use shippingapi::Present;
use storeapi::OrderCompany;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::adapter::{wrong_currency, ErpAdapter, ErpError, NewSalesOrder, OrderLine, SalesOrderState};
use crate::extras::{self, JobExtra};
use crate::service::{internal, Service};

pub(crate) const JOB_LEASE: Duration = Duration::from_secs(120);
/// The bound on each ERP, store or shipping call the worker makes.
pub(crate) const CALL_TIMEOUT: Duration = Duration::from_secs(15);
/// The most calls one job makes: search, the order at the store, address, create, confirm, present; each ends, all its
/// HTTP requests included, within `CALL_TIMEOUT`.
pub(crate) const CALLS_PER_JOB: u32 = 6;
pub(crate) const BACKOFF_MAX_SECS: f64 = 300.0;
const WORKER_TICK: Duration = Duration::from_secs(5);
const WORKER_BATCH: usize = 64;
const WORKER_STOP_GRACE: Duration = Duration::from_secs(5);

const _: () = assert!(CALL_TIMEOUT.as_secs() * (CALLS_PER_JOB as u64) < JOB_LEASE.as_secs());

const CLAIM_JOB_SQL: &str = "\
WITH due AS ( \
  SELECT order_id FROM erp.order_jobs \
   WHERE state = 'pending' AND next_attempt_at <= now() AND ($2::text IS NULL OR order_id = $2) \
   ORDER BY next_attempt_at LIMIT 1 FOR UPDATE SKIP LOCKED \
) \
UPDATE erp.order_jobs j SET attempts = j.attempts + 1, generation = j.generation + 1, \
       next_attempt_at = now() + make_interval(secs => $1), updated_at = now() \
  FROM due LEFT JOIN erp.order_job_deliveries d ON d.order_id = due.order_id \
           LEFT JOIN erp.order_job_companies c ON c.order_id = due.order_id WHERE j.order_id = due.order_id \
RETURNING j.order_id, j.user_id, j.currency, j.total, j.lines::text, d.method_key, d.price, d.erp_ref, c.company_id, \
          (SELECT jsonb_agg(to_jsonb(e) ORDER BY e.place)::text FROM erp.order_job_extras e WHERE e.order_id = j.order_id), \
          j.refunded_at IS NOT NULL, j.attempts, j.generation";

const FINISH_JOB_SQL: &str = "\
UPDATE erp.order_jobs SET \
       state = CASE WHEN $3 IN ('confirmed', 'parked') AND refunded_at IS NOT NULL AND NOT $7 THEN 'pending' ELSE $3 END, \
       erp_ref = COALESCE($4, erp_ref), last_error = $5, \
       next_attempt_at = CASE WHEN $3 IN ('confirmed', 'parked') AND refunded_at IS NOT NULL AND NOT $7 THEN now() \
                              WHEN $3 = 'pending' THEN now() + make_interval(secs => $6) \
                              ELSE next_attempt_at END, \
       updated_at = now() \
 WHERE order_id = $1 AND generation = $2";

const ATTENTION_JOB_SQL: &str = "\
WITH f AS ( \
  UPDATE erp.order_jobs SET state = 'attention', erp_ref = $3, last_error = NULL, updated_at = now() \
   WHERE order_id = $1 AND generation = $2 RETURNING order_id \
) \
INSERT INTO erp.attention (order_id, reason) SELECT order_id, 'refund_after_shipped' FROM f \
ON CONFLICT (order_id, reason) DO NOTHING";

const PURGED_JOB_SQL: &str = "\
WITH f AS ( \
  UPDATE erp.order_jobs SET \
         state = CASE WHEN refunded_at IS NOT NULL THEN 'pending' ELSE 'parked' END, \
         next_attempt_at = CASE WHEN refunded_at IS NOT NULL THEN now() ELSE next_attempt_at END, \
         last_error = 'the buyer was deleted and the delivery address purged', updated_at = now() \
   WHERE order_id = $1 AND generation = $2 RETURNING order_id \
) \
INSERT INTO erp.attention (order_id, reason) SELECT order_id, 'address_purged' FROM f \
ON CONFLICT (order_id, reason) DO NOTHING";

const MARK_SENT_SQL: &str = "\
UPDATE erp.order_jobs SET sent_at = COALESCE(sent_at, now()), updated_at = now() \
 WHERE order_id = $1 AND generation = $2";

const TOUCH_JOB_SQL: &str = "UPDATE erp.order_jobs SET updated_at = now() WHERE order_id = $1";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct JobDelivery {
    pub(crate) method_key: String,
    pub(crate) price: i64,
    pub(crate) erp_ref: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ClaimedJob {
    pub(crate) order_id: String,
    pub(crate) user_id: String,
    pub(crate) currency: String,
    pub(crate) total: i64,
    pub(crate) lines: Option<String>,
    pub(crate) delivery: Option<JobDelivery>,
    /// The company the paid event named; `None` for a private order.
    pub(crate) company_id: Option<String>,
    pub(crate) extras: Vec<JobExtra>,
    pub(crate) refunded: bool,
    pub(crate) attempts: i32,
    pub(crate) generation: i32,
}

pub(crate) const BY_HAND: &str =
    "create the sales order in the ERP with the order id as its customer reference, then try again";

impl ClaimedJob {
    /// The lines of the sales order, the extras and, when it cost anything, the delivery among them; they add up to the
    /// amount paid. Otherwise why the job parks: the ERP never gets a smaller order than was paid.
    fn sales_lines(&self) -> Result<Vec<OrderLine>, String> {
        let mut lines: Vec<OrderLine> = match self.lines.as_deref().map(serde_json::from_str) {
            Some(Ok(lines)) => lines,
            Some(Err(e)) => return Err(format!("unreadable order lines: {e}")),
            None => return Err("the job has no paid order lines".into()),
        };
        extras::add_lines(&self.extras, &mut lines)?;
        if let Some(d) = self.delivery.as_ref().filter(|d| d.price > 0) {
            let Some(erp_ref) = &d.erp_ref else {
                return Err(format!(
                    "delivery method {:?} was paid for and names no ERP product; {BY_HAND}",
                    d.method_key
                ));
            };
            lines.push(OrderLine {
                external_ref: erp_ref.clone(),
                quantity: 1,
                unit_price: d.price,
                description: None,
            });
        }
        let sum: i128 = lines
            .iter()
            .map(|l| i128::from(l.quantity) * i128::from(l.unit_price))
            .sum();
        if sum != i128::from(self.total) {
            return Err(format!(
                "the customer paid {}, but the lines, the extras and the delivery the job knows add up to {sum} (minor units of {}); {BY_HAND}",
                self.total, self.currency
            ));
        }
        Ok(lines)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Confirmed(String),
    Cancelled(Option<String>),
    Attention(String),
    WaitForAddress,
    AddressPurged,
    Retry(String),
    Park(String),
}

pub(crate) fn backoff_secs(attempts: i32) -> f64 {
    let exp = attempts.clamp(1, 16) as u32 - 1;
    f64::from(2u32.pow(exp)).min(BACKOFF_MAX_SECS)
}

async fn erp_call<T>(fut: impl Future<Output = Result<T, ErpError>>) -> Result<T, Outcome> {
    match tokio::time::timeout(CALL_TIMEOUT, fut).await {
        Err(_) => Err(Outcome::Retry("the ERP call timed out".into())),
        Ok(Err(ErpError::Unavailable(m))) => Err(Outcome::Retry(m)),
        Ok(Err(ErpError::Rejected(m))) => Err(Outcome::Park(m)),
        Ok(Ok(v)) => Ok(v),
    }
}

async fn shipping_call<T>(fut: impl Future<Output = Result<T, Error>>) -> Result<T, Outcome> {
    match tokio::time::timeout(CALL_TIMEOUT, fut).await {
        Err(_) => Err(Outcome::Retry("the shipping call timed out".into())),
        Ok(Err(e)) if matches!(e.status, Status::Unavailable | Status::Internal) => Err(Outcome::Retry(e.msg)),
        Ok(Err(e)) => Err(Outcome::Park(e.msg)),
        Ok(Ok(v)) => Ok(v),
    }
}

impl Service {
    pub(crate) async fn drain_order_jobs(&self, max: usize) -> Result<usize, Error> {
        let mut ran = 0;
        while ran < max {
            let Some(job) = self.claim_job(None).await? else {
                break;
            };
            self.run_job(self.adapter(), &job).await?;
            ran += 1;
        }
        Ok(ran)
    }

    pub(crate) async fn run_job(&self, adapter: &dyn ErpAdapter, job: &ClaimedJob) -> Result<(), Error> {
        let outcome = self.process_job(adapter, job).await;
        self.record_job(job, outcome).await
    }

    pub(crate) async fn claim_job(&self, only: Option<&str>) -> Result<Option<ClaimedJob>, Error> {
        type Row = (
            String,
            String,
            String,
            i64,
            Option<String>,
            Option<String>,
            Option<i64>,
            Option<String>,
            Option<String>,
            Option<String>,
            bool,
            i32,
            i32,
        );
        let row: Option<Row> = sqlx::query_as(CLAIM_JOB_SQL)
            .bind(JOB_LEASE.as_secs_f64())
            .bind(only)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        row.map(
            |(
                order_id,
                user_id,
                currency,
                total,
                lines,
                method_key,
                price,
                erp_ref,
                company_id,
                extras,
                refunded,
                attempts,
                generation,
            )| {
                Ok(ClaimedJob {
                    order_id,
                    user_id,
                    currency,
                    total,
                    lines,
                    delivery: method_key.zip(price).map(|(method_key, price)| JobDelivery {
                        method_key,
                        price,
                        erp_ref,
                    }),
                    company_id,
                    extras: extras
                        .map(|e| serde_json::from_str(&e))
                        .transpose()
                        .map_err(internal)?
                        .unwrap_or_default(),
                    refunded,
                    attempts,
                    generation,
                })
            },
        )
        .transpose()
    }

    /// Writes only `sent_at` (under the claim's generation) before it creates the sales order, so
    /// the sync sends no level for the order's products until the job is confirmed. A crash
    /// anywhere here leaves the job leased, and the next claim finds what the ERP already holds
    /// by searching the order id first.
    pub(crate) async fn process_job(&self, adapter: &dyn ErpAdapter, job: &ClaimedJob) -> Outcome {
        let found = match erp_call(adapter.find_sales_order(&job.order_id)).await {
            Ok(found) => found,
            Err(o) => return o,
        };
        if job.refunded {
            return match found {
                None => Outcome::Cancelled(None),
                Some(so) if so.state == SalesOrderState::Cancelled => Outcome::Cancelled(Some(so.id)),
                Some(so) if so.shipped => Outcome::Attention(so.id),
                Some(so) => match erp_call(adapter.cancel_sales_order(&so.id)).await {
                    Ok(()) => Outcome::Cancelled(Some(so.id)),
                    Err(Outcome::Park(m)) => match erp_call(adapter.find_sales_order(&job.order_id)).await {
                        Ok(Some(again)) if again.state == SalesOrderState::Cancelled => {
                            Outcome::Cancelled(Some(again.id))
                        }
                        Ok(Some(again)) if again.shipped => Outcome::Attention(again.id),
                        Ok(_) => Outcome::Park(m),
                        Err(o) => o,
                    },
                    Err(o) => o,
                },
            };
        }
        match found {
            Some(so) if so.state == SalesOrderState::Confirmed && so.shipped => Outcome::Confirmed(so.id),
            Some(so) if so.state == SalesOrderState::Confirmed => match self.present_of(job).await {
                Ok(present) => self.tell_present(adapter, job, so.id, present).await,
                Err(o) => o,
            },
            Some(so) if so.state == SalesOrderState::Cancelled => {
                Outcome::Park(format!("sales order {} was cancelled in the ERP", so.id))
            }
            // A draft in another currency (its create's currency check never answered, or the
            // operator requeued before cancelling it) is cancelled, never confirmed.
            Some(so) if so.currency.as_deref() != Some(job.currency.as_str()) => {
                let cancelled = erp_call(adapter.cancel_sales_order(&so.id)).await.is_ok();
                Outcome::Park(wrong_currency(&so.id, &job.currency, cancelled))
            }
            Some(so) => match self.present_of(job).await {
                Ok(present) => self.confirm(adapter, job, so.id, present).await,
                Err(o) => o,
            },
            None => {
                let mut lines = match job.sales_lines() {
                    Ok(lines) => lines,
                    Err(why) => return Outcome::Park(why),
                };
                match self.buyer_purged(&job.user_id).await {
                    Ok(true) => return Outcome::AddressPurged,
                    Ok(false) => {}
                    Err(e) => return Outcome::Retry(e.msg),
                }
                let company = match self.told_by_store(job, &mut lines).await {
                    Ok(company) => company,
                    Err(why) => return Outcome::Retry(why),
                };
                let shipments = match self.shipments() {
                    Ok(s) => s.clone(),
                    Err(e) => return Outcome::Retry(e.msg),
                };
                let to = match shipping_call(shipments.address_for(job.order_id.clone())).await {
                    Ok(Some(to)) => to,
                    Ok(None) => return Outcome::WaitForAddress,
                    Err(o) => return o,
                };
                let order = NewSalesOrder {
                    reference: job.order_id.clone(),
                    customer: job.user_id.clone(),
                    address: to.address,
                    email: to.email.filter(|_| to.present.is_none()),
                    currency: job.currency.clone(),
                    lines,
                    company,
                };
                if let Err(o) = self.mark_sent(job).await {
                    return o;
                }
                match erp_call(adapter.create_sales_order(&order)).await {
                    Ok(id) => self.confirm(adapter, job, id, to.present).await,
                    Err(o) => o,
                }
            }
        }
    }

    /// The present of an order the ERP already has: a person made it, or an earlier run ended before it told the
    /// present. `None` too once the buyer is deleted.
    async fn present_of(&self, job: &ClaimedJob) -> Result<Option<Present>, Outcome> {
        let retry = |e: Error| Outcome::Retry(e.msg);
        if self.buyer_purged(&job.user_id).await.map_err(retry)? {
            return Ok(None);
        }
        let shipments = self.shipments().map_err(retry)?.clone();
        let to = shipping_call(shipments.address_for(job.order_id.clone())).await?;
        Ok(to.and_then(|to| to.present))
    }

    async fn confirm(
        &self,
        adapter: &dyn ErpAdapter,
        job: &ClaimedJob,
        id: String,
        present: Option<Present>,
    ) -> Outcome {
        match erp_call(adapter.confirm_sales_order(&id)).await {
            Ok(()) => self.tell_present(adapter, job, id, present).await,
            Err(o) => o,
        }
    }

    /// The end of a sold order: it counts as confirmed only once the ERP knows the present. `sent_at` makes a
    /// deletion of the buyer reach the message also on an order a person made.
    async fn tell_present(
        &self,
        adapter: &dyn ErpAdapter,
        job: &ClaimedJob,
        id: String,
        present: Option<Present>,
    ) -> Outcome {
        let Some(present) = present else {
            return Outcome::Confirmed(id);
        };
        if let Err(o) = self.mark_sent(job).await {
            return o;
        }
        match erp_call(adapter.note_present(&id, &present)).await {
            Ok(()) => Outcome::Confirmed(id),
            Err(o) => o,
        }
    }

    /// What store says of the company the paid event named, and on `lines` the names and texts of the extras.
    /// Anything else store answers is a reason to ask again: such an order is never sold as a private one or
    /// without a text. An order with neither asks nothing.
    async fn told_by_store(&self, job: &ClaimedJob, lines: &mut [OrderLine]) -> Result<Option<OrderCompany>, String> {
        let what = match (&job.company_id, job.extras.is_empty()) {
            (None, true) => return Ok(None),
            (Some(_), _) => "company",
            (None, false) => "extras",
        };
        let orders = self.orders().map_err(|e| e.msg)?;
        let waiting = |why: &str| format!("waiting for the {what} of the order: {why}");
        let order = match tokio::time::timeout(CALL_TIMEOUT, orders.find_order(job.order_id.clone())).await {
            Err(_) => return Err(waiting("the store call timed out")),
            Ok(Err(e)) => return Err(waiting(&e.msg)),
            Ok(Ok(None)) => return Err(waiting("the store does not know the order")),
            Ok(Ok(Some(order))) => order,
        };
        extras::describe(&job.extras, &order, lines).map_err(|why| waiting(&why))?;
        match (&job.company_id, order.company) {
            (None, _) => Ok(None),
            (Some(id), Some(company)) if company.id == *id => Ok(Some(company)),
            _ => Err(waiting("the store did not name the company of the paid order")),
        }
    }

    async fn buyer_purged(&self, user_id: &str) -> Result<bool, Error> {
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM erp.purged_users WHERE user_id = $1)")
            .bind(user_id)
            .fetch_one(&self.pool)
            .await
            .map_err(internal)
    }

    async fn mark_sent(&self, job: &ClaimedJob) -> Result<(), Outcome> {
        let marked = sqlx::query(MARK_SENT_SQL)
            .bind(&job.order_id)
            .bind(job.generation)
            .execute(&self.pool)
            .await
            .map_err(|e| Outcome::Retry(internal(e).msg))?
            .rows_affected();
        if marked == 0 {
            return Err(Outcome::Retry("the job was claimed again".into()));
        }
        Ok(())
    }

    pub(crate) async fn record_job(&self, job: &ClaimedJob, outcome: Outcome) -> Result<(), Error> {
        let (state, erp_ref, error) = match outcome {
            Outcome::AddressPurged => {
                tracing::warn!(order_id = %job.order_id, "erp: the buyer was deleted before the sales order; parked with attention");
                sqlx::query(PURGED_JOB_SQL)
                    .bind(&job.order_id)
                    .bind(job.generation)
                    .execute(&self.pool)
                    .await
                    .map_err(internal)?;
                return Ok(());
            }
            Outcome::Attention(erp_ref) => {
                tracing::warn!(order_id = %job.order_id, "erp: refund after the picking is done; attention raised");
                sqlx::query(ATTENTION_JOB_SQL)
                    .bind(&job.order_id)
                    .bind(job.generation)
                    .bind(erp_ref)
                    .execute(&self.pool)
                    .await
                    .map_err(internal)?;
                return Ok(());
            }
            Outcome::Confirmed(erp_ref) => ("confirmed", Some(erp_ref), None),
            Outcome::Cancelled(erp_ref) => ("cancelled", erp_ref, None),
            Outcome::WaitForAddress => ("pending", None, Some("waiting for the delivery address".to_owned())),
            Outcome::Retry(e) => ("pending", None, Some(e)),
            Outcome::Park(e) => {
                tracing::warn!(order_id = %job.order_id, error = %e, "erp: the order job is parked");
                ("parked", None, Some(e))
            }
        };
        let finished = sqlx::query(FINISH_JOB_SQL)
            .bind(&job.order_id)
            .bind(job.generation)
            .bind(state)
            .bind(erp_ref)
            .bind(error)
            .bind(backoff_secs(job.attempts))
            .bind(job.refunded)
            .execute(&self.pool)
            .await
            .map_err(internal)?
            .rows_affected();
        if finished == 0 {
            // Claimed again meanwhile, yet this run may have created a customer record just now: the
            // anonymize job counts from the last touch.
            sqlx::query(TOUCH_JOB_SQL)
                .bind(&job.order_id)
                .execute(&self.pool)
                .await
                .map_err(internal)?;
        }
        Ok(())
    }
}

pub(crate) fn spawn_worker(svc: Arc<Service>, mut stop: watch::Receiver<bool>) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(WORKER_TICK);
        loop {
            tokio::select! {
                _ = ticker.tick() => {}
                changed = stop.changed() => {
                    if changed.is_err() || *stop.borrow() {
                        return;
                    }
                }
            }
            if let Err(e) = svc.drain_order_jobs(WORKER_BATCH).await {
                tracing::warn!(error = %e.msg, "erp: an order pass failed");
            }
        }
    })
}

pub(crate) async fn stop_worker(stop: watch::Sender<bool>, tasks: Vec<JoinHandle<()>>) {
    let _ = stop.send(true);
    for task in tasks {
        let abort = task.abort_handle();
        if tokio::time::timeout(WORKER_STOP_GRACE, task).await.is_err() {
            abort.abort();
        }
    }
}
