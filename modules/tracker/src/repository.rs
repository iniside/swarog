//! The repository link's lifecycle. `lorehub.repository_changed` `unregistered` unlinks the repository
//! from its project in the delivery transaction; a later `registered` of the same id links nothing.

use bus::{Delivery, Error as BusError};
use futures::future::BoxFuture;
use sqlx::PgConnection;

/// `Genesis`: a lost unregister leaves the link for good.
pub(crate) const REPOSITORY_CHANGED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "tracker.repository-changed.v1",
    start: bus::StartPosition::Genesis,
};

pub(crate) fn on_repository_changed<'a>(
    mut delivery: Delivery<'a>,
    e: lorehubevents::RepositoryChanged,
) -> BoxFuture<'a, Result<(), BusError>> {
    Box::pin(async move {
        // `registered`, `renamed`, and any change added later, leave the link.
        if e.change != lorehubevents::CHANGE_UNREGISTERED {
            return Ok(());
        }
        let conn = delivery.tx.downcast::<PgConnection>()?;
        unlink_tx(conn, &e.repository).await.map_err(BusError::transport)
    })
}

pub(crate) async fn unlink_tx(conn: &mut PgConnection, repository: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE tracker.projects SET repository = NULL WHERE repository = $1")
        .bind(repository)
        .execute(conn)
        .await?;
    Ok(())
}
