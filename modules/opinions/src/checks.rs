//! The "verified purchase" mark follows refunds. An event only records that an order has to be checked; a
//! worker turns it into checks of its owner's reviews, and another asks `store` about each of those and
//! sets the mark to the answer, either way. An error is never an answer: the check waits, longer each time.

use std::future::Future;
use std::time::Duration;

use opsapi::Error;
use sqlx::PgConnection;

use crate::service::{internal, Service};

pub(crate) const ORDER_REFUNDED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "opinions.order-refunded.v1",
    start: bus::StartPosition::Genesis,
};

pub(crate) const PARTIAL_REFUND_SETTLED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "opinions.partial-refund-settled.v1",
    start: bus::StartPosition::Genesis,
};

/// Most checks of one kind in one pass.
pub(crate) const BATCH: usize = 64;
/// How long a claimed check is left to its worker; one that stopped in the middle is taken over then.
const LEASE: Duration = Duration::from_secs(60);
const ASK_TIMEOUT: Duration = Duration::from_secs(10);

const _: () = assert!(ASK_TIMEOUT.as_secs() < LEASE.as_secs());

const RECORD_REFUND_SQL: &str = "\
INSERT INTO opinions.refund_checks (order_id) VALUES ($1) \
ON CONFLICT (order_id) DO UPDATE \
   SET token = excluded.token, attempts = 0, next_attempt_at = excluded.next_attempt_at, last_error = NULL";

/// `$1` is the lease in seconds, `$2` the ids to choose from, NULL for all.
const CLAIM_REFUND_SQL: &str = "\
WITH due AS ( \
  SELECT order_id FROM opinions.refund_checks \
   WHERE next_attempt_at <= now() AND ($2::text[] IS NULL OR order_id = ANY ($2)) \
   ORDER BY next_attempt_at LIMIT 1 FOR UPDATE SKIP LOCKED \
) \
UPDATE opinions.refund_checks c SET attempts = c.attempts + 1, next_attempt_at = now() + make_interval(secs => $1) \
  FROM due WHERE c.order_id = due.order_id \
RETURNING c.order_id, c.token";

const CLAIM_REVIEW_SQL: &str = "\
WITH due AS ( \
  SELECT review_id FROM opinions.review_checks \
   WHERE next_attempt_at <= now() AND ($2::text[] IS NULL OR review_id = ANY ($2)) \
   ORDER BY next_attempt_at LIMIT 1 FOR UPDATE SKIP LOCKED \
) \
UPDATE opinions.review_checks c SET attempts = c.attempts + 1, next_attempt_at = now() + make_interval(secs => $1) \
  FROM due JOIN opinions.reviews r ON r.id = due.review_id WHERE c.review_id = due.review_id \
RETURNING c.review_id, c.token, r.user_id, r.product_id";

const DROP_REFUND_SQL: &str = "DELETE FROM opinions.refund_checks WHERE order_id = $1 AND token = $2";

/// Waits 5 seconds after the first failure, twice as long after each next one, at most 15 minutes.
macro_rules! put_off {
    ($table:literal, $key:literal) => {
        concat!(
            "UPDATE opinions.",
            $table,
            " SET last_error = $3, \
              next_attempt_at = now() + make_interval(secs => LEAST(5 * 2 ^ LEAST(attempts - 1, 10), 900)) \
              WHERE ",
            $key,
            " = $1 AND token = $2"
        )
    };
}

const PUT_OFF_REFUND_SQL: &str = put_off!("refund_checks", "order_id");
const PUT_OFF_REVIEW_SQL: &str = put_off!("review_checks", "review_id");

#[derive(Clone, Debug, sqlx::FromRow)]
pub(crate) struct RefundCheck {
    pub(crate) order_id: String,
    pub(crate) token: String,
}

#[derive(Clone, Debug, sqlx::FromRow)]
pub(crate) struct ReviewCheck {
    pub(crate) review_id: String,
    pub(crate) token: String,
    pub(crate) user_id: String,
    pub(crate) product_id: String,
}

