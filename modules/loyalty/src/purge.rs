//! A deleted account is marked, so nothing is stored for it afterwards, and its points go.

use sqlx::PgConnection;

pub(crate) const USER_DELETED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "loyalty.user-deleted.v1",
    start: bus::StartPosition::Genesis,
};

/// Clears the points of the account, whether or not the mark is there yet.
pub(crate) const USER_DELETED_POINTS_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "loyalty.user-deleted-points.v1",
    start: bus::StartPosition::Genesis,
};

pub(crate) async fn purge_user(conn: &mut PgConnection, user_id: &str) -> Result<(), bus::Error> {
    sqlx::query("SELECT loyalty.purge_user($1)")
        .bind(user_id)
        .execute(conn)
        .await
        .map_err(bus::Error::transport)?;
    Ok(())
}

pub(crate) async fn clear_points(conn: &mut PgConnection, user_id: &str) -> Result<(), bus::Error> {
    sqlx::query("SELECT loyalty.clear_points($1)")
        .bind(user_id)
        .execute(conn)
        .await
        .map_err(bus::Error::transport)?;
    Ok(())
}

#[cfg(test)]
#[path = "purge_tests.rs"]
mod tests;
