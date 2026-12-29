use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use bus::{Delivery, Error as BusError, TxHandler};
use futures::future::BoxFuture;
use opsapi::Error;
use sqlx::PgConnection;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::partial_refund_worker::lock_order_on;
use crate::payments::{PaymentStatus, StatusQuery, TAKEOVER_GRACE};
use crate::payout_checks::WALK_PAGE;
use crate::recurring_charges::CHARGED;
use crate::refunds::{backoff_secs, request_auto_refunds_on, Lane, JOB_LEASE, MAX_JOB_ATTEMPTS};
use crate::service::{internal, Service};

/// The reconciliation's consumer-owned subscription id — a durable contract.
pub(crate) const RECONCILE_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "store.reconcile-on-scheduler.v1",
    start: bus::StartPosition::Genesis,
};

pub(crate) const RECONCILE_SCHEDULE_NAME: &str = schedulerevents::schedule_names::STORE_RECONCILE;

pub(crate) const WORKER_TICK: Duration = Duration::from_secs(5);

const WORKER_BATCH: usize = 64;

const WORKER_STOP_GRACE: Duration = Duration::from_secs(5);

/// A charge, at the provider `$1`, is followed by a worker of its own.
const QUEUE_CHECKS_SQL: &str = "\
INSERT INTO store.payment_checks (order_id, provider) \
SELECT o.id, s.provider FROM store.orders o JOIN store.payment_sessions s ON s.order_id = o.id \
 WHERE o.state = 'pending' AND s.session_id IS NOT NULL AND s.provider <> $1 \
ON CONFLICT (order_id) DO NOTHING";

const CLAIM_CHECK_SQL: &str = "\
WITH due AS ( \
  SELECT order_id FROM store.payment_checks WHERE next_attempt_at <= now() \
   ORDER BY next_attempt_at LIMIT 1 FOR UPDATE SKIP LOCKED \
) \
UPDATE store.payment_checks c SET attempts = c.attempts + 1, generation = c.generation + 1, \
       next_attempt_at = now() + make_interval(secs => $1) \
  FROM due WHERE c.order_id = due.order_id \
RETURNING c.order_id, c.provider, c.attempts, c.generation, \
          (SELECT s.session_id FROM store.payment_sessions s WHERE s.order_id = c.order_id AND s.provider = c.provider)";

const FINISH_CHECK_SQL: &str = "DELETE FROM store.payment_checks WHERE order_id = $1 AND generation = $2";

const RETRY_CHECK_SQL: &str = "\
UPDATE store.payment_checks SET next_attempt_at = now() + make_interval(secs => $3) \
 WHERE order_id = $1 AND generation = $2";

const CLAIM_TAKEOVER_SQL: &str = "\
WITH due AS ( \
  SELECT order_id, provider FROM store.session_takeovers WHERE next_attempt_at <= now() \
   ORDER BY next_attempt_at LIMIT 1 FOR UPDATE SKIP LOCKED \
) \
UPDATE store.session_takeovers t SET attempts = t.attempts + 1, next_attempt_at = now() + make_interval(secs => $1) \
  FROM due WHERE t.order_id = due.order_id AND t.provider = due.provider \
RETURNING t.order_id, t.provider, t.attempts, \
          (SELECT s.provider = t.provider AND s.session_id IS NULL FROM store.payment_sessions s \
            WHERE s.order_id = t.order_id)";

const EXPIRE_ORPHANS_SQL: &str = "\
WITH gone AS ( \
  DELETE FROM store.session_takeovers WHERE order_id = $1 AND provider = $2 RETURNING order_id \
) \
INSERT INTO store.payment_jobs (kind, order_id, provider, ref) \
SELECT 'expire_checkout', $1, $2, u.id FROM unnest($3::text[]) AS u(id) \
 WHERE EXISTS (SELECT 1 FROM gone) \
   AND u.id IS DISTINCT FROM (SELECT s.session_id FROM store.payment_sessions s \
                               WHERE s.order_id = $1 AND s.provider = $2) \
ON CONFLICT DO NOTHING";

/// Gives up looking for the sessions, but keeps the row until `$3` seconds after the order's newest session ended: until then
/// one of them can be paid, and the hold of a gift card has to stand (`store.no_session_open`).
const DROP_TAKEOVER_SQL: &str = "\
WITH open AS ( \
  SELECT COALESCE(e.ends_at, o.expires_at) + make_interval(secs => $3) AS until \
    FROM store.orders o LEFT JOIN store.payment_session_ends e ON e.order_id = o.id WHERE o.id = $1 \
), kept AS ( \
  UPDATE store.session_takeovers t SET next_attempt_at = open.until FROM open \
   WHERE t.order_id = $1 AND t.provider = $2 AND open.until > now() \
) \
DELETE FROM store.session_takeovers t USING open \
 WHERE t.order_id = $1 AND t.provider = $2 AND open.until <= now()";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ClaimedCheck {
    pub(crate) order_id: String,
    pub(crate) provider: String,
    pub(crate) attempts: i32,
    pub(crate) generation: i32,
    /// The order's session at that provider, when one is recorded.
    pub(crate) session_id: Option<String>,
}

