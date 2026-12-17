//! The retention of `lorehub.events`: on each `scheduler.fired{lorehub-events-prune}` the rows older
//! than 90 days are deleted in batches inside the delivery transaction, so they commit with the
//! checkpoint; a fire that spends its budget keeps what it deleted and the next fire goes on. The
//! same fire deletes the expired `lorehub.repository_intents` rows, except one whose user's row is
//! still pending: a later register repeat honours it to settle the grant. It removes an unused
//! intent, and a create intent whose register was undone after a failed grant unless a later
//! repeat's `mark_granted` removed it first.

use bus::{Delivery, Error as BusError, TxHandler};
use futures::future::BoxFuture;
use sqlx::PgConnection;

/// The prune's subscription id, a durable contract: renaming it abandons the checkpoint. `Genesis`
/// so a boot that never subscribed still prunes on the next fire.
pub(crate) const PRUNE_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "lorehub.events-prune-on-scheduler.v1",
    start: bus::StartPosition::Genesis,
};

pub(crate) const PRUNE_SCHEDULE_NAME: &str = schedulerevents::schedule_names::LOREHUB_EVENTS_PRUNE;

/// Rows per DELETE statement. The prune loops batches until a short one, each resuming from the
/// previous batch's highest `at`: every batch runs inside the one delivery transaction, where the
/// rows it already deleted are still visible to its own index scan, so without the watermark each
/// batch would re-walk all earlier ones.
pub(crate) const PRUNE_BATCH: i64 = 256;

/// A fire's whole wall-clock budget, under the plane's per-handler timeout. Spending it ends the
/// fire with the batches done so far kept: they commit with the checkpoint and the next fire
/// resumes. A bare constant because a module may not read the plane's env and `bus::Delivery`
/// carries no deadline, so `ASYNCEVENTS_HANDLER_TIMEOUT` must stay above 5s (default 10s);
/// below that the plane kills the delivery backend and the whole fire rolls back.
pub(crate) const PRUNE_BUDGET: std::time::Duration = std::time::Duration::from_secs(5);

/// One batch: up to `$1` rows past retention at or after the floor `$2`, answering how many went
/// and the highest `at` among them as text (the workspace's sqlx has no date/time feature). The
/// cutoff is Postgres' `now()`, never a process clock.
pub(crate) const PRUNE_SQL: &str = "WITH stale AS ( \
       SELECT ctid FROM lorehub.events \
        WHERE at < now() - interval '90 days' AND at >= $2::timestamptz \
        ORDER BY at LIMIT $1 FOR UPDATE SKIP LOCKED \
     ), del AS ( \
       DELETE FROM lorehub.events e USING stale WHERE e.ctid = stale.ctid RETURNING e.at \
     ) \
     SELECT count(*)::bigint, max(at)::text FROM del";

/// The expired intents whose repository has no pending row, in one statement.
pub(crate) const PRUNE_INTENTS_SQL: &str = "DELETE FROM lorehub.repository_intents i \
      WHERE i.expires_at < now() \
        AND NOT EXISTS (SELECT 1 FROM lorehub.repositories r WHERE r.id = i.repository_id AND NOT r.granted)";

/// Deletes the rows past retention in batches until a short one or the budget, answering how many
/// went.
pub(crate) async fn prune(conn: &mut PgConnection) -> sqlx::Result<i64> {
    let started = std::time::Instant::now();
    // `-infinity` is the first batch's "no floor".
    let mut watermark = "-infinity".to_string();
    let mut total = 0;
    loop {
        let (deleted, high): (i64, Option<String>) = sqlx::query_as(PRUNE_SQL)
            .bind(PRUNE_BATCH)
            .bind(&watermark)
            .fetch_one(&mut *conn)
            .await?;
        total += deleted;
        if deleted < PRUNE_BATCH {
            return Ok(total);
        }
        // `>=`, never `>`: rows sharing the batch's highest `at` may still be pending.
        if let Some(high) = high {
            watermark = high;
        }
        if started.elapsed() >= PRUNE_BUDGET {
            tracing::warn!(
                elapsed_ms = started.elapsed().as_millis() as u64,
                deleted = total,
                "lorehub: events prune hit its budget, resuming next fire"
            );
            return Ok(total);
        }
    }
}

/// Just the `name` of a `scheduler.fired` payload.
#[derive(serde::Deserialize)]
struct FiredName {
    name: String,
}

pub(crate) struct PruneHandler;

impl TxHandler for PruneHandler {
    fn call<'a>(&'a self, mut delivery: Delivery<'a>, payload: Vec<u8>) -> BoxFuture<'a, Result<(), BusError>> {
        Box::pin(async move {
            let conn = delivery.tx.downcast::<PgConnection>()?;
            let fired: FiredName = serde_json::from_slice(&payload).map_err(BusError::from)?;
            if fired.name != PRUNE_SCHEDULE_NAME {
                return Ok(());
            }
            let deleted = prune(conn).await.map_err(BusError::transport)?;
            let intents = sqlx::query(PRUNE_INTENTS_SQL)
                .execute(&mut *conn)
                .await
                .map_err(BusError::transport)?;
            tracing::debug!(
                deleted,
                intents = intents.rows_affected(),
                "lorehub: pruned lorehub.events and expired intents"
            );
            Ok(())
        })
    }
}
