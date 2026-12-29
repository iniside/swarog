use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use opsapi::Error;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::adapter::ErpError;
use crate::service::{internal, Service};
use crate::worker::{backoff_secs, BACKOFF_MAX_SECS, CALL_TIMEOUT};

const ANONYMIZE_LEASE: Duration = Duration::from_secs(60);
const ANONYMIZE_TICK: Duration = Duration::from_secs(30);
const ANONYMIZE_BATCH: usize = 16;

/// How long after the last run of a job that sent a customer's data the ERP may still be writing the
/// record: a request whose answer was lost runs on there (Odoo's default request limit is 120 s).
const SETTLE: Duration = Duration::from_secs(180);

const _: () = assert!(2 * CALL_TIMEOUT.as_secs() < ANONYMIZE_LEASE.as_secs());
// A job that keeps failing leaves a pause long enough to anonymize in.
const _: () = assert!(SETTLE.as_secs() + ANONYMIZE_TICK.as_secs() < BACKOFF_MAX_SECS as u64);

/// Each order job that may have created a record (`sent_at` is written before the create) makes the
/// user due once it has rested for `SETTLE`, also when an earlier pass is done: a create still running,
/// or one whose worker died, is always followed by a pass, and a job that keeps being touched holds up
/// no other. Answers also the orders of those jobs and the ERP products of the extras sold in them with a text.
const CLAIM_SQL: &str = "\
WITH due AS ( \
  SELECT p.user_id FROM erp.purged_users p \
    LEFT JOIN erp.anonymize_attempts a ON a.user_id = p.user_id \
    CROSS JOIN LATERAL (SELECT count(*) > 0 AS sent, \
                               max(updated_at) FILTER (WHERE updated_at <= now() - make_interval(secs => $2)) \
                                 + make_interval(secs => $2) AS settled_at \
                          FROM erp.order_jobs WHERE user_id = p.user_id AND sent_at IS NOT NULL) j \
   WHERE (p.anonymized_at < j.settled_at \
          OR (p.anonymized_at IS NULL AND (j.settled_at IS NOT NULL OR NOT j.sent))) \
     AND (a.next_attempt_at IS NULL OR a.next_attempt_at <= now()) \
   ORDER BY p.created_at LIMIT 1 FOR UPDATE OF p SKIP LOCKED \
) \
INSERT INTO erp.anonymize_attempts AS a (user_id, attempts, generation, next_attempt_at) \
SELECT user_id, 1, 1, now() + make_interval(secs => $1) FROM due \
ON CONFLICT (user_id) DO UPDATE SET attempts = a.attempts + 1, generation = a.generation + 1, \
       next_attempt_at = EXCLUDED.next_attempt_at \
RETURNING a.user_id, a.attempts, a.generation, \
          ARRAY(SELECT order_id FROM erp.order_jobs WHERE user_id = a.user_id AND sent_at IS NOT NULL), \
          ARRAY(SELECT DISTINCT e.erp_ref FROM erp.order_jobs j JOIN erp.order_job_extras e ON e.order_id = j.order_id \
                 WHERE j.user_id = a.user_id AND j.sent_at IS NOT NULL AND e.has_text AND e.erp_ref IS NOT NULL)";

/// `anonymized_at` is the time of the claim, before the ERP was asked: a job touched since counts as later.
const DONE_SQL: &str = "\
WITH ok AS ( \
  DELETE FROM erp.anonymize_attempts WHERE user_id = $1 AND generation = $2 \
  RETURNING user_id, next_attempt_at - make_interval(secs => $3) AS claimed_at \
) \
UPDATE erp.purged_users p SET anonymized_at = ok.claimed_at FROM ok WHERE p.user_id = ok.user_id";

const FAILED_SQL: &str = "\
UPDATE erp.anonymize_attempts SET next_attempt_at = now() + make_interval(secs => $3), last_error = $4 \
 WHERE user_id = $1 AND generation = $2";

async fn asked(fut: impl Future<Output = Result<(), ErpError>>) -> Result<(), ErpError> {
    tokio::time::timeout(CALL_TIMEOUT, fut)
        .await
        .unwrap_or_else(|_| Err(ErpError::Unavailable("the ERP call timed out".to_owned())))
}

/// The user, the attempts, the generation, the orders and the ERP products of the extras with a text.
type Claimed = (String, i32, i32, Vec<String>, Vec<String>);

impl Service {
    /// Anonymizes the ERP customers of up to `max` deleted users and clears what they wrote on their sales orders.
    /// A text the ERP refuses to clear, as on a locked order, stays: the user counts as done.
    pub(crate) async fn drain_anonymize(&self, max: usize) -> Result<usize, Error> {
        let mut ran = 0;
        while ran < max {
            let claimed: Option<Claimed> = sqlx::query_as(CLAIM_SQL)
                .bind(ANONYMIZE_LEASE.as_secs_f64())
                .bind(SETTLE.as_secs_f64())
                .fetch_optional(&self.pool)
                .await
                .map_err(internal)?;
            let Some((user_id, attempts, generation, orders, text_refs)) = claimed else {
                break;
            };
            let customer = asked(self.adapter().anonymize_customer(&user_id)).await;
            let texts = match orders.is_empty() {
                true => Ok(()),
                false => asked(self.adapter().clear_order_texts(&orders, &text_refs)).await,
            };
            let error = match (customer, texts) {
                (Err(ErpError::Unavailable(m) | ErpError::Rejected(m)), _) | (_, Err(ErpError::Unavailable(m))) => {
                    Some(m)
                }
                (Ok(()), Err(ErpError::Rejected(m))) => {
                    tracing::warn!(error = %m, "erp: the ERP keeps a text of a deleted user on a sales order; clear it by hand");
                    None
                }
                (Ok(()), Ok(())) => None,
            };
            match error {
                None => sqlx::query(DONE_SQL)
                    .bind(&user_id)
                    .bind(generation)
                    .bind(ANONYMIZE_LEASE.as_secs_f64()),
                Some(e) => {
                    tracing::warn!(error = %e, "erp: anonymizing a deleted user's ERP customer failed");
                    sqlx::query(FAILED_SQL)
                        .bind(&user_id)
                        .bind(generation)
                        .bind(backoff_secs(attempts))
                        .bind(e)
                }
            }
            .execute(&self.pool)
            .await
            .map_err(internal)?;
            ran += 1;
        }
        Ok(ran)
    }
}

pub(crate) fn spawn_anonymize_worker(svc: Arc<Service>, mut stop: watch::Receiver<bool>) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(ANONYMIZE_TICK);
        loop {
            tokio::select! {
                _ = ticker.tick() => {}
                changed = stop.changed() => {
                    if changed.is_err() || *stop.borrow() {
                        return;
                    }
                }
            }
            if let Err(e) = svc.drain_anonymize(ANONYMIZE_BATCH).await {
                tracing::warn!(error = %e.msg, "erp: an anonymize pass failed");
            }
        }
    })
}