/// Makes the order's check due now, whether or not one waits already.
pub(crate) async fn record_refund(conn: &mut PgConnection, order_id: &str) -> Result<(), bus::Error> {
    sqlx::query(RECORD_REFUND_SQL)
        .bind(order_id)
        .execute(conn)
        .await
        .map_err(bus::Error::transport)?;
    Ok(())
}

async fn in_time<T>(question: impl Future<Output = Result<T, Error>>) -> Result<T, Error> {
    tokio::time::timeout(ASK_TIMEOUT, question)
        .await
        .map_err(|_| Error::unavailable("store did not answer in time"))?
}

impl Service {
    /// Runs the order checks that are due, at most `max`, only those of `orders` when it is given.
    pub(crate) async fn drain_refund_checks(&self, max: usize, orders: Option<&[String]>) -> Result<usize, Error> {
        for ran in 0..max {
            let Some(check) = self.claim_refund_check(orders).await? else {
                return Ok(ran);
            };
            self.run_refund_check(&check).await?;
        }
        Ok(max)
    }

    /// Runs the review checks that are due, at most `max`, only those of `reviews` when it is given.
    pub(crate) async fn drain_review_checks(&self, max: usize, reviews: Option<&[String]>) -> Result<usize, Error> {
        for ran in 0..max {
            let Some(check) = self.claim_review_check(reviews).await? else {
                return Ok(ran);
            };
            self.run_review_check(&check).await?;
        }
        Ok(max)
    }

    pub(crate) async fn claim_refund_check(&self, orders: Option<&[String]>) -> Result<Option<RefundCheck>, Error> {
        sqlx::query_as(CLAIM_REFUND_SQL)
            .bind(LEASE.as_secs_f64())
            .bind(orders)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)
    }

    pub(crate) async fn claim_review_check(&self, reviews: Option<&[String]>) -> Result<Option<ReviewCheck>, Error> {
        sqlx::query_as(CLAIM_REVIEW_SQL)
            .bind(LEASE.as_secs_f64())
            .bind(reviews)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)
    }

    pub(crate) async fn run_refund_check(&self, check: &RefundCheck) -> Result<(), Error> {
        let owner = match self.orders() {
            Ok(orders) => in_time(orders.order_owner(check.order_id.clone())).await,
            Err(e) => Err(e),
        };
        let query = match &owner {
            Ok(Some(owner)) => sqlx::query("SELECT opinions.close_refund_check($1, $2, $3)")
                .bind(&check.order_id)
                .bind(&check.token)
                .bind(owner),
            Ok(None) => sqlx::query(DROP_REFUND_SQL).bind(&check.order_id).bind(&check.token),
            Err(e) => {
                tracing::warn!(order_id = %check.order_id, error = %e, "opinions: a refunded order waits for store");
                sqlx::query(PUT_OFF_REFUND_SQL)
                    .bind(&check.order_id)
                    .bind(&check.token)
                    .bind(&e.msg)
            }
        };
        query.execute(&self.pool).await.map_err(internal)?;
        Ok(())
    }

    pub(crate) async fn run_review_check(&self, check: &ReviewCheck) -> Result<(), Error> {
        let received = in_time(self.received(&check.user_id, &check.product_id)).await;
        let query = match &received {
            Ok(received) => sqlx::query("SELECT opinions.close_review_check($1, $2, $3, $4)")
                .bind(&check.user_id)
                .bind(&check.review_id)
                .bind(&check.token)
                .bind(received),
            Err(e) => {
                tracing::warn!(review_id = %check.review_id, error = %e, "opinions: a review's mark waits for store");
                sqlx::query(PUT_OFF_REVIEW_SQL)
                    .bind(&check.review_id)
                    .bind(&check.token)
                    .bind(&e.msg)
            }
        };
        query.execute(&self.pool).await.map_err(internal)?;
        Ok(())
    }
}

#[cfg(test)]
#[path = "checks_tests.rs"]
mod tests;
