//! A deleted account is marked, so nothing is stored for it afterwards, its subscriptions end, and the reasons operators wrote
//! about them are emptied. The three subscriptions hear of it in any order, so each plants the mark.

use sqlx::PgConnection;

pub(crate) const USER_DELETED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "subscriptions.user-deleted.v1",
    start: bus::StartPosition::Genesis,
};

pub(crate) const USER_DELETED_ENDS_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "subscriptions.user-deleted-ends.v1",
    start: bus::StartPosition::Genesis,
};

pub(crate) const USER_DELETED_REASONS_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "subscriptions.user-deleted-reasons.v1",
    start: bus::StartPosition::Genesis,
};

pub(crate) async fn forget_reasons(conn: &mut PgConnection, user_id: &str) -> Result<(), bus::Error> {
    sqlx::query("SELECT subscriptions.forget_reasons($1)")
        .bind(user_id)
        .execute(conn)
        .await
        .map_err(bus::Error::transport)?;
    Ok(())
}

pub(crate) async fn end_person(conn: &mut PgConnection, user_id: &str) -> Result<(), bus::Error> {
    sqlx::query("SELECT subscriptions.end_person($1)")
        .bind(user_id)
        .execute(conn)
        .await
        .map_err(bus::Error::transport)?;
    Ok(())
}

pub(crate) async fn purge_user(conn: &mut PgConnection, user_id: &str) -> Result<(), bus::Error> {
    sqlx::query("SELECT subscriptions.purge_user($1)")
        .bind(user_id)
        .execute(conn)
        .await
        .map_err(bus::Error::transport)?;
    Ok(())
}

#[cfg(test)]
#[path = "purge_tests.rs"]
mod tests;
