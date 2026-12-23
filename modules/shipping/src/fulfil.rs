use std::time::Duration;

use opsapi::{Error, Status};

use crate::service::{internal, Service};

/// The fulfiller name shipping reports to store.
pub const FULFILLER: &str = "shipping";

/// Most jobs of one kind of worker in one pass.
pub(crate) const WORKER_BATCH: usize = 64;
pub(crate) const JOB_LEASE: Duration = Duration::from_secs(60);
const BACKOFF_MAX_SECS: f64 = 300.0;

const CLAIM_JOB_SQL: &str = "\
WITH due AS ( \
  SELECT id FROM shipping.fulfil_jobs WHERE state = 'pending' AND next_attempt_at <= now() \
   ORDER BY next_attempt_at LIMIT 1 FOR UPDATE SKIP LOCKED \
) \
UPDATE shipping.fulfil_jobs j SET attempts = j.attempts + 1, generation = j.generation + 1, \
       next_attempt_at = now() + make_interval(secs => $1), updated_at = now() \
  FROM due WHERE j.id = due.id \
RETURNING j.id, j.order_id, j.attempts, j.generation";

const FINISH_JOB_SQL: &str = "\
UPDATE shipping.fulfil_jobs SET state = $3, last_error = $4, \
       next_attempt_at = CASE WHEN $3 = 'pending' THEN now() + make_interval(secs => $5) ELSE next_attempt_at END, \
       updated_at = now() \
 WHERE id = $1 AND generation = $2";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ClaimedJob {
    pub(crate) id: String,
    pub(crate) order_id: String,
    pub(crate) attempts: i32,
    pub(crate) generation: i32,
}

pub(crate) fn backoff_secs(attempts: i32) -> f64 {
    let exp = attempts.clamp(1, 16) as u32 - 1;
    f64::from(2u32.pow(exp)).min(BACKOFF_MAX_SECS)
}

impl Service {
    pub(crate) async fn drain_fulfil_jobs(&self, max: usize) -> Result<usize, Error> {
        let mut ran = 0;
        while ran < max {
            let Some(job) = self.claim_fulfil_job().await? else {
                break;
            };
            let outcome = self.report_job(&job).await;
            self.record_fulfil_job(&job, outcome).await?;
            ran += 1;
        }
        Ok(ran)
    }

    pub(crate) async fn claim_fulfil_job(&self) -> Result<Option<ClaimedJob>, Error> {
        let row: Option<(String, String, i32, i32)> = sqlx::query_as(CLAIM_JOB_SQL)
            .bind(JOB_LEASE.as_secs_f64())
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        Ok(row.map(|(id, order_id, attempts, generation)| ClaimedJob {
            id,
            order_id,
            attempts,
            generation,
        }))
    }

    /// The job id is the idempotency key, so a retry after a lost answer reports under the same key.
    pub(crate) async fn report_job(&self, job: &ClaimedJob) -> Result<(), Error> {
        self.fulfillment()?
            .report_fulfilled(job.order_id.clone(), FULFILLER.to_owned(), job.id.clone())
            .await
    }

    pub(crate) async fn record_fulfil_job(&self, job: &ClaimedJob, outcome: Result<(), Error>) -> Result<(), Error> {
        let (state, error) = match outcome {
            Ok(()) => ("done", None),
            Err(e) if matches!(e.status, Status::Unavailable | Status::Internal) => ("pending", Some(e.msg)),
            Err(e) => {
                tracing::warn!(order_id = %job.order_id, error = %e.msg, "shipping: store refused the fulfilled report");
                ("parked", Some(e.msg))
            }
        };
        sqlx::query(FINISH_JOB_SQL)
            .bind(&job.id)
            .bind(job.generation)
            .bind(state)
            .bind(error.as_deref())
            .bind(backoff_secs(job.attempts))
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        Ok(())
    }
}