/// Queues a status check for every pending order with an open provider session, and the
/// auto-refunds that are due.
pub(crate) async fn queue_reconcile_on(
    conn: &mut PgConnection,
    auto_refund_after: Option<Duration>,
) -> Result<(), sqlx::Error> {
    sqlx::query(QUEUE_CHECKS_SQL).bind(CHARGED).execute(&mut *conn).await?;
    request_auto_refunds_on(conn, auto_refund_after).await?;
    Ok(())
}

/// Runs in the delivery transaction and only queues: the worker calls the providers.
pub(crate) struct ReconcileSweep {
    pub(crate) auto_refund_after: Option<Duration>,
}

impl TxHandler for ReconcileSweep {
    fn call<'a>(&'a self, mut delivery: Delivery<'a>, payload: Vec<u8>) -> BoxFuture<'a, Result<(), BusError>> {
        Box::pin(async move {
            let fired: schedulerevents::Fired = serde_json::from_slice(&payload).map_err(BusError::from)?;
            if fired.name != RECONCILE_SCHEDULE_NAME {
                return Ok(());
            }
            let conn = delivery.tx.downcast::<PgConnection>()?;
            queue_reconcile_on(conn, self.auto_refund_after)
                .await
                .map_err(BusError::transport)
        })
    }
}

impl Service {
    /// One worker pass at the payment providers: due payment jobs, partial refunds, payments returned beside them, payment
    /// checks and session take-overs.
    pub async fn reconcile_pass(&self, max: usize) -> Result<(), Error> {
        self.give_back(Lane::Providers, max).await?;
        self.drain_payment_checks(max).await?;
        self.drain_takeovers(max).await?;
        Ok(())
    }

    /// One worker pass at `payments`: the due charges of recurring orders and what goes back of them.
    pub(crate) async fn charges_pass(&self, max: usize) -> Result<(), Error> {
        self.drain_recurring_charges(max).await?;
        self.give_back(Lane::Charges, max).await
    }

    /// One worker pass over what goes back to gift cards.
    pub(crate) async fn card_returns_pass(&self, max: usize) -> Result<(), Error> {
        self.drain_card_returns(max).await?;
        self.give_back(Lane::GiftCards, max).await
    }

    /// One worker pass over the due payouts and what they leave open. The walks come first, as they wait for nobody.
    pub(crate) async fn payouts_pass(&self, max: usize) -> Result<(), Error> {
        self.walk_payouts(max, WALK_PAGE).await?;
        self.drain_payouts(max).await?;
        self.ask_charged_providers(max).await
    }

    async fn give_back(&self, lane: Lane, max: usize) -> Result<(), Error> {
        self.drain_payment_jobs_of(lane, max).await?;
        self.drain_partial_refunds_of(lane, max).await?;
        self.drain_returned_payments_of(lane, max).await?;
        Ok(())
    }

    /// Asks each due order's provider for its payment status and applies the answer.
    pub async fn drain_payment_checks(&self, max: usize) -> Result<usize, Error> {
        let mut ran = 0;
        while ran < max {
            let Some(check) = self.claim_check().await? else {
                break;
            };
            // No transaction spans the provider call: the row is claimed, the call runs, then the answer is recorded.
            let answer = match self.holder(&check.provider) {
                None => Err(format!("payment provider {:?} is not registered", check.provider)),
                Some(provider) => match &check.session_id {
                    // An earlier session, paid with a mismatch, would hide this one in the order's combined answer.
                    Some(session_id) => provider.session_status(&check.order_id, session_id).await,
                    None => {
                        let query = StatusQuery {
                            order_id: check.order_id.clone(),
                            payment_ref: None,
                        };
                        provider.status(&query).await
                    }
                }
                .map_err(|e| e.to_string()),
            };
            self.record_check(&check, answer).await?;
            ran += 1;
        }
        Ok(ran)
    }

    pub(crate) async fn claim_check(&self) -> Result<Option<ClaimedCheck>, Error> {
        let row: Option<(String, String, i32, i32, Option<String>)> = sqlx::query_as(CLAIM_CHECK_SQL)
            .bind(JOB_LEASE.as_secs_f64())
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        Ok(
            row.map(|(order_id, provider, attempts, generation, session_id)| ClaimedCheck {
                order_id,
                provider,
                attempts,
                generation,
                session_id,
            }),
        )
    }

