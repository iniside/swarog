//! The retention of `lore.events`: on each `scheduler.fired{lore-events-prune}` the rows older
//! than 90 days are deleted in the delivery transaction, so they commit with the checkpoint.

use bus::{Delivery, Error as BusError, TxHandler};
use futures::future::BoxFuture;
use sqlx::PgConnection;

/// The prune's subscription id, a durable contract: renaming it abandons the checkpoint. `Genesis`
/// so a boot that never subscribed still prunes on the next fire.
pub(crate) const PRUNE_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "lore.events-prune-on-scheduler.v1",
    start: bus::StartPosition::Genesis,
};

pub(crate) const PRUNE_SCHEDULE_NAME: &str = schedulerevents::schedule_names::LORE_EVENTS_PRUNE;

/// The cutoff is Postgres' `now()`, never a process clock.
pub(crate) const PRUNE_SQL: &str = "DELETE FROM lore.events WHERE at < now() - interval '90 days'";

/// Deletes the rows past retention, answering how many went.
pub(crate) async fn prune(conn: &mut PgConnection) -> sqlx::Result<u64> {
    Ok(sqlx::query(PRUNE_SQL).execute(conn).await?.rows_affected())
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
            tracing::debug!(deleted, "lore: pruned lore.events");
            Ok(())
        })
    }
}
