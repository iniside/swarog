use std::sync::Arc;
use std::time::Duration;

use opsapi::Error;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::adapter::ErpError;
use crate::service::{internal, Service};
use crate::worker::{backoff_secs, CALL_TIMEOUT};

const ANONYMIZE_LEASE: Duration = Duration::from_secs(60);
const ANONYMIZE_TICK: Duration = Duration::from_secs(30);
const ANONYMIZE_BATCH: usize = 16;

const _: () = assert!(CALL_TIMEOUT.as_secs() < ANONYMIZE_LEASE.as_secs());

const CLAIM_SQL: &str = "\
WITH due AS ( \
  SELECT p.user_id FROM erp.purged_users p \
    LEFT JOIN erp.anonymize_attempts a ON a.user_id = p.user_id \
   WHERE p.anonymized_at IS NULL AND (a.next_attempt_at IS NULL OR a.next_attempt_at <= now()) \
   ORDER BY p.created_at LIMIT 1 FOR UPDATE OF p SKIP LOCKED \
) \
INSERT INTO erp.anonymize_attempts AS a (user_id, attempts, generation, next_attempt_at) \
SELECT user_id, 1, 1, now() + make_interval(secs => $1) FROM due \
ON CONFLICT (user_id) DO UPDATE SET attempts = a.attempts + 1, generation = a.generation + 1, \
       next_attempt_at = EXCLUDED.next_attempt_at \
RETURNING a.user_id, a.attempts, a.generation";

const DONE_SQL: &str = "\
WITH ok AS (DELETE FROM erp.anonymize_attempts WHERE user_id = $1 AND generation = $2 RETURNING user_id) \
UPDATE erp.purged_users p SET anonymized_at = now() FROM ok WHERE p.user_id = ok.user_id";

const FAILED_SQL: &str = "\
UPDATE erp.anonymize_attempts SET next_attempt_at = now() + make_interval(secs => $3), last_error = $4 \
 WHERE user_id = $1 AND generation = $2";

impl Service {
    /// Anonymizes the ERP customers of up to `max` deleted users, one adapter call each.
    pub(crate) async fn drain_anonymize(&self, max: usize) -> Result<usize, Error> {
        let mut ran = 0;
        while ran < max {
            let claimed: Option<(String, i32, i32)> = sqlx::query_as(CLAIM_SQL)
                .bind(ANONYMIZE_LEASE.as_secs_f64())
                .fetch_optional(&self.pool)
                .await
                .map_err(internal)?;
            let Some((user_id, attempts, generation)) = claimed else {
                break;
            };
            let error = match tokio::time::timeout(CALL_TIMEOUT, self.adapter().anonymize_customer(&user_id)).await {
                Err(_) => Some("the ERP call timed out".to_owned()),
                Ok(Err(ErpError::Unavailable(m) | ErpError::Rejected(m))) => Some(m),
                Ok(Ok(())) => None,
            };
            match error {
                None => sqlx::query(DONE_SQL).bind(&user_id).bind(generation),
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