    pub(crate) async fn record_check(
        &self,
        check: &ClaimedCheck,
        answer: Result<PaymentStatus, String>,
    ) -> Result<(), Error> {
        if let Err(m) = &answer {
            if check.attempts < MAX_JOB_ATTEMPTS {
                tracing::warn!(order_id = %check.order_id, error = %m, "store: payment status check failed; retrying");
                sqlx::query(RETRY_CHECK_SQL)
                    .bind(&check.order_id)
                    .bind(check.generation)
                    .bind(backoff_secs(check.attempts))
                    .execute(&self.pool)
                    .await
                    .map_err(internal)?;
                return Ok(());
            }
        }
        let mut tx = self.pool.begin().await.map_err(internal)?;
        let won = sqlx::query(FINISH_CHECK_SQL)
            .bind(&check.order_id)
            .bind(check.generation)
            .execute(&mut *tx)
            .await
            .map_err(internal)?
            .rows_affected()
            == 1;
        if won {
            match &answer {
                Ok(PaymentStatus::Paid(p)) => {
                    self.mark_paid_on(&mut tx, p).await?;
                }
                Ok(PaymentStatus::Reversed(r)) => {
                    self.apply_reversal_on(&mut tx, r).await?;
                }
                _ => {}
            }
        }
        tx.commit().await.map_err(internal)
    }

    /// Expires the sessions a taken-over provider opened for an order and the store never
    /// recorded, when that provider can list them.
    pub async fn drain_takeovers(&self, max: usize) -> Result<usize, Error> {
        let mut ran = 0;
        while ran < max {
            let row: Option<(String, String, i32, Option<bool>)> = sqlx::query_as(CLAIM_TAKEOVER_SQL)
                .bind(JOB_LEASE.as_secs_f64())
                .fetch_optional(&self.pool)
                .await
                .map_err(internal)?;
            let Some((order_id, provider_name, attempts, opening_again)) = row else {
                break;
            };
            ran += 1;
            if opening_again == Some(true) && attempts < MAX_JOB_ATTEMPTS {
                continue;
            }
            let listed = match self.holder(&provider_name) {
                None => Err(format!("payment provider {provider_name:?} is not registered")),
                Some(provider) => provider.open_checkouts(&order_id).await.map_err(|e| e.to_string()),
            };
            match listed {
                Ok(Some(ids)) => {
                    let mut tx = self.pool.begin().await.map_err(internal)?;
                    // A statement of its own: the next one then sees a session recorded while this one waited, and a
                    // session recorded later sees the job.
                    lock_order_on(&mut tx, &order_id).await?;
                    sqlx::query(EXPIRE_ORPHANS_SQL)
                        .bind(&order_id)
                        .bind(&provider_name)
                        .bind(&ids)
                        .execute(&mut *tx)
                        .await
                        .map_err(internal)?;
                    tx.commit().await.map_err(internal)?;
                }
                Ok(None) => self.drop_takeover(&order_id, &provider_name).await?,
                Err(_) if attempts >= MAX_JOB_ATTEMPTS => self.drop_takeover(&order_id, &provider_name).await?,
                Err(m) => {
                    tracing::warn!(order_id = %order_id, error = %m, "store: listing a taken-over provider's sessions failed; retrying");
                }
            }
        }
        Ok(ran)
    }

    async fn drop_takeover(&self, order_id: &str, provider: &str) -> Result<(), Error> {
        sqlx::query(DROP_TAKEOVER_SQL)
            .bind(order_id)
            .bind(provider)
            .bind(TAKEOVER_GRACE.as_secs_f64())
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        Ok(())
    }
}

/// The charges of recurring orders and their refunds have passes of their own beside the others, and so do the payouts, so a
/// `payments` that does not answer delays no refund, expiry or check of another order, and its payouts delay no charge. The
/// gift cards have two, for a `giftcards` that does not answer: one ends the holds, and one gives back.
pub(crate) fn spawn_worker(svc: Arc<Service>, stop: watch::Receiver<bool>) -> JoinHandle<()> {
    tokio::spawn(async move {
        tokio::join!(
            every_tick(stop.clone(), || svc.reconcile_pass(WORKER_BATCH)),
            every_tick(stop.clone(), || svc.charges_pass(WORKER_BATCH)),
            every_tick(stop.clone(), || svc.payouts_pass(WORKER_BATCH)),
            every_tick(stop.clone(), || svc.cards_pass(WORKER_BATCH)),
            every_tick(stop, || svc.card_returns_pass(WORKER_BATCH)),
        );
    })
}

async fn every_tick<F: Future<Output = Result<(), Error>>>(mut stop: watch::Receiver<bool>, pass: impl Fn() -> F) {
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
        if let Err(e) = pass().await {
            tracing::warn!(error = %e.msg, "store: a worker pass failed");
        }
    }
}

pub(crate) async fn stop_worker(stop: watch::Sender<bool>, task: JoinHandle<()>) {
    let _ = stop.send(true);
    let abort = task.abort_handle();
    if tokio::time::timeout(WORKER_STOP_GRACE, task).await.is_err() {
        abort.abort();
    }
}
