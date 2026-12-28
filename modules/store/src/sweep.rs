use bus::{Delivery, Error as BusError, TxHandler};
use futures::future::BoxFuture;
use sqlx::PgConnection;

/// The sweep's consumer-owned subscription id — a durable contract. `Genesis` so the sweep
/// runs on a boot that has never subscribed before.
pub(crate) const RESERVATIONS_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "store.reservations-on-scheduler.v1",
    start: bus::StartPosition::Genesis,
};

pub(crate) const RESERVATIONS_SCHEDULE_NAME: &str = schedulerevents::schedule_names::STORE_RESERVATIONS;

pub(crate) const SWEEP_BATCH: i64 = 256;

/// Stays under `ASYNCEVENTS_HANDLER_TIMEOUT` (10s default): the sweep runs in the delivery
/// transaction, and the batches deleted so far commit with the checkpoint.
pub(crate) const SWEEP_BUDGET: std::time::Duration = std::time::Duration::from_secs(5);

#[derive(serde::Deserialize)]
struct FiredName {
    name: String,
}

/// Cancels expired pending orders, deletes expired reservations, then one batch of old price
/// history, one of media files no product links and one of the texts of old requests for approval. Expired reservations already count for nothing in `store.available`, so
/// deleting them only keeps the table small.
pub(crate) struct ReservationSweep;

impl TxHandler for ReservationSweep {
    fn call<'a>(&'a self, mut delivery: Delivery<'a>, payload: Vec<u8>) -> BoxFuture<'a, Result<(), BusError>> {
        Box::pin(async move {
            let fired: FiredName = serde_json::from_slice(&payload).map_err(BusError::from)?;
            if fired.name != RESERVATIONS_SCHEDULE_NAME {
                return Ok(());
            }
            let conn = delivery.tx.downcast::<PgConnection>()?;
            let started = std::time::Instant::now();
            loop {
                let cancelled = crate::orders::cancel_expired_on(&mut *conn, SWEEP_BATCH)
                    .await
                    .map_err(BusError::transport)?;
                if cancelled < SWEEP_BATCH {
                    break;
                }
                if started.elapsed() >= SWEEP_BUDGET {
                    tracing::warn!("store: order expiry hit its budget — resuming next fire");
                    return Ok(());
                }
            }
            // Rows this transaction already deleted stay in the index; the watermark skips them.
            let mut watermark = "-infinity".to_string();
            loop {
                let (deleted, high): (i64, Option<String>) = sqlx::query_as(
                    "WITH stale AS ( \
                       SELECT ctid FROM store.reservations \
                        WHERE expires_at <= now() AND expires_at >= $2::timestamptz \
                        ORDER BY expires_at LIMIT $1 FOR UPDATE SKIP LOCKED \
                     ), del AS ( \
                       DELETE FROM store.reservations r USING stale \
                        WHERE r.ctid = stale.ctid RETURNING r.expires_at \
                     ) \
                     SELECT count(*)::bigint, max(expires_at)::text FROM del",
                )
                .bind(SWEEP_BATCH)
                .bind(&watermark)
                .fetch_one(&mut *conn)
                .await
                .map_err(BusError::transport)?;
                if deleted < SWEEP_BATCH {
                    break;
                }
                if let Some(high) = high {
                    watermark = high;
                }
                if started.elapsed() >= SWEEP_BUDGET {
                    tracing::warn!("store: reservation sweep hit its budget — resuming next fire");
                    return Ok(());
                }
            }
            crate::prices::sweep_history_on(&mut *conn)
                .await
                .map_err(BusError::transport)?;
            crate::media::sweep_media_on(&mut *conn)
                .await
                .map_err(BusError::transport)?;
            // Last: it keeps locks of requests until the delivery commits, and whoever holds products waits for them.
            crate::company_approval_purge::empty_ended_on(conn)
                .await
                .map_err(BusError::transport)?;
            Ok(())
        })
    }
}
