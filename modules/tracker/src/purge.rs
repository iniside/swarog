//! User purge. `user.deleted` plants a tombstone in the delivery transaction; the `user-purge`
//! fire drains it over the entries of `tracker.purge_entries` (`purge_schema.rs`): the user's
//! pending project registrations are deleted and the user is cleared from items and their history,
//! at most [`PER_FIRE`] tombstones and rows a fire.

use bus::{Delivery, Error as BusError};
use futures::future::BoxFuture;
use sqlx::PgConnection;

use crate::service::is_uuid;

/// `Genesis`: a lost deletion leaks the user's rows for good.
pub(crate) const USER_DELETED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "tracker.user-deleted.v1",
    start: bus::StartPosition::Genesis,
};

/// The sweep, on its own subscription so a paused sweep never stalls a tombstone.
pub(crate) const PURGE_SWEEP_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "tracker.purge-on-scheduler.v1",
    start: bus::StartPosition::Genesis,
};

pub(crate) const PER_FIRE: i64 = 64;

pub(crate) fn on_user_deleted<'a>(
    mut delivery: Delivery<'a>,
    e: accountsevents::UserDeleted,
) -> BoxFuture<'a, Result<(), BusError>> {
    Box::pin(async move {
        // Every user column is a uuid, so another id owns no row here.
        if !is_uuid(&e.user_id) {
            return Ok(());
        }
        let conn = delivery.tx.downcast::<PgConnection>()?;
        plant_tx(conn, &e.user_id).await.map_err(BusError::transport)
    })
}

pub(crate) fn on_fired<'a>(
    mut delivery: Delivery<'a>,
    e: schedulerevents::Fired,
) -> BoxFuture<'a, Result<(), BusError>> {
    Box::pin(async move {
        if e.name != schedulerevents::schedule_names::USER_PURGE {
            return Ok(());
        }
        let conn = delivery.tx.downcast::<PgConnection>()?;
        sweep_tx(conn, PER_FIRE).await.map(|_| ()).map_err(BusError::transport)
    })
}

pub(crate) async fn plant_tx(conn: &mut PgConnection, user_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO tracker.purged_users (user_id) VALUES ($1::uuid) ON CONFLICT (user_id) DO NOTHING")
        .bind(user_id)
        .execute(conn)
        .await?;
    Ok(())
}

/// Answers the rows the fire deleted or changed.
pub(crate) async fn sweep_tx(conn: &mut PgConnection, per_fire: i64) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT tracker.sweep_purged_users($1)")
        .bind(per_fire)
        .fetch_one(conn)
        .await
}
