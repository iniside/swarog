//! A deleted user's reviews go. `user.deleted` plants a tombstone, after which nothing is stored for the
//! user, and the shared `user-purge` fire deletes what is there, the totals of the products with it.

use bus::{Delivery, TxHandler};
use futures::future::BoxFuture;
use sqlx::PgConnection;

pub(crate) const USER_DELETED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "opinions.user-deleted.v1",
    start: bus::StartPosition::Genesis,
};

pub(crate) const PURGE_SWEEP_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "opinions.purge-on-scheduler.v1",
    start: bus::StartPosition::Genesis,
};

/// The tombstones one fire sweeps; a larger backlog drains over several fires.
const USERS_PER_FIRE: i64 = 64;

#[derive(serde::Deserialize)]
struct FiredName {
    name: String,
}

pub(crate) async fn plant_purged_user(conn: &mut PgConnection, user_id: &str) -> Result<(), bus::Error> {
    sqlx::query("SELECT opinions.plant_purged_user($1)")
        .bind(user_id)
        .execute(conn)
        .await
        .map_err(bus::Error::transport)?;
    Ok(())
}

pub(crate) async fn sweep_purged_users(conn: &mut PgConnection) -> Result<(), bus::Error> {
    sqlx::query("SELECT opinions.sweep_purged_users($1)")
        .bind(USERS_PER_FIRE)
        .execute(conn)
        .await
        .map_err(bus::Error::transport)?;
    Ok(())
}

pub(crate) struct PurgeSweepHandler;

impl TxHandler for PurgeSweepHandler {
    fn call<'a>(&'a self, mut delivery: Delivery<'a>, payload: Vec<u8>) -> BoxFuture<'a, Result<(), bus::Error>> {
        Box::pin(async move {
            let conn = delivery.tx.downcast::<PgConnection>()?;
            let fired: FiredName = serde_json::from_slice(&payload).map_err(bus::Error::from)?;
            if fired.name != schedulerevents::schedule_names::USER_PURGE {
                return Ok(());
            }
            sweep_purged_users(conn).await
        })
    }
}

#[cfg(test)]
#[path = "purge_tests.rs"]
mod tests;
