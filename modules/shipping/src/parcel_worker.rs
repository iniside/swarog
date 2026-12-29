//! Asks the carrier about parcels: each question under a lease, with no transaction or connection held while the carrier
//! thinks. A parcel is asked about by the carrier it was made for, so the pretended one never answers for a real one's.

use std::sync::atomic::{AtomicBool, Ordering};

use opsapi::Error;

use crate::carrier::Answer;
use crate::fulfil::{JOB_LEASE, WORKER_BATCH};
use crate::parcels::{lock_owner, make_parcel, store_answer, store_no_answer, ClaimedParcel, Stored};
use crate::service::{internal, Service};

/// After this many days from its making a parcel without an end is given up. The orders a real carrier takes when it is
/// set were shipped in as many days.
const FOLLOWED_DAYS: i32 = 30;
/// Below the default pool of a process: the pretended carrier needs a connection for its answer.
const QUESTIONS_AT_ONCE: usize = 4;
const EARLIER_PAGE: i64 = 64;

/// Leases the parcel of the carrier `$1` that is due the longest, for `$2` seconds. One nobody needs to know more about,
/// or older than `$3` days, is closed instead.
const CLAIM_SQL: &str = "\
WITH due AS ( \
  SELECT p.id, p.order_id, p.tracking FROM shipping.parcels p \
   WHERE p.next_ask_at <= now() AND p.carrier = $1 \
   ORDER BY p.next_ask_at LIMIT 1 FOR UPDATE SKIP LOCKED \
), stands AS ( \
  SELECT d.id, s.tracking <> d.tracking AS other_number, \
         s.status = 'shipped' AND s.tracking = d.tracking \
         AND NOT EXISTS (SELECT 1 FROM shipping.purged_users u WHERE u.user_id = s.user_id) \
         AND NOT EXISTS (SELECT 1 FROM shipping.order_facts f \
                          WHERE f.order_id = s.order_id AND f.refunded_at IS NOT NULL) AS wanted \
    FROM due d JOIN shipping.shipments s ON s.order_id = d.order_id \
), decided AS ( \
  SELECT t.*, t.wanted AND p.created_at > now() - make_interval(days => $3) AS asked \
    FROM stands t JOIN shipping.parcels p ON p.id = t.id \
) \
UPDATE shipping.parcels p \
   SET attempts = p.attempts + d.asked::int, generation = p.generation + 1, \
       next_ask_at = CASE WHEN d.asked THEN now() + make_interval(secs => $2) END, \
       gave_up_at = CASE WHEN d.wanted AND NOT d.asked THEN now() END, \
       replaced_at = CASE WHEN d.other_number THEN now() END, \
       updated_at = now() \
  FROM decided d WHERE p.id = d.id \
RETURNING d.asked, p.id, p.tracking, p.attempts, p.generation";

/// Shipped orders after `$1` whose number has no parcel, shipped first in the last `$2` days.
const EARLIER_SQL: &str = "\
SELECT s.order_id FROM shipping.shipments s \
 WHERE s.status = 'shipped' AND s.order_id > $1 \
   AND NOT EXISTS (SELECT 1 FROM shipping.parcels p \
                    WHERE p.order_id = s.order_id AND p.replaced_at IS NULL AND p.tracking = s.tracking) \
   AND (SELECT min(r.created_at) FROM shipping.status_records r \
         WHERE r.order_id = s.order_id AND r.status = 'shipped') > now() - make_interval(days => $2) \
 ORDER BY s.order_id LIMIT $3";

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Due {
    Ask(ClaimedParcel),
    /// The parcel that was due is closed; there may be more.
    Closed,
    Nothing,
}

impl Service {
    /// One pass of the worker. Until `earlier_taken` is set it also gives the orders shipped earlier their parcels.
    pub(crate) async fn follow_parcels(&self, earlier_taken: &AtomicBool) -> Result<usize, Error> {
        let mut earlier = Ok(());
        if !earlier_taken.load(Ordering::Relaxed) {
            earlier = self.take_earlier_orders().await;
            earlier_taken.store(earlier.is_ok(), Ordering::Relaxed);
        }
        let asked = self.drain_parcels(WORKER_BATCH).await;
        earlier.and(asked)
    }

    /// Asks about the parcels that are due, at most `max`. One without an answer is put off, so it holds up no other.
    pub(crate) async fn drain_parcels(&self, max: usize) -> Result<usize, Error> {
        let Some(carrier) = self.carrier.name() else {
            return Ok(0);
        };
        let lanes = (0..QUESTIONS_AT_ONCE).map(|_| self.ask_in_turn(carrier, max.div_ceil(QUESTIONS_AT_ONCE)));
        futures::future::join_all(lanes).await.into_iter().sum()
    }

    async fn ask_in_turn(&self, carrier: &str, max: usize) -> Result<usize, Error> {
        let mut ran = 0;
        while ran < max {
            match self.claim_parcel(carrier).await? {
                Due::Nothing => break,
                Due::Closed => {}
                Due::Ask(parcel) => self.ask_carrier(&parcel).await?,
            }
            ran += 1;
        }
        Ok(ran)
    }

    pub(crate) async fn claim_parcel(&self, carrier: &str) -> Result<Due, Error> {
        let row: Option<(bool, String, String, i32, i32)> = sqlx::query_as(CLAIM_SQL)
            .bind(carrier)
            .bind(JOB_LEASE.as_secs_f64())
            .bind(FOLLOWED_DAYS)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        Ok(match row {
            None => Due::Nothing,
            Some((false, ..)) => Due::Closed,
            Some((true, id, tracking, attempts, generation)) => Due::Ask(ClaimedParcel {
                id,
                tracking,
                attempts,
                generation,
            }),
        })
    }

    pub(crate) async fn ask_carrier(&self, parcel: &ClaimedParcel) -> Result<(), Error> {
        let failed = match self.carrier.track(&parcel.id, &parcel.tracking).await {
            Ok(answer) => match self.keep_answer(parcel, answer).await {
                Ok(_) => return Ok(()),
                Err(e) => e.msg,
            },
            Err(e) => e,
        };
        tracing::warn!(
            parcel_id = %parcel.id, attempts = parcel.attempts, error = %failed,
            "shipping: a question about a parcel had no usable answer; it is asked again"
        );
        let mut conn = self.pool.acquire().await.map_err(internal)?;
        store_no_answer(&mut conn, parcel, &failed).await
    }

    /// The account and the shipment stay locked until the commit, so what follows from a kept state belongs before it.
    async fn keep_answer(&self, parcel: &ClaimedParcel, answer: Answer) -> Result<Stored, Error> {
        let mut tx = self.pool.begin().await.map_err(internal)?;
        let stored = store_answer(&mut tx, parcel, answer).await?;
        tx.commit().await.map_err(internal)?;
        Ok(stored)
    }

    /// Gives the orders shipped before the carrier was set their parcels, when it takes such orders.
    pub(crate) async fn take_earlier_orders(&self) -> Result<(), Error> {
        let Some(carrier) = self.carrier.name().filter(|_| self.carrier.takes_earlier_orders()) else {
            return Ok(());
        };
        let mut after = String::new();
        loop {
            let page: Vec<String> = sqlx::query_scalar(EARLIER_SQL)
                .bind(&after)
                .bind(FOLLOWED_DAYS)
                .bind(EARLIER_PAGE)
                .fetch_all(&self.pool)
                .await
                .map_err(internal)?;
            let Some(last) = page.last() else {
                return Ok(());
            };
            after.clone_from(last);
            for order_id in &page {
                let mut tx = self.pool.begin().await.map_err(internal)?;
                lock_owner(&mut tx, order_id).await.map_err(internal)?;
                sqlx::query("SELECT 1 FROM shipping.shipments WHERE order_id = $1 FOR UPDATE")
                    .bind(order_id)
                    .execute(&mut *tx)
                    .await
                    .map_err(internal)?;
                make_parcel(&mut tx, order_id, carrier).await.map_err(internal)?;
                tx.commit().await.map_err(internal)?;
            }
        }
    }
}
